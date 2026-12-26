//! Files of the tool. Only the service writes them, always atomically
//! (`.tmp` + rename), so readers never see half a file.
//!
//! ```text
//! {config}/config.json        basic settings (this module)
//! {config}/programs.json      programs  {"format": 1, "items": [...]}
//! {config}/automations.json   automations, same form
//! {config}/scripts/<automation-id>/<file>   dropped scripts
//! {data}/history.sqlite       history
//! ```

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io;
use std::path::{Path, PathBuf};

/// Version of the file formats. Newer files are refused, older ones are
/// migrated when they are read.
pub const FORMAT: u64 = 1;

pub const SAMPLE_INTERVAL_MS: (u64, u64) = (500, 10_000);
pub const HISTORY_DAYS: (u64, u64) = (1, 365);

pub fn settings_file(config: &Path) -> PathBuf {
    config.join("config.json")
}

pub fn programs_file(config: &Path) -> PathBuf {
    config.join("programs.json")
}

pub fn automations_file(config: &Path) -> PathBuf {
    config.join("automations.json")
}

pub fn scripts_dir(config: &Path) -> PathBuf {
    config.join("scripts")
}

pub fn history_file(data: &Path) -> PathBuf {
    data.join("history.sqlite")
}

/// Writes `content` to `path` through a temporary file in the same folder.
pub fn write_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    write_new(path, content, false)
}

/// Creates a folder only the user can open, also when it exists already.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// Like [`write_atomic`], for what only the user may read: no other account
/// can open it at any time.
pub fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    write_new(path, content, true)
}

fn write_new(path: &Path, content: &[u8], private: bool) -> io::Result<()> {
    use std::io::Write;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid path"))?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    // A file left there keeps its old rights: always a new one.
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(&tmp)?;
    file.write_all(content)?;
    drop(file);
    std::fs::rename(&tmp, path)
}

fn to_json<T: Serialize>(value: &T) -> Vec<u8> {
    let mut text = serde_json::to_string_pretty(value).expect("serializable");
    text.push('\n');
    text.into_bytes()
}

// ---------------------------------------------------------------- Settings

/// The basic settings, which tuxhub shows through the live schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// How often values are measured.
    pub sample_interval_ms: u64,
    /// How long the history is kept.
    pub history_days: u64,
    pub start_at_login: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sample_interval_ms: 1000,
            history_days: 30,
            start_at_login: true,
        }
    }
}

fn in_range(v: u64, (min, max): (u64, u64)) -> bool {
    (min..=max).contains(&v)
}

impl Settings {
    /// Reads the settings file. A missing or unreadable file yields the
    /// defaults; values out of range are moved into range, unknown keys
    /// dropped, so a file edited by hand never stops the service.
    pub fn load(config: &Path) -> Self {
        let Some(Value::Object(mut obj)) = std::fs::read_to_string(settings_file(config))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
        else {
            return Self::default();
        };
        let defaults = serde_json::to_value(Self::default()).expect("serializable");
        obj.retain(|k, v| {
            defaults
                .get(k)
                .is_some_and(|d| std::mem::discriminant(d) == std::mem::discriminant(v))
        });
        let mut s: Self = serde_json::from_value(Value::Object(obj)).unwrap_or_default();
        s.sample_interval_ms = s
            .sample_interval_ms
            .clamp(SAMPLE_INTERVAL_MS.0, SAMPLE_INTERVAL_MS.1);
        s.history_days = s.history_days.clamp(HISTORY_DAYS.0, HISTORY_DAYS.1);
        s
    }

    pub fn save(&self, config: &Path) -> io::Result<()> {
        write_atomic(&settings_file(config), &to_json(self))
    }

    /// Strict check for changes from outside. Names the field at fault.
    pub fn validate(&self) -> Result<(), (String, String)> {
        if !in_range(self.sample_interval_ms, SAMPLE_INTERVAL_MS) {
            return Err((
                "sample_interval_ms".into(),
                format!(
                    "the sample interval must be {} to {} ms",
                    SAMPLE_INTERVAL_MS.0, SAMPLE_INTERVAL_MS.1
                ),
            ));
        }
        if !in_range(self.history_days, HISTORY_DAYS) {
            return Err((
                "history_days".into(),
                format!(
                    "the history is kept {} to {} days",
                    HISTORY_DAYS.0, HISTORY_DAYS.1
                ),
            ));
        }
        Ok(())
    }

    /// Parses a complete settings file strictly, for backups.
    pub fn parse_strict(text: &str) -> Result<Self, String> {
        let s: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        s.validate().map_err(|(_, m)| m)?;
        Ok(s)
    }

    /// Applies the keys of `patch` and checks the result strictly. The error
    /// names the field at fault, if there is one.
    pub fn merged(&self, patch: &Value) -> Result<Self, (Option<String>, String)> {
        let Some(patch) = patch.as_object() else {
            return Err((None, "expected an object".into()));
        };
        let mut value = serde_json::to_value(self).expect("serializable");
        let obj = value.as_object_mut().expect("an object");
        for (k, v) in patch {
            let Some(old) = obj.get(k) else {
                return Err((Some(k.clone()), format!("unknown setting {k:?}")));
            };
            let fits = match old {
                Value::Bool(_) => v.is_boolean(),
                Value::Number(_) => v.as_u64().is_some(),
                _ => false,
            };
            if !fits {
                return Err((Some(k.clone()), format!("invalid value for {k:?}")));
            }
            obj.insert(k.clone(), v.clone());
        }
        let next: Self =
            serde_json::from_value(value).map_err(|e| (None, format!("invalid settings: {e}")))?;
        next.validate().map_err(|(f, m)| (Some(f), m))?;
        Ok(next)
    }
}

// --------------------------------------------------------------- Documents

/// A list file (`programs.json`, `automations.json`): a format number and
/// entries that each carry a unique `id`. The fields of the entries are
/// checked by the modules that own them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    pub items: Vec<Map<String, Value>>,
}

const MAX_ID_LEN: usize = 64;

/// Ids are short, lowercase and safe as folder names.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
}

fn item_id(item: &Map<String, Value>) -> Option<&str> {
    item.get("id")
        .and_then(Value::as_str)
        .filter(|id| valid_id(id))
}

/// Why a document was refused.
#[derive(Debug, PartialEq)]
pub enum DocumentError {
    /// Written by a newer version of the tool.
    TooNew,
    Invalid(String),
}

impl Document {
    /// Parses a document strictly: every entry must be valid.
    pub fn parse_strict(text: &str) -> Result<Self, DocumentError> {
        let invalid = |m: &str| DocumentError::Invalid(m.to_string());
        let value: Value = serde_json::from_str(text).map_err(|e| invalid(&e.to_string()))?;
        let obj = value
            .as_object()
            .ok_or_else(|| invalid("expected an object"))?;
        if let Some(k) = obj
            .keys()
            .find(|k| !matches!(k.as_str(), "format" | "items"))
        {
            return Err(invalid(&format!("unknown key {k:?}")));
        }
        let format = obj
            .get("format")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid("`format` is missing"))?;
        if format > FORMAT {
            return Err(DocumentError::TooNew);
        }
        let list = obj
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("`items` is missing"))?;
        let mut items: Vec<Map<String, Value>> = Vec::new();
        for item in list {
            let item = item
                .as_object()
                .ok_or_else(|| invalid("entries must be objects"))?;
            let id = item_id(item).ok_or_else(|| invalid("an entry has no valid id"))?;
            if items.iter().any(|i| item_id(i) == Some(id)) {
                return Err(invalid(&format!("the id {id:?} is used twice")));
            }
            items.push(item.clone());
        }
        Ok(Self { items })
    }

    /// Reads a document leniently: a missing or broken file is empty, and
    /// invalid or repeated entries are dropped.
    pub fn load(path: &Path) -> Self {
        let Some(Value::Object(obj)) = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
        else {
            return Self::default();
        };
        let mut items: Vec<Map<String, Value>> = Vec::new();
        for item in obj
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(item) = item.as_object()
                && let Some(id) = item_id(item)
                && !items.iter().any(|i| item_id(i) == Some(id))
            {
                items.push(item.clone());
            }
        }
        Self { items }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        to_json(&serde_json::json!({ "format": FORMAT, "items": self.items }))
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_atomic(path, &self.to_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(unix)]
    #[test]
    fn private_files_are_never_open_to_others() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("private");
        let file = dir.join("secret.json");
        // A draft somebody could read is left from before.
        let draft = dir.join("secret.json.tmp");
        std::fs::write(&draft, "x").unwrap();
        let mut old = std::fs::File::open(&draft).unwrap();
        write_private(&file, b"secret").unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let mut seen = String::new();
        std::io::Read::read_to_string(&mut old, &mut seen).unwrap();
        assert_eq!(seen, "x");
        private_dir(&dir.join("a/b")).unwrap();
        std::fs::set_permissions(dir.join("a"), std::fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&dir.join("a")).unwrap();
        for d in ["a", "a/b"] {
            let mode = std::fs::metadata(dir.join(d)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{d}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tuxhub-systems-config-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_settings_are_the_defaults() {
        let dir = temp("missing");
        assert_eq!(Settings::load(&dir), Settings::default());
    }

    /// Edge case 24: a broken file edited by hand is repaired, not refused.
    #[test]
    fn settings_edited_by_hand_are_repaired() {
        let dir = temp("repair");
        std::fs::write(
            settings_file(&dir),
            r#"{"sample_interval_ms": 5, "history_days": "x", "start_at_login": false, "nope": 1}"#,
        )
        .unwrap();
        let s = Settings::load(&dir);
        assert_eq!(s.sample_interval_ms, SAMPLE_INTERVAL_MS.0);
        assert_eq!(s.history_days, 30);
        assert!(!s.start_at_login);
        std::fs::write(settings_file(&dir), "{ not json").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
    }

    #[test]
    fn settings_round_trip_through_the_file() {
        let dir = temp("save");
        let s = Settings {
            history_days: 7,
            ..Settings::default()
        };
        s.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), s);
        assert!(!dir.join("config.json.tmp").exists());
    }

    #[test]
    fn merged_refuses_unknown_keys_wrong_types_and_ranges() {
        let s = Settings::default();
        for (patch, field) in [
            (json!({ "nope": 1 }), Some("nope")),
            (json!({ "start_at_login": 1 }), Some("start_at_login")),
            (json!({ "history_days": -1 }), Some("history_days")),
            (json!({ "history_days": 366 }), Some("history_days")),
            (
                json!({ "sample_interval_ms": 1.5 }),
                Some("sample_interval_ms"),
            ),
            (
                json!({ "sample_interval_ms": 100 }),
                Some("sample_interval_ms"),
            ),
            (json!([1]), None),
        ] {
            let (f, _) = s.merged(&patch).unwrap_err();
            assert_eq!(f.as_deref(), field, "{patch}");
        }
        let next = s.merged(&json!({ "history_days": 90 })).unwrap();
        assert_eq!(next.history_days, 90);
    }

    #[test]
    fn documents_are_strict_on_import_and_lenient_on_load() {
        let good = r#"{"format":1,"items":[{"id":"steam","name":"Steam"}]}"#;
        assert_eq!(Document::parse_strict(good).unwrap().items.len(), 1);
        for bad in [
            r#"{"format":1}"#,
            r#"{"items":[]}"#,
            r#"{"format":1,"items":[],"x":1}"#,
            r#"{"format":1,"items":[{"name":"no id"}]}"#,
            r#"{"format":1,"items":[{"id":"../x"}]}"#,
            r#"{"format":1,"items":[{"id":"a"},{"id":"a"}]}"#,
            r#"[]"#,
        ] {
            assert!(
                matches!(Document::parse_strict(bad), Err(DocumentError::Invalid(_))),
                "{bad}"
            );
        }
        assert_eq!(
            Document::parse_strict(r#"{"format":2,"items":[]}"#),
            Err(DocumentError::TooNew)
        );

        let dir = temp("doc");
        let path = programs_file(&dir);
        std::fs::write(
            &path,
            r#"{"format":1,"items":[{"id":"a"},{"id":"a"},{"id":"B"},3,{"id":"c"}]}"#,
        )
        .unwrap();
        let doc = Document::load(&path);
        let ids: Vec<_> = doc.items.iter().map(|i| i["id"].clone()).collect();
        assert_eq!(ids, [json!("a"), json!("c")]);
        doc.save(&path).unwrap();
        assert_eq!(
            Document::parse_strict(&std::fs::read_to_string(&path).unwrap()).unwrap(),
            doc
        );
    }

    #[test]
    fn ids_are_safe_folder_names() {
        for good in ["a", "steam", "rule-2", "x".repeat(64).as_str()] {
            assert!(valid_id(good), "{good}");
        }
        for bad in [
            "",
            "-a",
            "A",
            "a b",
            "a/b",
            "..",
            "ä",
            "x".repeat(65).as_str(),
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
    }
}
