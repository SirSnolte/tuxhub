//! What every tuxhub tool shares. A tool describes itself once as a [`Tool`];
//! its service, window, command line, installation and backup then work the
//! same way as in every other tool.
//!
//! The tools depend on this crate by a fixed tag (`tool-kit-v<version>`), so a
//! change here reaches a tool only when the tool moves to a new tag.

#![cfg(target_os = "linux")]

pub mod backup;
mod client;
mod failure;
mod integration;
pub mod paths;
pub mod service;
mod window;

pub use client::request_on;
pub use failure::{Failure, on_field};

use serde_json::{Value, json};
use std::io;
use std::path::PathBuf;

/// Version of the live interface between tools and their clients.
pub const PROTOCOL: u64 = 1;

/// A text in English and German.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Text {
    pub en: &'static str,
    pub de: &'static str,
}

impl Text {
    /// The German text for `de`, the English one otherwise.
    pub fn get(self, locale: &str) -> &'static str {
        if locale == "de" { self.de } else { self.en }
    }
}

/// What makes a tool this tool.
#[derive(Debug)]
pub struct Tool {
    /// Id in tuxhub and name of the live socket, such as `autoclicker`.
    pub id: &'static str,
    /// Name of the repository, the executable and the folders of the tool.
    pub exe: &'static str,
    /// Id of the application for the desktop.
    pub app_id: &'static str,
    /// Name shown in window titles and messages.
    pub name: &'static str,
    /// `env!("CARGO_PKG_VERSION")` of the tool.
    pub version: &'static str,
    /// `env!("CARGO_MANIFEST_DIR")` of the tool: development builds show the
    /// interface from there.
    pub source_dir: &'static str,
    pub generic_name: Text,
    pub comment: Text,
    /// `Categories` and `Keywords` of the launcher.
    pub categories: &'static str,
    pub keywords: &'static str,
    /// Folder of an installation on its own inside the data folder of the
    /// tool, or `None` for the data folder itself.
    pub install_folder: Option<&'static str>,
}

impl Tool {
    /// Folder for the socket, the lock and other files that last as long as
    /// the session. Falls back to the configuration
    /// folder on systems without `XDG_RUNTIME_DIR`.
    pub fn runtime_dir(&self) -> io::Result<PathBuf> {
        paths::env_dir("XDG_RUNTIME_DIR").map_or_else(|| self.config_dir(), Ok)
    }

    /// Folder of the settings.
    pub fn config_dir(&self) -> io::Result<PathBuf> {
        Ok(paths::config_home()?.join(self.exe))
    }

    /// Folder of the data and of an installation on its own.
    pub fn data_dir(&self) -> io::Result<PathBuf> {
        Ok(paths::data_home()?.join(self.exe))
    }

    pub fn socket_path(&self) -> io::Result<PathBuf> {
        Ok(self
            .runtime_dir()?
            .join("tuxhub")
            .join(format!("{}.sock", self.id)))
    }

    /// Takes the lock of the service; `None` while another process holds it.
    pub fn lock(&self) -> io::Result<Option<std::fs::File>> {
        let dir = self.runtime_dir()?;
        std::fs::create_dir_all(&dir)?;
        service::try_lock(&dir.join(format!("{}.lock", self.exe)))
    }

    /// Answer to `hello`.
    pub fn hello(&self, params: &Value) -> Result<Value, Failure> {
        match params.get("protocol").and_then(Value::as_u64) {
            Some(PROTOCOL) => Ok(json!({
                "protocol": PROTOCOL,
                "name": self.name,
                "version": self.version,
            })),
            _ => Err(format!("only protocol {PROTOCOL} is supported").into()),
        }
    }
}

#[cfg(test)]
pub(crate) const DEMO: Tool = Tool {
    id: "demo",
    exe: "tuxhub-demo",
    app_id: "io.github.sirsnolte.TuxhubDemo",
    name: "Demo",
    version: "1.2.3",
    source_dir: "/nowhere",
    generic_name: Text {
        en: "Example",
        de: "Beispiel",
    },
    comment: Text {
        en: "Shows how it works",
        de: "Zeigt, wie es geht",
    },
    categories: "Utility;",
    keywords: "demo;",
    install_folder: Some("app"),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_answers_only_the_known_protocol() {
        let answer = DEMO.hello(&json!({ "protocol": 1 })).unwrap();
        assert_eq!(
            answer,
            json!({ "protocol": 1, "name": "Demo", "version": "1.2.3" })
        );
        for params in [
            json!({}),
            json!({ "protocol": 2 }),
            json!({ "protocol": "1" }),
        ] {
            assert!(DEMO.hello(&params).is_err());
        }
    }
}
