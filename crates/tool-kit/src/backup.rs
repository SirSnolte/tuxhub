//! Backup contract of tuxhub tools (`backup.describe/export/import`).
//!
//! Each group is a folder `<dir>/<group>/` with a `format.json` and one file
//! with its contents. The tool decides what a group contains; this module
//! checks requests, folders and files.
//!
//! Errors are codes that the interfaces translate: `backup.bad-dir`,
//! `backup.too-new`, `backup.invalid:<group>`, `backup.write-failed`.

use crate::{Failure, Text, Tool, on_field, request_on};
use serde_json::{Map, Value, json};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

/// Format of the group folders. Raised when older versions could not read
/// the data correctly; a new setting that they may ignore does not count.
const FORMAT: u64 = 1;
const FORMAT_FILE: &str = "format.json";

/// One part of a backup that can be chosen on its own.
#[derive(Debug, PartialEq)]
pub struct Group {
    pub id: &'static str,
    /// Name of the file with the contents.
    pub file: &'static str,
    pub label: Text,
    pub description: Text,
    /// Largest file an import reads.
    pub max_bytes: u64,
}

impl Group {
    /// The failure for contents that this version does not accept.
    pub fn invalid(&self) -> Failure {
        format!("backup.invalid:{}", self.id).into()
    }

    /// Writes the group and returns the number of files and bytes.
    fn write(&self, version: &str, contents: &Value, dir: &Path) -> io::Result<(usize, usize)> {
        let format = json!({
            "format": FORMAT,
            "version": version,
            "os": std::env::consts::OS,
        });
        let files = [
            (FORMAT_FILE, format.to_string()),
            (self.file, serde_json::to_string_pretty(contents)? + "\n"),
        ];
        create_private_dir(dir)?;
        for (name, text) in &files {
            std::fs::write(dir.join(name), text)?;
        }
        Ok((files.len(), files.iter().map(|(_, text)| text.len()).sum()))
    }

    fn read(&self, dir: &Path) -> Result<Map<String, Value>, Failure> {
        if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return Err(self.invalid());
        }
        let object = |name| read_object(&dir.join(name), self.max_bytes);
        let format = object(FORMAT_FILE).ok_or_else(|| self.invalid())?;
        match format.get("format").and_then(Value::as_u64) {
            Some(1..=FORMAT) => {}
            Some(n) if n > FORMAT => return Err("backup.too-new".into()),
            _ => return Err(self.invalid()),
        }
        object(self.file).ok_or_else(|| self.invalid())
    }
}

/// Answer to `backup.describe {locale}`.
pub fn describe(groups: &[Group], locale: &str) -> Value {
    let groups: Vec<Value> = groups
        .iter()
        .map(|g| {
            json!({
                "id": g.id,
                "label": g.label.get(locale),
                "description": g.description.get(locale),
                "default": true,
                "portable": true,
            })
        })
        .collect();
    json!({ "groups": groups })
}

/// Creates `dir` as a private folder (mode 0700); the parent must exist.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

/// The folder of a request: an absolute path to a private folder of the user.
fn request_dir(params: &Value) -> Result<PathBuf, Failure> {
    params
        .get("dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|dir| {
            dir.is_absolute()
                && std::fs::symlink_metadata(dir).is_ok_and(|m| {
                    m.is_dir()
                        // SAFETY: getuid cannot fail.
                        && m.uid() == unsafe { libc::getuid() }
                        && m.mode() & 0o777 == 0o700
                })
        })
        .ok_or_else(|| "backup.bad-dir".into())
}

/// The groups of a request; all of them when none are given.
fn request_groups<'a>(groups: &'a [Group], params: &Value) -> Result<Vec<&'a Group>, Failure> {
    let list = match params.get("groups") {
        None | Some(Value::Null) => return Ok(groups.iter().collect()),
        Some(Value::Array(list)) => list,
        Some(_) => return Err(on_field("groups", "expected a list of groups")),
    };
    let mut chosen = Vec::new();
    for id in list {
        let group = groups
            .iter()
            .find(|g| id.as_str() == Some(g.id))
            .ok_or_else(|| on_field("groups", format!("unknown group {id}")))?;
        if !chosen.contains(&group) {
            chosen.push(group);
        }
    }
    Ok(chosen)
}

/// Answer to `backup.export {dir, groups}`; `contents` returns the JSON object
/// of a group.
pub fn export(
    tool: &Tool,
    groups: &[Group],
    params: &Value,
    contents: impl Fn(&Group) -> Value,
) -> Result<Value, Failure> {
    let dir = request_dir(params)?;
    if !std::fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_none()) {
        return Err("backup.bad-dir".into());
    }
    let mut written = Vec::new();
    for g in request_groups(groups, params)? {
        let (files, bytes) = g
            .write(tool.version, &contents(g), &dir.join(g.id))
            .map_err(|e| format!("backup.write-failed: {}: {e}", g.id))?;
        written.push(json!({ "id": g.id, "files": files, "bytes": bytes }));
    }
    Ok(json!({ "version": tool.version, "groups": written }))
}

/// A group to restore and the object in its file.
pub type Restored<'a> = (&'a Group, Map<String, Value>);

/// Reads the chosen groups of `backup.import {dir, groups, source_os}`. The
/// tool checks their contents and applies them, then answers with [`applied`].
pub fn read<'a>(groups: &'a [Group], params: &Value) -> Result<Vec<Restored<'a>>, Failure> {
    let dir = request_dir(params)?;
    let groups = request_groups(groups, params)?;
    // Only checked: the groups are the same on every system.
    match &params["source_os"] {
        Value::Null => {}
        Value::String(os) if matches!(os.as_str(), "linux" | "windows") => {}
        _ => return Err(on_field("source_os", "expected \"linux\" or \"windows\"")),
    }
    groups
        .into_iter()
        .map(|g| Ok((g, g.read(&dir.join(g.id))?)))
        .collect()
}

/// Answer to `backup.import` once everything is applied.
pub fn applied(restored: &[Restored]) -> Value {
    let ids: Vec<&str> = restored.iter().map(|(g, _)| g.id).collect();
    json!({ "applied": ids, "skipped": [], "warnings": [] })
}

impl Tool {
    /// The commands `backup export` and `backup import`. They go through the
    /// running service, so that it uses the restored settings at once;
    /// `offline` works on the files directly if none runs.
    pub fn backup_command(
        &self,
        method: &str,
        dir: &Path,
        groups: Option<Vec<String>>,
        offline: impl FnOnce(&str, &Value) -> io::Result<Value>,
    ) -> io::Result<()> {
        let dir = std::path::absolute(dir)?;
        if method == "backup.export" && !dir.exists() {
            create_private_dir(&dir)?;
        }
        let params = json!({ "dir": dir, "groups": groups });
        let result = match self.connect() {
            Ok(stream) => request_on(&stream, method, params)?,
            Err(_) => offline(method, &params)?,
        };
        if method == "backup.export" {
            println!("Exported to {}.", dir.display());
        } else {
            let applied: Vec<&str> = result["applied"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            println!("Restored: {}", applied.join(", "));
        }
        Ok(())
    }
}

/// Reads a JSON object from a regular file of limited size, never a link.
fn read_object(path: &Path, max_bytes: u64) -> Option<Map<String, Value>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEMO;
    use std::os::unix::fs::PermissionsExt;

    const fn group(id: &'static str) -> Group {
        Group {
            id,
            file: "data.json",
            label: Text { en: "A", de: "B" },
            description: Text { en: "C", de: "D" },
            max_bytes: 200,
        }
    }
    const GROUPS: [Group; 2] = [group("one"), group("two")];

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("tuxhub-kit-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            create_private_dir(&dir).unwrap();
            Self(dir)
        }
        fn params(&self) -> Value {
            json!({ "dir": self.0 })
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn message<T>(r: Result<T, Failure>) -> String {
        r.err().expect("refused").message
    }

    #[test]
    fn what_was_exported_is_read_again() {
        let dir = Dir::new("round");
        let answer = export(&DEMO, &GROUPS, &dir.params(), |g| json!({ "me": g.id })).unwrap();
        assert_eq!(answer["version"], "1.2.3");
        let back = read(&GROUPS, &dir.params()).unwrap();
        assert_eq!(back.len(), 2);
        assert!(back.iter().all(|(g, values)| values["me"] == g.id));
        assert_eq!(applied(&back)["applied"], json!(["one", "two"]));

        let mut some = dir.params();
        some["groups"] = json!(["two", "two"]);
        assert_eq!(read(&GROUPS, &some).unwrap().len(), 1);
        some["groups"] = json!([]);
        assert!(read(&GROUPS, &some).unwrap().is_empty());
        some["groups"] = json!(["three"]);
        assert_eq!(
            read(&GROUPS, &some).unwrap_err().field.as_deref(),
            Some("groups")
        );
    }

    #[test]
    fn only_private_folders_are_used() {
        let dir = Dir::new("private");
        let link = dir.0.with_extension("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&dir.0, &link).unwrap();
        for bad in [
            json!("relative"),
            json!("/nowhere/at/all"),
            json!(link),
            json!(1),
        ] {
            let r = export(&DEMO, &GROUPS, &json!({ "dir": bad }), |_| json!({}));
            assert_eq!(message(r), "backup.bad-dir");
        }
        std::fs::remove_file(link).unwrap();
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        let r = export(&DEMO, &GROUPS, &dir.params(), |_| json!({}));
        assert_eq!(message(r), "backup.bad-dir");
    }

    #[test]
    fn damaged_and_newer_groups_are_refused() {
        let dir = Dir::new("damaged");
        export(&DEMO, &GROUPS, &dir.params(), |_| json!({})).unwrap();
        let format = dir.0.join("one/format.json");
        let data = dir.0.join("one/data.json");
        std::fs::write(&format, r#"{"format":2}"#).unwrap();
        assert_eq!(message(read(&GROUPS, &dir.params())), "backup.too-new");
        std::fs::write(&format, r#"{"format":1}"#).unwrap();
        for bad in [
            "[]".to_string(),
            "{".into(),
            format!("{{\"a\":\"{}\"}}", "x".repeat(200)),
        ] {
            std::fs::write(&data, bad).unwrap();
            assert_eq!(message(read(&GROUPS, &dir.params())), "backup.invalid:one");
        }
        // A link could point to any file of the user.
        std::fs::remove_file(&data).unwrap();
        std::os::unix::fs::symlink(dir.0.join("two/data.json"), &data).unwrap();
        assert_eq!(message(read(&GROUPS, &dir.params())), "backup.invalid:one");
    }
}
