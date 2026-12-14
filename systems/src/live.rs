//! tuxhub live interface (protocol 1): `hello`, the schema of the basic
//! settings and `get`/`set` on it. Programs, hardware and automations stay
//! in the tool's own interface, which uses the `systems.*` methods.

use crate::config::{HISTORY_DAYS, SAMPLE_INTERVAL_MS, Settings};
use serde_json::{Map, Value, json};

pub const PROTOCOL: u64 = 1;
/// Id of the tool in tuxhub, the name of the socket and the pipe.
pub const TOOL_ID: &str = "systems";
pub const DISPLAY_NAME: &str = "Systems";

/// Keys of the schema, in the order of the page.
pub const KEYS: [&str; 3] = ["sample_interval_ms", "history_days", "start_at_login"];

/// A refused request; `field` names the setting it is about.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub message: String,
    pub field: Option<String>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            field: None,
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

pub fn on_field(field: &str, message: impl Into<String>) -> Failure {
    Failure {
        message: message.into(),
        field: Some(field.to_string()),
    }
}

/// Answer to `hello`.
pub fn hello(params: &Value) -> Result<Value, Failure> {
    match params.get("protocol").and_then(Value::as_u64) {
        Some(PROTOCOL) => Ok(json!({
            "protocol": PROTOCOL,
            "name": DISPLAY_NAME,
            "version": env!("CARGO_PKG_VERSION"),
        })),
        _ => Err(format!("only protocol {PROTOCOL} is supported").into()),
    }
}

/// Schema of the basic settings, in German for `de` and in English otherwise.
pub fn schema(locale: &str) -> Value {
    let de = locale == "de";
    let t = |en: &'static str, de_text: &'static str| if de { de_text } else { en };
    let d = Settings::default();
    json!({
        "sections": [{
            "id": "general",
            "label": t("General", "Allgemein"),
            "fields": [
                {
                    "key": "sample_interval_ms",
                    "type": "number",
                    "label": t("Sample interval", "Messintervall"),
                    "help": t(
                        "How often programs and hardware are measured",
                        "Wie oft Programme und Hardware gemessen werden",
                    ),
                    "min": SAMPLE_INTERVAL_MS.0,
                    "max": SAMPLE_INTERVAL_MS.1,
                    "step": 100,
                    "unit": "ms",
                    "default": d.sample_interval_ms,
                },
                {
                    "key": "history_days",
                    "type": "number",
                    "label": t("Keep history", "Verlauf aufbewahren"),
                    "help": t(
                        "Older values and events are removed",
                        "Ältere Werte und Ereignisse werden entfernt",
                    ),
                    "min": HISTORY_DAYS.0,
                    "max": HISTORY_DAYS.1,
                    "step": 1,
                    "unit": t("days", "Tage"),
                    "default": d.history_days,
                },
                {
                    "key": "start_at_login",
                    "type": "toggle",
                    "label": t("Start at login", "Bei der Anmeldung starten"),
                    "help": t(
                        "Automations and history need the service in the background",
                        "Automationen und Verlauf brauchen den Dienst im Hintergrund",
                    ),
                    "default": d.start_at_login,
                },
            ],
        }],
        "actions": [],
    })
}

/// The values of the schema keys.
pub fn values(s: &Settings) -> Map<String, Value> {
    let all = serde_json::to_value(s).expect("serializable");
    KEYS.iter()
        .map(|k| (k.to_string(), all.get(*k).cloned().unwrap_or(Value::Null)))
        .collect()
}

/// The settings after `set {key, value}`, checked like every change.
pub fn set(s: &Settings, params: &Value) -> Result<(Settings, Value), Failure> {
    let key = params
        .get("key")
        .and_then(Value::as_str)
        .ok_or("`key` is missing")?;
    if !KEYS.contains(&key) {
        return Err(on_field(key, format!("unknown setting {key:?}")));
    }
    let value = params.get("value").cloned().unwrap_or(Value::Null);
    let next = s
        .merged(&json!({ key: value }))
        .map_err(|(_, m)| on_field(key, m))?;
    let applied = values(&next).remove(key).unwrap_or(Value::Null);
    Ok((next, applied))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(schema: &Value) -> Vec<&Value> {
        schema["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["fields"].as_array().unwrap())
            .collect()
    }

    fn texts(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(o) => {
                for (k, v) in o {
                    if matches!(k.as_str(), "label" | "help") {
                        out.push(v.as_str().unwrap().to_string());
                    } else {
                        texts(v, out);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|v| texts(v, out)),
            _ => {}
        }
    }

    #[test]
    fn schema_is_complete_in_german_and_english() {
        let (en, de) = (schema("en"), schema("de"));
        let keys: Vec<&str> = fields(&en)
            .iter()
            .map(|f| f["key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, KEYS);
        let (mut en_texts, mut de_texts) = (Vec::new(), Vec::new());
        texts(&en, &mut en_texts);
        texts(&de, &mut de_texts);
        assert_eq!(en_texts.len(), de_texts.len());
        for (e, d) in en_texts.iter().zip(&de_texts) {
            assert!(!e.is_empty() && !d.is_empty());
            assert_ne!(e, d, "{e:?} is not translated");
        }
        assert_eq!(schema("fr"), en);
        let defaults = values(&Settings::default());
        for f in fields(&en) {
            assert_eq!(f["default"], defaults[f["key"].as_str().unwrap()]);
        }
    }

    #[test]
    fn set_refuses_invalid_values_with_the_field() {
        let s = Settings::default();
        for (params, field) in [
            (json!({ "key": "nope", "value": 1 }), "nope"),
            (
                json!({ "key": "start_at_login", "value": "yes" }),
                "start_at_login",
            ),
            (json!({ "key": "history_days", "value": 0 }), "history_days"),
            (
                json!({ "key": "sample_interval_ms", "value": "1000" }),
                "sample_interval_ms",
            ),
        ] {
            assert_eq!(set(&s, &params).unwrap_err().field.as_deref(), Some(field));
        }
        assert!(set(&s, &json!({ "value": 1 })).unwrap_err().field.is_none());
        let (next, v) = set(&s, &json!({ "key": "history_days", "value": 7 })).unwrap();
        assert_eq!((next.history_days, v), (7, json!(7)));
    }

    /// tuxhub reads the version from the manifest; it must match the build.
    #[test]
    fn manifest_matches_the_package() {
        let manifest = include_str!("../tuxhub.toml");
        assert!(manifest.contains(&format!("version = \"{}\"", env!("CARGO_PKG_VERSION"))));
        assert!(manifest.contains(&format!("id = \"{TOOL_ID}\"")));
        assert!(manifest.contains("[backup]\nmode = \"live\""));
        // Shipped with tuxhub: no own window, never removed on its own.
        assert!(manifest.contains("\nbuiltin = true\n"));
        assert!(!manifest.contains("[run]") && !manifest.contains("[uninstall]"));
    }

    #[test]
    fn hello_needs_protocol_1() {
        assert_eq!(
            hello(&json!({ "protocol": 1 })).unwrap()["name"],
            json!("Systems")
        );
        assert!(hello(&json!({ "protocol": 2 })).is_err());
        assert!(hello(&json!({})).is_err());
    }
}
