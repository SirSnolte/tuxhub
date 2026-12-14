//! Folders of the tool. Only absolute paths from the environment are used.
//!
//! | Folder | Linux | Windows |
//! |---|---|---|
//! | settings (`config_dir`) | `$XDG_CONFIG_HOME/tuxhub-systems` | `%APPDATA%\tuxhub-systems` |
//! | data (`data_dir`) | `$XDG_DATA_HOME/tuxhub-systems` | `%LOCALAPPDATA%\tuxhub-systems` |

use std::io;
use std::path::PathBuf;

/// Name of the tool's own folders.
pub const APP_DIR: &str = "tuxhub-systems";

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn required(var: &str) -> io::Result<PathBuf> {
    env_dir(var).ok_or_else(|| io::Error::other(format!("{var} is not set")))
}

pub fn home() -> io::Result<PathBuf> {
    if cfg!(windows) {
        required("USERPROFILE")
    } else {
        required("HOME")
    }
}

/// Base folder for settings of all programs.
pub fn config_home() -> io::Result<PathBuf> {
    if cfg!(windows) {
        required("APPDATA")
    } else {
        env_dir("XDG_CONFIG_HOME").map_or_else(|| Ok(home()?.join(".config")), Ok)
    }
}

/// Base folder for data of all programs.
pub fn data_home() -> io::Result<PathBuf> {
    if cfg!(windows) {
        required("LOCALAPPDATA")
    } else {
        env_dir("XDG_DATA_HOME").map_or_else(|| Ok(home()?.join(".local/share")), Ok)
    }
}

/// Settings, programs, automations and dropped scripts.
pub fn config_dir() -> io::Result<PathBuf> {
    Ok(config_home()?.join(APP_DIR))
}

/// History database and other data that can be recreated.
pub fn data_dir() -> io::Result<PathBuf> {
    Ok(data_home()?.join(APP_DIR))
}

/// Folder for the live socket and the lock. Falls back to the settings
/// folder on systems without `XDG_RUNTIME_DIR`.
#[cfg(unix)]
pub fn runtime_dir() -> io::Result<PathBuf> {
    env_dir("XDG_RUNTIME_DIR").map_or_else(config_dir, Ok)
}
