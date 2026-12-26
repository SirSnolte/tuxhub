//! Reading and writing the encrypted archive.
//!
//! Writing: `manifest.json` first, then every file below `items/`, as a
//! tar.gz inside age (passphrase, scrypt). Reading accepts only what tuxhub
//! writes: regular files and folders below `items/`, no links, no devices,
//! no absolute paths or `..`, within fixed size limits. A file whose checksum
//! does not match rejects its group only; everything else rejects the whole
//! backup, and nothing stays in the output folder.

use super::format::{self, MANIFEST, Manifest};
use super::{BackupError, Result};
use age::secrecy::SecretString;
use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// Limits of an archive that is read.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// All files together, unpacked.
    pub total: u64,
    /// One file.
    pub file: u64,
    /// Entries of the archive.
    pub entries: u64,
}

pub const LIMITS: Limits = Limits {
    total: 8 << 30,
    file: 2 << 30,
    entries: 200_000,
};

/// Most work (log2 of the scrypt cost) for a password: 2 GiB of memory. A
/// file asks for it before the password is checked; tuxhub's own ask for the
/// work of about one second.
const MAX_WORK: u8 = 21;
/// Longest path of an entry.
const MAX_NAME: u64 = 1024;

/// What an opened backup holds.
#[derive(Debug)]
pub struct Opened {
    pub manifest: Manifest,
    /// (item key, group id) whose files did not match their checksums; their
    /// files are not in the output folder.
    pub bad: BTreeSet<(String, String)>,
}

/// Encrypts with `password`. `work_factor` (log2 of the scrypt cost) is for
/// tests only; `None` lets age choose about one second of work.
pub struct Key<'a> {
    pub password: &'a SecretString,
    pub work_factor: Option<u8>,
}

/// Every regular file below `staging/items`, by its path in the archive.
fn staged_files(staging: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut out = BTreeMap::new();
    let root = staging.join(format::ITEMS);
    if !root.exists() {
        return Ok(out);
    }
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).map_err(BackupError::io)? {
            let entry = entry.map_err(BackupError::io)?;
            let ty = entry.file_type().map_err(BackupError::io)?;
            let path = entry.path();
            if ty.is_dir() {
                stack.push(path);
            } else if ty.is_file() {
                let rel = path
                    .strip_prefix(staging)
                    .ok()
                    .and_then(|p| {
                        p.components()
                            .map(|c| c.as_os_str().to_str())
                            .collect::<Option<Vec<_>>>()
                    })
                    .map(|parts| parts.join("/"))
                    .ok_or_else(|| BackupError::new("backup.io", "a file name is not UTF-8"))?;
                out.insert(rel, path);
            } else {
                return Err(BackupError::new(
                    "backup.io",
                    "the staging folder holds a link or a special file",
                ));
            }
        }
    }
    Ok(out)
}

fn file_checksum(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).map_err(BackupError::io)?;
    let mut h = sha2::Sha256::new();
    std::io::copy(&mut f, &mut h).map_err(BackupError::io)?;
    Ok(format!("sha256:{:x}", h.finalize()))
}

/// Writes `dest` from the files below `staging/items` and `manifest`, whose
/// `files` are filled in here.
pub fn write(dest: &Path, staging: &Path, manifest: &mut Manifest, key: &Key) -> Result<()> {
    let files = staged_files(staging)?;
    manifest.files.clear();
    for (rel, path) in &files {
        manifest.files.insert(rel.clone(), file_checksum(path)?);
    }
    manifest.validate()?;
    let manifest_json = serde_json::to_vec_pretty(manifest).expect("manifest serializes");

    let mut recipient = age::scrypt::Recipient::new(key.password.clone());
    if let Some(n) = key.work_factor {
        recipient.set_work_factor(n);
    }
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|e| BackupError::new("backup.io", e.to_string()))?;
    let file = create_private(dest)?;
    let age = encryptor
        .wrap_output(BufWriter::new(file))
        .map_err(BackupError::io)?;
    let gz = flate2::write::GzEncoder::new(age, flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    append(
        &mut tar,
        MANIFEST,
        manifest_json.len() as u64,
        0o600,
        &manifest_json[..],
    )?;
    for (rel, path) in &files {
        let f = std::fs::File::open(path).map_err(BackupError::io)?;
        let meta = f.metadata().map_err(BackupError::io)?;
        append(&mut tar, rel, meta.len(), stored_mode(&meta), f)?;
    }
    let gz = tar.into_inner().map_err(BackupError::io)?;
    let age = gz.finish().map_err(BackupError::io)?;
    let mut out = age.finish().map_err(BackupError::io)?;
    out.flush().map_err(BackupError::io)?;
    out.get_ref().sync_all().map_err(BackupError::io)
}

fn append<W: Write>(
    tar: &mut tar::Builder<W>,
    path: &str,
    len: u64,
    mode: u32,
    data: impl Read,
) -> Result<()> {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Regular);
    h.set_size(len);
    h.set_mode(mode);
    h.set_mtime(0);
    // A file that changed size while being read must not shift the archive.
    tar.append_data(&mut h, path, data.take(len))
        .map_err(BackupError::io)
}

/// The mode a file is stored with: its own, without write access for
/// others and always readable and writable by the user.
fn stored_mode(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o755) | 0o600
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0o644
    }
}

/// The mode an unpacked file gets: what it was stored with, at most 0755.
fn restored_mode(stored: u32) -> u32 {
    (stored & 0o755) | 0o600
}

fn set_mode(file: &std::fs::File, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(BackupError::io)?;
    }
    #[cfg(not(unix))]
    let _ = (file, mode);
    Ok(())
}

/// A new file only the user can read.
fn create_private(path: &Path) -> Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path).map_err(BackupError::io)
}

/// A new folder only the user can enter.
pub fn create_private_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    let b = {
        let mut b = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b
    };
    #[cfg(not(unix))]
    let b = std::fs::DirBuilder::new();
    b.create(path).map_err(BackupError::io)
}

fn decrypt_error(e: age::DecryptError) -> BackupError {
    match e {
        age::DecryptError::DecryptionFailed | age::DecryptError::KeyDecryptionFailed => {
            BackupError::new("backup.wrong-password", "the password is wrong")
        }
        age::DecryptError::ExcessiveWork { .. } => {
            BackupError::corrupt("the backup needs more work to open than allowed")
        }
        _ => BackupError::corrupt("the file is not a tuxhub backup"),
    }
}

/// Opens `src`. With `out`, which must not exist, the files are unpacked
/// there (folder 0700, files 0600); without, they are only checked.
pub fn open(
    src: &Path,
    password: &SecretString,
    out: Option<&Path>,
    limits: Limits,
) -> Result<Opened> {
    if let Some(out) = out {
        create_private_dir(out)?;
    }
    let result = read(src, password, out, limits);
    if let (Err(_), Some(out)) = (&result, out) {
        let _ = std::fs::remove_dir_all(out);
    }
    result
}

fn read(src: &Path, password: &SecretString, out: Option<&Path>, limits: Limits) -> Result<Opened> {
    let file = std::fs::File::open(src).map_err(BackupError::io)?;
    if !file.metadata().map_err(BackupError::io)?.is_file() {
        return Err(BackupError::corrupt("not a regular file"));
    }
    let decryptor = age::Decryptor::new(BufReader::new(file)).map_err(decrypt_error)?;
    if !decryptor.is_scrypt() {
        return Err(BackupError::corrupt("the file is not a tuxhub backup"));
    }
    let mut identity = age::scrypt::Identity::new(password.clone());
    identity.set_max_work_factor(MAX_WORK);
    let plain = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(decrypt_error)?;
    let mut gz = flate2::read::GzDecoder::new(plain);
    let damaged = |_| BackupError::corrupt("the backup is damaged or incomplete");

    let mut manifest: Option<Manifest> = None;
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let (mut entries, mut total) = (0u64, 0u64);
    {
        let mut archive = tar::Archive::new(&mut gz);
        // Raw entries: otherwise tar reads a long name into memory whatever
        // its size, before any limit here sees it.
        let mut long_name = None;
        for entry in archive.entries().map_err(damaged)?.raw(true) {
            let mut entry = entry.map_err(damaged)?;
            entries += 1;
            if entries > limits.entries {
                return Err(BackupError::new(
                    "backup.too-large",
                    "the backup has too many entries",
                ));
            }
            let ty = entry.header().entry_type();
            let size = entry.header().size().map_err(damaged)?;
            if ty.is_gnu_longname() {
                // With the NUL at its end.
                if size > MAX_NAME + 1 || long_name.is_some() {
                    return Err(BackupError::corrupt("an entry name is too long"));
                }
                let mut name = vec![];
                entry.read_to_end(&mut name).map_err(damaged)?;
                if name.last() == Some(&0) {
                    name.pop();
                }
                long_name = Some(name);
                continue;
            }
            let path = match long_name.take() {
                Some(name) => entry_path(&name)?,
                None => entry_path(&entry.path_bytes())?,
            };
            let Some(listed) = &manifest else {
                if path != MANIFEST || !ty.is_file() || size > format::MAX_MANIFEST {
                    return Err(BackupError::corrupt(
                        "the backup does not start with its manifest",
                    ));
                }
                let mut bytes = Vec::with_capacity(size as usize);
                (&mut entry)
                    .take(size)
                    .read_to_end(&mut bytes)
                    .map_err(damaged)?;
                manifest = Some(Manifest::parse(&bytes)?);
                continue;
            };
            if ty.is_dir() {
                if !safe_dir(&path) {
                    return Err(BackupError::corrupt(format!(
                        "unsafe entry {:?}",
                        short(&path)
                    )));
                }
                // tuxhub writes none, and the files bring theirs.
                continue;
            }
            if !ty.is_file() || format::split_item_path(&path).is_none() {
                return Err(BackupError::corrupt(format!(
                    "unsafe entry {:?}",
                    short(&path)
                )));
            }
            if seen.contains_key(&path) {
                return Err(BackupError::corrupt(format!(
                    "repeated entry {:?}",
                    short(&path)
                )));
            }
            if size > limits.file {
                return Err(BackupError::new(
                    "backup.too-large",
                    "a file in the backup is too large",
                ));
            }
            total = total.saturating_add(size);
            if total > limits.total {
                return Err(BackupError::new(
                    "backup.too-large",
                    "the backup is too large",
                ));
            }
            if cfg!(windows) && !format::windows_name_ok(&path) {
                // Not seen: its group counts as damaged.
                continue;
            }
            let mut hash = sha2::Sha256::new();
            // What the manifest does not list spoils its group anyway.
            let mut sink: Box<dyn Write> = match out.filter(|_| listed.files.contains_key(&path)) {
                Some(out) => {
                    let target = out.join(&path);
                    create_dirs(out, parent(&path))?;
                    let file = create_private(&target)?;
                    set_mode(&file, restored_mode(entry.header().mode().unwrap_or(0o600)))?;
                    Box::new(file)
                }
                None => Box::new(std::io::sink()),
            };
            let mut buf = [0u8; 64 * 1024];
            let mut limited = (&mut entry).take(size);
            let mut read = 0u64;
            loop {
                let n = limited.read(&mut buf).map_err(damaged)?;
                if n == 0 {
                    break;
                }
                read += n as u64;
                hash.update(&buf[..n]);
                sink.write_all(&buf[..n]).map_err(BackupError::io)?;
            }
            if read != size {
                return Err(BackupError::corrupt("the backup is damaged or incomplete"));
            }
            seen.insert(path, format!("sha256:{:x}", hash.finalize()));
        }
    }
    // Read to the end so age checks the last chunk: a cut file fails here.
    std::io::copy(&mut gz, &mut std::io::sink()).map_err(damaged)?;
    let manifest = manifest.ok_or_else(|| BackupError::corrupt("the backup is empty"))?;

    let mut bad = BTreeSet::new();
    let mut mark = |path: &str| {
        if let Some((key, group, _)) = format::split_item_path(path) {
            bad.insert((key.to_string(), group.to_string()));
        }
    };
    for (path, sum) in &manifest.files {
        if seen.get(path) != Some(sum) {
            mark(path);
        }
    }
    for path in seen.keys() {
        if !manifest.files.contains_key(path) {
            mark(path);
        }
    }
    if let Some(out) = out {
        for (key, group) in &bad {
            let dir = out.join(format::ITEMS).join(key).join(group);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).map_err(BackupError::io)?;
            }
        }
    }
    Ok(Opened { manifest, bad })
}

fn short(s: &str) -> String {
    s.chars().take(80).collect()
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(p, _)| p)
}

/// The path of an entry as written, without a trailing `/`; refused when it
/// is not UTF-8.
fn entry_path(raw: &[u8]) -> Result<String> {
    let s =
        std::str::from_utf8(raw).map_err(|_| BackupError::corrupt("an entry name is not UTF-8"))?;
    Ok(s.trim_end_matches('/').to_string())
}

/// A folder entry: `items` or a path below it with plain components.
fn safe_dir(path: &str) -> bool {
    let mut parts = path.split('/');
    parts.next() == Some(format::ITEMS)
        && path.len() <= 1024
        && !path.contains('\\')
        && parts.all(|c| !c.is_empty() && c != "." && c != ".." && !c.contains('\0'))
}

/// Creates the folders of `rel` below `out`, 0700 each.
fn create_dirs(out: &Path, rel: &str) -> Result<()> {
    let mut dir = out.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        dir.push(part);
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(BackupError::corrupt("an entry collides with another")),
            Err(_) => create_private_dir(&dir)?,
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::backup::format::tests::sample;

    pub(crate) fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tuxhub-backup-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn pw(s: &str) -> SecretString {
        SecretString::from(s.to_string())
    }

    pub(crate) fn key(p: &SecretString) -> Key<'_> {
        Key {
            password: p,
            work_factor: Some(2),
        }
    }

    /// A staging folder with the file of the sample manifest.
    fn staged(dir: &Path) -> PathBuf {
        let staging = dir.join("staging");
        let f = staging.join("items/tool.push-to-mute/settings/config.json");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, br#"{"delay":200}"#).unwrap();
        staging
    }

    fn written(dir: &Path, password: &str) -> PathBuf {
        let p = pw(password);
        let dest = dir.join("b.tuxhub-backup");
        let mut m = sample();
        write(&dest, &staged(dir), &mut m, &key(&p)).unwrap();
        dest
    }

    /// Encrypts any bytes the way a backup is encrypted.
    pub(crate) fn encrypt(bytes: &[u8], password: &str) -> Vec<u8> {
        let mut r = age::scrypt::Recipient::new(pw(password));
        r.set_work_factor(2);
        let e =
            age::Encryptor::with_recipients(std::iter::once(&r as &dyn age::Recipient)).unwrap();
        let mut out = vec![];
        let mut w = e.wrap_output(&mut out).unwrap();
        w.write_all(bytes).unwrap();
        w.finish().unwrap();
        out
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        gz.write_all(bytes).unwrap();
        gz.finish().unwrap()
    }

    /// A raw tar entry; the name is written as it is, without the checks of
    /// the tar crate.
    fn raw_entry(name: &str, ty: tar::EntryType, data: &[u8], link: Option<&str>) -> Vec<u8> {
        let mut h = tar::Header::new_old();
        let n = name.as_bytes();
        h.as_old_mut().name[..n.len()].copy_from_slice(n);
        h.set_entry_type(ty);
        h.set_size(data.len() as u64);
        h.set_mode(0o600);
        if let Some(l) = link {
            h.as_old_mut().linkname[..l.len()].copy_from_slice(l.as_bytes());
        }
        h.set_cksum();
        let mut out = h.as_bytes().to_vec();
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
        out
    }

    fn manifest_entry(m: &Manifest) -> Vec<u8> {
        raw_entry(
            MANIFEST,
            tar::EntryType::Regular,
            &serde_json::to_vec(m).unwrap(),
            None,
        )
    }

    fn backup_of(entries: &[Vec<u8>], password: &str) -> Vec<u8> {
        let mut tar: Vec<u8> = entries.concat();
        tar.extend_from_slice(&[0u8; 1024]);
        encrypt(&gzip(&tar), password)
    }

    fn open_bytes(
        dir: &Path,
        bytes: &[u8],
        password: &str,
        limits: Limits,
    ) -> (Result<Opened>, PathBuf) {
        let src = dir.join("in.tuxhub-backup");
        std::fs::write(&src, bytes).unwrap();
        let out = dir.join("out");
        (open(&src, &pw(password), Some(&out), limits), out)
    }

    #[test]
    fn written_backup_opens_with_its_files() {
        let dir = temp("roundtrip");
        let src = written(&dir, "correct horse battery");
        let out = dir.join("out");
        let o = open(&src, &pw("correct horse battery"), Some(&out), LIMITS).unwrap();
        assert!(o.bad.is_empty());
        assert_eq!(o.manifest.items.len(), 2);
        let f = out.join("items/tool.push-to-mute/settings/config.json");
        assert_eq!(std::fs::read(&f).unwrap(), br#"{"delay":200}"#);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&out).unwrap().permissions().mode() & 0o777,
                0o700
            );
            // The file keeps its own mode (here 0644) and nobody else can
            // write it; the folder lets nobody else in.
            assert_eq!(
                std::fs::metadata(&f).unwrap().permissions().mode() & 0o022,
                0
            );
        }
        // The checksum is in the manifest.
        assert_eq!(
            o.manifest.files["items/tool.push-to-mute/settings/config.json"],
            format::checksum(br#"{"delay":200}"#)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Executable files stay executable; nothing becomes readable by others.
    #[cfg(unix)]
    #[test]
    fn file_modes_come_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("modes");
        let staging = staged(&dir);
        let script = staging.join("items/tool.push-to-mute/settings/run.sh");
        std::fs::write(&script, "#!/bin/sh").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o775)).unwrap();
        let p = pw("pw");
        let dest = dir.join("b.tuxhub-backup");
        let mut m = sample();
        m.items[0].groups[0].files = 2;
        write(&dest, &staging, &mut m, &key(&p)).unwrap();
        let out = dir.join("out");
        open(&dest, &p, Some(&out), LIMITS).unwrap();
        let mode = |f: &str| {
            std::fs::metadata(out.join("items/tool.push-to-mute/settings").join(f))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("run.sh"), 0o755);
        assert_eq!(mode("config.json") & 0o700, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn backup_is_readable_by_plain_age_and_tar() {
        let dir = temp("plain");
        let src = written(&dir, "pw-plain-age-check");
        let d = age::Decryptor::new(std::fs::File::open(&src).unwrap()).unwrap();
        let id = age::scrypt::Identity::new(pw("pw-plain-age-check"));
        let r = d
            .decrypt(std::iter::once(&id as &dyn age::Identity))
            .unwrap();
        let mut a = tar::Archive::new(flate2::read::GzDecoder::new(r));
        let names: Vec<String> = a
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().display().to_string())
            .collect();
        assert_eq!(
            names,
            [
                "manifest.json",
                "items/tool.push-to-mute/settings/config.json"
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wrong_password_is_reported_as_such() {
        let dir = temp("wrongpw");
        let src = written(&dir, "the right one");
        let out = dir.join("out");
        let e = open(&src, &pw("a wrong one"), Some(&out), LIMITS).unwrap_err();
        assert_eq!(e.code, "backup.wrong-password");
        assert!(!out.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn empty_cut_and_foreign_files_are_corrupt() {
        let dir = temp("broken");
        let src = written(&dir, "pw");
        let full = std::fs::read(&src).unwrap();
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", vec![]),
            ("cut", full[..full.len() - 40].to_vec()),
            ("half", full[..full.len() / 2].to_vec()),
            ("foreign", b"PK\x03\x04 this is a zip file".to_vec()),
            ("not-a-tar", encrypt(b"hello", "pw")),
        ];
        for (name, bytes) in cases {
            let (r, out) = open_bytes(&dir, &bytes, "pw", LIMITS);
            let e = r.unwrap_err();
            assert_eq!(e.code, "backup.corrupt", "{name}: {e}");
            assert!(!out.exists(), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unsafe_entries_are_refused_and_nothing_is_written() {
        let dir = temp("unsafe");
        let m = sample();
        let ok = raw_entry(
            "items/tool.push-to-mute/settings/config.json",
            tar::EntryType::Regular,
            b"{}",
            None,
        );
        let cases = [
            (
                "dotdot",
                raw_entry(
                    "items/tool.push-to-mute/settings/../../../x",
                    tar::EntryType::Regular,
                    b"x",
                    None,
                ),
            ),
            (
                "absolute",
                raw_entry("/tmp/evil", tar::EntryType::Regular, b"x", None),
            ),
            (
                "outside-items",
                raw_entry("evil.sh", tar::EntryType::Regular, b"x", None),
            ),
            (
                "symlink",
                raw_entry(
                    "items/tool.push-to-mute/settings/link",
                    tar::EntryType::Symlink,
                    b"",
                    Some("/etc/passwd"),
                ),
            ),
            (
                "hardlink",
                raw_entry(
                    "items/tool.push-to-mute/settings/hard",
                    tar::EntryType::Link,
                    b"",
                    Some("/etc/passwd"),
                ),
            ),
            (
                "char-device",
                raw_entry(
                    "items/tool.push-to-mute/settings/dev",
                    tar::EntryType::Char,
                    b"",
                    None,
                ),
            ),
            (
                "block-device",
                raw_entry(
                    "items/tool.push-to-mute/settings/blk",
                    tar::EntryType::Block,
                    b"",
                    None,
                ),
            ),
            (
                "fifo",
                raw_entry(
                    "items/tool.push-to-mute/settings/fifo",
                    tar::EntryType::Fifo,
                    b"",
                    None,
                ),
            ),
            (
                "endless-name",
                raw_entry(
                    "././@LongLink",
                    tar::EntryType::GNULongName,
                    &[b'a'; 4096],
                    None,
                ),
            ),
            (
                "pax-record",
                raw_entry("pax", tar::EntryType::XHeader, b"12 path=x\n", None),
            ),
            (
                "dir-dotdot",
                raw_entry("items/../..", tar::EntryType::Directory, b"", None),
            ),
        ];
        for (name, evil) in cases {
            // The good file comes first: it must be gone again afterwards.
            let bytes = backup_of(&[manifest_entry(&m), ok.clone(), evil], "pw");
            let (r, out) = open_bytes(&dir, &bytes, "pw", LIMITS);
            assert_eq!(r.unwrap_err().code, "backup.corrupt", "{name}");
            assert!(!out.exists(), "{name}: output folder left behind");
        }
        assert!(!std::env::temp_dir().join("evil").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Folders alone and files the manifest does not list leave nothing.
    #[test]
    fn only_listed_files_are_unpacked() {
        let dir = temp("listed");
        let long = "n".repeat(200);
        let entry = |name: &str, ty| raw_entry(name, ty, b"x", None);
        let bytes = backup_of(
            &[
                manifest_entry(&sample()),
                entry("items/a/b/c/d", tar::EntryType::Directory),
                entry(
                    "items/tool.push-to-mute/settings/a/b/x",
                    tar::EntryType::Regular,
                ),
            ],
            "pw",
        );
        let (r, out) = open_bytes(&dir, &bytes, "pw", LIMITS);
        assert!(!r.unwrap().bad.is_empty());
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
        std::fs::remove_dir_all(&out).unwrap();

        // A long name of our own comes back.
        let staging = dir.join("staging");
        let rel = format!("items/tool.push-to-mute/settings/{long}/{long}");
        std::fs::create_dir_all(staging.join(&rel).parent().unwrap()).unwrap();
        std::fs::write(staging.join(&rel), b"long").unwrap();
        let file = dir.join("long.tuxhub-backup");
        let p = pw("pw");
        write(&file, &staging, &mut sample(), &key(&p)).unwrap();
        assert!(open(&file, &p, Some(&out), LIMITS).unwrap().bad.is_empty());
        assert_eq!(std::fs::read(out.join(&rel)).unwrap(), b"long");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn manifest_must_come_first() {
        let dir = temp("order");
        let ok = raw_entry(
            "items/tool.push-to-mute/settings/config.json",
            tar::EntryType::Regular,
            b"{}",
            None,
        );
        let bytes = backup_of(&[ok, manifest_entry(&sample())], "pw");
        let (r, _) = open_bytes(&dir, &bytes, "pw", LIMITS);
        assert_eq!(r.unwrap_err().code, "backup.corrupt");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn checksum_mismatch_rejects_only_that_group() {
        let dir = temp("checksum");
        let mut m = sample();
        m.items[1].groups.push(crate::backup::format::Group {
            id: "config".into(),
            label: Default::default(),
            description: Default::default(),
            method: format::Method::Paths,
            portable: false,
            default: true,
            files: 1,
            bytes: 2,
            error: None,
            paths: vec!["{flatpak}/config".into()],
        });
        let good = "items/app.flatpak.com.discordapp.Discord/config/a.json";
        m.files.insert(good.into(), format::checksum(b"ok"));
        // The sample lists the checksum of `{}`; the archive holds other bytes.
        let entries = [
            manifest_entry(&m),
            raw_entry(
                "items/tool.push-to-mute/settings/config.json",
                tar::EntryType::Regular,
                b"{\"x\":1}",
                None,
            ),
            raw_entry(good, tar::EntryType::Regular, b"ok", None),
        ];
        let (r, out) = open_bytes(&dir, &backup_of(&entries, "pw"), "pw", LIMITS);
        let o = r.unwrap();
        assert_eq!(
            o.bad.into_iter().collect::<Vec<_>>(),
            [("tool.push-to-mute".to_string(), "settings".to_string())]
        );
        assert!(!out.join("items/tool.push-to-mute/settings").exists());
        assert_eq!(std::fs::read(out.join(good)).unwrap(), b"ok");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_and_unlisted_files_reject_their_group() {
        let dir = temp("missing");
        let m = sample();
        // The listed config.json is missing; an unlisted file is there instead.
        let entries = [
            manifest_entry(&m),
            raw_entry(
                "items/tool.push-to-mute/settings/other.json",
                tar::EntryType::Regular,
                b"{}",
                None,
            ),
        ];
        let (r, _) = open_bytes(&dir, &backup_of(&entries, "pw"), "pw", LIMITS);
        assert_eq!(r.unwrap().bad.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn size_limits_are_enforced() {
        let dir = temp("limits");
        let m = sample();
        let file = |name: &str, n: usize| {
            raw_entry(
                &format!("items/tool.push-to-mute/settings/{name}"),
                tar::EntryType::Regular,
                &vec![b'a'; n],
                None,
            )
        };
        let small = Limits {
            total: 100,
            file: 60,
            entries: 4,
        };
        let cases = [
            (
                "one file too large",
                vec![manifest_entry(&m), file("a", 61)],
            ),
            (
                "total too large",
                vec![manifest_entry(&m), file("a", 60), file("b", 41)],
            ),
            (
                "too many entries",
                vec![
                    manifest_entry(&m),
                    file("a", 1),
                    file("b", 1),
                    file("c", 1),
                    file("d", 1),
                ],
            ),
        ];
        for (name, entries) in cases {
            let (r, out) = open_bytes(&dir, &backup_of(&entries, "pw"), "pw", small);
            assert_eq!(r.unwrap_err().code, "backup.too-large", "{name}");
            assert!(!out.exists(), "{name}");
        }
        assert_eq!(LIMITS.total, 8 * 1024 * 1024 * 1024);
        assert_eq!(LIMITS.file, 2 * 1024 * 1024 * 1024);
        assert_eq!(LIMITS.entries, 200_000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn newer_format_is_too_new() {
        let dir = temp("toonew");
        let manifest = br#"{"format":2,"creator":{"hub":"0.30.0"}}"#;
        let entries = [raw_entry(MANIFEST, tar::EntryType::Regular, manifest, None)];
        let (r, _) = open_bytes(&dir, &backup_of(&entries, "pw"), "pw", LIMITS);
        let e = r.unwrap_err();
        assert_eq!(e.code, "backup.too-new");
        assert!(e.message.contains("0.30.0"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_without_output_reads_everything() {
        let dir = temp("check");
        let src = written(&dir, "pw");
        let o = open(&src, &pw("pw"), None, LIMITS).unwrap();
        assert!(o.bad.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_refuses_an_existing_file() {
        let dir = temp("exists");
        let dest = dir.join("b.tuxhub-backup");
        std::fs::write(&dest, b"keep").unwrap();
        let p = pw("pw");
        let mut m = sample();
        assert!(write(&dest, &staged(&dir), &mut m, &key(&p)).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"keep");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
