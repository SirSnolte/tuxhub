//! Backup and restore of tuxhub, its tools and the apps it took over.
//!
//! A backup is one file `*.tuxhub-backup`: an age-encrypted (passphrase)
//! tar.gz with `manifest.json` and the files of every item and group below
//! `items/<item-key>/<group-id>/`. Without tuxhub it opens with
//! `rage -d file | tar xz`.

pub mod archive;
pub mod collect;
pub mod commands;
pub mod create;
pub mod format;
pub mod install;
pub mod paths;
pub mod registry;
pub mod restore;
pub mod schedule;
pub mod secret;

use serde::Serialize;

/// An error the interface translates by its `code`; the message never
/// contains content of the backup or the password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupError {
    pub code: String,
    pub message: String,
}

impl BackupError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn corrupt(message: impl Into<String>) -> Self {
        Self::new("backup.corrupt", message)
    }

    pub fn io(e: std::io::Error) -> Self {
        Self::new("backup.io", e.to_string())
    }
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type Result<T> = std::result::Result<T, BackupError>;
