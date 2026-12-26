//! Backup contract (`backup.describe/export/import` and the command line),
//! with isolated profiles.
#![cfg(unix)]

mod common;

use common::Env;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tuxhub_systems::history::History;

const T0: i64 = 1_800_000_000_000;

/// Fills a profile with one file of every group.
fn fill(env: &Env) {
    let cfg = env.config_dir();
    std::fs::create_dir_all(cfg.join("scripts/rule-1")).unwrap();
    std::fs::write(
        cfg.join("config.json"),
        r#"{"sample_interval_ms":2000,"history_days":7,"start_at_login":false}"#,
    )
    .unwrap();
    std::fs::write(
        cfg.join("programs.json"),
        r#"{"format":1,"items":[{"id":"steam","name":"Steam","origin":"added","linux":{"exe_name":"steam"}}]}"#,
    )
    .unwrap();
    std::fs::write(
        cfg.join("automations.json"),
        r#"{"format":1,"items":[{"id":"rule-1","name":"Rule","enabled":true,"mode":"single","when":{"triggers":[{"type":"manual"}],"conditions":[],"actions":[{"type":"run_file","file":"before.sh","timeout_s":300}]}}]}"#,
    )
    .unwrap();
    std::fs::write(cfg.join("scripts/rule-1/before.sh"), "#!/bin/sh\necho hi\n").unwrap();
    std::fs::create_dir_all(env.data_dir()).unwrap();
    let mut h = History::open(&env.data_dir().join("history.sqlite"), T0);
    h.event(
        T0,
        "drive-disconnected",
        Some("drive:sdb"),
        json!({ "name": "USB" }),
    );
    h.close();
}

/// All files below `dir`, relative, with their contents.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                let rel = e.path().strip_prefix(dir).unwrap().to_path_buf();
                out.push((rel, std::fs::read(e.path()).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn canonical_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Export → import into an empty profile through the command line, without
/// a running service; the profiles are equal afterwards.
#[test]
fn round_trip_into_an_empty_profile() {
    let (a, b) = (Env::new("bk-a"), Env::new("bk-b"));
    fill(&a);
    let dir = a.runtime.join("export");
    let (ok, out, err) = a.run(&[
        "backup",
        "export",
        dir.to_str().unwrap(),
        "--groups",
        "settings,programs,automations,scripts,history",
    ]);
    assert!(ok, "{err}");
    assert!(out.contains("Exported to"), "{out}");
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let (ok, out, err) = b.run(&[
        "backup",
        "import",
        dir.to_str().unwrap(),
        "--groups",
        "settings,programs,automations,scripts,history",
    ]);
    assert!(ok, "{err}");
    assert!(
        out.contains("settings, programs, automations, scripts, history"),
        "{out}"
    );

    for name in ["config.json", "programs.json", "automations.json"] {
        assert_eq!(
            canonical_json(&a.config_dir().join(name)),
            canonical_json(&b.config_dir().join(name)),
            "{name}"
        );
    }
    assert_eq!(
        tree(&a.config_dir().join("scripts")),
        tree(&b.config_dir().join("scripts"))
    );
    let events =
        |env: &Env| History::open(&env.data_dir().join("history.sqlite"), T0).events(10, None);
    assert_eq!(events(&a), events(&b));
    assert_eq!(events(&b)[0]["data"]["name"], json!("USB"));
    // No leftovers of the import next to the files.
    let names: Vec<_> = std::fs::read_dir(b.config_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.iter().all(|n| !n.contains(".import-")), "{names:?}");

    // Importing the same backup again gives the same result.
    let before = tree(&b.config_dir());
    assert!(b.run(&["backup", "import", dir.to_str().unwrap()]).0);
    assert_eq!(tree(&b.config_dir()), before);
}

#[test]
fn describe_and_default_groups() {
    let env = Env::new("bk-describe");
    fill(&env);
    let _service = env.daemon();
    let mut c = env.connect();
    let d = c
        .call("backup.describe", json!({ "locale": "de" }))
        .unwrap();
    assert_eq!(d["groups"][0]["label"], json!("Einstellungen"));
    assert_eq!(d["groups"][4]["default"], json!(false));

    let dir = env.private_dir("out");
    let r = c
        .call("backup.export", json!({ "dir": dir, "groups": null }))
        .unwrap();
    let ids: Vec<_> = r["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["settings", "programs", "automations", "scripts", "fans"]
    );
    assert_eq!(r["version"], json!(env!("CARGO_PKG_VERSION")));
    assert!(!dir.join("history").exists());
    // Writes only below <dir>/<group>/.
    let top: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(top.len(), 5, "{top:?}");
    let e = c
        .call(
            "backup.export",
            json!({ "dir": env.private_dir("o2"), "groups": ["nope"] }),
        )
        .unwrap_err();
    assert_eq!(e["field"], json!("groups"));
}

/// Every unusable folder is refused with `backup.bad-dir` and nothing is written.
#[test]
fn unusable_folders_are_refused() {
    let env = Env::new("bk-dirs");
    let _service = env.daemon();
    let mut c = env.connect();
    let not_empty = env.private_dir("full");
    std::fs::write(not_empty.join("x"), "").unwrap();
    let open = env.private_dir("open");
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let real = env.private_dir("real");
    let link = env.runtime.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let file = env.runtime.join("file");
    std::fs::write(&file, "").unwrap();
    for dir in [
        json!("relative/dir"),
        json!(env.runtime.join("missing")),
        json!(not_empty),
        json!(open),
        json!(link),
        json!(file),
        json!(null),
    ] {
        let e = c
            .call(
                "backup.export",
                json!({ "dir": dir, "groups": ["settings"] }),
            )
            .unwrap_err();
        assert_eq!(e["message"], json!("backup.bad-dir"), "{dir}");
    }
    let e = c
        .call(
            "backup.import",
            json!({ "dir": open, "groups": ["settings"] }),
        )
        .unwrap_err();
    assert_eq!(e["message"], json!("backup.bad-dir"));
    assert!(std::fs::read_dir(&real).unwrap().next().is_none());
}

/// Exports the default groups of a filled profile into a new folder.
fn exported(env: &Env, name: &str) -> PathBuf {
    let dir = env.runtime.join(name);
    let (ok, _, err) = env.run(&["backup", "export", dir.to_str().unwrap()]);
    assert!(ok, "{err}");
    dir
}

/// Broken, foreign or newer backups are refused before anything changes:
/// all or nothing.
#[test]
fn invalid_backups_change_nothing() {
    let src = Env::new("bk-src");
    fill(&src);
    let target = Env::new("bk-target");
    std::fs::create_dir_all(target.config_dir()).unwrap();
    std::fs::write(target.config_file(), r#"{"history_days":5}"#).unwrap();
    let _service = target.daemon();
    let mut c = target.connect();
    let before = tree(&target.config_dir());

    type Spoil = fn(&Path);
    let cases: [(&str, Spoil, &str); 11] = [
        (
            "program",
            |d| {
                std::fs::write(
                    d.join("programs/programs.json"),
                    r#"{"format":1,"items":[{"id":"x","name":"X","origin":"added"}]}"#,
                )
                .unwrap()
            },
            "backup.invalid:programs",
        ),
        (
            "missing",
            |d| std::fs::remove_dir_all(d.join("programs")).unwrap(),
            "backup.invalid:programs",
        ),
        (
            "extra",
            |d| std::fs::write(d.join("settings/extra.txt"), "").unwrap(),
            "backup.invalid:settings",
        ),
        (
            "json",
            |d| std::fs::write(d.join("automations/automations.json"), "{").unwrap(),
            "backup.invalid:automations",
        ),
        (
            "setting",
            |d| std::fs::write(d.join("settings/config.json"), r#"{"history_days":0}"#).unwrap(),
            "backup.invalid:settings",
        ),
        (
            "newer-doc",
            |d| {
                std::fs::write(
                    d.join("programs/programs.json"),
                    r#"{"format":2,"items":[]}"#,
                )
                .unwrap()
            },
            "backup.too-new",
        ),
        (
            "newer-group",
            |d| {
                std::fs::write(
                    d.join("scripts/format.json"),
                    r#"{"format":2,"os":"linux"}"#,
                )
                .unwrap()
            },
            "backup.too-new",
        ),
        (
            "link",
            |d| {
                std::os::unix::fs::symlink("/etc/passwd", d.join("scripts/scripts/rule-1/x.sh"))
                    .unwrap()
            },
            "backup.invalid:scripts",
        ),
        (
            "nested",
            |d| std::fs::create_dir_all(d.join("scripts/scripts/rule-1/sub")).unwrap(),
            "backup.invalid:scripts",
        ),
        (
            "bad-id",
            |d| std::fs::create_dir_all(d.join("scripts/scripts/../x/../Bad")).unwrap(),
            "backup.invalid:scripts",
        ),
        (
            "big",
            |d| {
                let f = std::fs::File::create(d.join("scripts/scripts/rule-1/big.bin")).unwrap();
                f.set_len(100 * 1024 * 1024 + 1).unwrap();
            },
            "backup.invalid:scripts",
        ),
    ];
    for (name, spoil, code) in cases {
        let dir = exported(&src, name);
        spoil(&dir);
        let e = c
            .call(
                "backup.import",
                json!({ "dir": dir, "groups": ["settings", "programs", "automations", "scripts"] }),
            )
            .unwrap_err();
        assert_eq!(e["message"], json!(code), "{name}");
        assert_eq!(tree(&target.config_dir()), before, "{name}");
    }
    assert_eq!(
        c.call("get", json!({})).unwrap()["values"]["history_days"],
        json!(5)
    );
}

#[test]
fn a_history_that_is_no_database_is_refused() {
    let src = Env::new("bk-hsrc");
    fill(&src);
    let dir = src.runtime.join("h");
    assert!(
        src.run(&[
            "backup",
            "export",
            dir.to_str().unwrap(),
            "--groups",
            "history"
        ])
        .0
    );
    std::fs::write(dir.join("history/history.sqlite"), "not a database").unwrap();
    let target = Env::new("bk-htarget");
    let (ok, _, err) = target.run(&[
        "backup",
        "import",
        dir.to_str().unwrap(),
        "--groups",
        "history",
    ]);
    assert!(!ok);
    assert!(err.contains("backup.invalid:history"), "{err}");
}

/// Backup edge case 7: an import through the running service reaches every
/// client at once.
#[test]
fn import_through_the_service_notifies_every_client() {
    let src = Env::new("bk-nsrc");
    fill(&src);
    let dir = exported(&src, "n");
    let env = Env::new("bk-notify");
    let _service = env.daemon();
    let (mut hub, mut window) = (env.connect(), env.connect());
    hub.hello();
    assert_eq!(
        window.call("systems.overview", json!({})).unwrap()["programs"],
        json!(0)
    );
    let (ok, out, err) = env.run(&["backup", "import", dir.to_str().unwrap()]);
    assert!(ok, "{err}");
    assert!(out.contains("Restored"), "{out}");
    for c in [&mut hub, &mut window] {
        let changed = c.notes("changed", Duration::from_millis(500));
        assert_eq!(changed.last().unwrap()["values"]["history_days"], json!(7));
        assert!(
            !c.notes("programs-changed", Duration::from_millis(10))
                .is_empty()
        );
        assert!(
            !c.notes("automations-changed", Duration::from_millis(10))
                .is_empty()
        );
    }
    assert_eq!(
        window.call("systems.overview", json!({})).unwrap()["programs"],
        json!(1)
    );
}

/// Backup edge case 10: scripts from the other system come along with a
/// warning; an unknown system is refused.
#[test]
fn scripts_from_the_other_system_come_with_a_warning() {
    let src = Env::new("bk-wsrc");
    fill(&src);
    let dir = exported(&src, "w");
    let env = Env::new("bk-win");
    let _service = env.daemon();
    let mut c = env.connect();
    let r = c
        .call(
            "backup.import",
            json!({ "dir": dir, "groups": ["scripts"], "source_os": "windows" }),
        )
        .unwrap();
    assert_eq!(r["applied"], json!(["scripts"]));
    assert_eq!(r["warnings"], json!(["systems.scripts-other-os"]));
    assert!(env.config_dir().join("scripts/rule-1/before.sh").is_file());
    let e = c
        .call(
            "backup.import",
            json!({ "dir": dir, "groups": ["scripts"], "source_os": "mac" }),
        )
        .unwrap_err();
    assert_eq!(e["field"], json!("source_os"));

    // The automations that would run them stay off, as the hub promises.
    for (os, enabled) in [("windows", false), ("linux", true)] {
        c.call(
            "backup.import",
            json!({ "dir": dir, "groups": ["automations"], "source_os": os }),
        )
        .unwrap();
        let file = std::fs::read(env.config_dir().join("automations.json")).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&file).unwrap();
        assert_eq!(doc["items"][0]["enabled"], json!(enabled), "{os}");
    }
}

/// Fan settings travel with the backup; an older backup without them still
/// imports, and the missing group is reported as skipped.
#[test]
fn fan_settings_round_trip_and_old_backups_still_import() {
    let a = Env::new("bk-fans-a");
    let b = Env::new("bk-fans-b");
    std::fs::create_dir_all(a.config_dir()).unwrap();
    let fans = json!({
        "groups": [{ "id": "front", "name": "Front" }],
        "fans": { "nct6687:platform/nct6687.2592:pwm1": { "name": "Front 1", "group": "front" } }
    });
    std::fs::write(a.config_dir().join("fans.json"), fans.to_string()).unwrap();
    let dir = a.private_dir("out");
    let (ok, _, err) = a.run(&["backup", "export", dir.to_str().unwrap()]);
    assert!(ok, "{err}");
    let (ok, _, err) = b.run(&["backup", "import", dir.to_str().unwrap()]);
    assert!(ok, "{err}");
    let restored: Value =
        serde_json::from_str(&std::fs::read_to_string(b.config_dir().join("fans.json")).unwrap())
            .unwrap();
    assert_eq!(
        restored["fans"]["nct6687:platform/nct6687.2592:pwm1"]["name"],
        json!("Front 1")
    );
    assert_eq!(restored["groups"][0]["name"], json!("Front"));

    // A backup of 0.3.0 has no `fans` folder.
    std::fs::remove_dir_all(dir.join("fans")).unwrap();
    let c = Env::new("bk-fans-c");
    let _service = c.daemon();
    let mut conn = c.connect();
    let r = conn.call("backup.import", json!({ "dir": dir })).unwrap();
    assert_eq!(r["skipped"], json!(["fans"]));
    // Chosen on purpose, it must be there.
    let err = conn
        .call("backup.import", json!({ "dir": dir, "groups": ["fans"] }))
        .unwrap_err();
    assert!(
        err["message"].as_str().unwrap().starts_with("backup."),
        "{err}"
    );

    // A broken fan file in a backup is refused like every other group.
    std::fs::create_dir_all(dir.join("fans")).unwrap();
    std::fs::copy(
        dir.join("settings/format.json"),
        dir.join("fans/format.json"),
    )
    .unwrap();
    std::fs::write(
        dir.join("fans/fans.json"),
        r#"{"groups":[{"id":"x","name":""}]}"#,
    )
    .unwrap();
    let err = conn
        .call("backup.import", json!({ "dir": dir, "groups": ["fans"] }))
        .unwrap_err();
    assert_eq!(err["message"], json!("backup.invalid:fans"));
}
