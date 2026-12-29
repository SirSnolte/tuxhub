//! Installs a downloaded tuxhub update.
//!
//! The updater plugin downloads the package and verifies it against the
//! signing key built into tuxhub. Its own installer runs `pkexec rpm -U` or
//! `pkexec dpkg -i`, with a prompt that does not say what it is for, and RPM 6
//! refuses packages without a GPG signature. tuxhub installs `.rpm` and `.deb`
//! updates with its helper `self-update` instead (see `admin`), which checks
//! the signature a second time as root.

#[cfg(unix)]
use crate::admin::{self, Purpose};
#[cfg(unix)]
use crate::tools::Programs;
use serde_json::json;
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
        install_package(programs, kind, &update.version, &update.signature, &bytes).await
    }
    #[cfg(not(unix))]
    update.install(&bytes).map_err(|e| e.to_string())
}

#[cfg(unix)]
/// Installs the package of type `kind` ("rpm" or "deb") with tuxhub's
/// helper. It reads the package from standard input and checks `signature`
/// again as root. There is no other way: without the helper nobody could
/// tell root that the package is tuxhub's.
async fn install_package(
    programs: &Programs,
    kind: &str,
    version: &str,
    signature: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let helper = admin::helper(programs, Purpose::SelfUpdate).ok_or(
        "the update helper of tuxhub is missing; install the package from \
         https://github.com/SirSnolte/tuxhub/releases",
    )?;
    let items = [version.to_string()];
    let args = [kind, signature];
    admin::pkexec(
        programs,
        Purpose::SelfUpdate,
        &items,
        &helper,
        args,
        Some(bytes),
    )
    .await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::admin::tests::{SIGNED, calls, fake_verify, install_helpers};
    use crate::local_updates::CANCELLED;
    use crate::tools::Fakes;

    fn installed_helper(name: &str) -> Fakes {
        let f = Fakes::new(name);
        install_helpers(&f);
        fake_verify(&f);
        f
    }

    #[tokio::test]
    async fn the_helper_gets_the_package_and_its_signature() {
        let f = installed_helper("su-helper");
        let got = f.dir.join("got");
        f.set(
            "rpm",
            &format!(
                "case $1 in -qp) printf 'tuxhub 0.20.0';; -U) cat \"$3\" > '{}';; esac",
                got.display()
            ),
        );
        install_package(&f.programs, "rpm", "0.20.0", SIGNED, b"PKG")
            .await
            .unwrap();
        let helper = f.dir.join("libexec/self-update");
        assert_eq!(
            calls(&f)[0],
            format!("pkexec {} rpm {SIGNED}", helper.display())
        );
        assert_eq!(std::fs::read(&got).unwrap(), b"PKG");
        std::fs::remove_file(&got).unwrap();

        f.set("dpkg-deb", "echo tuxhub 0.20.0");
        f.set("dpkg", &format!("cat \"$2\" > '{}'", got.display()));
        install_package(&f.programs, "deb", "0.20.0", SIGNED, b"PKG")
            .await
            .unwrap();
        assert_eq!(std::fs::read(&got).unwrap(), b"PKG");
    }

    #[tokio::test]
    async fn without_the_helper_nothing_is_installed() {
        let f = Fakes::new("su-none");
        f.set("pkexec", "exit 0");
        for kind in ["rpm", "deb"] {
            let e = install_package(&f.programs, kind, "0.20.0", SIGNED, b"PKG")
                .await
                .unwrap_err();
            assert!(e.contains("/releases"), "{e}");
        }
        assert!(calls(&f).is_empty());
    }

    #[tokio::test]
    async fn a_closed_password_prompt_cancels_without_asking_again() {
        let f = installed_helper("su-cancel");
        f.set("pkexec", "exit 126");
        assert_eq!(
            install_package(&f.programs, "rpm", "0.20.0", SIGNED, b"PKG").await,
            Err(CANCELLED.to_string())
        );
        assert_eq!(calls(&f).len(), 1);
    }

    #[tokio::test]
    async fn a_failed_install_reports_rpm_output() {
        let f = installed_helper("su-fail");
        f.set(
            "rpm",
            "case $1 in -qp) printf 'tuxhub 0.20.0';; *) echo 'package is broken' >&2; exit 1;; esac",
        );
        assert_eq!(
            install_package(&f.programs, "rpm", "0.20.0", SIGNED, b"PKG").await,
            Err("package is broken".to_string())
        );
    }
}
