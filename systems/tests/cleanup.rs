//! Cleaning up a drive against the real service, with its own home folder.
//! Nothing outside the test folder is looked at or deleted.
#![cfg(unix)]

mod common;

use common::{Conn, Env, Guard};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs::{create_dir_all, write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const MB: usize = 1 << 20;

struct Setup {
    conn: Conn,
    _service: Guard,
    home: PathBuf,
    env: Env,
}

fn fill(path: &Path, byte: u8, len: usize) {
    create_dir_all(path.parent().unwrap()).unwrap();
    write(path, vec![byte; len]).unwrap();
}

impl Setup {
    /// Builds a home folder with `make`, then starts the service.
    fn new(name: &str, make: impl FnOnce(&Path)) -> Self {
        Self::with(name, &[], make)
    }

    /// With extra variables for the service.
    fn with(name: &str, vars: &[(&str, String)], make: impl FnOnce(&Path)) -> Self {
        let env = Env::new(name);
        let home = env.root.join("home");
        create_dir_all(&home).unwrap();
        create_dir_all(env.root.join("drive")).unwrap();
        make(&home);
        let service = env
            .command()
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("TUXHUB_SYSTEMS_TEST_DRIVE", env.root.join("drive"))
            .envs(vars.iter().map(|(k, v)| (*k, v.as_str())))
            // Like a service that systemd started: no desktop session.
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env_remove("XDG_CURRENT_DESKTOP")
            .arg("daemon")
            .spawn()
            .unwrap();
        let service = Guard(service);
        let end = Instant::now() + Duration::from_secs(5);
        while std::os::unix::net::UnixStream::connect(env.socket()).is_err() {
            assert!(Instant::now() < end, "the service did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut setup = Self {
            conn: env.connect(),
            _service: service,
            home,
            env,
        };
        setup.scan();
        setup
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.conn.call(&format!("systems.cleanup.{method}"), params)
    }

    fn done(&mut self) -> Value {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let r = self.call("result", json!({ "drive": "test" })).unwrap();
            if r["job"].is_null() {
                assert!(r["error"].is_null(), "{r}");
                return r;
            }
            assert!(Instant::now() < end, "{r}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn scan(&mut self) -> Value {
        self.call("scan", json!({ "drive": "test" })).unwrap();
        self.done()
    }

    fn id(&mut self) -> Value {
        self.done()["analysis"]["id"].clone()
    }

    fn items(&mut self, group: &str) -> Vec<Value> {
        let scan_id = self.id();
        let r = self
            .call("items", json!({ "scan_id": scan_id, "group": group }))
            .unwrap();
        r["items"].as_array().unwrap().clone()
    }

    fn delete(&mut self, items: &[Value]) -> Value {
        let ids: Vec<_> = items.iter().map(|i| i["id"].clone()).collect();
        let scan_id = self.id();
        self.call("delete", json!({ "scan_id": scan_id, "ids": ids }))
            .unwrap();
        self.done()["last"].clone()
    }
}

/// One test starts a program named chrome, which the other must not see: the
/// service looks at every process of the user.
static CHROME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn known_caches_go_and_profiles_stay() {
    let _alone = CHROME.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = Setup::new("clean-safe", |h| {
        let chrome = h.join(".cache/google-chrome/Default");
        fill(&chrome.join("Cache/data"), 1, MB);
        fill(&chrome.join("Other/data"), 1, MB);
        fill(&h.join(".config/google-chrome/Default/Cookies"), 1, MB);
        fill(&h.join(".cache/thumbnails/a.png"), 1, MB);
        fill(&h.join(".cache/spotify/Storage/song"), 1, 11 * MB);
        fill(&h.join(".cache/tuxhub/x"), 1, 11 * MB);
        fill(&h.join(".cache/rclone/vfs/upload"), 1, 11 * MB);
    });
    let safe = s.items("safe");
    let names: Vec<_> = safe.iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"Google Chrome") && names.contains(&"Thumbnails"));
    // Offline music is never part of the one-click cleanup.
    let caches = s.items("caches");
    assert_eq!(caches.len(), 1, "{caches:?}");
    assert_eq!(
        (&caches[0]["name"], &caches[0]["hint"]),
        (&json!("spotify"), &json!("music"))
    );

    let last = s.delete(&safe);
    assert_eq!(
        (&last["deleted"], &last["skipped"]),
        (&json!(2), &json!([]))
    );
    assert_eq!(last["expected"], json!(2 * MB));
    assert!(s.home.join(".cache/google-chrome/Default/Cache").is_dir());
    assert!(
        !s.home
            .join(".cache/google-chrome/Default/Cache/data")
            .exists()
    );
    for stays in [
        ".cache/google-chrome/Default/Other/data",
        ".config/google-chrome/Default/Cookies",
        ".cache/spotify/Storage/song",
        ".cache/tuxhub/x",
    ] {
        assert!(s.home.join(stays).exists(), "{stays}");
    }
    assert!(s.items("safe").is_empty());
}

#[test]
fn links_are_never_followed() {
    let mut s = Setup::new("clean-links", |h| {
        let precious = h.join("precious/file");
        fill(&precious, 1, MB);
        let cache = h.join(".cache/thumbnails");
        fill(&cache.join("a"), 1, MB);
        symlink(h.join("precious"), cache.join("link")).unwrap();
        fill(&h.join(".cache/pip/a"), 1, MB);
    });
    let safe = s.items("safe");
    assert_eq!(safe.len(), 2);
    // A folder that is swapped for a link after the analysis.
    let pip = s.home.join(".cache/pip");
    std::fs::rename(&pip, s.home.join("old-pip")).unwrap();
    symlink(s.home.join("precious"), &pip).unwrap();
    let last = s.delete(&safe);
    assert_eq!(last["deleted"], json!(1));
    assert_eq!(last["skipped"][0]["reason"], json!("changed"), "{last}");
    assert!(s.home.join("precious/file").exists());
    assert!(s.home.join("old-pip/a").exists());
    assert!(!s.home.join(".cache/thumbnails/link").is_symlink());

    // The same with a folder further up in the path.
    let big = s.home.join("docs/big.bin");
    fill(&big, 1, 101 * MB);
    s.scan();
    let files = s.items("files");
    std::fs::rename(s.home.join("docs"), s.home.join("moved")).unwrap();
    symlink(s.home.join("moved"), s.home.join("docs")).unwrap();
    s.delete(&files);
    assert!(s.home.join("moved/big.bin").exists());
}

#[test]
fn only_projects_lose_their_build_folders() {
    let mut s = Setup::new("clean-builds", |h| {
        for (dir, cargo, tag) in [("a", true, true), ("b", false, true), ("c", true, false)] {
            let p = h.join("code").join(dir);
            fill(&p.join("target/debug/x"), 1, 11 * MB);
            if cargo {
                write(p.join("Cargo.toml"), "").unwrap();
            }
            if tag {
                write(p.join("target/CACHEDIR.TAG"), "").unwrap();
            }
        }
        for (dir, lock) in [("code/web", true), ("apps/electron", false), (".app", true)] {
            let p = h.join(dir);
            fill(&p.join("node_modules/x/x.js"), 1, 11 * MB);
            write(p.join("package.json"), "{}").unwrap();
            if lock {
                write(p.join("package-lock.json"), "{}").unwrap();
            }
        }
    });
    let builds = s.items("builds");
    let mut names: Vec<_> = builds.iter().map(|i| i["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["a/target", "web/node_modules"]);
    // The project is gone in the meantime: the folder stays.
    std::fs::remove_file(s.home.join("code/a/Cargo.toml")).unwrap();
    let last = s.delete(&builds);
    assert_eq!(last["deleted"], json!(1), "{last}");
    assert!(s.home.join("code/a/target/debug/x").exists());
    assert!(!s.home.join("code/web/node_modules").exists());
    assert!(s.home.join("code/web/package.json").exists());
}

#[test]
fn personal_files_must_be_unchanged() {
    let odd = OsStr::from_bytes(b"<b>a\nb\xff.bin").to_owned();
    let name = odd.clone();
    let mut s = Setup::new("clean-files", move |h| {
        fill(&h.join("video.mkv"), 1, 101 * MB);
        fill(&h.join(&name), 2, 101 * MB);
        fill(&h.join("changed.bin"), 3, 101 * MB);
        fill(&h.join("passwords.kdbx"), 3, 101 * MB);
        fill(&h.join(".hidden/x.bin"), 3, 101 * MB);
        fill(&h.join("game/data.bin"), 3, 101 * MB);
        write(h.join("game/engine.dll"), "").unwrap();
        fill(&h.join("old.txt"), 4, 11 * MB);
        let old = SystemTime::now() - Duration::from_secs(400 * 86400);
        let times = std::fs::FileTimes::new()
            .set_accessed(old)
            .set_modified(old);
        let f = std::fs::File::options().write(true).open(h.join("old.txt"));
        f.unwrap().set_times(times).unwrap();
        // Sparse: large on paper, nothing on the drive.
        let sparse = std::fs::File::create(h.join("sparse.bin")).unwrap();
        sparse.set_len(1 << 40).unwrap();
        std::fs::hard_link(h.join("video.mkv"), h.join("video2.mkv")).unwrap();
    });
    let files = s.items("files");
    assert_eq!(files.len(), 4, "{files:?}");
    let old = files.iter().find(|f| f["name"] == "old.txt").unwrap();
    assert_eq!(old["hint"], json!("old"));
    fill(&s.home.join("changed.bin"), 9, 101 * MB);
    let last = s.delete(&files);
    assert_eq!(last["deleted"], json!(3), "{last}");
    assert_eq!(last["skipped"][0]["reason"], json!("changed"));
    assert!(s.home.join("changed.bin").exists() && !s.home.join(&odd).exists());
    let left = ["video.mkv", "video2.mkv"].map(|v| s.home.join(v).exists());
    assert_eq!(left.iter().filter(|l| **l).count(), 1);
}

#[test]
fn one_copy_of_a_duplicate_always_stays() {
    let mut s = Setup::new("clean-dup", |h| {
        for n in ["a", "b/a", "c/copy of a"] {
            fill(&h.join(n), 7, 2 * MB);
        }
        // Same size and beginning, other end.
        let mut other = vec![7; 2 * MB];
        other[2 * MB - 1] = 8;
        write(h.join("other"), other).unwrap();
        std::fs::hard_link(h.join("other"), h.join("other2")).unwrap();
        fill(&h.join("project/a"), 7, 2 * MB);
        create_dir_all(h.join("project/.git")).unwrap();
    });
    let scan_id = s.id();
    s.call("duplicates", json!({ "scan_id": scan_id })).unwrap();
    let items = s.items("duplicates");
    assert_eq!(items.len(), 3, "{items:?}");
    let last = s.delete(&items);
    assert_eq!(last["deleted"], json!(2), "{last}");
    assert_eq!(last["skipped"][0]["reason"], json!("last-copy"));
    let left = ["a", "b/a", "c/copy of a"].map(|n| s.home.join(n).exists());
    assert_eq!(left.iter().filter(|l| **l).count(), 1);
    assert!(s.items("duplicates").is_empty());
    for n in ["other", "other2", "project/a"] {
        assert!(s.home.join(n).exists(), "{n}");
    }
}

#[test]
fn a_changed_copy_does_not_count_as_one() {
    let mut s = Setup::new("clean-dup2", |h| {
        fill(&h.join("a"), 7, 2 * MB);
        fill(&h.join("b"), 7, 2 * MB);
    });
    let scan_id = s.id();
    s.call("duplicates", json!({ "scan_id": scan_id })).unwrap();
    let items = s.items("duplicates");
    let (gone, kept) = (&items[0], &items[1]);
    fill(Path::new(kept["path"].as_str().unwrap()), 8, 2 * MB);
    let last = s.delete(std::slice::from_ref(gone));
    assert_eq!(last["deleted"], json!(0), "{last}");
    assert!(Path::new(gone["path"].as_str().unwrap()).exists());
}

#[test]
fn files_without_rights_are_skipped_and_reported() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = Setup::new("clean-rights", |h| {
        fill(&h.join(".cache/thumbnails/ok/a"), 1, MB);
        fill(&h.join(".cache/thumbnails/locked/a"), 1, MB);
    });
    let locked = s.home.join(".cache/thumbnails/locked");
    let mode = |m| std::fs::set_permissions(&locked, PermissionsExt::from_mode(m)).unwrap();
    mode(0o500);
    let safe = s.items("safe");
    let last = s.delete(&safe);
    mode(0o700);
    assert_eq!(last["skipped"][0]["reason"], json!("denied"), "{last}");
    assert!(locked.join("a").exists());
    assert!(!s.home.join(".cache/thumbnails/ok").exists());
    assert_eq!(s.items("safe")[0]["size"], json!(MB));
}

#[test]
fn games_are_listed_but_only_steam_removes_them() {
    let mut s = Setup::new("clean-steam", |h| {
        let apps = h.join(".local/share/Steam/steamapps");
        fill(&apps.join("common/Game/data"), 1, 101 * MB);
        fill(&apps.join("shadercache/70/x"), 1, 11 * MB);
        let manifest = |id: u32, name: &str| {
            let text = format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"SizeOnDisk\"\t\t\"1000\"\n\t\"LastPlayed\"\t\t\"5\"\n}}"
            );
            write(apps.join(format!("appmanifest_{id}.acf")), text).unwrap();
        };
        manifest(70, "Game");
        manifest(71, "Proton 9.0");
    });
    let apps = s.items("apps");
    assert_eq!(apps.len(), 1, "{apps:?}");
    assert_eq!(
        (&apps[0]["name"], &apps[0]["used"]),
        (&json!("Game"), &json!(5000))
    );
    assert_eq!(s.items("shaders").len(), 1);
    assert!(
        s.items("files").is_empty(),
        "files of games are not personal"
    );
    let scan_id = s.id();
    let ids = json!({ "scan_id": scan_id, "ids": [apps[0]["id"]] });
    assert_eq!(s.call("delete", ids).unwrap_err()["field"], json!("ids"));
    let one = json!({ "scan_id": scan_id, "id": apps[0]["id"] });
    assert_eq!(s.call("uninstall", one).unwrap(), json!({ "opened": true }));
}

#[test]
fn only_entries_of_a_fresh_analysis_can_be_deleted() {
    let mut s = Setup::new("clean-ids", |h| fill(&h.join(".cache/thumbnails/a"), 1, MB));
    let old = s.id();
    s.scan();
    let id = s.id();
    for (params, field) in [
        (json!({ "scan_id": old, "ids": [0] }), "scan_id"),
        (json!({ "ids": [0] }), "scan_id"),
        (json!({ "scan_id": id, "ids": [99999] }), "ids"),
        (json!({ "scan_id": id, "ids": ["/etc/passwd"] }), "ids"),
        (json!({ "scan_id": id, "ids": [] }), "ids"),
    ] {
        let e = s.call("delete", params.clone()).unwrap_err();
        assert_eq!(e["field"], json!(field), "{params}");
    }
    let e = s.call("scan", json!({ "drive": "sda9" })).unwrap_err();
    assert_eq!(e["field"], json!("drive"));
    let r = s.call("result", json!({ "drive": "other" })).unwrap();
    assert!(r["analysis"].is_null());
    assert!(s.home.join(".cache/thumbnails/a").exists());
    // The drive is gone.
    std::fs::remove_dir(s.env.root.join("drive")).unwrap();
    let e = s.call("scan", json!({ "drive": "test" })).unwrap_err();
    assert_eq!(e["field"], json!("drive"));
}

#[test]
fn numbers_of_an_older_analysis_never_mean_another_file() {
    let mut s = Setup::new("clean-stale", |h| fill(&h.join("a.iso"), 1, 101 * MB));
    let old = s.items("files")[0]["id"].clone();
    std::fs::rename(s.home.join("a.iso"), s.home.join("thesis.mkv")).unwrap();
    s.scan();
    let scan_id = s.id();
    let params = json!({ "scan_id": scan_id, "ids": [old] });
    assert_eq!(s.call("delete", params).unwrap_err()["field"], json!("ids"));
    assert!(s.home.join("thesis.mkv").exists());
}

/// The service runs without the desktop session; the file manager gets it
/// from systemd. A file manager that fails is reported, not hidden.
#[test]
fn a_folder_opens_in_the_desktop_session_or_says_why_not() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("tuxhub-systems-opener-{}", std::process::id()));
    create_dir_all(&base).unwrap();
    let log = base.join("opened.log");
    let opener = base.join("opener");
    let script = format!(
        "#!/bin/sh\necho \"$1 $WAYLAND_DISPLAY $XDG_CURRENT_DESKTOP\" >> '{}'\n",
        log.display()
    );
    std::fs::write(&opener, script).unwrap();
    std::fs::set_permissions(&opener, PermissionsExt::from_mode(0o755)).unwrap();
    let session = "HOME=/x\nWAYLAND_DISPLAY=wayland-9\nXDG_CURRENT_DESKTOP=KDE\n".to_string();
    for (stand_in, works) in [
        (opener.display().to_string(), true),
        ("false".into(), false),
    ] {
        let vars = [
            ("TUXHUB_SYSTEMS_TEST_OPENER", stand_in),
            ("TUXHUB_SYSTEMS_TEST_SESSION_ENV", session.clone()),
        ];
        let mut s = Setup::with("clean-opener", &vars, |h| {
            create_dir_all(h.join(".var/app/org.example.App")).unwrap();
        });
        let rule = json!({ "name": "App", "linux": { "flatpak": "org.example.App" } });
        s.conn.call("systems.programs.add", rule).unwrap();
        let own = s.home.join(".var/app/org.example.App");
        let params = json!({ "id": "app", "path": own });
        let r = s.conn.call("systems.programs.open_folder", params);
        if works {
            assert_eq!(r.unwrap(), json!(true));
            let line = std::fs::read_to_string(&log).unwrap();
            assert_eq!(line, format!("{} wayland-9 KDE\n", own.display()));
        } else {
            let e = r.unwrap_err();
            assert!(
                e["message"].as_str().unwrap().contains("no file manager"),
                "{e}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn only_known_folders_are_opened() {
    let mut s = Setup::new("clean-open", |h| {
        fill(&h.join("big.iso"), 1, 101 * MB);
        create_dir_all(h.join(".var/app/org.example.App/cache")).unwrap();
    });
    let (scan_id, file) = (s.id(), s.items("files")[0]["id"].clone());
    let open = |id| json!({ "scan_id": scan_id, "id": id });
    assert_eq!(s.call("open", open(file)).unwrap(), json!(true));
    assert_eq!(
        s.call("open", open(json!(1))).unwrap_err()["field"],
        json!("id")
    );

    let rule = json!({ "name": "App", "linux": { "flatpak": "org.example.App" } });
    s.conn.call("systems.programs.add", rule).unwrap();
    let get = json!({ "id": "app" });
    let folders = s.conn.call("systems.programs.get", get).unwrap()["folders"].clone();
    let own = s.home.join(".var/app/org.example.App");
    assert_eq!(
        folders,
        json!([{ "kind": "data", "path": own }, { "kind": "cache", "path": own.join("cache") }])
    );
    let mut open = |p: &Path| {
        let params = json!({ "id": "app", "path": p });
        s.conn.call("systems.programs.open_folder", params)
    };
    assert_eq!(open(&own).unwrap(), json!(true));
    assert_eq!(open(Path::new("/etc")).unwrap_err()["field"], json!("path"));
}

#[test]
fn a_running_install_protects_the_npm_cache() {
    let mut s = Setup::new("clean-npm", |h| fill(&h.join(".npm/_cacache/x"), 1, MB));
    // npm names its process after the command.
    let run = std::process::Command::new("bash")
        .args(["-c", "exec -a 'npm install' sleep 30"])
        .spawn();
    let _guard = Guard(run.unwrap());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.items("safe")[0]["blocked"], json!("npm"));
}

#[test]
fn a_running_program_protects_its_cache() {
    let _alone = CHROME.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = Setup::new("clean-run", |h| {
        fill(&h.join(".cache/google-chrome/Default/Cache/data"), 1, MB);
    });
    // A copy of sleep with the name of the browser.
    let chrome = s.env.root.join("chrome");
    std::fs::copy("/usr/bin/sleep", &chrome).unwrap();
    let run = std::process::Command::new(&chrome).arg("30").spawn();
    let guard = Guard(run.unwrap());
    let safe = s.items("safe");
    assert_eq!(safe[0]["blocked"], json!("Google Chrome"));
    let last = s.delete(&safe);
    assert_eq!(last["skipped"][0]["reason"], json!("running:Google Chrome"));
    assert!(
        s.home
            .join(".cache/google-chrome/Default/Cache/data")
            .exists()
    );
    drop(guard);
}

/// 0.3.0: every folder can be looked at, searched and deleted, except those
/// that are needed.
#[test]
fn the_tree_shows_everything_and_deletes_only_own_data() {
    let mut s = Setup::new("tree", |home| {
        fill(&home.join("vmware/Win/disk.vmdk"), 1, 6 * MB);
        fill(&home.join("Old/Backup/a.bin"), 2, 4 * MB);
        fill(&home.join("Old/note.txt"), 3, 10);
        fill(&home.join("Old/vault.kdbx"), 4, 2 * MB);
        fill(&home.join("Documents/b.bin"), 5, 2 * MB);
        fill(&home.join(".ssh/big"), 6, 2 * MB);
        symlink(home.join("Documents"), home.join("Old/link")).unwrap();
    });
    let result = s.call("result", json!({ "drive": "test" })).unwrap();
    let scan = result["analysis"]["id"].clone();
    let categories = &result["analysis"]["categories"];
    assert!(
        categories["vms"].as_u64().unwrap() >= 6 * MB as u64,
        "{categories}"
    );

    // Every used byte is in a category, and a reserve is not used space.
    let a = &result["analysis"];
    let sum: u64 = categories
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    let number = |k: &str| a[k].as_u64().unwrap();
    assert!(sum.abs_diff(number("used")) < 100, "{a}");
    assert!(number("used") + number("free") <= number("total"), "{a}");

    let top = s.call("tree", json!({ "scan_id": scan })).unwrap();
    assert_eq!(top["path"], json!(s.home));
    let find = |list: &Value, name: &str| {
        let list = list["children"].as_array().unwrap();
        let found = list.iter().find(|c| c["name"] == name).cloned();
        found.unwrap_or_else(|| panic!("no {name} in {list:#?}"))
    };
    assert_eq!(top["children"][0]["name"], json!("Old"));
    assert_eq!(find(&top, "vmware")["cat"], json!("vms"));
    assert_eq!(find(&top, "Documents")["protected"], json!("needed"));
    assert_eq!(find(&top, ".ssh")["protected"], json!("needed"));
    let vms = json!({ "scan_id": scan, "cat": "vms" });
    let vm = s.call("tree", vms.clone()).unwrap();
    assert_eq!(vm["children"][0]["name"], json!("disk.vmdk"));
    assert_eq!(s.call("map", vms).unwrap()["tiles"][0]["cat"], json!("vms"));
    s.call("tree", json!({ "scan_id": scan, "cat": "nonsense" }))
        .unwrap_err();

    // Nothing that is needed can be picked.
    for name in ["Documents", ".ssh"] {
        let id = find(&top, name)["id"].clone();
        let e = s.call("pick", json!({ "scan_id": scan, "id": id }));
        assert_eq!(e.unwrap_err()["message"], json!("needed"), "{name}");
    }
    s.call("pick", json!({ "scan_id": scan, "id": 0 }))
        .unwrap_err();
    s.call("pick", json!({ "scan_id": scan })).unwrap_err();

    // A folder that a program has open stays.
    let open = std::fs::File::open(s.home.join("vmware/Win/disk.vmdk")).unwrap();
    let id = find(&top, "vmware")["id"].clone();
    let picked = s
        .call("pick", json!({ "scan_id": scan, "id": id }))
        .unwrap();
    assert_ne!(picked["used_by"], Value::Null);
    s.delete(std::slice::from_ref(&picked));
    assert!(s.home.join("vmware/Win/disk.vmdk").exists());
    drop(open);

    // The rest goes, with a warning about the password database in it.
    let text = json!({ "scan_id": scan, "text": "OLD" });
    let found = s.call("find", text).unwrap();
    let id = find(&found, "Old")["id"].clone();
    let picked = s
        .call("pick", json!({ "scan_id": scan, "id": id }))
        .unwrap();
    assert_eq!(
        (&picked["keys"], &picked["dir"]),
        (&json!(true), &json!(true))
    );
    s.delete(std::slice::from_ref(&picked));
    assert!(!s.home.join("Old").exists());
    assert!(
        s.home.join("Documents/b.bin").exists(),
        "links are not followed"
    );
    let top = s.call("tree", json!({ "scan_id": scan })).unwrap();
    let names: Vec<&Value> = (top["children"].as_array().unwrap().iter())
        .map(|c| &c["name"])
        .collect();
    assert!(!names.contains(&&json!("Old")), "{names:?}");
}

/// A folder that was replaced after the analysis is not deleted.
#[test]
fn a_replaced_folder_stays() {
    let mut s = Setup::new("replaced", |home| fill(&home.join("Old/a.bin"), 2, 4 * MB));
    let result = s.call("result", json!({ "drive": "test" })).unwrap();
    let scan = result["analysis"]["id"].clone();
    let found = s.call("find", json!({ "scan_id": scan, "text": "old" }));
    let id = found.unwrap()["children"][0]["id"].clone();
    let picked = s
        .call("pick", json!({ "scan_id": scan, "id": id }))
        .unwrap();
    std::fs::rename(s.home.join("Old"), s.home.join("Kept")).unwrap();
    fill(&s.home.join("Old/new.bin"), 3, MB);
    s.delete(std::slice::from_ref(&picked));
    assert!(s.home.join("Old/new.bin").exists() && s.home.join("Kept/a.bin").exists());
}
