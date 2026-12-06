//! Creating a backup file: collect into a private staging folder, write
//! `<name>.partial`, open it again and compare (decrypt, manifest,
//! checksums), and only then rename it. Nothing half-finished ever carries
//! the final name.

use super::archive::{self, Key};
use super::collect::{self, Candidate, Ctx, Selection, ToolLink};
use super::format::{Creator, FORMAT, Manifest, SourceSystem};
use super::schedule::{self, FileKind};
use super::{BackupError, Result};
use age::secrecy::SecretString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Created {
    pub path: PathBuf,
    pub bytes: u64,
    /// Some items or groups could not be backed up.
    pub warnings: bool,
}

/// A new private folder below `root` for one job.
pub fn job_dir(root: &Path, what: &str) -> Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(root).map_err(BackupError::io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
            .map_err(BackupError::io)?;
    }
    let dir = root.join(format!(
        "{what}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    archive::create_private_dir(&dir)?;
    Ok(dir)
}

/// A name in `folder` that is not taken yet.
fn free_name(folder: &Path, kind: FileKind) -> PathBuf {
    let now = chrono::Local::now();
    let host = schedule::host_name();
    let mut path = folder.join(schedule::file_name(now, &host, kind));
    let mut n = 2;
    while path.exists()
        || path
            .with_extension(format!("{}.partial", schedule::EXT))
            .exists()
    {
        path = folder.join(schedule::file_name(now, &format!("{host}-{n}"), kind));
        n += 1;
    }
    path
}

pub fn source_system() -> SourceSystem {
    SourceSystem {
        os: if cfg!(windows) { "windows" } else { "linux" }.into(),
        arch: std::env::consts::ARCH.into(),
        host: schedule::host_name(),
    }
}

/// Writes a backup of `selection` into `folder`.
#[allow(clippy::too_many_arguments)]
pub async fn create<L: ToolLink>(
    ctx: &Ctx<'_, L>,
    candidates: Vec<Candidate>,
    selection: &Selection,
    folder: &Path,
    kind: FileKind,
    password: &SecretString,
    tmp_root: &Path,
    work_factor: Option<u8>,
) -> Result<Created> {
    if !folder.is_dir() {
        return Err(BackupError::new(
            "backup.no-folder",
            "the backup folder is not available",
        ));
    }
    let staging = job_dir(tmp_root, "create")?;
    let result = async {
        let items = collect::collect(ctx, candidates, selection, &staging).await?;
        let mut manifest = Manifest {
            format: FORMAT,
            created: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            creator: Creator {
                hub: env!("CARGO_PKG_VERSION").into(),
            },
            source: source_system(),
            items,
            files: Default::default(),
        };
        let path = free_name(folder, kind);
        let partial = path.with_extension(format!("{}.partial", schedule::EXT));
        let key = Key {
            password,
            work_factor,
        };
        let written = archive::write(&partial, &staging, &mut manifest, &key).and_then(|()| {
            let check = archive::open(&partial, password, None, archive::LIMITS)?;
            if !check.bad.is_empty() || check.manifest != manifest {
                return Err(BackupError::new(
                    "backup.verify",
                    "the written backup does not match",
                ));
            }
            Ok(())
        });
        if let Err(e) = written {
            let _ = std::fs::remove_file(&partial);
            return Err(e);
        }
        // Never over an existing file: rename would replace it.
        if path.exists() {
            let _ = std::fs::remove_file(&partial);
            return Err(BackupError::new(
                "backup.io",
                "the file name was taken meanwhile",
            ));
        }
        std::fs::rename(&partial, &path).map_err(|e| {
            let _ = std::fs::remove_file(&partial);
            BackupError::io(e)
        })?;
        let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let warnings = manifest
            .items
            .iter()
            .any(|i| i.error.is_some() || i.groups.iter().any(|g| g.error.is_some()));
        Ok(Created {
            path,
            bytes,
            warnings,
        })
    }
    .await;
    let _ = std::fs::remove_dir_all(&staging);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::archive::tests::{pw, temp};
    use crate::backup::collect::tests::*;
    use crate::backup::registry::{AppMap, BackupRegistry};
    use crate::tools::Source;
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};

    async fn run(dir: &Path, folder: &Path, link: &FakeLink) -> Result<Created> {
        let roots = roots(dir);
        std::fs::create_dir_all(roots.hub.as_ref().unwrap()).unwrap();
        std::fs::write(roots.hub.as_ref().unwrap().join("hub.json"), b"{}").unwrap();
        let installed = [installed(
            "push-to-mute",
            Source::GithubRelease { asset: "x".into() },
            false,
        )];
        let workshop: BTreeSet<String> = ["push-to-mute".to_string()].into();
        let registry = BackupRegistry::default();
        let app_map = AppMap::default();
        let custom = BTreeMap::new();
        let ctx = Ctx {
            roots: &roots,
            tools: installed
                .iter()
                .map(|inst| collect::Tool {
                    inst,
                    manifest: live_manifest(),
                })
                .collect(),
            workshop: &workshop,
            registry: &registry,
            app_map: &app_map,
            custom: &custom,
            link,
            locale: "en",
        };
        let c = collect::candidates(&ctx).await;
        let sel = collect::default_selection(&c);
        create(
            &ctx,
            c,
            &sel,
            folder,
            FileKind::Manual,
            &pw("a long password"),
            &dir.join("tmp"),
            Some(2),
        )
        .await
    }

    fn files(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        v.sort();
        v
    }

    #[tokio::test]
    async fn creates_a_verified_backup_and_cleans_up() {
        let dir = temp("create-ok");
        let folder = dir.join("usb");
        std::fs::create_dir_all(&folder).unwrap();
        let link = FakeLink::default();
        link.answer(
            "push-to-mute",
            "backup.describe",
            Ok(json!({"groups":[{"id":"settings"}]})),
        );
        link.answer(
            "push-to-mute",
            "backup.export",
            Ok(json!({"version":"0.5.0"})),
        );
        link.writes.lock().unwrap().insert(
            "push-to-mute".into(),
            vec![("settings/c.json".into(), b"{}".to_vec())],
        );
        let c = run(&dir, &folder, &link).await.unwrap();
        assert!(!c.warnings);
        let names = files(&folder);
        assert_eq!(names.len(), 1);
        assert!(
            schedule::parse_name(&names[0]).is_some_and(|(_, k, _)| k == FileKind::Manual),
            "{names:?}"
        );
        let o = archive::open(&c.path, &pw("a long password"), None, archive::LIMITS).unwrap();
        assert_eq!(o.manifest.items.len(), 2);
        assert_eq!(
            o.manifest.source.os,
            if cfg!(windows) { "windows" } else { "linux" }
        );
        // The staging folder is gone.
        assert!(files(&dir.join("tmp")).is_empty());
        // A second backup in the same minute gets its own name.
        let c2 = run(&dir, &folder, &link).await.unwrap();
        assert_ne!(c2.path, c.path);
        assert!(schedule::parse_name(&c2.path.file_name().unwrap().to_string_lossy()).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn unreachable_tool_gives_warnings_not_failure() {
        let dir = temp("create-warn");
        let folder = dir.join("usb");
        std::fs::create_dir_all(&folder).unwrap();
        let c = run(&dir, &folder, &FakeLink::default()).await.unwrap();
        assert!(c.warnings);
        assert!(c.path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Edge case 13: the folder is gone (USB stick pulled).
    #[tokio::test]
    async fn missing_folder_fails_cleanly() {
        let dir = temp("create-nofolder");
        let e = run(&dir, &dir.join("usb-gone"), &FakeLink::default())
            .await
            .unwrap_err();
        assert_eq!(e.code, "backup.no-folder");
        assert!(!dir.join("usb-gone").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unwritable_folder_leaves_no_partial_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("create-ro");
        let folder = dir.join("ro");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = run(&dir, &folder, &FakeLink::default()).await;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(r.is_err());
        assert!(files(&folder).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
