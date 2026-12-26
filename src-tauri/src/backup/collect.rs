//! What a backup holds and collecting it into a staging folder.
//!
//! Every installed tool and app becomes an item with groups:
//! - tools with `[backup] mode = "live"` describe and export their groups
//!   themselves over the live interface (`backup.describe`/`export`);
//! - apps and tools the backup registry knows get its `paths` or
//!   `socket-settings` groups; Flatpaks without an entry get their
//!   `config` and `data` folders;
//! - the hub itself has `settings` and `sidebar`, and the settings tuxhub
//!   keeps for a tool are the tool's group `hub-settings`;
//! - folders the user added are groups `custom-<n>`.
//!
//! The files land in `staging/items/<key>/<group>/`.

use super::format::{self, Group, Install, Item, Kind, LinuxInstall, Method};
use super::paths::{self, Root, RootPath, Roots};
use super::registry::{AppMap, BackupRegistry, Match, RegistryGroup};
use super::{BackupError, Result};
use crate::manifest::Manifest as ToolManifest;
use crate::tools::{Installation, Installed, PackageFormat, Source};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::Path;
use std::time::Duration;

/// Time a tool has to describe its groups.
pub const DESCRIBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Time a tool has to export or import its groups.
pub const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
/// Files of the hub's own groups.
pub const HUB_SETTINGS_FILES: [&str; 2] = ["hub.json", "backup.json"];
pub const SIDEBAR_FILE: &str = "sidebar.json";
/// Folder of the tool records inside the hub's `sidebar` group.
pub const RECORDS: &str = "records";
/// Largest answer of `settings.get` that is stored.
const MAX_SOCKET_SETTINGS: usize = 4 * 1024 * 1024;
const MAX_TOOL_GROUPS: usize = 32;

/// The live interface of the tools, as the backup uses it.
pub trait ToolLink: Sync {
    /// Sends `method` to tool `id`; tuxhub starts the tool's service first
    /// when it can.
    fn call(
        &self,
        id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> impl Future<Output = Result<Value>> + Send;
}

/// Where the files of a group come from.
#[derive(Debug, Clone, PartialEq)]
pub enum Fetch {
    /// The tool exports the group itself.
    Live { tool: String },
    Paths {
        paths: Vec<RootPath>,
        exclude: Vec<String>,
        flatpak: Option<String>,
    },
    /// All values of `settings.get`, as `settings.json`.
    Socket {
        tool: String,
        skip_keys: Vec<String>,
    },
    /// The records of the installed tools and apps (`tool.json`).
    Records,
}

/// An item that can go into a backup, with how to fetch each group.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub item: Item,
    pub fetch: BTreeMap<String, Fetch>,
}

/// A tool or app as the backup sees it.
pub struct Tool<'a> {
    pub inst: &'a Installed,
    pub manifest: ToolManifest,
}

pub struct Ctx<'a, L> {
    pub roots: &'a Roots,
    pub tools: Vec<Tool<'a>>,
    /// Ids of the workshop entries.
    pub workshop: &'a BTreeSet<String>,
    pub registry: &'a BackupRegistry,
    pub app_map: &'a AppMap,
    /// Item key -> folders the user added (`{home}/…`).
    pub custom: &'a BTreeMap<String, Vec<String>>,
    pub link: &'a L,
    pub locale: &'a str,
}

fn texts(en: &str, de: &str) -> BTreeMap<String, String> {
    [
        ("en".to_string(), en.to_string()),
        ("de".to_string(), de.to_string()),
    ]
    .into()
}

fn group(id: &str, label: BTreeMap<String, String>, method: Method, portable: bool) -> Group {
    Group {
        id: id.into(),
        label,
        description: BTreeMap::new(),
        method,
        portable,
        default: true,
        files: 0,
        bytes: 0,
        error: None,
        paths: vec![],
    }
}

/// The label of a group tuxhub names itself, or of a tool's group that can
/// start programs.
pub fn own_label(kind: Kind, id: &str) -> Option<BTreeMap<String, String>> {
    Some(match (kind, id) {
        (Kind::Hub, "settings") => texts(
            "Hub settings and backup plan",
            "Hub-Einstellungen und Backup-Plan",
        ),
        (Kind::Hub, "sidebar") => texts("Sidebar and app choices", "Seitenleiste und App-Auswahl"),
        (_, "hub-settings") => texts("Settings in tuxhub", "Einstellungen in tuxhub"),
        (Kind::Tool, "scripts") => texts("Scripts", "Skripte"),
        (Kind::Tool, "automations") => texts("Automations", "Automationen"),
        (Kind::Tool, "programs") => texts("Programs", "Programme"),
        (Kind::Tool, "plugins") => texts("Plugins", "Plugins"),
        (Kind::App, "config") => texts("Settings", "Einstellungen"),
        (Kind::App, "data") => texts("App data", "App-Daten"),
        _ => return None,
    })
}

fn hub_path(rel: &str) -> RootPath {
    RootPath {
        root: Root::Hub,
        rel: rel.into(),
    }
}

/// The item key of an installed tool or app, `None` for apps tuxhub cannot
/// name stably.
pub fn item_key(inst: &Installed) -> Option<String> {
    let key = if !inst.adopted {
        format!("tool.{}", inst.entry.id)
    } else {
        match &inst.entry.source {
            Source::Flatpak { flatpak_id, .. } => format!("app.flatpak.{flatpak_id}"),
            Source::DistroPackage { package, .. } | Source::SystemPackage { package, .. } => {
                format!("app.package.{package}")
            }
            Source::Launcher { desktop_id, .. } => format!("app.desktop.{desktop_id}"),
            _ => format!("tool.{}", inst.entry.id),
        }
    };
    format::valid_key(&key).then_some(key)
}

/// How an item is installed again, on this and on the other system.
pub fn install_of(inst: &Installed, workshop: &BTreeSet<String>, app_map: &AppMap) -> Install {
    let mut install = Install::default();
    if !inst.adopted && workshop.contains(&inst.entry.id) {
        install.workshop = Some(inst.entry.id.clone());
        // The workshop installs it; the Flatpak id says where its
        // `{flatpak}` folders go.
        if let Source::Flatpak { flatpak_id, .. } = &inst.entry.source
            && format::valid_package(flatpak_id)
        {
            install.linux = Some(LinuxInstall {
                flatpak: Some(flatpak_id.clone()),
                ..Default::default()
            });
        }
        return install;
    }
    let linux = match &inst.entry.source {
        Source::Flatpak { flatpak_id, remote } => Some(LinuxInstall {
            flatpak: Some(flatpak_id.clone()),
            remote: Some(remote.clone()),
            scope: Some(
                match inst.installation {
                    Installation::User => "user",
                    Installation::System => "system",
                }
                .into(),
            ),
            ..Default::default()
        }),
        Source::DistroPackage {
            package, manager, ..
        } => Some(LinuxInstall {
            package: Some(package.clone()),
            manager: Some(
                match manager {
                    PackageFormat::Rpm => "rpm",
                    PackageFormat::Deb => "deb",
                }
                .into(),
            ),
            ..Default::default()
        }),
        Source::Launcher { desktop_id, .. } => Some(LinuxInstall {
            desktop_id: Some(desktop_id.clone()),
            ..Default::default()
        }),
        _ => None,
    }
    .filter(|l| {
        [&l.flatpak, &l.remote, &l.package, &l.desktop_id]
            .iter()
            .all(|v| v.as_deref().is_none_or(format::valid_package))
    });
    if let Some(l) = &linux {
        install.windows = app_map.windows_for(l);
    }
    install.linux = linux;
    install
}

/// The registry's view of an installed item.
fn registry_match(inst: &Installed) -> Match {
    let mut m = Match {
        tool: (!inst.adopted).then(|| inst.entry.id.clone()),
        ..Default::default()
    };
    match &inst.entry.source {
        Source::Flatpak { flatpak_id, .. } => m.flatpak = Some(flatpak_id.clone()),
        Source::DistroPackage { package, .. } | Source::SystemPackage { package, .. } => {
            m.package = Some(package.clone())
        }
        Source::Launcher { desktop_id, .. } => m.desktop_id = Some(desktop_id.clone()),
        _ => {}
    }
    m
}

fn flatpak_id(inst: &Installed) -> Option<String> {
    match &inst.entry.source {
        Source::Flatpak { flatpak_id, .. } => Some(flatpak_id.clone()),
        _ => None,
    }
}

/// Size of the files of a `paths` group.
fn measure(
    roots: &Roots,
    paths: &[RootPath],
    exclude: &[String],
    flatpak: Option<&str>,
) -> (u64, u64) {
    let (mut files, mut bytes) = (0, 0);
    for p in paths {
        if let Some(start) = roots.resolve(p, flatpak)
            && let Ok(found) = paths::walk(&start, &p.rel, exclude)
        {
            files += found.len() as u64;
            bytes += found.iter().map(|f| f.bytes).sum::<u64>();
        }
    }
    (files, bytes)
}

/// The groups of a tool as it describes them; checked like any other
/// answer of a tool.
fn parse_describe(v: &Value) -> Result<Vec<Group>> {
    let bad = |m: &str| BackupError::new("backup.invalid-answer", m);
    let list = v
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("backup.describe: `groups` is missing"))?;
    if list.len() > MAX_TOOL_GROUPS {
        return Err(bad("backup.describe: too many groups"));
    }
    let mut out: Vec<Group> = vec![];
    for g in list {
        let id = g.get("id").and_then(Value::as_str).unwrap_or_default();
        // The hub's own names: a second group of that name spoils the backup.
        let reserved = id == "hub-settings" || id.starts_with("custom-");
        if !format::valid_group_id(id) || reserved || out.iter().any(|o| o.id == id) {
            return Err(bad("backup.describe: invalid group id"));
        }
        let text = |k: &str, max: usize| {
            g.get(k)
                .and_then(Value::as_str)
                .map(|s| s.chars().take(max).collect::<String>())
        };
        let mut grp = group(id, BTreeMap::new(), Method::Live, false);
        // The tool answers in the requested language; it is stored as such.
        if let Some(l) = text("label", 120) {
            grp.label.insert("en".into(), l);
        }
        if let Some(d) = text("description", 500) {
            grp.description.insert("en".into(), d);
        }
        grp.default = g.get("default").and_then(Value::as_bool).unwrap_or(true);
        grp.portable = g.get("portable").and_then(Value::as_bool).unwrap_or(false);
        out.push(grp);
    }
    Ok(out)
}

fn error_text(e: &BackupError) -> String {
    e.message.chars().take(300).collect()
}

/// The hub's own item.
fn hub_candidate(roots: &Roots) -> Candidate {
    let settings: Vec<RootPath> = HUB_SETTINGS_FILES.iter().map(|f| hub_path(f)).collect();
    let mut item = Item {
        key: "hub".into(),
        kind: Kind::Hub,
        name: "tuxhub".into(),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        install: Install::default(),
        platforms: vec![],
        groups: vec![
            group(
                "settings",
                own_label(Kind::Hub, "settings").unwrap_or_default(),
                Method::Paths,
                true,
            ),
            group(
                "sidebar",
                own_label(Kind::Hub, "sidebar").unwrap_or_default(),
                Method::Paths,
                true,
            ),
        ],
        error: None,
    };
    let (f, b) = measure(roots, &settings, &[], None);
    item.groups[0].files = f;
    item.groups[0].bytes = b;
    let mut fetch = BTreeMap::new();
    fetch.insert(
        "settings".into(),
        Fetch::Paths {
            paths: settings,
            exclude: vec![],
            flatpak: None,
        },
    );
    fetch.insert("sidebar".into(), Fetch::Records);
    Candidate { item, fetch }
}

/// Everything that can go into a backup, with sizes where tuxhub knows them.
pub async fn candidates<L: ToolLink>(ctx: &Ctx<'_, L>) -> Vec<Candidate> {
    let mut out = vec![hub_candidate(ctx.roots)];
    for t in &ctx.tools {
        let Some(key) = item_key(t.inst) else {
            continue;
        };
        if out.iter().any(|c| c.item.key == key) {
            continue;
        }
        let inst = t.inst;
        let mut item = Item {
            key: key.clone(),
            kind: if key.starts_with("tool.") {
                Kind::Tool
            } else {
                Kind::App
            },
            name: inst.entry.name.chars().take(120).collect(),
            version: inst.version.clone().filter(|v| {
                !v.is_empty()
                    && v.len() <= 64
                    && v.chars()
                        .all(|c| c.is_ascii_alphanumeric() || ".+-_~".contains(c))
            }),
            install: install_of(inst, ctx.workshop, ctx.app_map),
            platforms: inst
                .entry
                .listed_platforms()
                .iter()
                .map(|p| p.to_string().to_lowercase())
                .collect(),
            groups: vec![],
            error: None,
        };
        if item.kind == Kind::App {
            item.platforms.clear();
        }
        let mut fetch = BTreeMap::new();
        let id = inst.entry.id.clone();
        if t.manifest.backup_live() {
            let answer = ctx
                .link
                .call(
                    &id,
                    "backup.describe",
                    json!({ "locale": ctx.locale }),
                    DESCRIBE_TIMEOUT,
                )
                .await
                .and_then(|v| parse_describe(&v));
            match answer {
                Ok(groups) => {
                    for g in groups {
                        fetch.insert(g.id.clone(), Fetch::Live { tool: id.clone() });
                        item.groups.push(g);
                    }
                }
                Err(e) => item.error = Some(error_text(&e)),
            }
        } else if let Some(groups) = ctx.registry.groups_for(&registry_match(inst)) {
            for rg in groups {
                add_registry_group(ctx.roots, &mut item, &mut fetch, rg, inst);
            }
        } else if flatpak_id(inst).is_some() {
            for gid in ["config", "data"] {
                let rg = RegistryGroup {
                    id: gid.into(),
                    label: own_label(Kind::App, gid).unwrap_or_default(),
                    description: BTreeMap::new(),
                    method: Method::Paths,
                    paths: vec![format!("{{flatpak}}/{gid}")],
                    exclude: vec![],
                    portable: false,
                    default: true,
                    skip_keys: vec![],
                };
                add_registry_group(ctx.roots, &mut item, &mut fetch, &rg, inst);
            }
        }
        // Settings tuxhub keeps for the tool (level 2 forms).
        let own = format!("settings/{id}.json");
        if ctx
            .roots
            .hub
            .as_ref()
            .is_some_and(|h| h.join(&own).is_file())
        {
            let paths = vec![hub_path(&own)];
            let mut g = group(
                "hub-settings",
                own_label(item.kind, "hub-settings").unwrap_or_default(),
                Method::Paths,
                true,
            );
            (g.files, g.bytes) = measure(ctx.roots, &paths, &[], None);
            item.groups.push(g);
            fetch.insert(
                "hub-settings".into(),
                Fetch::Paths {
                    paths,
                    exclude: vec![],
                    flatpak: None,
                },
            );
        }
        // Folders the user added.
        for (n, folder) in ctx.custom.get(&key).into_iter().flatten().enumerate() {
            let Some(p) = RootPath::parse(folder) else {
                continue;
            };
            let gid = format!("custom-{}", n + 1);
            let name = p.rel.rsplit('/').next().unwrap_or_default().to_string();
            let mut g = group(&gid, texts(&name, &name), Method::Paths, false);
            g.paths = vec![folder.clone()];
            let paths = vec![p];
            (g.files, g.bytes) = measure(ctx.roots, &paths, &[], None);
            item.groups.push(g);
            fetch.insert(
                gid,
                Fetch::Paths {
                    paths,
                    exclude: vec![],
                    flatpak: None,
                },
            );
        }
        out.push(Candidate { item, fetch });
    }
    out
}

fn add_registry_group(
    roots: &Roots,
    item: &mut Item,
    fetch: &mut BTreeMap<String, Fetch>,
    rg: &RegistryGroup,
    inst: &Installed,
) {
    let mut g = group(&rg.id, rg.label.clone(), rg.method, rg.portable);
    g.description = rg.description.clone();
    g.default = rg.default;
    if rg.method == Method::Paths {
        g.paths = rg.paths.clone();
    }
    let f = match rg.method {
        Method::SocketSettings => Fetch::Socket {
            tool: inst.entry.id.clone(),
            skip_keys: rg.skip_keys.clone(),
        },
        _ => {
            let paths = rg.root_paths();
            let flatpak = flatpak_id(inst);
            (g.files, g.bytes) = measure(roots, &paths, &rg.exclude, flatpak.as_deref());
            Fetch::Paths {
                paths,
                exclude: rg.exclude.clone(),
                flatpak,
            }
        }
    };
    fetch.insert(rg.id.clone(), f);
    item.groups.push(g);
}

/// What the user chose: item key -> group ids. A key with no groups still
/// installs the item again.
pub type Selection = BTreeMap<String, BTreeSet<String>>;

/// The default choice: every item, every group that is on by default.
pub fn default_selection(candidates: &[Candidate]) -> Selection {
    candidates
        .iter()
        .map(|c| {
            (
                c.item.key.clone(),
                c.item
                    .groups
                    .iter()
                    .filter(|g| g.default && g.error.is_none())
                    .map(|g| g.id.clone())
                    .collect(),
            )
        })
        .collect()
}

/// Copies the chosen groups into `staging/items/…` and returns the items of
/// the manifest. A group that fails keeps its error and no files; the
/// backup goes on.
pub async fn collect<L: ToolLink>(
    ctx: &Ctx<'_, L>,
    candidates: Vec<Candidate>,
    selection: &Selection,
    staging: &Path,
) -> Result<Vec<Item>> {
    let items_dir = staging.join(format::ITEMS);
    std::fs::create_dir_all(&items_dir).map_err(BackupError::io)?;
    let mut out = vec![];
    let mut room = Room::new(super::archive::LIMITS);
    for c in candidates {
        let Some(chosen) = selection.get(&c.item.key) else {
            continue;
        };
        let mut item = c.item;
        let key = item.key.clone();
        item.groups.retain(|g| chosen.contains(&g.id));

        // Live groups of one tool go out in one export.
        let live: Vec<String> = item
            .groups
            .iter()
            .filter(|g| matches!(c.fetch.get(&g.id), Some(Fetch::Live { .. })))
            .map(|g| g.id.clone())
            .collect();
        if let Some(Fetch::Live { tool }) = live.first().and_then(|g| c.fetch.get(g)) {
            let dir = items_dir.join(&key);
            let result = export_live(ctx.link, tool, &dir, &live).await;
            match result {
                Ok(version) => {
                    if version.is_some() {
                        item.version = version;
                    }
                }
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    for g in item.groups.iter_mut().filter(|g| live.contains(&g.id)) {
                        g.error = Some(error_text(&e));
                    }
                }
            }
        }
        for g in item.groups.iter_mut() {
            let gdir = items_dir.join(&key).join(&g.id);
            let result = match c.fetch.get(&g.id) {
                Some(Fetch::Live { .. }) => Ok(()),
                Some(Fetch::Paths {
                    paths,
                    exclude,
                    flatpak,
                }) => copy_paths(ctx.roots, paths, exclude, flatpak.as_deref(), &gdir, &room),
                Some(Fetch::Socket { tool, skip_keys }) => {
                    socket_settings(ctx.link, tool, skip_keys, &gdir).await
                }
                Some(Fetch::Records) => copy_records(ctx, &gdir),
                None => Err(BackupError::new("backup.unknown-group", "unknown group")),
            };
            let prefix = format!("{}/{key}/{}", format::ITEMS, g.id);
            let result = result.and_then(|()| room.take(&prefix, &paths::walk(&gdir, "", &[])?));
            if let Err(e) = result {
                let _ = std::fs::remove_dir_all(&gdir);
                g.error = Some(error_text(&e));
            }
            if g.error.is_none() {
                let found = paths::walk(&gdir, "", &[])?;
                g.files = found.len() as u64;
                g.bytes = found.iter().map(|f| f.bytes).sum();
            } else {
                g.files = 0;
                g.bytes = 0;
            }
        }
        if item.error.is_none() && item.groups.iter().any(|g| g.error.is_some()) {
            item.error = Some("some settings could not be backed up".into());
        }
        out.push(item);
    }
    Ok(out)
}

/// Asks the tool to export `groups` into the empty folder `dir` (0700) and
/// checks that it wrote nothing else.
async fn export_live<L: ToolLink>(
    link: &L,
    tool: &str,
    dir: &Path,
    groups: &[String],
) -> Result<Option<String>> {
    super::archive::create_private_dir(dir)?;
    let abs = dir
        .to_str()
        .ok_or_else(|| BackupError::new("backup.io", "the folder name is not UTF-8"))?;
    let answer = link
        .call(
            tool,
            "backup.export",
            json!({ "dir": abs, "groups": groups }),
            TRANSFER_TIMEOUT,
        )
        .await?;
    check_tool_output(dir, groups)?;
    Ok(answer
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 64
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".+-_~".contains(c))
        })
        .map(str::to_string))
}

/// A tool may write only folders `<group>/` of the requested groups, with
/// regular files and folders inside.
pub fn check_tool_output(dir: &Path, groups: &[String]) -> Result<()> {
    let bad = |m: String| Err(BackupError::new("backup.invalid-export", m));
    for entry in std::fs::read_dir(dir).map_err(BackupError::io)? {
        let entry = entry.map_err(BackupError::io)?;
        let name = entry.file_name().to_string_lossy().to_string();
        let ty = entry.file_type().map_err(BackupError::io)?;
        if !ty.is_dir() || !groups.contains(&name) {
            return bad(format!(
                "the tool wrote {name:?}, which is no requested group"
            ));
        }
        let mut stack = vec![entry.path()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).map_err(BackupError::io)? {
                let e = e.map_err(BackupError::io)?;
                let ty = e.file_type().map_err(BackupError::io)?;
                if ty.is_dir() {
                    stack.push(e.path());
                } else if !ty.is_file() || e.file_name().to_str().is_none() {
                    return bad("the tool wrote a link or a special file".into());
                }
            }
        }
    }
    Ok(())
}

/// What still fits into the archive. A group that does not fit, or holds a
/// name the archive cannot store, fails alone instead of the whole backup.
struct Room {
    limits: super::archive::Limits,
    /// Left for the list of files in the manifest.
    listing: u64,
}

impl Room {
    fn new(limits: super::archive::Limits) -> Self {
        Self {
            // A part stays free for the manifest itself and the hub.
            listing: format::MAX_MANIFEST * 3 / 4,
            limits: super::archive::Limits {
                entries: limits.entries - 10,
                ..limits
            },
        }
    }

    /// Whether `files` fit below `prefix`: bytes, count, size of the listing.
    fn check(&self, prefix: &str, files: &[paths::Found]) -> Result<(u64, u64, u64)> {
        let too_large = |m: &str| BackupError::new("backup.too-large", m);
        let mut bytes = 0u64;
        let mut listing = 0;
        for f in files {
            let path = format!("{prefix}/{}", f.rel);
            if format::split_item_path(&path).is_none() {
                let name: String = f.rel.chars().take(80).collect();
                return Err(BackupError::new(
                    "backup.unsafe-path",
                    format!("the file name {name:?} cannot be stored"),
                ));
            }
            if f.bytes > self.limits.file {
                return Err(too_large("a file is too large"));
            }
            bytes = bytes.saturating_add(f.bytes);
            // Quotes, checksum and indentation around the name.
            listing += serde_json::to_string(&path).map_or(0, |s| s.len()) as u64 + 85;
        }
        let count = files.len() as u64;
        if bytes > self.limits.total || count > self.limits.entries || listing > self.listing {
            return Err(too_large("the files are too large or too many"));
        }
        Ok((bytes, count, listing))
    }

    fn take(&mut self, prefix: &str, files: &[paths::Found]) -> Result<()> {
        let (bytes, count, listing) = self.check(prefix, files)?;
        self.limits.total -= bytes;
        self.limits.entries -= count;
        self.listing -= listing;
        Ok(())
    }
}

fn copy_paths(
    roots: &Roots,
    list: &[RootPath],
    exclude: &[String],
    flatpak: Option<&str>,
    gdir: &Path,
    room: &Room,
) -> Result<()> {
    for p in list {
        let (Some(start), Some(root)) = (roots.resolve(p, flatpak), roots.base(p.root, flatpak))
        else {
            continue;
        };
        let found = paths::walk(&start, &p.rel, exclude)?;
        // Before gigabytes are copied for nothing.
        room.check(&format!("{}/hub/x", format::ITEMS), &found)?;
        let single = std::fs::symlink_metadata(&start).is_ok_and(|m| m.is_file());
        let base = gdir.join(p.archive_dir());
        for f in found {
            // A single file is stored under its own name next to the folder
            // of its parent.
            let (target, rel) = if single {
                (base.clone(), p.rel.clone())
            } else {
                let rel = [p.rel.as_str(), f.rel.as_str()];
                (
                    base.join(&f.rel),
                    rel.join("/").trim_start_matches('/').to_string(),
                )
            };
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(BackupError::io)?;
            }
            paths::copy_from(&root, &rel, &target)?;
        }
    }
    Ok(())
}

async fn socket_settings<L: ToolLink>(
    link: &L,
    tool: &str,
    skip: &[String],
    gdir: &Path,
) -> Result<()> {
    let answer = link
        .call(tool, "settings.get", json!({}), DESCRIBE_TIMEOUT)
        .await?;
    let Some(Value::Object(mut values)) = answer.get("values").cloned() else {
        return Err(BackupError::new(
            "backup.invalid-answer",
            "settings.get: `values` is missing",
        ));
    };
    for k in skip {
        values.remove(k);
    }
    let bytes = serde_json::to_vec_pretty(&json!({ "values": values })).expect("serializes");
    if bytes.len() > MAX_SOCKET_SETTINGS {
        return Err(BackupError::new(
            "backup.too-large",
            "the settings are larger than 4 MiB",
        ));
    }
    std::fs::create_dir_all(gdir).map_err(BackupError::io)?;
    std::fs::write(gdir.join(SOCKET_FILE), bytes).map_err(BackupError::io)
}

/// File of a `socket-settings` group.
pub const SOCKET_FILE: &str = "settings.json";

/// The sidebar order and the records of every installed item.
fn copy_records<L>(ctx: &Ctx<'_, L>, gdir: &Path) -> Result<()> {
    let hub_dir = gdir.join(Root::Hub.name());
    std::fs::create_dir_all(&hub_dir).map_err(BackupError::io)?;
    if let Some(h) = &ctx.roots.hub {
        let sidebar = h.join(SIDEBAR_FILE);
        if sidebar.is_file() {
            std::fs::copy(&sidebar, hub_dir.join(SIDEBAR_FILE)).map_err(BackupError::io)?;
        }
    }
    let records = gdir.join(RECORDS);
    std::fs::create_dir_all(&records).map_err(BackupError::io)?;
    for t in &ctx.tools {
        let Some(key) = item_key(t.inst) else {
            continue;
        };
        let json = serde_json::to_vec_pretty(t.inst).expect("record serializes");
        std::fs::write(records.join(format!("{key}.json")), json).map_err(BackupError::io)?;
    }
    Ok(())
}

/// Where a file the hub writes belongs (checked by a test, so no file is
/// forgotten).
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubFile {
    /// Item key pattern (`hub` or `<tool>`) and group.
    Group(String, &'static str),
    /// Not backed up, and why.
    Local(&'static str),
}

/// Files below tuxhub's configuration folder.
#[cfg(test)]
pub fn classify_config(rel: &str) -> Option<HubFile> {
    use HubFile::*;
    Some(match rel {
        "hub.json" | "backup.json" => Group("hub".into(), "settings"),
        "sidebar.json" => Group("hub".into(), "sidebar"),
        "version" => Local("the running version, written at every start"),
        "backup-status.json" => Local("the state of this computer's backups"),
        r if r.ends_with(".tmp") => Local("written and renamed at once"),
        r => {
            let name = r.strip_prefix("settings/")?;
            if name.ends_with(".shortcuts.json") {
                Local("hotkeys the tool reports again at runtime")
            } else {
                let id = name.strip_suffix(".json")?;
                crate::manifest::valid_id(id).then_some(())?;
                Group(id.into(), "hub-settings")
            }
        }
    })
}

/// Files below tuxhub's data folder.
#[cfg(test)]
pub fn classify_data(rel: &str) -> Option<HubFile> {
    use HubFile::*;
    if rel.starts_with("embed/") {
        return Some(Local("sessions of apps shown inside tuxhub"));
    }
    if rel.starts_with("backups/") {
        return Some(Local(
            "backups taken before a restore when no folder is set",
        ));
    }
    let rest = rel.strip_prefix("tools/")?;
    let (id, file) = rest.split_once('/')?;
    crate::manifest::valid_id(id).then_some(())?;
    Some(if file == "tool.json" {
        Group("hub".into(), "sidebar")
    } else {
        Local("program files, installed again from their source")
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::backup::archive::tests::temp;
    use crate::tools::Entry;
    use std::sync::Mutex;

    /// Path and content of files a fake tool writes.
    pub(crate) type Files = Vec<(String, Vec<u8>)>;

    /// Tools that answer from a table; `export` writes `<group>/data.json`.
    #[derive(Default)]
    pub(crate) struct FakeLink {
        pub answers: Mutex<BTreeMap<(String, String), Result<Value>>>,
        pub calls: Mutex<Vec<(String, String, Value)>>,
        /// Files a tool writes on export, relative to `dir`.
        pub writes: Mutex<BTreeMap<String, Files>>,
    }

    impl FakeLink {
        pub fn answer(&self, tool: &str, method: &str, v: Result<Value>) {
            self.answers
                .lock()
                .unwrap()
                .insert((tool.into(), method.into()), v);
        }
    }

    impl ToolLink for FakeLink {
        fn call(
            &self,
            id: &str,
            method: &str,
            params: Value,
            _t: Duration,
        ) -> impl Future<Output = Result<Value>> + Send {
            self.calls
                .lock()
                .unwrap()
                .push((id.into(), method.into(), params.clone()));
            if method == "backup.export"
                && let Some(files) = self.writes.lock().unwrap().get(id)
            {
                let dir = Path::new(params["dir"].as_str().unwrap());
                for (rel, data) in files {
                    let p = dir.join(rel);
                    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                    std::fs::write(p, data).unwrap();
                }
            }
            let r = self
                .answers
                .lock()
                .unwrap()
                .get(&(id.to_string(), method.to_string()))
                .cloned()
                .unwrap_or_else(|| {
                    Err(BackupError::new(
                        "not-running",
                        "the application is not running",
                    ))
                });
            async move { r }
        }
    }

    pub(crate) fn entry(id: &str, source: Source) -> Entry {
        serde_json::from_value(json!({ "id": id, "name": id, "source": source })).unwrap()
    }

    pub(crate) fn installed(id: &str, source: Source, adopted: bool) -> Installed {
        let mut i = Installed::new(entry(id, source));
        i.adopted = adopted;
        i
    }

    pub(crate) fn roots(dir: &Path) -> Roots {
        Roots {
            config: dir.join("cfg"),
            data: dir.join("dat"),
            home: dir.join("home"),
            flatpak: Some(dir.join("home/.var/app")),
            hub: Some(dir.join("cfg/tuxhub")),
        }
    }

    pub(crate) fn live_manifest() -> ToolManifest {
        toml::from_str("live = true\n[backup]\nmode = \"live\"").unwrap()
    }

    fn write(path: &Path, data: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    struct World {
        dir: std::path::PathBuf,
        roots: Roots,
        installed: Vec<Installed>,
        workshop: BTreeSet<String>,
        registry: BackupRegistry,
        app_map: AppMap,
        custom: BTreeMap<String, Vec<String>>,
        link: FakeLink,
    }

    impl World {
        fn new(name: &str) -> Self {
            let dir = temp(name);
            let roots = roots(&dir);
            let installed = vec![
                installed(
                    "push-to-mute",
                    Source::GithubRelease {
                        asset: "*.tar.gz".into(),
                    },
                    false,
                ),
                installed(
                    "fliq",
                    Source::SystemPackage {
                        package: "fliq".into(),
                        rpm: None,
                        deb: None,
                        command: "/usr/bin/fliq".into(),
                    },
                    false,
                ),
                installed(
                    "local.discord",
                    Source::Flatpak {
                        flatpak_id: "com.discordapp.Discord".into(),
                        remote: "flathub".into(),
                    },
                    true,
                ),
                installed(
                    "local.steam",
                    Source::Launcher {
                        desktop_id: "steam.desktop".into(),
                        command: vec!["/usr/bin/steam".into()],
                    },
                    true,
                ),
            ];
            let workshop = ["push-to-mute", "fliq"].map(String::from).into();
            let registry = BackupRegistry::parse(
                r#"{"apps":[{"match":{"tool":"fliq"},"groups":[{"id":"settings","method":"socket-settings","portable":true,"skip_keys":["weatherReport"]}]}]}"#,
            )
            .unwrap();
            let app_map = AppMap::parse(r#"{"apps":[{"flatpak":"com.discordapp.Discord","winget":"Discord.Discord"},{"desktop_id":"steam.desktop","winget":"Valve.Steam"}]}"#).unwrap();
            let link = FakeLink::default();
            link.answer(
                "push-to-mute",
                "backup.describe",
                Ok(json!({"groups":[{"id":"settings","label":"Settings","portable":true},{"id":"apps","label":"Apps","default":true,"portable":true}]})),
            );
            link.answer(
                "push-to-mute",
                "backup.export",
                Ok(json!({"version":"0.5.0","groups":[]})),
            );
            link.writes.lock().unwrap().insert(
                "push-to-mute".into(),
                vec![
                    ("settings/config.json".into(), b"{\"delay\":1}".to_vec()),
                    ("apps/apps.json".into(), b"[]".to_vec()),
                ],
            );
            link.answer("fliq", "settings.get", Ok(json!({"values":{"clockScale":2,"weatherReport":{"big":true}},"version":"2.2.0"})));
            // Discord's Flatpak folders.
            write(
                &dir.join("home/.var/app/com.discordapp.Discord/config/discord/settings.json"),
                b"{}",
            );
            write(
                &dir.join("home/.var/app/com.discordapp.Discord/data/x.bin"),
                b"12345",
            );
            write(
                &dir.join("home/.var/app/com.discordapp.Discord/cache/big"),
                b"cache",
            );
            // Hub files.
            write(&dir.join("cfg/tuxhub/hub.json"), b"{\"autostart\":true}");
            write(
                &dir.join("cfg/tuxhub/sidebar.json"),
                b"{\"order\":[\"fliq\"]}",
            );
            write(&dir.join("home/Games/saves/s1"), b"save");
            let custom = [(
                "app.desktop.steam.desktop".to_string(),
                vec!["{home}/Games/saves".to_string()],
            )]
            .into();
            Self {
                dir,
                roots,
                installed,
                workshop,
                registry,
                app_map,
                custom,
                link,
            }
        }

        fn ctx(&self) -> Ctx<'_, FakeLink> {
            Ctx {
                roots: &self.roots,
                tools: self
                    .installed
                    .iter()
                    .map(|inst| Tool {
                        inst,
                        manifest: if inst.entry.id == "push-to-mute" {
                            live_manifest()
                        } else {
                            ToolManifest::default()
                        },
                    })
                    .collect(),
                workshop: &self.workshop,
                registry: &self.registry,
                app_map: &self.app_map,
                custom: &self.custom,
                link: &self.link,
                locale: "de",
            }
        }
    }

    fn keys(c: &[Candidate]) -> Vec<String> {
        c.iter().map(|c| c.item.key.clone()).collect()
    }

    #[tokio::test]
    async fn candidates_cover_hub_tools_and_apps() {
        let w = World::new("candidates");
        let c = candidates(&w.ctx()).await;
        assert_eq!(
            keys(&c),
            [
                "hub",
                "tool.push-to-mute",
                "tool.fliq",
                "app.flatpak.com.discordapp.Discord",
                "app.desktop.steam.desktop"
            ]
        );
        let ptm = &c[1].item;
        assert_eq!(ptm.install.workshop.as_deref(), Some("push-to-mute"));
        assert_eq!(
            ptm.groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            ["settings", "apps"]
        );
        assert_eq!(ptm.groups[0].method, Method::Live);
        // The tool was asked in the user's language.
        assert!(
            w.link
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(t, m, p)| t == "push-to-mute"
                    && m == "backup.describe"
                    && p["locale"] == "de")
        );
        assert_eq!(c[2].item.groups[0].method, Method::SocketSettings);
        let discord = &c[3].item;
        assert_eq!(
            discord.install.linux.as_ref().unwrap().scope.as_deref(),
            Some("user")
        );
        assert_eq!(
            discord.install.windows.as_ref().unwrap().winget.as_deref(),
            Some("Discord.Discord")
        );
        assert_eq!(
            discord
                .groups
                .iter()
                .map(|g| (g.id.as_str(), g.files, g.bytes))
                .collect::<Vec<_>>(),
            [("config", 1, 2), ("data", 1, 5)]
        );
        // Steam: settings not known, only the folder the user added.
        let steam = &c[4].item;
        assert_eq!(
            steam.install.windows.as_ref().unwrap().winget.as_deref(),
            Some("Valve.Steam")
        );
        assert_eq!(
            steam
                .groups
                .iter()
                .map(|g| g.id.as_str())
                .collect::<Vec<_>>(),
            ["custom-1"]
        );
        assert_eq!(steam.groups[0].bytes, 4);
    }

    #[tokio::test]
    async fn collect_writes_every_chosen_group() {
        let w = World::new("collect");
        let ctx = w.ctx();
        let c = candidates(&ctx).await;
        let sel = default_selection(&c);
        let staging = w.dir.join("staging");
        let items = collect(&ctx, c, &sel, &staging).await.unwrap();
        let s = |rel: &str| std::fs::read_to_string(staging.join("items").join(rel)).unwrap();
        assert_eq!(s("hub/settings/hub/hub.json"), "{\"autostart\":true}");
        assert_eq!(s("hub/sidebar/hub/sidebar.json"), "{\"order\":[\"fliq\"]}");
        assert!(
            s("hub/sidebar/records/app.flatpak.com.discordapp.Discord.json")
                .contains("com.discordapp.Discord")
        );
        assert_eq!(s("tool.push-to-mute/settings/config.json"), "{\"delay\":1}");
        let fliq: Value = serde_json::from_str(&s("tool.fliq/settings/settings.json")).unwrap();
        assert_eq!(
            fliq["values"],
            json!({"clockScale":2}),
            "the weather cache is left out"
        );
        assert_eq!(
            s("app.flatpak.com.discordapp.Discord/config/flatpak/config/discord/settings.json"),
            "{}"
        );
        assert!(
            !staging
                .join("items/app.flatpak.com.discordapp.Discord/data/flatpak/cache")
                .exists()
        );
        assert_eq!(
            s("app.desktop.steam.desktop/custom-1/home/Games/saves/s1"),
            "save"
        );
        let ptm = items.iter().find(|i| i.key == "tool.push-to-mute").unwrap();
        assert_eq!(ptm.version.as_deref(), Some("0.5.0"));
        assert_eq!(ptm.groups[0].files, 1);
        assert!(items.iter().all(|i| i.error.is_none()), "{items:#?}");
        // The tool got an empty private folder and the chosen groups.
        let calls = w.link.calls.lock().unwrap();
        let (_, _, p) = calls.iter().find(|(_, m, _)| m == "backup.export").unwrap();
        assert_eq!(p["groups"], json!(["settings", "apps"]));
        std::fs::remove_dir_all(&w.dir).unwrap();
    }

    #[tokio::test]
    async fn unchosen_groups_and_items_stay_out() {
        let w = World::new("unchosen");
        let ctx = w.ctx();
        let c = candidates(&ctx).await;
        let mut sel = default_selection(&c);
        sel.remove("app.desktop.steam.desktop");
        sel.get_mut("tool.push-to-mute").unwrap().remove("apps");
        let staging = w.dir.join("staging");
        let items = collect(&ctx, c, &sel, &staging).await.unwrap();
        assert!(!items.iter().any(|i| i.key == "app.desktop.steam.desktop"));
        let calls = w.link.calls.lock().unwrap();
        let (_, _, p) = calls.iter().find(|(_, m, _)| m == "backup.export").unwrap();
        assert_eq!(p["groups"], json!(["settings"]));
        std::fs::remove_dir_all(&w.dir).unwrap();
    }

    #[tokio::test]
    async fn unreachable_tool_is_an_error_in_the_manifest_not_a_failure() {
        let w = World::new("unreachable");
        w.link.answers.lock().unwrap().clear();
        let ctx = w.ctx();
        let c = candidates(&ctx).await;
        let ptm = c
            .iter()
            .find(|c| c.item.key == "tool.push-to-mute")
            .unwrap();
        assert!(ptm.item.error.as_deref().unwrap().contains("not running"));
        let sel = default_selection(&c);
        let items = collect(&ctx, c, &sel, &w.dir.join("staging"))
            .await
            .unwrap();
        let fliq = items.iter().find(|i| i.key == "tool.fliq").unwrap();
        assert!(fliq.groups[0].error.is_some());
        assert!(fliq.error.is_some());
        // The hub's own groups are still there.
        assert!(items[0].groups.iter().all(|g| g.error.is_none()));
        std::fs::remove_dir_all(&w.dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tool_that_writes_outside_its_groups_is_refused() {
        let w = World::new("outside");
        w.link.writes.lock().unwrap().insert(
            "push-to-mute".into(),
            vec![
                ("settings/ok.json".into(), b"{}".to_vec()),
                ("stray.txt".into(), b"x".to_vec()),
            ],
        );
        let ctx = w.ctx();
        let c = candidates(&ctx).await;
        let sel = default_selection(&c);
        let staging = w.dir.join("staging");
        let items = collect(&ctx, c, &sel, &staging).await.unwrap();
        let ptm = items.iter().find(|i| i.key == "tool.push-to-mute").unwrap();
        assert!(ptm.groups.iter().all(|g| g.error.is_some()));
        assert!(!staging.join("items/tool.push-to-mute").exists());

        let dir = w.dir.join("linkcheck");
        std::fs::create_dir_all(dir.join("settings")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.join("settings/p")).unwrap();
        assert_eq!(
            check_tool_output(&dir, &["settings".into()])
                .unwrap_err()
                .code,
            "backup.invalid-export"
        );
        std::fs::remove_dir_all(&w.dir).unwrap();
    }

    /// A file the archive cannot store costs its group, not the backup.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_does_not_fit_fails_alone() {
        let w = World::new("nofit");
        w.link.writes.lock().unwrap().insert(
            "push-to-mute".into(),
            vec![("settings/a\\b".into(), b"{}".to_vec())],
        );
        let ctx = w.ctx();
        let c = candidates(&ctx).await;
        let sel = default_selection(&c);
        let staging = w.dir.join("staging");
        let items = collect(&ctx, c, &sel, &staging).await.unwrap();
        let ptm = items.iter().find(|i| i.key == "tool.push-to-mute").unwrap();
        assert!(ptm.group("settings").unwrap().error.is_some());
        assert!(!staging.join("items/tool.push-to-mute/settings").exists());
        assert!(items[0].groups.iter().all(|g| g.error.is_none()));
        std::fs::remove_dir_all(&w.dir).unwrap();

        let room = Room::new(super::super::archive::Limits {
            total: 100,
            file: 60,
            entries: 12,
        });
        let f = |bytes| paths::Found {
            rel: "f".into(),
            path: Default::default(),
            bytes,
        };
        let check = |files: &[paths::Found]| room.check("items/hub/x", files).is_ok();
        assert!(check(&[f(60), f(40)]));
        assert!(!check(&[f(61)]), "one file");
        assert!(!check(&[f(60), f(41)]), "together");
        assert!(!check(&[f(1), f(1), f(1)]), "count");
    }

    #[tokio::test]
    async fn invalid_describe_answers_are_errors() {
        for bad in [
            json!({}),
            json!({"groups":[{"id":"../x"}]}),
            json!({"groups":[{"id":"a"},{"id":"a"}]}),
            json!({"groups":[{"id":"hub-settings"}]}),
            json!({"groups":[{"id":"custom-1"}]}),
            json!({"groups": (0..40).map(|i| json!({"id": format!("g{i}")})).collect::<Vec<_>>()}),
        ] {
            assert_eq!(
                parse_describe(&bad).unwrap_err().code,
                "backup.invalid-answer",
                "{bad}"
            );
        }
    }

    /// A Flatpak installed from the workshop keeps its Flatpak id in the
    /// manifest, so `{flatpak}` groups can be written back.
    #[test]
    fn workshop_flatpaks_name_their_flatpak() {
        let t = installed(
            "streamcontroller",
            Source::Flatpak {
                flatpak_id: "com.core447.StreamController".into(),
                remote: "flathub".into(),
            },
            false,
        );
        let workshop: BTreeSet<String> = ["streamcontroller".to_string()].into();
        let i = install_of(&t, &workshop, &AppMap::default());
        assert_eq!(i.workshop.as_deref(), Some("streamcontroller"));
        assert_eq!(
            i.linux.unwrap().flatpak.as_deref(),
            Some("com.core447.StreamController")
        );
    }

    #[test]
    fn keys_of_installed_items() {
        let t = installed(
            "autoclicker",
            Source::GithubRelease { asset: "x".into() },
            false,
        );
        assert_eq!(item_key(&t).unwrap(), "tool.autoclicker");
        let a = installed(
            "local.dosbox",
            Source::DistroPackage {
                package: "dosbox-staging".into(),
                manager: PackageFormat::Rpm,
                command: vec!["/usr/bin/dosbox".into()],
            },
            true,
        );
        assert_eq!(item_key(&a).unwrap(), "app.package.dosbox-staging");
        let i = install_of(&a, &BTreeSet::new(), &AppMap::default());
        assert_eq!(i.linux.unwrap().manager.as_deref(), Some("rpm"));
        assert!(i.windows.is_none(), "unknown counterpart is never guessed");
    }

    #[test]
    fn hub_files_are_classified() {
        assert_eq!(
            classify_config("hub.json"),
            Some(HubFile::Group("hub".into(), "settings"))
        );
        assert_eq!(
            classify_config("settings/gif-color-changer.json"),
            Some(HubFile::Group("gif-color-changer".into(), "hub-settings"))
        );
        assert!(matches!(
            classify_config("settings/autoclicker.shortcuts.json"),
            Some(HubFile::Local(_))
        ));
        assert_eq!(classify_config("unknown.json"), None);
        assert_eq!(classify_config("settings/../x.json"), None);
        assert_eq!(
            classify_data("tools/fliq/tool.json"),
            Some(HubFile::Group("hub".into(), "sidebar"))
        );
        assert!(matches!(
            classify_data("tools/fliq/files/bin/fliq"),
            Some(HubFile::Local(_))
        ));
        assert_eq!(classify_data("stray"), None);
    }
}
