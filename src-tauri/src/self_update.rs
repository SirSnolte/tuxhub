//! Installs a downloaded tuxhub update.
//!
//! The updater plugin downloads the package and verifies it against the
//! signing key built into tuxhub. Its own installer for `.rpm` packages runs
//! `pkexec rpm -U`, which RPM 6 refuses for packages without a GPG signature,
//! and then asks for the password a second time through `sudo`. tuxhub
//! installs `.rpm` updates itself instead: one password prompt, and RPM's own
//! signature check is skipped because the package was verified already.

#[cfg(unix)]
use crate::local_updates::CANCELLED;
#[cfg(unix)]
use crate::tools::{self, Programs};
use serde_json::json;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use tauri::AppHandle;
#[cfg(unix)]
use tauri::Manager;
use tauri::ipc::Channel;
#[cfg(unix)]
use tauri::utils::config::BundleType;
#[cfg(unix)]
use tauri::utils::platform::bundle_type;
use tauri_plugin_updater::UpdaterExt;
#[cfg(unix)]
use tokio::process::Command;

/// Downloads, verifies and installs the update that `check` reports.
/// `progress` receives `{received, total}` while downloading and
/// `{installing: true}` once the package is verified.
#[tauri::command]
pub async fn self_update_install(
    app: AppHandle,
    progress: Channel<serde_json::Value>,
) -> Result<(), String> {
    let update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?
        .ok_or("no update is available")?;
    let mut received = 0usize;
    let bytes = update
        .download(
            |chunk, total| {
                received += chunk;
                let _ = progress.send(json!({ "received": received, "total": total }));
            },
            || {
                let _ = progress.send(json!({ "installing": true }));
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    if bundle_type() == Some(BundleType::Rpm) {
        let programs = &app.state::<crate::Hub>().programs;
        return install_rpm(programs, &bytes).await;
    }
    update.install(&bytes).map_err(|e| e.to_string())
}

#[cfg(unix)]
/// `pkexec rpm -U --nosignature <package>` from a folder only this user can
/// read; the folder is removed afterwards.
async fn install_rpm(programs: &Programs, bytes: &[u8]) -> Result<(), String> {
    let rpm = absolute(&programs.rpm)?;
    let dir = private_dir().map_err(|e| format!("could not save the update: {e}"))?;
    let package = dir.join("tuxhub-update.rpm");
    let out = match std::fs::write(&package, bytes) {
        Ok(()) => Command::new(&programs.pkexec)
            .arg(&rpm)
            .args(["-U", "--nosignature"])
            .arg(&package)
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| format!("could not run pkexec: {e}")),
        Err(e) => Err(format!("could not save the update: {e}")),
    };
    let _ = std::fs::remove_dir_all(&dir);
    let out = out?;
    match out.status.code() {
        Some(0) => Ok(()),
        // The password prompt was closed or the user may not do this.
        Some(126) | Some(127) => Err(CANCELLED.into()),
        _ => Err(tools::failure_text(&out)),
    }
}

#[cfg(unix)]
fn absolute(program: &Path) -> Result<PathBuf, String> {
    if program.is_absolute() {
        return Ok(program.to_path_buf());
    }
    crate::embed::which(&program.to_string_lossy())
        .ok_or_else(|| format!("{} is missing", program.display()))
}

#[cfg(unix)]
/// A new folder in the temporary directory with mode 0700.
fn private_dir() -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let base = std::env::temp_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = base.join(format!("tuxhub-update-{}-{stamp}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tools::Fakes;

    fn calls(f: &Fakes) -> Vec<String> {
        std::fs::read_to_string(f.dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    #[tokio::test]
    async fn installs_with_one_pkexec_and_without_rpm_signature_check() {
        let f = Fakes::new("su-rpm");
        let copy = f.dir.join("installed.rpm");
        f.set(
            "pkexec",
            &format!(
                "cp \"$4\" '{}'; stat -c %a \"$(dirname \"$4\")\" > '{}.mode'",
                copy.display(),
                copy.display()
            ),
        );
        install_rpm(&f.programs, b"package bytes").await.unwrap();
        let calls = calls(&f);
        assert_eq!(calls.len(), 1, "{calls:?}");
        let args: Vec<&str> = calls[0].split(' ').collect();
        assert_eq!(
            &args[..4],
            [
                "pkexec",
                f.programs.rpm.to_str().unwrap(),
                "-U",
                "--nosignature"
            ]
        );
        assert_eq!(std::fs::read(&copy).unwrap(), b"package bytes");
        assert_eq!(
            std::fs::read_to_string(f.dir.join("installed.rpm.mode"))
                .unwrap()
                .trim(),
            "700"
        );
        assert!(
            !Path::new(args[4]).parent().unwrap().exists(),
            "the folder is removed"
        );
    }

    #[tokio::test]
    async fn a_closed_password_prompt_cancels_without_asking_again() {
        let f = Fakes::new("su-cancel");
        f.set("pkexec", "exit 126");
        assert_eq!(install_rpm(&f.programs, b"x").await.unwrap_err(), CANCELLED);
        assert_eq!(calls(&f).len(), 1);
    }

    #[tokio::test]
    async fn a_failed_install_reports_rpm_output() {
        let f = Fakes::new("su-fail");
        f.set("pkexec", "echo 'package is broken' >&2; exit 1");
        assert_eq!(
            install_rpm(&f.programs, b"x").await.unwrap_err(),
            "package is broken"
        );
    }
}
