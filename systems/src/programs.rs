//! Programs: what Systems watches, how each one is detected on Linux and
//! on Windows, and the list kept in `programs.json`.
//!
//! A program comes from the tuxhub sidebar (`hub.apps`) or was added by
//! hand. Its detection is a rule per system, for example
//! `{"linux": {"flatpak": "com.discordapp.Discord"}, "windows": {"exe_name": "Discord.exe"}}`.

use crate::config::{Document, valid_id};
use crate::live::{Failure, on_field};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;

const MAX_NAME: usize = 128;
const MAX_VALUE: usize = 4096;
const MAX_PROGRAMS: usize = 500;

/// How the processes of a program are found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Detection {
    /// A Flatpak application id (Linux).
    Flatpak(String),
    /// The full path of the program file.
    Exe(String),
    /// The file name of the program, such as `Discord.exe` or `steam`.
    ExeName(String),
    /// A desktop entry id (Linux), resolved to its program.
    Desktop(String),
    /// The app id of a Steam game: the processes Steam starts for it.
    Steam(String),
    /// A process name, optionally with a text its command line contains.
    Name {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<String>,
    },
}

impl Detection {
    /// Checks the values; the error names what is wrong.
    pub fn validate(&self) -> Result<(), String> {
        let text = |v: &str| !v.trim().is_empty() && v.len() <= MAX_VALUE && !v.contains('\0');
        let ok = match self {
            Detection::Flatpak(id) => {
                text(id)
                    && id.split('.').count() >= 2
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            }
            Detection::Exe(path) => text(path) && is_absolute_any(path),
            Detection::ExeName(n) => text(n) && !n.contains(['/', '\\']),
            Detection::Desktop(id) => {
                text(id) && !id.contains(['/', '\\']) && !id.contains(char::is_control)
            }
            Detection::Steam(id) => {
                (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
            }
            Detection::Name { name, args } => {
                text(name) && !name.contains('/') && args.as_deref().is_none_or(text)
            }
        };
        if ok {
            Ok(())
        } else {
            Err("invalid detection rule".into())
        }
    }
}

/// An absolute path on Linux (`/…`) or Windows (`C:\…`).
fn is_absolute_any(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with('/')
        || (b.len() > 2
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'\\' | b'/'))
}

/// Where a program comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    Tuxhub,
    Added,
    /// Was in the tuxhub sidebar and was removed there; stays with its
    /// properties.
    RemovedFromTuxhub,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub id: String,
    pub name: String,
    /// Icon name of the desktop theme or absolute path of an image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub origin: Origin,
    /// Key of the app in tuxhub (`app.flatpak.<id>` …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux: Option<Detection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<Detection>,
    /// Program and arguments to start it, when known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// "Always watch" of an app from the tuxhub sidebar. Programs added by
    /// hand are always watched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watch: bool,
}

impl Program {
    /// The rule of the running system.
    pub fn detection(&self) -> Option<&Detection> {
        if cfg!(windows) {
            self.windows.as_ref()
        } else {
            self.linux.as_ref()
        }
    }

    /// Id of its menu entry on Linux, if it is known.
    pub fn menu_entry(&self) -> Option<String> {
        let hub = self.hub_key.as_deref().and_then(|k| {
            k.strip_prefix("app.desktop.")
                .map(menu_id)
                .or(k.strip_prefix("app.flatpak."))
        });
        match &self.linux {
            Some(Detection::Desktop(id) | Detection::Flatpak(id)) => Some(id.clone()),
            _ => hub.map(str::to_string),
        }
    }

    pub fn validate(&self) -> Result<(), Failure> {
        if !valid_id(&self.id) {
            return Err(on_field("id", "invalid id"));
        }
        if self.name.trim().is_empty() || self.name.len() > MAX_NAME {
            return Err(on_field("name", "the name must have 1 to 128 characters"));
        }
        if self.icon.as_ref().is_some_and(|i| i.len() > MAX_VALUE) {
            return Err(on_field("icon", "the icon is too long"));
        }
        for (field, d) in [("linux", &self.linux), ("windows", &self.windows)] {
            if let Some(d) = d {
                d.validate().map_err(|e| on_field(field, e))?;
            }
        }
        if self.linux.is_none() && self.windows.is_none() {
            return Err(on_field("linux", "a detection rule is needed"));
        }
        if self.command.len() > 64 || self.command.iter().any(|c| c.len() > MAX_VALUE) {
            return Err(on_field("command", "the command is too long"));
        }
        Ok(())
    }
}

/// The programs of `programs.json`; invalid entries are left out, so a file
/// edited by hand never stops the service.
pub fn from_document(doc: &Document) -> Vec<Program> {
    doc.items
        .iter()
        .filter_map(|i| serde_json::from_value::<Program>(Value::Object(i.clone())).ok())
        .filter(|p| p.validate().is_ok())
        .collect()
}

pub fn to_document(programs: &[Program]) -> Document {
    Document {
        items: programs
            .iter()
            .filter_map(|p| match serde_json::to_value(p) {
                Ok(Value::Object(m)) => Some(m),
                _ => None,
            })
            .collect(),
    }
}

/// A new id from a name, unique among `taken`.
pub fn new_id(name: &str, taken: &[&str]) -> String {
    let base = crate::collect::slug(name);
    let base: String = base.chars().take(48).collect();
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id.as_str()) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// Adds a program from `{name, linux?, windows?, icon?, command?}`.
/// Behavior contract: an invalid rule fails with `field`; a program with the
/// same rule exists already → that one is returned, no second one.
pub fn add(programs: &mut Vec<Program>, params: &Value) -> Result<(Program, bool), Failure> {
    let obj = params.as_object().ok_or("expected an object")?;
    for k in obj.keys() {
        if !matches!(
            k.as_str(),
            "name" | "linux" | "windows" | "icon" | "command"
        ) {
            return Err(on_field(k, format!("unknown field {k:?}")));
        }
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| on_field("name", "`name` is missing"))?;
    let rule = |k: &str| -> Result<Option<Detection>, Failure> {
        obj.get(k)
            .filter(|v| !v.is_null())
            .map(|v| {
                serde_json::from_value(v.clone()).map_err(|_| on_field(k, "invalid detection rule"))
            })
            .transpose()
    };
    let command: Vec<String> = match obj.get("command") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| on_field("command", "expected a list of texts"))?,
    };
    let taken: Vec<&str> = programs.iter().map(|p| p.id.as_str()).collect();
    let program = Program {
        id: new_id(name, &taken),
        name: name.trim().to_string(),
        icon: obj.get("icon").and_then(Value::as_str).map(str::to_string),
        origin: Origin::Added,
        hub_key: None,
        linux: rule("linux")?,
        windows: rule("windows")?,
        command,
        watch: false,
    };
    program.validate()?;
    let same = |p: &Program| {
        (program.linux.is_some() && p.linux == program.linux)
            || (program.windows.is_some() && p.windows == program.windows)
    };
    if let Some(existing) = programs.iter_mut().find(|p| same(p)) {
        // An app of the sidebar that is added is watched from now on.
        existing.watch = existing.origin != Origin::Added;
        return Ok((existing.clone(), false));
    }
    if programs.len() >= MAX_PROGRAMS {
        return Err("at most 500 programs are supported".into());
    }
    programs.push(program.clone());
    Ok((program, true))
}

/// Changes name, icon, rules or command of a program: `{id, …}`.
pub fn update(programs: &mut [Program], params: &Value) -> Result<Program, Failure> {
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| on_field("id", "`id` is missing"))?;
    let p = programs
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| on_field("id", "unknown program"))?;
    let mut value = serde_json::to_value(&*p).expect("serializable");
    let obj = value.as_object_mut().expect("an object");
    for (k, v) in params.as_object().into_iter().flatten() {
        match k.as_str() {
            "id" => {}
            "name" | "icon" | "linux" | "windows" | "command" => {
                if v.is_null() {
                    obj.remove(k);
                } else {
                    obj.insert(k.clone(), v.clone());
                }
            }
            other => return Err(on_field(other, format!("{other:?} cannot be changed"))),
        }
    }
    let next: Program = serde_json::from_value(value).map_err(|e| Failure::from(e.to_string()))?;
    next.validate()?;
    *p = next.clone();
    Ok(next)
}

// ------------------------------------------------------------- hub.apps

/// An app of the tuxhub sidebar.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct HubApp {
    key: String,
    name: String,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    source: Option<String>,
    #[serde(default)]
    command: Vec<String>,
}

/// The id of a menu entry, without the ending of its file.
fn menu_id(file: &str) -> &str {
    file.strip_suffix(".desktop").unwrap_or(file)
}

/// The detection of a sidebar app from its key and command.
fn hub_detection(app: &HubApp) -> Option<Detection> {
    if let Some(id) = app.key.strip_prefix("app.flatpak.") {
        return Some(Detection::Flatpak(id.to_string()));
    }
    if let Some(id) = app.key.strip_prefix("app.desktop.") {
        return Some(Detection::Desktop(menu_id(id).to_string()));
    }
    let program = app.command.first()?;
    if cfg!(unix) && Path::new(program).is_file() {
        // A launcher script is not the program file of its process.
        return crate::collect::apps::detection_for_command(&app.command, None);
    }
    if is_absolute_any(program) {
        Some(Detection::Exe(program.clone()))
    } else {
        let name = Path::new(program).file_name()?.to_str()?.to_string();
        Some(Detection::ExeName(name))
    }
}

/// Applies `hub.apps {apps}`: adds new sidebar apps, updates known ones and
/// marks those no longer in the sidebar as removed (they stay, with their
/// properties). Returns whether anything changed.
pub fn apply_hub_apps(programs: &mut Vec<Program>, params: &Value) -> Result<bool, Failure> {
    let list = params
        .get("apps")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MAX_PROGRAMS)
        .ok_or_else(|| on_field("apps", "expected a list of apps"))?;
    let mut apps = Vec::new();
    for v in list {
        let app: HubApp =
            serde_json::from_value(v.clone()).map_err(|e| on_field("apps", e.to_string()))?;
        if app.key.is_empty()
            || app.key.len() > 256
            || app.name.trim().is_empty()
            || app.name.len() > MAX_NAME
            || app.command.len() > 64
            || app.command.iter().any(|c| c.len() > MAX_VALUE)
            || app.icon.as_ref().is_some_and(|i| i.len() > MAX_VALUE)
        {
            return Err(on_field("apps", "invalid app"));
        }
        // Systems does not watch itself.
        if app.key != "tool.systems" {
            apps.push(app);
        }
    }
    let before = programs.clone();
    for app in &apps {
        let detection = hub_detection(app);
        if let Some(p) = programs
            .iter_mut()
            .find(|p| p.hub_key.as_deref() == Some(&app.key))
        {
            p.name = app.name.trim().to_string();
            p.icon = app.icon.clone().or(p.icon.take());
            p.command = app.command.clone();
            p.origin = Origin::Tuxhub;
            // Up to 0.2.0 the id was stored with the ending of the file.
            if let Some(Detection::Desktop(id)) = &mut p.linux {
                *id = menu_id(id).to_string();
            }
            continue;
        }
        let Some(detection) = detection else { continue };
        if detection.validate().is_err() || programs.len() >= MAX_PROGRAMS {
            continue;
        }
        // Tuxhub runs on both systems; the rule belongs to the current one.
        let (linux, windows) = if cfg!(windows) {
            (None, Some(detection))
        } else {
            (Some(detection), None)
        };
        let taken: Vec<&str> = programs.iter().map(|p| p.id.as_str()).collect();
        programs.push(Program {
            id: new_id(&app.name, &taken),
            name: app.name.trim().to_string(),
            icon: app.icon.clone(),
            origin: Origin::Tuxhub,
            hub_key: Some(app.key.clone()),
            linux,
            windows,
            command: app.command.clone(),
            watch: false,
        });
    }
    for p in programs.iter_mut() {
        if p.origin == Origin::Tuxhub
            && p.hub_key
                .as_ref()
                .is_some_and(|k| !apps.iter().any(|a| &a.key == k))
        {
            p.origin = Origin::RemovedFromTuxhub;
        }
    }
    Ok(*programs != before)
}

/// Collects the program ids in an automation: `program` fields and the
/// subjects of values (`prog:<id>`).
pub fn referenced(v: &Value, ids: &mut BTreeSet<String>) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                match v.as_str() {
                    Some(id) if k == "program" => drop(ids.insert(id.to_string())),
                    Some(s) if k == "subject" => {
                        ids.extend(s.strip_prefix("prog:").map(str::to_string));
                    }
                    _ => referenced(v, ids),
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|v| referenced(v, ids)),
        _ => {}
    }
}

/// The fields of a program for interfaces.
pub fn to_json(p: &Program) -> Map<String, Value> {
    match json!(p) {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_checks_the_rule_and_never_adds_twice() {
        let mut list = Vec::new();
        let (p, new) = add(
            &mut list,
            &json!({ "name": "Steam", "linux": { "exe_name": "steam" } }),
        )
        .unwrap();
        assert!(new);
        assert_eq!(p.id, "steam");
        // Same rule: the existing program, no second one.
        let (again, new) = add(
            &mut list,
            &json!({ "name": "Other", "linux": { "exe_name": "steam" } }),
        )
        .unwrap();
        assert!(!new);
        assert_eq!(again.id, "steam");
        assert_eq!(list.len(), 1);
        for (params, field) in [
            (json!({ "linux": { "exe_name": "x" } }), "name"),
            (
                json!({ "name": "X", "linux": { "exe": "relative/path" } }),
                "linux",
            ),
            (json!({ "name": "X", "linux": { "unknown": "x" } }), "linux"),
            (
                json!({ "name": "X", "windows": { "flatpak": "nodots" } }),
                "windows",
            ),
            (json!({ "name": "X" }), "linux"),
            (
                json!({ "name": "X", "linux": { "exe_name": "a" }, "extra": 1 }),
                "extra",
            ),
        ] {
            let e = add(&mut list, &params).unwrap_err();
            assert_eq!(e.field.as_deref(), Some(field), "{params}");
        }
        // Same name, other rule: a second program with its own id.
        let (p2, _) = add(
            &mut list,
            &json!({ "name": "Steam", "linux": { "flatpak": "com.valvesoftware.Steam" } }),
        )
        .unwrap();
        assert_eq!(p2.id, "steam-2");
    }

    #[test]
    fn detection_rules_have_the_documented_form() {
        let p: Program = serde_json::from_value(json!({
            "id": "discord", "name": "Discord", "origin": "added",
            "linux": { "flatpak": "com.discordapp.Discord" },
            "windows": { "exe_name": "Discord.exe" },
        }))
        .unwrap();
        assert!(p.validate().is_ok());
        assert!(Detection::Exe(r"C:\Games\x.exe".into()).validate().is_ok());
        assert!(
            Detection::Name {
                name: "java".into(),
                args: Some("minecraft".into())
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn update_changes_only_allowed_fields() {
        let mut list = Vec::new();
        add(
            &mut list,
            &json!({ "name": "Steam", "linux": { "exe_name": "steam" } }),
        )
        .unwrap();
        let p = update(&mut list, &json!({ "id": "steam", "name": "Steam Games" })).unwrap();
        assert_eq!(p.name, "Steam Games");
        assert_eq!(
            update(&mut list, &json!({ "id": "steam", "origin": "tuxhub" }))
                .unwrap_err()
                .field
                .as_deref(),
            Some("origin")
        );
        assert_eq!(
            update(&mut list, &json!({ "id": "nope" }))
                .unwrap_err()
                .field
                .as_deref(),
            Some("id")
        );
        assert_eq!(
            update(&mut list, &json!({ "id": "steam", "linux": null }))
                .unwrap_err()
                .field
                .as_deref(),
            Some("linux")
        );
    }

    /// Edge case 25: an app removed from the sidebar stays, marked.
    #[test]
    fn sidebar_apps_are_added_updated_and_marked_when_removed() {
        let mut list = Vec::new();
        let apps = json!({ "apps": [
            { "key": "app.flatpak.com.discordapp.Discord", "name": "Discord", "icon": "com.discordapp.Discord", "source": "flatpak", "command": ["flatpak", "run", "com.discordapp.Discord"] },
            { "key": "tool.systems", "name": "Systems", "source": "github-release", "command": ["/x/tuxhub-systems"] },
            { "key": "tool.push-to-mute", "name": "Push-to-Mute", "source": "github-release", "command": ["/home/u/.local/share/tuxhub/tools/push-to-mute/tuxhub-push-to-mute"] },
        ]});
        assert!(apply_hub_apps(&mut list, &apps).unwrap());
        assert_eq!(list.len(), 2);
        let discord = &list[0];
        assert_eq!(discord.origin, Origin::Tuxhub);
        if cfg!(unix) {
            assert_eq!(
                discord.linux,
                Some(Detection::Flatpak("com.discordapp.Discord".into()))
            );
            assert_eq!(
                list[1].linux,
                Some(Detection::Exe(
                    "/home/u/.local/share/tuxhub/tools/push-to-mute/tuxhub-push-to-mute".into()
                ))
            );
        }
        // Sending the same list again changes nothing.
        assert!(!apply_hub_apps(&mut list, &apps).unwrap());
        let only = json!({ "apps": [apps["apps"][2]] });
        assert!(apply_hub_apps(&mut list, &only).unwrap());
        assert_eq!(list[0].origin, Origin::RemovedFromTuxhub);
        assert_eq!(list.len(), 2);
        for bad in [
            json!({}),
            json!({ "apps": [{ "key": "", "name": "x" }] }),
            json!({ "apps": [{ "key": "k", "name": "x", "evil": 1 }] }),
        ] {
            assert_eq!(
                apply_hub_apps(&mut list, &bad)
                    .unwrap_err()
                    .field
                    .as_deref(),
                Some("apps")
            );
        }
    }

    /// tuxhub names menu entries by their file, `steam.desktop`.
    #[test]
    fn sidebar_apps_of_the_menu_are_found_by_their_id() {
        let mut list = Vec::new();
        let apps = json!({ "apps": [{ "key": "app.desktop.steam.desktop", "name": "Steam", "command": ["/usr/bin/steam"] }] });
        apply_hub_apps(&mut list, &apps).unwrap();
        assert_eq!(
            list[0].linux.clone().or(list[0].windows.clone()),
            Some(Detection::Desktop("steam".into()))
        );
        // An entry stored by an older version is repaired.
        list[0].linux = Some(Detection::Desktop("steam.desktop".into()));
        assert!(apply_hub_apps(&mut list, &apps).unwrap());
        assert_eq!(list[0].linux, Some(Detection::Desktop("steam".into())));
        assert_eq!(list[0].menu_entry().as_deref(), Some("steam"));
        list[0].linux = Some(Detection::Exe("/usr/bin/steam".into()));
        assert_eq!(list[0].menu_entry().as_deref(), Some("steam"));
    }

    #[cfg(unix)]
    #[test]
    fn sidebar_apps_that_are_scripts_are_found_by_name() {
        let script =
            std::env::temp_dir().join(format!("tuxhub-systems-hub-{}", std::process::id()));
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        let mut list = Vec::new();
        apply_hub_apps(
            &mut list,
            &json!({ "apps": [{ "key": "tool.demo", "name": "Demo", "command": [script] }] }),
        )
        .unwrap();
        let name = script.file_name().unwrap().to_str().unwrap().to_string();
        assert_eq!(list[0].linux, Some(Detection::ExeName(name)));
        std::fs::remove_file(script).unwrap();
    }

    #[test]
    fn a_hand_edited_list_keeps_its_valid_programs() {
        let doc = Document::parse_strict(
            r#"{"format":1,"items":[
              {"id":"a","name":"A","origin":"added","linux":{"exe_name":"a"}},
              {"id":"b","name":"B","origin":"added"},
              {"id":"c","name":"C","origin":"bogus","linux":{"exe_name":"c"}}]}"#,
        )
        .unwrap();
        let list = from_document(&doc);
        assert_eq!(list.len(), 1);
        assert_eq!(from_document(&to_document(&list)), list);
    }
}
