//! Backup contract of tuxhub tools (`backup.describe/export/import`).
//!
//! Each group is a folder `<dir>/<group>/` with a `format.json` and the
//! files of the group. Import first checks every chosen group strictly and
//! only then replaces the files, all or nothing.
//!
//! Errors are codes that the interfaces translate: `backup.bad-dir`,
//! `backup.too-new`, `backup.invalid:<group>`, `backup.os-mismatch:<group>`.

use crate::config::{self, Document, DocumentError, FORMAT, Settings, valid_id};
use crate::live::{Failure, on_field};
use crate::platform;
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};

/// Largest dropped script, as in `systems.files.add`.
pub const MAX_SCRIPT_BYTES: u64 = 100 * 1024 * 1024;
/// Largest history database.
pub const MAX_HISTORY_BYTES: u64 = 500 * 1024 * 1024;

const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";
const FORMAT_FILE: &str = "format.json";

/// The folders the groups live in.
#[derive(Debug, Clone)]
pub struct Roots {
    /// `{config}`: settings, programs, automations, scripts.
    pub config: PathBuf,
    /// `{data}`: history.
    pub data: PathBuf,
}

impl Roots {
    pub fn current() -> io::Result<Self> {
        Ok(Self {
            config: crate::paths::config_dir()?,
            data: crate::paths::data_dir()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Settings,
    Programs,
    Automations,
    Scripts,
    History,
    Fans,
}

impl Group {
    pub const ALL: [Group; 6] = [
        Group::Settings,
        Group::Programs,
        Group::Automations,
        Group::Scripts,
        Group::History,
        Group::Fans,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Group::Settings => "settings",
            Group::Programs => "programs",
            Group::Automations => "automations",
            Group::Scripts => "scripts",
            Group::Fans => "fans",
            Group::History => "history",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.id() == id)
    }

    /// The history can be large and is recreated by use, so it is left out
    /// unless chosen.
    fn default_on(self) -> bool {
        self != Group::History
    }

    /// The file or folder of the group in the live configuration.
    fn target(self, roots: &Roots) -> PathBuf {
        match self {
            Group::Settings => config::settings_file(&roots.config),
            Group::Programs => config::programs_file(&roots.config),
            Group::Automations => config::automations_file(&roots.config),
            Group::Scripts => config::scripts_dir(&roots.config),
            Group::Fans => crate::fans::config_file(&roots.config),
            Group::History => config::history_file(&roots.data),
        }
    }

    fn file_name(self) -> &'static str {
        match self {
            Group::Settings => "config.json",
            Group::Programs => "programs.json",
            Group::Automations => "automations.json",
            Group::Scripts => "scripts",
            Group::Fans => "fans.json",
            Group::History => "history.sqlite",
        }
    }
}

/// Answer to `backup.describe {locale}`.
pub fn describe(locale: &str) -> Value {
    let de = locale == "de";
    let t = |en: &'static str, de_text: &'static str| if de { de_text } else { en };
    let groups: Vec<Value> = Group::ALL
        .into_iter()
        .map(|g| {
            let (label, description) = match g {
                Group::Settings => (
                    t("Settings", "Einstellungen"),
                    t(
                        "Sample interval, history length and start at login",
                        "Messintervall, Dauer des Verlaufs und Start bei der Anmeldung",
                    ),
                ),
                Group::Programs => (
                    t("Programs", "Programme"),
                    t(
                        "Added programs and how they are detected",
                        "Hinzugefügte Programme und wie sie erkannt werden",
                    ),
                ),
                Group::Automations => (
                    t("Automations", "Automationen"),
                    t(
                        "Properties and automations with their order",
                        "Eigenschaften und Automationen mit ihrer Reihenfolge",
                    ),
                ),
                Group::Scripts => (
                    t("Scripts", "Skripte"),
                    t(
                        "Files dropped into automations; scripts of the other system stay off",
                        "In Automationen gezogene Dateien; Skripte des anderen Systems bleiben aus",
                    ),
                ),
                Group::Fans => (
                    t("Fans", "Lüfter"),
                    t(
                        "Names, groups, curves, profiles and safety limits of the fans",
                        "Namen, Gruppen, Kurven, Profile und Sicherheitsgrenzen der Lüfter",
                    ),
                ),
                Group::History => (
                    t("History", "Verlauf"),
                    t(
                        "Measured values, runs and events; can be large",
                        "Messwerte, Läufe und Ereignisse; kann groß sein",
                    ),
                ),
            };
            json!({
                "id": g.id(),
                "label": label,
                "description": description,
                "default": g.default_on(),
                "portable": true,
            })
        })
        .collect();
    json!({ "groups": groups })
}

fn bad_dir() -> Failure {
    "backup.bad-dir".into()
}

fn invalid(g: Group) -> Failure {
    format!("backup.invalid:{}", g.id()).into()
}

fn too_new() -> Failure {
    "backup.too-new".into()
}

/// The folder of a request: absolute, an existing private folder of the
/// user, and empty for an export.
fn request_dir(params: &Value, empty: bool) -> Result<PathBuf, Failure> {
    let dir = params
        .get("dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .ok_or_else(bad_dir)?;
    if !platform::check_private_dir(&dir) {
        return Err(bad_dir());
    }
    if empty
        && std::fs::read_dir(&dir)
            .map_err(|_| bad_dir())?
            .next()
            .is_some()
    {
        return Err(bad_dir());
    }
    Ok(dir)
}

/// The groups of a request; the default groups when none are given.
fn request_groups(params: &Value) -> Result<Vec<Group>, Failure> {
    let Some(list) = params.get("groups").filter(|v| !v.is_null()) else {
        return Ok(Group::ALL.into_iter().filter(|g| g.default_on()).collect());
    };
    let list = list
        .as_array()
        .ok_or_else(|| on_field("groups", "expected a list of groups"))?;
    let mut groups = Vec::new();
    for id in list {
        let g = id
            .as_str()
            .and_then(Group::from_id)
            .ok_or_else(|| on_field("groups", format!("unknown group {id}")))?;
        if !groups.contains(&g) {
            groups.push(g);
        }
    }
    Ok(groups)
}

// ------------------------------------------------------------------ Export

/// Files and bytes written for one group.
#[derive(Default)]
struct Count {
    files: u64,
    bytes: u64,
}

impl Count {
    fn write(&mut self, path: &Path, content: &[u8]) -> io::Result<()> {
        std::fs::write(path, content)?;
        self.files += 1;
        self.bytes += content.len() as u64;
        Ok(())
    }

    fn copy(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        self.bytes += std::fs::copy(from, to)?;
        self.files += 1;
        Ok(())
    }
}

/// The dropped scripts: `(automation id, file name, path)`, regular files
/// only, in a stable order.
fn script_files(scripts: &Path) -> io::Result<Vec<(String, String, PathBuf)>> {
    let mut out = Vec::new();
    let Ok(dirs) = std::fs::read_dir(scripts) else {
        return Ok(out);
    };
    for dir in dirs {
        let dir = dir?;
        let id = dir.file_name().to_string_lossy().into_owned();
        if !dir.file_type()?.is_dir() || !valid_id(&id) {
            continue;
        }
        for file in std::fs::read_dir(dir.path())? {
            let file = file?;
            let name = file.file_name().to_string_lossy().into_owned();
            if file.file_type()?.is_file() && valid_file_name(&name) {
                out.push((id.clone(), name, file.path()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// A plain file name: no folders, not hidden, not too long.
pub fn valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':', '\0'])
        && Path::new(name).file_name().is_some_and(|n| n == name)
}

fn export_group(g: Group, roots: &Roots, dir: &Path) -> io::Result<Count> {
    let mut count = Count::default();
    platform::create_private_dir(dir)?;
    let format =
        json!({ "format": FORMAT, "version": env!("CARGO_PKG_VERSION"), "os": platform::OS });
    count.write(&dir.join(FORMAT_FILE), format.to_string().as_bytes())?;
    let target = g.target(roots);
    match g {
        Group::Settings => {
            let text =
                serde_json::to_string_pretty(&Settings::load(&roots.config)).expect("serializable");
            count.write(&dir.join(g.file_name()), text.as_bytes())?;
        }
        Group::Programs | Group::Automations => {
            count.write(
                &dir.join(g.file_name()),
                &Document::load(&target).to_bytes(),
            )?;
        }
        Group::Fans => {
            let config = crate::fans::Fans::load(&roots.config).config;
            let text = serde_json::to_string_pretty(&config).expect("serializable") + "\n";
            count.write(&dir.join(g.file_name()), text.as_bytes())?;
        }
        Group::Scripts => {
            let out = dir.join(g.file_name());
            platform::create_private_dir(&out)?;
            for (id, name, path) in script_files(&target)? {
                let folder = out.join(&id);
                if !folder.exists() {
                    platform::create_private_dir(&folder)?;
                }
                count.copy(&path, &folder.join(name))?;
            }
        }
        Group::History => {
            // A consistent copy, also while the service writes to it.
            let out = dir.join(g.file_name());
            if crate::history::export_file(&target, &out)? {
                count.files += 1;
                count.bytes += std::fs::metadata(&out)?.len();
            }
        }
    }
    Ok(count)
}

/// Answer to `backup.export {dir, groups}`.
pub fn export(roots: &Roots, params: &Value) -> Result<Value, Failure> {
    let dir = request_dir(params, true)?;
    let groups = request_groups(params)?;
    let mut out = Vec::new();
    for g in groups {
        let count = export_group(g, roots, &dir.join(g.id()))
            .map_err(|e| Failure::from(format!("backup.write-failed:{}: {e}", g.id())))?;
        out.push(json!({ "id": g.id(), "files": count.files, "bytes": count.bytes }));
    }
    Ok(json!({ "version": env!("CARGO_PKG_VERSION"), "groups": out }))
}

// ------------------------------------------------------------------ Import

/// The checked contents of one group, ready to be applied.
enum Staged {
    Bytes(Vec<u8>),
    /// `(automation id, file name, source path)`.
    Scripts(Vec<(String, String, PathBuf)>),
    /// Source path of the history, if the backup has one.
    History(Option<PathBuf>),
}

/// Names of the entries of `dir`; refuses links and other special files.
fn entries(dir: &Path) -> Option<Vec<(String, std::fs::FileType, std::fs::Metadata)>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).ok()? {
        let e = e.ok()?;
        let meta = std::fs::symlink_metadata(e.path()).ok()?;
        let ty = meta.file_type();
        if !(ty.is_file() || ty.is_dir()) {
            return None;
        }
        out.push((e.file_name().to_str()?.to_string(), ty, meta));
    }
    Some(out)
}

/// Checks one group of a backup strictly; a group that was asked for must be
/// complete. Returns the staged contents and the system that wrote them.
fn check_group(g: Group, dir: &Path) -> Result<(Staged, String), Failure> {
    let meta = std::fs::symlink_metadata(dir).map_err(|_| invalid(g))?;
    if !meta.is_dir() {
        return Err(invalid(g));
    }
    let list = entries(dir).ok_or_else(|| invalid(g))?;
    let format: Value = std::fs::read_to_string(dir.join(FORMAT_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .ok_or_else(|| invalid(g))?;
    let number = format["format"].as_u64().ok_or_else(|| invalid(g))?;
    if number > FORMAT {
        return Err(too_new());
    }
    let os = format["os"]
        .as_str()
        .filter(|o| matches!(*o, "linux" | "windows"))
        .ok_or_else(|| invalid(g))?
        .to_string();
    // Exactly the expected entries, nothing else.
    let allowed = [FORMAT_FILE, g.file_name()];
    if list.iter().any(|(n, _, _)| !allowed.contains(&n.as_str())) {
        return Err(invalid(g));
    }
    let content = dir.join(g.file_name());
    let read = |path: &Path| -> Result<String, Failure> {
        let m = std::fs::symlink_metadata(path).map_err(|_| invalid(g))?;
        if !m.is_file() || m.len() > 16 * 1024 * 1024 {
            return Err(invalid(g));
        }
        std::fs::read_to_string(path).map_err(|_| invalid(g))
    };
    let staged = match g {
        Group::Settings => {
            let s = Settings::parse_strict(&read(&content)?).map_err(|_| invalid(g))?;
            Staged::Bytes(
                (serde_json::to_string_pretty(&s).expect("serializable") + "\n").into_bytes(),
            )
        }
        Group::Programs | Group::Automations => {
            let doc = Document::parse_strict(&read(&content)?).map_err(|e| match e {
                DocumentError::TooNew => too_new(),
                DocumentError::Invalid(_) => invalid(g),
            })?;
            // Every program must be valid, not only well-formed.
            if g == Group::Programs && crate::programs::from_document(&doc).len() != doc.items.len()
            {
                return Err(invalid(g));
            }
            if g == Group::Automations && !crate::engine::model::from_document(&doc).1.is_empty() {
                return Err(invalid(g));
            }
            Staged::Bytes(doc.to_bytes())
        }
        Group::Scripts => Staged::Scripts(check_scripts(&content).ok_or_else(|| invalid(g))?),
        // Checked like everything from outside; the root service checks it
        // again when it gets it after the import.
        Group::Fans => {
            let c = crate::fans::Config::parse(&read(&content)?).map_err(|_| invalid(g))?;
            Staged::Bytes(
                (serde_json::to_string_pretty(&c).expect("serializable") + "\n").into_bytes(),
            )
        }
        Group::History => {
            let present = list.iter().any(|(n, _, _)| n == g.file_name());
            if present {
                let m = std::fs::symlink_metadata(&content).map_err(|_| invalid(g))?;
                let mut head = [0u8; 16];
                let ok = m.is_file()
                    && m.len() <= MAX_HISTORY_BYTES
                    && std::fs::File::open(&content)
                        .and_then(|mut f| io::Read::read_exact(&mut f, &mut head))
                        .is_ok()
                    && head == SQLITE_MAGIC;
                if !ok {
                    return Err(invalid(g));
                }
            }
            Staged::History(present.then_some(content))
        }
    };
    Ok((staged, os))
}

/// Switches off the automations that run a file: it was made for the other
/// system.
fn switch_off_scripts(automations: &mut Staged) {
    fn runs_file(v: &Value) -> bool {
        match v {
            Value::Object(o) => {
                o.get("type").is_some_and(|t| t == "run_file") || o.values().any(runs_file)
            }
            Value::Array(a) => a.iter().any(runs_file),
            _ => false,
        }
    }
    let Staged::Bytes(bytes) = automations else {
        return;
    };
    let Some(mut doc) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| Document::parse_strict(s).ok())
    else {
        return;
    };
    for item in doc.items.iter_mut() {
        if item.values().any(runs_file) {
            item.insert("enabled".into(), json!(false));
        }
    }
    *bytes = doc.to_bytes();
}

/// Checks `scripts/<automation-id>/<file>`: only folders with valid ids
/// that hold regular files of at most [`MAX_SCRIPT_BYTES`].
fn check_scripts(dir: &Path) -> Option<Vec<(String, String, PathBuf)>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Some(out);
    }
    if !std::fs::symlink_metadata(dir).ok()?.is_dir() {
        return None;
    }
    for (id, ty, _) in entries(dir)? {
        if !ty.is_dir() || !valid_id(&id) {
            return None;
        }
        for (name, ty, meta) in entries(&dir.join(&id))? {
            if !ty.is_file() || !valid_file_name(&name) || meta.len() > MAX_SCRIPT_BYTES {
                return None;
            }
            let path = dir.join(&id).join(&name);
            out.push((id.clone(), name, path));
        }
    }
    out.sort();
    Some(out)
}

/// Writes the staged contents of a group to `path` (a file or folder that
/// does not exist yet).
fn materialize(staged: &Staged, path: &Path) -> io::Result<bool> {
    match staged {
        Staged::Bytes(b) => std::fs::write(path, b).map(|_| true),
        Staged::Scripts(files) => {
            std::fs::create_dir_all(path)?;
            for (id, name, src) in files {
                std::fs::create_dir_all(path.join(id))?;
                std::fs::copy(src, path.join(id).join(name))?;
            }
            Ok(true)
        }
        Staged::History(Some(src)) => std::fs::copy(src, path).map(|_| true),
        // No history in the backup: the current one is removed.
        Staged::History(None) => Ok(false),
    }
}

fn remove_path(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// One replacement: the new file next to the target, the old one moved aside.
struct Swap {
    target: PathBuf,
    new: Option<PathBuf>,
    old: PathBuf,
    moved_old: bool,
    placed_new: bool,
}

/// Replaces all targets or none. Each new file is written next to its
/// target first, so the final renames stay on one file system.
fn apply(roots: &Roots, staged: &[(Group, Staged)]) -> io::Result<()> {
    let tag = format!(".import-{}", std::process::id());
    let mut swaps = Vec::new();
    let result = (|| -> io::Result<()> {
        for (g, s) in staged {
            let target = g.target(roots);
            let parent = target.parent().expect("targets have a parent");
            std::fs::create_dir_all(parent)?;
            let name = g.file_name();
            let new = parent.join(format!("{name}{tag}.new"));
            let old = parent.join(format!("{name}{tag}.old"));
            remove_path(&new)?;
            remove_path(&old)?;
            let wrote = materialize(s, &new)?;
            swaps.push(Swap {
                target,
                new: wrote.then_some(new),
                old,
                moved_old: false,
                placed_new: false,
            });
        }
        for s in &mut swaps {
            if std::fs::symlink_metadata(&s.target).is_ok() {
                std::fs::rename(&s.target, &s.old)?;
                s.moved_old = true;
            }
            if let Some(new) = &s.new {
                std::fs::rename(new, &s.target)?;
                s.placed_new = true;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        // Put everything back as it was.
        for s in swaps.iter().rev() {
            if s.placed_new {
                let _ = remove_path(&s.target);
            }
            if s.moved_old {
                let _ = std::fs::rename(&s.old, &s.target);
            }
        }
    }
    for s in &swaps {
        if let Some(new) = &s.new {
            let _ = remove_path(new);
        }
        let _ = remove_path(&s.old);
    }
    result
}

/// Answer to `backup.import {dir, groups, source_os}`. Applies all chosen
/// groups or none; the caller reloads its state and notifies the clients.
pub fn import(roots: &Roots, params: &Value) -> Result<Value, Failure> {
    let dir = request_dir(params, false)?;
    let mut groups = request_groups(params)?;
    // Without a chosen list, groups the backup does not have are skipped
    // (older backups have no fans); a chosen group must be there.
    let mut skipped = Vec::new();
    if params.get("groups").is_none_or(Value::is_null) {
        groups.retain(|g| {
            let there = std::fs::symlink_metadata(dir.join(g.id())).is_ok();
            if !there {
                skipped.push(g.id());
            }
            there
        });
    }
    let source_os = match params.get("source_os") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .filter(|o| matches!(*o, "linux" | "windows"))
                .ok_or_else(|| on_field("source_os", "expected \"linux\" or \"windows\""))?
                .to_string(),
        ),
    };
    let mut staged = Vec::new();
    let mut from_os = source_os.clone();
    for g in &groups {
        let (s, os) = check_group(*g, &dir.join(g.id()))?;
        from_os.get_or_insert(os);
        staged.push((*g, s));
    }
    let other_os = from_os.as_deref().is_some_and(|o| o != platform::OS);
    if other_os {
        for (_, s) in staged.iter_mut().filter(|(g, _)| *g == Group::Automations) {
            switch_off_scripts(s);
        }
    }
    apply(roots, &staged).map_err(|e| Failure::from(format!("backup.write-failed: {e}")))?;
    let mut warnings = Vec::new();
    if groups.contains(&Group::Scripts) && other_os {
        warnings.push("systems.scripts-other-os");
    }
    Ok(json!({
        "applied": groups.iter().map(|g| g.id()).collect::<Vec<_>>(),
        "skipped": skipped,
        "warnings": warnings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_lists_every_group_in_both_languages() {
        let (en, de) = (describe("en"), describe("de"));
        let ids: Vec<_> = en["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "settings",
                "programs",
                "automations",
                "scripts",
                "history",
                "fans"
            ]
        );
        for (e, d) in en["groups"]
            .as_array()
            .unwrap()
            .iter()
            .zip(de["groups"].as_array().unwrap())
        {
            assert_ne!(e["label"], d["label"]);
            assert_ne!(e["description"], d["description"]);
            assert_eq!(e["default"], json!(e["id"] != "history"));
            assert_eq!(e["portable"], json!(true));
        }
        assert_eq!(describe("fr"), en);
    }

    #[test]
    fn file_names_stay_in_their_folder() {
        for good in ["a.sh", "Run me.py", "x.ps1"] {
            assert!(valid_file_name(good), "{good}");
        }
        for bad in ["", ".hidden", "..", "a/b", "a\\b", "c:x", &"x".repeat(256)] {
            assert!(!valid_file_name(bad), "{bad}");
        }
    }

    #[test]
    fn unknown_groups_are_refused() {
        let e = request_groups(&json!({ "groups": ["settings", "nope"] })).unwrap_err();
        assert_eq!(e.field.as_deref(), Some("groups"));
        let default = request_groups(&json!({})).unwrap();
        assert!(!default.contains(&Group::History));
    }
}
