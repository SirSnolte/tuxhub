//! Settings of the fans: names, kind (fan or pump) and groups. The service
//! of the user keeps them in `{config}/fans.json`, so they are part of the
//! tuxhub backup. Everything coming from outside goes through `validate`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_GROUPS: usize = 32;
pub const MAX_FANS: usize = 256;
pub const MAX_ID: usize = 160;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Fan,
    Pump,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FanEntry {
    /// Own name; without one the interface shows the header label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Cools the processor: switching it off fully needs a confirmation.
    pub cpu: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub fans: BTreeMap<String, FanEntry>,
    pub groups: Vec<Group>,
}

/// Which field is wrong, and why.
pub type Invalid = (String, String);

fn invalid(field: impl Into<String>, message: impl Into<String>) -> Invalid {
    (field.into(), message.into())
}

pub fn valid_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=64).contains(&n) && !name.chars().any(char::is_control) && !name.trim().is_empty()
}

/// IDs come from Systems itself (`nct6687:platform/nct6687.2592:pwm3`,
/// group IDs). Only plain characters are allowed.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:/#".contains(&b))
}

impl Config {
    /// Parses and checks a configuration from outside (interface, backup,
    /// file).
    pub fn parse(text: &str) -> Result<Self, Invalid> {
        if text.len() > MAX_BYTES {
            return Err(invalid("config", "larger than 256 KiB"));
        }
        let config: Self =
            serde_json::from_str(text).map_err(|e| invalid("config", e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), Invalid> {
        if self.groups.len() > MAX_GROUPS {
            return Err(invalid("groups", "at most 32 groups"));
        }
        if self.fans.len() > MAX_FANS {
            return Err(invalid("fans", "at most 256 fans"));
        }
        let mut groups = std::collections::BTreeSet::new();
        for (i, g) in self.groups.iter().enumerate() {
            if !valid_id(&g.id) {
                return Err(invalid(format!("groups.{i}.id"), "invalid ID"));
            }
            if !valid_name(&g.name) {
                return Err(invalid(
                    format!("groups.{i}.name"),
                    "1–64 characters, no control characters",
                ));
            }
            if !groups.insert(g.id.as_str()) {
                return Err(invalid(format!("groups.{i}.id"), "used twice"));
            }
        }
        for (id, f) in &self.fans {
            if !valid_id(id) {
                return Err(invalid("fans", format!("invalid fan ID {id:?}")));
            }
            if let Some(name) = &f.name
                && !valid_name(name)
            {
                return Err(invalid(
                    format!("fans.{id}.name"),
                    "1–64 characters, no control characters",
                ));
            }
            if let Some(g) = &f.group
                && !groups.contains(g.as_str())
            {
                return Err(invalid(format!("fans.{id}.group"), "unknown group"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAN: &str = "nct6687:platform/nct6687.2592:pwm1";

    #[test]
    fn a_full_configuration_round_trips() {
        let text = format!(
            r#"{{"fans":{{"{FAN}":{{"name":"Front 1","kind":"pump","group":"front","cpu":true}}}},
                "groups":[{{"id":"front","name":"Front"}}]}}"#
        );
        let c = Config::parse(&text).unwrap();
        assert_eq!(c.fans[FAN].kind, Kind::Pump);
        let again = Config::parse(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(again, c);
    }

    #[test]
    fn empty_object_is_the_default() {
        assert_eq!(Config::parse("{}").unwrap(), Config::default());
    }

    // Edge case 21: unknown field, too large, not a number.
    #[test]
    fn unknown_fields_size_and_nan_are_refused() {
        assert!(Config::parse(r#"{"fans":{},"extra":1}"#).is_err());
        assert!(Config::parse(&format!(r#"{{"fans":{{"{FAN}":{{"speed":1}}}}}}"#)).is_err());
        let big = format!(r#"{{"groups":[],"x":"{}"}}"#, "a".repeat(300 * 1024));
        assert_eq!(Config::parse(&big).unwrap_err().1, "larger than 256 KiB");
        assert!(Config::parse(r#"{"groups":NaN}"#).is_err());
    }

    #[test]
    fn names_are_checked() {
        for bad in ["", "   ", "a\nb", &"x".repeat(65)] {
            let c = Config {
                groups: vec![Group {
                    id: "g".into(),
                    name: bad.to_string(),
                }],
                ..Config::default()
            };
            assert!(c.validate().is_err(), "{bad:?}");
        }
        assert!(valid_name(&"ä".repeat(64)));
    }

    #[test]
    fn groups_must_exist_and_be_unique() {
        let mut c = Config::default();
        c.fans.insert(
            FAN.into(),
            FanEntry {
                group: Some("top".into()),
                ..FanEntry::default()
            },
        );
        assert_eq!(c.validate().unwrap_err().1, "unknown group");
        c.groups.push(Group {
            id: "top".into(),
            name: "Top".into(),
        });
        assert!(c.validate().is_ok());
        c.groups.push(Group {
            id: "top".into(),
            name: "Top 2".into(),
        });
        assert_eq!(c.validate().unwrap_err().1, "used twice");
    }

    #[test]
    fn ids_are_plain() {
        assert!(valid_id(FAN));
        assert!(valid_id("amdgpu:pci/0000:03:00.0:pwm1"));
        for bad in ["", "a b", "x\0", "ü", &"a".repeat(161)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
        // Dots and slashes are allowed, but IDs never become paths: only the
        // root service maps them back to files of its own scan.
    }

    #[test]
    fn too_many_groups_are_refused() {
        let c = Config {
            groups: (0..33)
                .map(|i| Group {
                    id: format!("g{i}"),
                    name: format!("G {i}"),
                })
                .collect(),
            ..Config::default()
        };
        assert!(c.validate().is_err());
    }
}
