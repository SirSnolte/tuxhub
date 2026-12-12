//! Installs a downloaded tuxhub update.
//!
//! The updater plugin downloads the package and verifies it against the
//! signing key built into tuxhub. Its own installer for `.rpm` packages runs
//! `pkexec rpm -U`, which RPM 6 refuses for packages without a GPG signature,
//! and then asks for the password a second time through `sudo`. tuxhub
//! installs `.rpm` and `.deb` updates itself instead: one password prompt
//! that says what it is for (see `admin`), and RPM's own signature check is
//! skipped because the package was verified already.

#[cfg(unix)]
use crate::admin::{self, Purpose};
#[cfg(unix)]
use crate::tools::Programs;
use serde_json::json;
#[cfg(unix)]
use std::path::PathBuf;
use tauri::AppHandle;
#[cfg(unix)]
use tauri::Manager;
use tauri::ipc::Channel;
#[cfg(unix)]
use tauri::utils::config::BundleType;
#[cfg(unix)]
use tauri::utils::platform::bundle_type;
use tauri_plugin_updater::UpdaterExt;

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
    {
        let kind = match bundle_type() {
            Some(BundleType::Rpm) => "rpm",
            Some(BundleType::Deb) => "deb",
            _ => return update.install(&bytes).map_err(|e| e.to_string()),
        };
        let programs = &app.state::<crate::Hub>().programs;
        if let Some(result) = install_package(programs, kind, &update.version, &bytes).await {
            return result;
        }
        // A .deb without tuxhub's helper: the updater runs `pkexec dpkg -i`.
        let items = [update.version.clone()];
        admin::announce(Purpose::SelfUpdate, &items, true);
        let result = update.install(&bytes).map_err(|e| e.to_string());
        admin::announce(Purpose::SelfUpdate, &items, false);
        result
    }
    #[cfg(not(unix))]
    update.install(&bytes).map_err(|e| e.to_string())
}

#[cfg(unix)]
/// Installs the package of type `kind` ("rpm" or "deb") with tuxhub's
/// helper, which reads it from standard input. Without the helper an
/// `.rpm` goes through `pkexec rpm -U --nosignature`; `None` for a `.deb`,
/// which the updater installs then.
async fn install_package(
    programs: &Programs,
    kind: &str,
    version: &str,
    bytes: &[u8],
) -> Option<Result<(), String>> {
    let items = [version.to_string()];
    if let Some(helper) = admin::helper(programs, Purpose::SelfUpdate) {
        let result = admin::pkexec(
            programs,
            Purpose::SelfUpdate,
            &items,
            &helper,
            [kind],
            Some(bytes),
        )
        .await;
        return Some(result);
    }
    if kind != "rpm" {
        return None;
    }
    Some(install_rpm(programs, &items, bytes).await)
}

#[cfg(unix)]
/// `pkexec rpm -U --nosignature <package>` from a folder only this user can
/// read; the folder is removed afterwards.
async fn install_rpm(programs: &Programs, items: &[String], bytes: &[u8]) -> Result<(), String> {
    let rpm = admin::absolute(&programs.rpm)?;
    let dir = private_dir().map_err(|e| format!("could not save the update: {e}"))?;
    let package = dir.join("tuxhub-update.rpm");
    let result = match std::fs::write(&package, bytes) {
        Ok(()) => {
            let args = ["-U".as_ref(), "--nosignature".as_ref(), package.as_os_str()];
            admin::pkexec(programs, Purpose::SelfUpdate, items, &rpm, args, None).await
        }
        Err(e) => Err(format!("could not save the update: {e}")),
    };
    let _ = std::fs::remove_dir_all(&dir);
    result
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
    use crate::local_updates::CANCELLED;
    use crate::tools::Fakes;
    use std::path::Path;

    fn calls(f: &Fakes) -> Vec<String> {
        std::fs::read_to_string(f.dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    #[tokio::test]
    async fn the_helper_gets_the_package_on_standard_input() {
        let f = Fakes::new("su-helper");
        crate::admin::tests::install_helpers(&f);
        let got = f.dir.join("got");
        f.set(
            "rpm",
            &format!(
                "case $1 in -qp) printf tuxhub;; -U) cat \"$3\" > '{}';; esac",
                got.display()
            ),
        );
        install_package(&f.programs, "rpm", "0.17.0", b"package bytes")
            .await
            .unwrap()
            .unwrap();
        let helper = f.dir.join("libexec/self-update");
        assert_eq!(calls(&f)[0], format!("pkexec {} rpm", helper.display()));
        assert_eq!(std::fs::read(&got).unwrap(), b"package bytes");

        f.set("dpkg-deb", "echo tuxhub");
        f.set("dpkg", &format!("cat \"$2\" > '{}'", got.display()));
        install_package(&f.programs, "deb", "0.17.0", b"deb bytes")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read(&got).unwrap(), b"deb bytes");
    }

    #[tokio::test]
    async fn without_the_helper_a_deb_is_left_to_the_updater() {
        let f = Fakes::new("su-deb");
        f.set("pkexec", "exit 0");
        assert!(
            install_package(&f.programs, "deb", "0.17.0", b"x")
                .await
                .is_none()
        );
        assert!(calls(&f).is_empty());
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
        install_package(&f.programs, "rpm", "0.17.0", b"package bytes")
            .await
            .unwrap()
            .unwrap();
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
        assert_eq!(
            install_package(&f.programs, "rpm", "0.17.0", b"x")
                .await
                .unwrap()
                .unwrap_err(),
            CANCELLED
        );
        assert_eq!(calls(&f).len(), 1);
    }

    #[tokio::test]
    async fn a_failed_install_reports_rpm_output() {
        let f = Fakes::new("su-fail");
        f.set("pkexec", "echo 'package is broken' >&2; exit 1");
        assert_eq!(
            install_package(&f.programs, "rpm", "0.17.0", b"x")
                .await
                .unwrap()
                .unwrap_err(),
            "package is broken"
        );
    }
}
