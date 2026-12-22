//! What happens at the start: arguments and the built-in Systems.

use crate::*;

/// The page `--page <name>` asks for; only `system` is known.
pub(crate) fn page_arg(args: impl IntoIterator<Item = String>) -> Option<&'static str> {
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let value = match arg.strip_prefix("--page") {
            Some("") => args.next(),
            Some(rest) => rest.strip_prefix('=').map(str::to_string),
            None => continue,
        };
        return (value.as_deref() == Some("system")).then_some("system");
    }
    None
}

pub(crate) fn set_system(app: &AppHandle, status: SystemStatus) {
    *app.state::<Hub>().system.lock().unwrap() = status.clone();
    let _ = app.emit("system-status", status);
}

#[tauri::command]
pub(crate) fn system_status(app: AppHandle) -> SystemStatus {
    app.state::<Hub>().system.lock().unwrap().clone()
}

/// Puts the shipped Systems in place, removes an installation of its own
/// from before 0.18.0 and starts its service. tuxhub runs on when any of it
/// fails; the System page shows why.
pub(crate) async fn start_system(app: AppHandle) {
    let hub = app.state::<Hub>();
    let shipped = builtin::Shipped::find(app.path().resource_dir().ok().as_deref());
    let deployed = match shipped {
        Some(shipped) => {
            builtin::deploy_systems(&shipped, &hub.tools_dir, || async {
                if let Ok(old) = tools::load(&hub.tools_dir, builtin::SYSTEMS)
                    && let Err(e) = quit_running(&hub, &old, QUIT_WAIT).await
                {
                    eprintln!("system: stopping the old service: {e}");
                }
            })
            .await
        }
        None => Err("this build of tuxhub ships no Systems".into()),
    };
    if let Err(e) = &deployed {
        eprintln!("system: {e}");
    }
    let Ok(inst) = tools::load(&hub.tools_dir, builtin::SYSTEMS) else {
        let error = deployed
            .err()
            .unwrap_or_else(|| "Systems is missing".into());
        set_system(
            &app,
            SystemStatus {
                error: Some(error),
                ..Default::default()
            },
        );
        return;
    };
    let ui = inst.manifest(&hub.tools_dir).ui;
    if let Some(root) = inst.root_dir(&hub.tools_dir) {
        if let Some(program) = builtin::hub_program()
            && let Err(e) = builtin::write_hub_exe(&hub.tools_dir, &program)
        {
            eprintln!("system: {e}");
        }
        migrate_standalone(&root).await;
    }
    let started = ensure_live(&hub, builtin::SYSTEMS).await;
    if let Err(e) = &started {
        eprintln!("system: {e}");
    }
    let error = deployed.err().or(started.err());
    set_system(
        &app,
        SystemStatus {
            ready: error.is_none(),
            error,
            ui,
        },
    );
}

/// Runs `migrate-standalone` of the shipped Systems, which removes a copy
/// installed with the former `tuxhub-systems install`. What it did goes to
/// the log; a failure is tried again at the next start.
pub(crate) async fn migrate_standalone(root: &Path) {
    let program = root.join(format!("tuxhub-systems{}", std::env::consts::EXE_SUFFIX));
    let mut cmd = tokio::process::Command::new(&program);
    // Systems is a program without a console window on Windows.
    cmd.arg("migrate-standalone")
        .stdin(std::process::Stdio::null());
    match cmd.output().await {
        Ok(out) => {
            for line in String::from_utf8_lossy(&out.stdout)
                .lines()
                .chain(String::from_utf8_lossy(&out.stderr).lines())
            {
                eprintln!("system: {line}");
            }
            if !out.status.success() {
                eprintln!("system: migrate-standalone ended with {}", out.status);
            }
        }
        Err(e) => eprintln!("system: {}: {e}", program.display()),
    }
}
