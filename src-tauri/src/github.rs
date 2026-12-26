//! Minimal GitHub client for releases, READMEs and repository files.
//!
//! Requests are anonymous by default. If `GITHUB_TOKEN` or `GH_TOKEN` is set,
//! or the GitHub CLI is logged in, its token is sent to api.github.com only.
//! This raises the rate limit and gives access to private repositories.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::OnceLock;
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub id: u64,
    pub name: String,
    pub size: u64,
    /// `sha256:<hex>`, computed by GitHub when the file was uploaded.
    pub digest: Option<String>,
}

impl Asset {
    /// Checks the bytes of a downloaded file again right before their use.
    pub fn check_bytes(&self, bytes: &[u8]) -> Result<(), String> {
        self.check(bytes.len() as u64, &format!("{:x}", Sha256::digest(bytes)))
    }

    /// Checks a finished download of `size` bytes with the SHA-256 `hash`
    /// (lower case hex) against what GitHub says about the file.
    fn check(&self, size: u64, hash: &str) -> Result<(), String> {
        let expected = self
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .ok_or_else(|| format!("GitHub has no checksum for {}", self.name))?;
        if size != self.size || !expected.eq_ignore_ascii_case(hash) {
            return Err(format!(
                "the download of {} is damaged: its checksum does not match",
                self.name
            ));
        }
        Ok(())
    }
}

fn token() -> Option<&'static str> {
    static TOKEN: OnceLock<Option<String>> = OnceLock::new();
    TOKEN
        .get_or_init(|| {
            for var in ["GITHUB_TOKEN", "GH_TOKEN"] {
                if let Ok(t) = std::env::var(var)
                    && !t.is_empty()
                {
                    return Some(t);
                }
            }
            let out = std::process::Command::new("gh")
                .args(["auth", "token"])
                .output()
                .ok()?;
            let t = String::from_utf8(out.stdout).ok()?.trim().to_string();
            (out.status.success() && !t.is_empty()).then_some(t)
        })
        .as_deref()
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(concat!("tuxhub/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("HTTP-Client")
    })
}

fn get(url: &str) -> reqwest::RequestBuilder {
    let req = client()
        .get(url)
        .header("X-GitHub-Api-Version", "2022-11-28");
    match token() {
        Some(t) => req.bearer_auth(t),
        None => req,
    }
}

fn check_repo(repo: &str) -> Result<(), String> {
    let ok = repo.split('/').count() == 2
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if ok {
        Ok(())
    } else {
        Err(format!("invalid repository {repo:?}"))
    }
}

async fn send(req: reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
    let resp = req
        .send()
        .await
        .map_err(|e| format!("GitHub is not reachable: {e}"))?;
    match resp.status().as_u16() {
        200..=299 => Ok(resp),
        404 => Err("not found: the repository may have no release, or it is not accessible".into()),
        403 | 429 => Err(
            "GitHub rate limit reached. Logging in with `gh auth login` raises the limit.".into(),
        ),
        s => Err(format!("GitHub responded with status {s}")),
    }
}

pub async fn latest_release(repo: &str) -> Result<Release, String> {
    check_repo(repo)?;
    send(
        get(&format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json"),
    )
    .await?
    .json()
    .await
    .map_err(|e| format!("unexpected response from GitHub: {e}"))
}

pub async fn readme(repo: &str) -> Result<String, String> {
    check_repo(repo)?;
    send(
        get(&format!("https://api.github.com/repos/{repo}/readme"))
            .header("Accept", "application/vnd.github.raw"),
    )
    .await?
    .text()
    .await
    .map_err(|e| e.to_string())
}

/// A file from the default branch of a repository.
pub async fn raw_file(repo: &str, path: &str) -> Result<String, String> {
    check_repo(repo)?;
    send(
        get(&format!(
            "https://api.github.com/repos/{repo}/contents/{path}"
        ))
        .header("Accept", "application/vnd.github.raw"),
    )
    .await?
    .text()
    .await
    .map_err(|e| e.to_string())
}

/// Downloads a release asset through the API (works for private repositories
/// too) and checks its size and checksum. `dest` is only kept when they match.
pub async fn download(
    repo: &str,
    asset: &Asset,
    dest: &Path,
    mut on_progress: impl FnMut(u64),
) -> Result<(), String> {
    let result = fetch(repo, asset, dest, &mut on_progress).await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(dest).await;
    }
    result
}

async fn fetch(
    repo: &str,
    asset: &Asset,
    dest: &Path,
    on_progress: &mut impl FnMut(u64),
) -> Result<(), String> {
    check_repo(repo)?;
    let mut resp = send(
        get(&format!(
            "https://api.github.com/repos/{repo}/releases/assets/{}",
            asset.id
        ))
        .header("Accept", "application/octet-stream"),
    )
    .await?;
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| e.to_string())?;
    let mut done = 0u64;
    let mut hash = Sha256::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("download interrupted: {e}"))?
    {
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        hash.update(&chunk);
        done += chunk.len() as u64;
        // Never writes more than announced to the disk.
        if done > asset.size {
            break;
        }
        on_progress(done);
    }
    file.flush().await.map_err(|e| e.to_string())?;
    asset.check(done, &format!("{:x}", hash.finalize()))
}

/// Simple wildcard match: `*` matches any number of characters.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !name.starts_with(first) || !name[first.len()..].ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(pos) => rest = &rest[pos + part.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{Asset, glob_match};

    #[test]
    fn only_a_download_with_the_right_checksum_is_accepted() {
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let mut asset = Asset {
            id: 1,
            name: "demo.tar.gz".into(),
            size: 3,
            digest: Some(format!("sha256:{hash}")),
        };
        assert!(asset.check(3, hash).is_ok());
        assert!(asset.check(2, hash).is_err(), "wrong size");
        assert!(asset.check_bytes(b"abc").is_ok());
        assert!(asset.check_bytes(b"abd").is_err(), "swapped file");
        assert!(asset.check(3, &hash.replace('b', "c")).is_err());
        for digest in [None, Some(hash.to_string()), Some(format!("md5:{hash}"))] {
            asset.digest = digest;
            assert!(asset.check(3, hash).is_err(), "no usable checksum");
        }
    }

    #[test]
    fn globs() {
        assert!(glob_match(
            "*.AppImage",
            "Example-2.18.1-linux-x86_64.AppImage"
        ));
        assert!(glob_match(
            "Example-*-x86_64.AppImage",
            "Example-2.18.1-linux-x86_64.AppImage"
        ));
        assert!(!glob_match(
            "*.AppImage",
            "Example-2.18.1.AppImage.blockmap"
        ));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "exactly"));
        assert!(!glob_match("a*a", "a"));
        assert!(glob_match("*", "anything"));
    }
}
