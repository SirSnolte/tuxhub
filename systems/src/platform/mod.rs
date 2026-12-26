//! Everything that differs between Linux and Windows, behind one set of
//! names, so the rest of the tool is written once.
//!
//! | | Linux | Windows |
//! |---|---|---|
//! | live interface | Unix socket `$XDG_RUNTIME_DIR/tuxhub/systems.sock` (folder 0700, socket 0600) | named pipe `\\.\pipe\tuxhub-systems-<account id>` (access for the own account only) |
//! | one service per user | `flock` on `$XDG_RUNTIME_DIR/tuxhub-systems.lock` | named mutex `Local\tuxhub-systems` |
//! | start at login | systemd user unit | `Run` key of the user |
//!
//! Both modules provide: `Stream` (a connection; `Read` and `Write` through
//! `&Stream`, `try_clone`, `set_read_timeout`, `set_write_timeout`,
//! `shutdown`), `Listener` (`listen`, `accept`), `InstanceLock`
//! (`try_acquire`), `connect`, `endpoint`, `spawn_detached`, `open_url`,
//! `prefers_dark`, `desktop_locale` and `check_private_dir`.

#[cfg(unix)]
mod linux;
#[cfg(unix)]
pub use linux::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// Name of the operating system as used in backups: `linux` or `windows`.
pub const OS: &str = if cfg!(windows) { "windows" } else { "linux" };

/// Language for texts, "de" or "en", from a locale such as `de_DE.UTF-8`
/// or `de-DE`.
pub fn language_of(locale: &str) -> &'static str {
    if locale.to_ascii_lowercase().starts_with("de") {
        "de"
    } else {
        "en"
    }
}
