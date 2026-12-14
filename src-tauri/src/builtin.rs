//! Tools shipped with tuxhub. Systems comes with every package of tuxhub
//! and is copied to `<app data>/tools/systems/files` when its version there
//! differs: the AppImage runs from a new folder at every start, but menu
//! entries started through Systems, its login start and its helper need a
//! fixed path. Its settings and history live in its own folders and stay.

use crate::tools::{Entry, Installed, Source};
use std::future::Future;
use std::path::{Path, PathBuf};

/// The id of Systems.
pub const SYSTEMS: &str = "systems";

const EXE_SUFFIX: &str = std::env::consts::EXE_SUFFIX;

/// The programs of Systems, without the `.exe` of Windows.
const PROGRAMS: [&str; 3] = [
    "tuxhub-systems",
    "tuxhub-systems-helper",
    "tuxhub-systems-gpuload",
];

/// The files and folders of Systems besides its programs.
const FILES: [&str; 4] = ["tuxhub.toml", "ui", "assets", "drivers"];

/// Only in the packages for Windows: the hardware sensors and the fan driver.
const WINDOWS_FILES: [&str; 2] = ["lhm", "PawnIO_setup.exe"];

/// File in which Systems finds the tuxhub program, when that is not in
/// `PATH` (AppImage, Windows); see `systems/src/hub.rs`.
pub const HUB_EXE_FILE: &str = "hub-exe";

/// Where the shipped Systems is.
#[derive(Debug, Clone)]
pub struct Shipped {
    /// The folder with `tuxhub.toml`, `ui`, `assets` and `drivers`.
    pub root: PathBuf,
    /// The folder with the programs.
    pub bin_dir: PathBuf,
}

impl Shipped {
    /// The resources of an installed tuxhub: everything in `systems/`.
    pub fn packaged(resource_dir: &Path) -> Self {
        let dir = resource_dir.join(SYSTEMS);
        Self {
            root: dir.clone(),
            bin_dir: dir,
        }
    }

    /// A development build ships nothing: Systems comes from the source
    /// folder and the programs from the build folder of the workspace.
    pub fn development() -> Option<Self> {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?;
        let bin_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        Some(Self {
            root: workspace.join(SYSTEMS),
            bin_dir,
        })
    }

    /// The packaged Systems, otherwise in development builds the one of the
    /// workspace.
    pub fn find(resource_dir: Option<&Path>) -> Option<Self> {
        let packaged = resource_dir.map(Self::packaged);
        if packaged
            .as_ref()
            .is_some_and(|s| s.root.join("tuxhub.toml").is_file())
        {
            return packaged;
        }
        if cfg!(debug_assertions) {
            Self::development()
        } else {
            packaged
        }
    }
}

/// What [`deploy_systems`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Deployed {
    /// The copy in the tools folder is the shipped version.
    Current,
    /// The shipped version was copied.
    Copied,
}

/// The folder of the tool record and the folder with the tool's files.
fn tool_dirs(tools_dir: &Path) -> (PathBuf, PathBuf) {
    let dir = tools_dir.join(SYSTEMS);
    let files = dir.join("files");
    (dir, files)
}

fn manifest_version(dir: &Path) -> Option<String> {
    crate::manifest::Manifest::load(dir).ok()??.version
}

/// The record of the tool, read directly: an announcement of an older
/// installation of its own must not count.
fn record(dir: &Path) -> Option<Installed> {
    let text = std::fs::read_to_string(dir.join("tool.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether the copy in the tools folder is complete and the shipped version.
fn is_current(dir: &Path, files: &Path, version: &str) -> bool {
    let builtin = record(dir).is_some_and(|r| {
        matches!(r.entry.source, Source::Builtin) && r.version.as_deref() == Some(version)
    });
    builtin
        && manifest_version(files).as_deref() == Some(version)
        && PROGRAMS
            .iter()
            .all(|p| files.join(format!("{p}{EXE_SUFFIX}")).is_file())
}

/// Copies `from` to `to`; symbolic links are left out, never followed.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let ty = std::fs::symlink_metadata(from)?.file_type();
    if ty.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if ty.is_file() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Copies everything Systems needs into `staging`.
fn stage(shipped: &Shipped, staging: &Path) -> Result<(), String> {
    let fail = |what: &Path, e: std::io::Error| format!("{}: {e}", what.display());
    std::fs::create_dir_all(staging).map_err(|e| fail(staging, e))?;
    for name in FILES {
        let from = shipped.root.join(name);
        copy_tree(&from, &staging.join(name)).map_err(|e| fail(&from, e))?;
    }
    for name in WINDOWS_FILES {
        let from = shipped.root.join(name);
        if cfg!(windows) && std::fs::symlink_metadata(&from).is_ok() {
            copy_tree(&from, &staging.join(name)).map_err(|e| fail(&from, e))?;
        }
    }
    for program in PROGRAMS {
        let name = format!("{program}{EXE_SUFFIX}");
        let from = shipped.bin_dir.join(&name);
        if !std::fs::symlink_metadata(&from).is_ok_and(|m| m.is_file()) {
            return Err(format!("{} is missing", from.display()));
        }
        std::fs::copy(&from, staging.join(&name)).map_err(|e| fail(&from, e))?;
    }
    Ok(())
}

/// Puts the shipped Systems into `tools/systems/files` unless that is the
/// shipped version already, and writes its record. `stop` ends a running
/// service of the old copy first. On a failure the old copy stays as it was
/// and no half copy is left behind.
pub async fn deploy_systems<F, Fut>(
    shipped: &Shipped,
    tools_dir: &Path,
    stop: F,
) -> Result<Deployed, String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = ()>,
{
    let manifest = crate::manifest::Manifest::load(&shipped.root)?
        .ok_or_else(|| format!("{} has no tuxhub.toml", shipped.root.display()))?;
    let version = manifest
        .version
        .clone()
        .ok_or("the shipped tuxhub.toml has no version")?;
    let (dir, files) = tool_dirs(tools_dir);
    if is_current(&dir, &files, &version) {
        return Ok(Deployed::Current);
    }
    stop().await;
    let staging = dir.join("files.new");
    let old = dir.join("files.old");
    let _ = std::fs::remove_dir_all(&staging);
    if let Err(e) = stage(shipped, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("Systems could not be copied: {e}"));
    }
    let _ = std::fs::remove_dir_all(&old);
    let had_files = files.exists();
    if had_files && let Err(e) = std::fs::rename(&files, &old) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("Systems could not be replaced: {e}"));
    }
    if let Err(e) = std::fs::rename(&staging, &files) {
        if had_files {
            let _ = std::fs::rename(&old, &files);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("Systems could not be replaced: {e}"));
    }
    let _ = std::fs::remove_dir_all(&old);
    crate::tools::save(tools_dir, &builtin_record(&manifest, version))?;
    Ok(Deployed::Copied)
}

/// The record of Systems: shipped with tuxhub, never in the sidebar.
fn builtin_record(manifest: &crate::manifest::Manifest, version: String) -> Installed {
    let entry = Entry {
        id: SYSTEMS.into(),
        name: manifest.name.clone().unwrap_or_else(|| "Systems".into()),
        description: manifest.description.clone().unwrap_or_default(),
        icon: manifest.icon.clone(),
        category: Some("system".into()),
        repo: None,
        homepage: None,
        source: Source::Builtin,
        manifest: None,
        integration: None,
        translations: Default::default(),
        platforms: Vec::new(),
        sources: Default::default(),
        manifests: Default::default(),
    };
    let mut inst = Installed::new(entry);
    inst.version = Some(version);
    inst.pinned = false;
    inst
}

/// Tells Systems where the tuxhub program is; written at every start, as
/// the AppImage moves.
pub fn write_hub_exe(tools_dir: &Path, program: &Path) -> Result<(), String> {
    if !program.is_absolute() {
        return Err(format!("{} is not an absolute path", program.display()));
    }
    let (_, files) = tool_dirs(tools_dir);
    let path = files.join(HUB_EXE_FILE);
    if std::fs::read_to_string(&path).ok().as_deref() == Some(&*program.to_string_lossy()) {
        return Ok(());
    }
    std::fs::write(&path, program.to_string_lossy().as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The program that started tuxhub: the AppImage itself, not its mounted
/// copy, when it runs as one.
pub fn hub_program() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
        .or_else(|| std::env::current_exe().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture {
        root: PathBuf,
        shipped: Shipped,
        tools: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("tuxhub-builtin-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let shipped = Shipped::packaged(&root.join("resources"));
            ship(&shipped.root, "0.18.0");
            let tools = root.join("tools");
            std::fs::create_dir_all(&tools).unwrap();
            Self {
                root,
                shipped,
                tools,
            }
        }

        fn files(&self) -> PathBuf {
            self.tools.join("systems/files")
        }

        async fn deploy(&self, stops: &AtomicUsize) -> Result<Deployed, String> {
            deploy_systems(&self.shipped, &self.tools, || async {
                stops.fetch_add(1, Ordering::SeqCst);
            })
            .await
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            #[cfg(unix)]
            set_writable(&self.root);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    fn set_writable(dir: &Path) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
            for e in rd.flatten() {
                let _ = std::fs::set_permissions(e.path(), std::fs::Permissions::from_mode(0o755));
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    set_writable(&e.path());
                }
            }
        }
    }

    /// A shipped Systems of `version` in `dir`.
    fn ship(dir: &Path, version: &str) {
        for sub in ["ui", "assets", "drivers/it87"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(
            dir.join("tuxhub.toml"),
            format!(
                "id = \"systems\"\nname = \"Systems\"\nversion = \"{version}\"\nicon = \"assets/icon.svg\"\nbuiltin = true\nui = \"ui/index.html\"\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("ui/index.html"), version).unwrap();
        std::fs::write(dir.join("assets/icon.svg"), "<svg/>").unwrap();
        std::fs::write(dir.join("drivers/it87/Makefile"), "all:").unwrap();
        for p in PROGRAMS {
            std::fs::write(dir.join(format!("{p}{EXE_SUFFIX}")), version).unwrap();
        }
    }

    /// Randfall 1: the first start copies Systems and writes its record.
    #[tokio::test]
    async fn the_first_start_copies_systems() {
        let f = Fixture::new("first");
        let stops = AtomicUsize::new(0);
        assert_eq!(f.deploy(&stops).await, Ok(Deployed::Copied));
        assert_eq!(
            std::fs::read_to_string(f.files().join("ui/index.html")).unwrap(),
            "0.18.0"
        );
        assert!(f.files().join("drivers/it87/Makefile").is_file());
        for p in PROGRAMS {
            assert!(f.files().join(format!("{p}{EXE_SUFFIX}")).is_file());
        }
        let inst = crate::tools::load(&f.tools, SYSTEMS).unwrap();
        assert!(matches!(inst.entry.source, Source::Builtin));
        assert_eq!(inst.version.as_deref(), Some("0.18.0"));
        assert!(!inst.pinned);
        assert_eq!(inst.root_dir(&f.tools), Some(f.files()));
        assert!(!f.tools.join("systems/files.new").exists());
    }

    /// Randfall 2: the same version is not copied again and its service is
    /// not stopped.
    #[tokio::test]
    async fn the_same_version_is_left_alone() {
        let f = Fixture::new("same");
        let stops = AtomicUsize::new(0);
        f.deploy(&stops).await.unwrap();
        std::fs::write(f.files().join("ui/index.html"), "changed").unwrap();
        assert_eq!(f.deploy(&stops).await, Ok(Deployed::Current));
        assert_eq!(
            stops.load(Ordering::SeqCst),
            1,
            "stopped only for the first copy"
        );
        assert_eq!(
            std::fs::read_to_string(f.files().join("ui/index.html")).unwrap(),
            "changed"
        );
    }

    /// Randfall 3: Systems 0.6.0 from the workshop (its files below
    /// `files/tuxhub-systems`) is replaced; nothing else in the tool folder
    /// changes.
    #[tokio::test]
    async fn an_older_copy_from_the_workshop_is_replaced() {
        let f = Fixture::new("older");
        let old_root = f.files().join("tuxhub-systems");
        ship(&old_root, "0.6.0");
        let mut old = Installed::new(
            serde_json::from_value(serde_json::json!({
                "id": "systems",
                "name": "Systems",
                "repo": "SirSnolte/tuxhub-systems",
                "source": { "type": "github-release", "asset": "*x86_64-linux.tar.gz" },
            }))
            .unwrap(),
        );
        old.version = Some("v0.6.0".into());
        old.root = Some("tuxhub-systems".into());
        crate::tools::save(&f.tools, &old).unwrap();
        let stops = AtomicUsize::new(0);
        assert_eq!(f.deploy(&stops).await, Ok(Deployed::Copied));
        assert_eq!(
            stops.load(Ordering::SeqCst),
            1,
            "the old service stops first"
        );
        // The old folder is gone; on Linux the new program has that name now
        // (on Windows it is `tuxhub-systems.exe`).
        assert!(!old_root.is_dir(), "the old folder stays");
        assert_eq!(old_root.is_file(), cfg!(unix));
        assert_eq!(manifest_version(&f.files()).as_deref(), Some("0.18.0"));
        let inst = crate::tools::load(&f.tools, SYSTEMS).unwrap();
        assert!(matches!(inst.entry.source, Source::Builtin));
        assert!(!f.tools.join("systems/files.old").exists());
    }

    /// Randfall 4: a copy that fails in the middle leaves the old copy as it
    /// was and no half copy behind.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_copy_keeps_the_old_one() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: geteuid cannot fail.
        if unsafe { libc_geteuid() } == 0 {
            return; // root reads everything: the copy cannot fail here.
        }
        let f = Fixture::new("fails");
        let stops = AtomicUsize::new(0);
        f.deploy(&stops).await.unwrap();
        ship(&f.shipped.root, "0.18.1");
        let unreadable = f.shipped.root.join("ui/z-unreadable.js");
        std::fs::write(&unreadable, "x").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        let err = f.deploy(&stops).await.unwrap_err();
        assert!(err.contains("could not be copied"), "{err}");
        assert_eq!(manifest_version(&f.files()).as_deref(), Some("0.18.0"));
        assert_eq!(
            std::fs::read_to_string(f.files().join("ui/index.html")).unwrap(),
            "0.18.0"
        );
        assert!(!f.tools.join("systems/files.new").exists());
        assert_eq!(
            crate::tools::load(&f.tools, SYSTEMS)
                .unwrap()
                .version
                .as_deref(),
            Some("0.18.0")
        );

        // A tools folder that cannot be written: the same.
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644)).unwrap();
        let dir = f.tools.join("systems");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(f.deploy(&stops).await.is_err());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(manifest_version(&f.files()).as_deref(), Some("0.18.0"));
        assert!(!f.tools.join("systems/files.new").exists());
    }

    #[cfg(unix)]
    unsafe fn libc_geteuid() -> u32 {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        unsafe { geteuid() }
    }

    #[tokio::test]
    async fn a_missing_shipped_systems_changes_nothing() {
        let f = Fixture::new("missing");
        let stops = AtomicUsize::new(0);
        f.deploy(&stops).await.unwrap();
        std::fs::remove_file(f.shipped.root.join("tuxhub.toml")).unwrap();
        assert!(f.deploy(&stops).await.is_err());
        ship(&f.shipped.root, "0.18.1");
        std::fs::remove_file(f.shipped.root.join("tuxhub-systems-helper")).ok();
        std::fs::remove_file(
            f.shipped
                .root
                .join(format!("tuxhub-systems-helper{EXE_SUFFIX}")),
        )
        .ok();
        let err = f.deploy(&stops).await.unwrap_err();
        assert!(err.contains("is missing"), "{err}");
        assert_eq!(manifest_version(&f.files()).as_deref(), Some("0.18.0"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_in_the_shipped_folder_are_not_followed() {
        let f = Fixture::new("links");
        let secret = f.root.join("secret");
        std::fs::write(&secret, "secret").unwrap();
        std::os::unix::fs::symlink(&secret, f.shipped.root.join("ui/link.js")).unwrap();
        std::os::unix::fs::symlink(&f.root, f.shipped.root.join("assets/up")).unwrap();
        f.deploy(&AtomicUsize::new(0)).await.unwrap();
        assert!(std::fs::symlink_metadata(f.files().join("ui/link.js")).is_err());
        assert!(std::fs::symlink_metadata(f.files().join("assets/up")).is_err());
    }

    #[test]
    fn the_hub_program_is_left_for_systems() {
        let f = Fixture::new("hub-exe");
        std::fs::create_dir_all(f.files()).unwrap();
        let program = f.root.join("tuxhub.AppImage");
        write_hub_exe(&f.tools, &program).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.files().join(HUB_EXE_FILE)).unwrap(),
            program.to_string_lossy()
        );
        assert!(write_hub_exe(&f.tools, Path::new("tuxhub")).is_err());
    }

    /// The packages bring everything `deploy_systems` copies.
    #[test]
    fn the_package_configurations_bundle_all_of_systems() {
        for (file, exe, extra) in [
            (include_str!("../tauri.systems.conf.json"), "", &[][..]),
            (
                include_str!("../tauri.systems.windows.conf.json"),
                ".exe",
                &WINDOWS_FILES[..],
            ),
        ] {
            let conf: serde_json::Value = serde_json::from_str(file).unwrap();
            let targets: Vec<String> = conf["bundle"]["resources"]
                .as_object()
                .unwrap()
                .values()
                .map(|v| v.as_str().unwrap().trim_end_matches('/').to_string())
                .collect();
            let wanted = FILES
                .iter()
                .chain(extra)
                .map(|f| f.to_string())
                .chain(PROGRAMS.iter().map(|p| format!("{p}{exe}")));
            for name in wanted {
                assert!(
                    targets.contains(&format!("systems/{name}")),
                    "{name} in {targets:?}"
                );
            }
            assert!(
                conf["build"]["beforeBuildCommand"]
                    .as_str()
                    .unwrap()
                    .contains("cargo build --profile systems -p tuxhub-systems")
            );
        }
    }

    #[test]
    fn a_packaged_systems_wins_over_the_workspace() {
        let f = Fixture::new("find");
        let found = Shipped::find(Some(&f.root.join("resources"))).unwrap();
        assert_eq!(found.root, f.shipped.root);
        if cfg!(debug_assertions) {
            let dev = Shipped::find(Some(&f.root.join("none"))).unwrap();
            assert!(dev.root.ends_with("systems"));
            assert!(dev.root.join("tuxhub.toml").is_file());
        }
    }
}
