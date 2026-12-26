//! Backup settings (`backup.json`), the state of this computer's backups
//! (`backup-status.json`), the schedule and the thinning of automatic
//! backups.
//!
//! File names: `tuxhub-backup-<YYYY-MM-DD-HHMM>-<host>[-auto|-before-restore].tuxhub-backup`,
//! local time. Only automatic backups (`-auto`) are thinned: 7 daily, 4
//! weekly and 6 monthly stay. Manual backups are never deleted, backups
//! taken before a restore only after 30 days.

use super::{BackupError, Result};
use chrono::{
    DateTime, Datelike, Duration as Days, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const EXT: &str = "tuxhub-backup";
pub const PREFIX: &str = "tuxhub-backup-";
const MAX_FILE: u64 = 256 * 1024;
const MAX_CUSTOM: usize = 32;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Frequency {
    #[default]
    Off,
    Daily,
    Weekly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupSettings {
    /// Folder the backups go to (USB stick, NAS, Nextcloud folder).
    pub folder: Option<PathBuf>,
    pub frequency: Frequency,
    /// Local time `HH:MM`.
    pub time: String,
    /// 1 = Monday … 7 = Sunday (weekly only).
    pub weekday: u8,
    /// Item key -> folders the user added (`{home}/…`).
    pub custom: BTreeMap<String, Vec<String>>,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self {
            folder: None,
            frequency: Frequency::Off,
            time: "20:00".into(),
            weekday: 7,
            custom: BTreeMap::new(),
        }
    }
}

fn read_small(path: &Path) -> Option<Vec<u8>> {
    if std::fs::metadata(path).ok()?.len() > MAX_FILE {
        return None;
    }
    std::fs::read(path).ok()
}

fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value).expect("serializes"))
        .map_err(BackupError::io)?;
    std::fs::rename(&tmp, path).map_err(BackupError::io)
}

impl BackupSettings {
    /// Reads the settings; invalid values fall back to their defaults.
    pub fn load(path: &Path) -> Self {
        let mut s: Self = read_small(path)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        s.sanitize();
        s
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        save_json(path, self)
    }

    fn sanitize(&mut self) {
        if parse_time(&self.time).is_none() {
            self.time = Self::default().time;
        }
        if !(1..=7).contains(&self.weekday) {
            self.weekday = 7;
        }
        if self.folder.as_ref().is_some_and(|f| !f.is_absolute()) {
            self.folder = None;
        }
        self.custom.retain(|k, v| {
            v.retain(|p| {
                super::paths::RootPath::parse(p).is_some_and(|r| {
                    r.root == super::paths::Root::Home && super::restore::custom_folder_ok(&r.rel)
                })
            });
            super::format::valid_key(k) && !v.is_empty()
        });
        for v in self.custom.values_mut() {
            v.truncate(MAX_CUSTOM);
        }
    }

    /// Checks settings the interface sends.
    pub fn validate(&self) -> Result<()> {
        if parse_time(&self.time).is_none() || !(1..=7).contains(&self.weekday) {
            return Err(BackupError::new(
                "backup.bad-schedule",
                "invalid time or weekday",
            ));
        }
        if self.folder.as_ref().is_some_and(|f| !f.is_absolute()) {
            return Err(BackupError::new(
                "backup.no-folder",
                "the folder must be an absolute path",
            ));
        }
        let mut copy = self.clone();
        copy.sanitize();
        if copy.custom != self.custom {
            return Err(BackupError::new(
                "backup.bad-folder",
                "an added folder is not inside the home folder",
            ));
        }
        Ok(())
    }

    /// The settings of a restored `backup.json` on this computer: the plan
    /// and added folders come along, the folder stays this computer's.
    pub fn merged(&self, restored: &BackupSettings) -> BackupSettings {
        let mut out = restored.clone();
        out.folder = self.folder.clone();
        out
    }
}

pub fn parse_time(s: &str) -> Option<NaiveTime> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    NaiveTime::from_hms_opt(h.parse().ok()?, m.parse().ok()?, 0)
}

/// The latest planned time at or before `now`.
pub fn last_slot(s: &BackupSettings, now: DateTime<Local>) -> Option<DateTime<Local>> {
    let time = parse_time(&s.time)?;
    let at = |d: NaiveDate| Local.from_local_datetime(&d.and_time(time)).earliest();
    let today = now.date_naive();
    match s.frequency {
        Frequency::Off => None,
        Frequency::Daily => (0..3)
            .filter_map(|back| at(today - Days::days(back)))
            .find(|t| *t <= now),
        Frequency::Weekly => (0..15)
            .map(|back| today - Days::days(back))
            .filter(|d| d.weekday().number_from_monday() == u32::from(s.weekday))
            .filter_map(at)
            .find(|t| *t <= now),
    }
}

/// The next planned time after `now`.
pub fn next_slot(s: &BackupSettings, now: DateTime<Local>) -> Option<DateTime<Local>> {
    let time = parse_time(&s.time)?;
    let today = now.date_naive();
    let days: Box<dyn Iterator<Item = i64>> = match s.frequency {
        Frequency::Off => return None,
        Frequency::Daily => Box::new(0..3),
        Frequency::Weekly => Box::new(0..15),
    };
    days.map(|fwd| today + Days::days(fwd))
        .filter(|d| {
            s.frequency == Frequency::Daily
                || d.weekday().number_from_monday() == u32::from(s.weekday)
        })
        .filter_map(|d| Local.from_local_datetime(&d.and_time(time)).earliest())
        .find(|t| *t > now)
}

/// Whether an automatic backup is due: a planned time passed since the last
/// attempt (missed ones too, e.g. while the computer was off).
pub fn due(
    s: &BackupSettings,
    last_attempt: Option<DateTime<Local>>,
    now: DateTime<Local>,
) -> bool {
    let Some(slot) = last_slot(s, now) else {
        return false;
    };
    last_attempt.is_none_or(|a| a < slot)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Ok,
    Warnings,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStatus {
    /// RFC 3339.
    pub time: String,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default)]
    pub bytes: u64,
    /// Error code, for the interface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub automatic: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub last: Option<RunStatus>,
    /// Last scheduled attempt, RFC 3339; a failed one counts too, so the
    /// next try waits for the next planned time.
    pub last_attempt: Option<String>,
}

impl Status {
    pub fn load(path: &Path) -> Self {
        read_small(path)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        save_json(path, self)
    }

    pub fn last_attempt(&self) -> Option<DateTime<Local>> {
        self.last_attempt
            .as_deref()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Local))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileKind {
    Manual,
    Auto,
    BeforeRestore,
}

impl FileKind {
    fn suffix(self) -> &'static str {
        match self {
            Self::Manual => "",
            Self::Auto => "-auto",
            Self::BeforeRestore => "-before-restore",
        }
    }
}

/// The host name, reduced to letters, digits and `-`.
pub fn host_name() -> String {
    let raw = if cfg!(windows) {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    } else {
        std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default()
    };
    let clean: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    clean_host(&clean)
}

/// A host name for file names: never empty, and never ending like a kind
/// (`-auto`, `-before-restore`), so a manual backup is never taken for an
/// automatic one.
fn clean_host(raw: &str) -> String {
    let clean = raw.trim_matches('-').to_string();
    if clean.is_empty() {
        return "computer".into();
    }
    if clean.ends_with(FileKind::Auto.suffix()) || clean.ends_with(FileKind::BeforeRestore.suffix())
    {
        return format!("{clean}-pc");
    }
    clean
}

/// The name of a new backup.
pub fn file_name(at: DateTime<Local>, host: &str, kind: FileKind) -> String {
    format!(
        "{PREFIX}{}-{host}{}.{EXT}",
        at.format("%Y-%m-%d-%H%M"),
        kind.suffix()
    )
}

/// The time, kind and host of a backup by its name; other files are `None`.
pub fn parse_name(name: &str) -> Option<(NaiveDateTime, FileKind, String)> {
    let stem = name.strip_suffix(&format!(".{EXT}"))?;
    let rest = stem.strip_prefix(PREFIX)?;
    let stamp = rest.get(..15)?;
    let time = NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d-%H%M").ok()?;
    let host = rest.get(15..)?.strip_prefix('-')?;
    let (kind, host) = if let Some(h) = host.strip_suffix(FileKind::BeforeRestore.suffix()) {
        (FileKind::BeforeRestore, h)
    } else if let Some(h) = host.strip_suffix(FileKind::Auto.suffix()) {
        (FileKind::Auto, h)
    } else {
        (FileKind::Manual, host)
    };
    Some((time, kind, host.to_string()))
}

/// The automatic backups of `host` to delete from the names in a folder.
/// Backups of other computers in a shared folder are left alone.
pub fn thin(names: &[String], now: NaiveDateTime, host: &str) -> Vec<String> {
    let mut auto: Vec<(NaiveDateTime, &String)> = vec![];
    let mut delete = vec![];
    for n in names {
        match parse_name(n) {
            // One from the future is not a backup of this computer; it would
            // take the place of a real one.
            Some((t, FileKind::Auto, h)) if h == host && t <= now => auto.push((t, n)),
            Some((t, FileKind::BeforeRestore, h)) if h == host && now - t > Days::days(30) => {
                delete.push(n.clone())
            }
            _ => {}
        }
    }
    // Newest first: the first of each day, week and month is its latest.
    auto.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut keep: BTreeSet<&String> = BTreeSet::new();
    let mut take = |key: &dyn Fn(&NaiveDateTime) -> (i32, u32), count: usize| {
        let mut seen = BTreeSet::new();
        for (t, n) in &auto {
            if seen.len() == count && !seen.contains(&key(t)) {
                break;
            }
            if seen.insert(key(t)) {
                keep.insert(*n);
            }
        }
    };
    take(&|t| (t.year(), t.ordinal()), 7);
    take(&|t| (t.iso_week().year(), t.iso_week().week()), 4);
    take(&|t| (t.year(), t.month()), 6);
    delete.extend(
        auto.iter()
            .filter(|(_, n)| !keep.contains(n))
            .map(|(_, n)| (*n).clone()),
    );
    delete.sort();
    delete
}

/// Deletes what [`thin`] says from `folder`. Returns the deleted names.
pub fn thin_folder(folder: &Path, now: NaiveDateTime, host: &str) -> Result<Vec<String>> {
    let mut names = vec![];
    for e in std::fs::read_dir(folder).map_err(BackupError::io)? {
        let e = e.map_err(BackupError::io)?;
        if e.metadata()
            .map_err(BackupError::io)
            .is_ok_and(|m| m.is_file() && m.len() > 0)
            && let Some(n) = e.file_name().to_str()
        {
            names.push(n.to_string());
        }
    }
    let gone = thin(&names, now, host);
    for n in &gone {
        std::fs::remove_file(folder.join(n)).map_err(BackupError::io)?;
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::archive::tests::temp;

    fn at(s: &str) -> DateTime<Local> {
        Local
            .from_local_datetime(&NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap())
            .unwrap()
    }

    fn daily(time: &str) -> BackupSettings {
        BackupSettings {
            frequency: Frequency::Daily,
            time: time.into(),
            ..Default::default()
        }
    }

    #[test]
    fn settings_fall_back_and_merge() {
        let dir = temp("bk-settings");
        let p = dir.join("backup.json");
        std::fs::write(&p, r#"{"time":"25:00","weekday":9,"folder":"relative","frequency":"weekly","custom":{"app.desktop.steam.desktop":["{home}/Games","{config}/x","/etc","{home}","{home}/.ssh","{home}/a/.gnupg"],"bad key":["{home}/a"]}}"#).unwrap();
        let s = BackupSettings::load(&p);
        assert_eq!(s.time, "20:00");
        assert_eq!(s.weekday, 7);
        assert_eq!(s.folder, None);
        assert_eq!(s.frequency, Frequency::Weekly);
        assert_eq!(s.custom.len(), 1);
        assert_eq!(s.custom["app.desktop.steam.desktop"], ["{home}/Games"]);
        let here = BackupSettings {
            folder: Some("/run/media/usb".into()),
            ..Default::default()
        };
        let m = here.merged(&s);
        assert_eq!(m.folder, here.folder);
        assert_eq!(m.frequency, Frequency::Weekly);
        let mut bad = BackupSettings::default();
        bad.custom.insert("hub".into(), vec!["{config}/x".into()]);
        assert_eq!(bad.validate().unwrap_err().code, "backup.bad-folder");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn daily_and_weekly_slots() {
        let s = daily("20:00");
        assert_eq!(
            last_slot(&s, at("2026-12-06 19:59")),
            Some(at("2026-12-05 20:00"))
        );
        assert_eq!(
            last_slot(&s, at("2026-12-06 20:00")),
            Some(at("2026-12-06 20:00"))
        );
        assert_eq!(
            next_slot(&s, at("2026-12-06 20:00")),
            Some(at("2026-12-07 20:00"))
        );
        // 2026-12-06 is a Sunday.
        let w = BackupSettings {
            frequency: Frequency::Weekly,
            weekday: 3,
            time: "08:30".into(),
            ..Default::default()
        };
        assert_eq!(
            last_slot(&w, at("2026-12-06 12:00")),
            Some(at("2026-12-02 08:30"))
        );
        assert_eq!(
            next_slot(&w, at("2026-12-06 12:00")),
            Some(at("2026-12-09 08:30"))
        );
        assert_eq!(
            next_slot(&BackupSettings::default(), at("2026-12-06 12:00")),
            None
        );
    }

    #[test]
    fn missed_runs_are_due_once() {
        let s = daily("20:00");
        // The computer was off at 20:00 yesterday and today.
        assert!(due(
            &s,
            Some(at("2026-12-04 20:01")),
            at("2026-12-06 21:00")
        ));
        // After the catch-up nothing more is due until the next time.
        assert!(!due(
            &s,
            Some(at("2026-12-06 21:05")),
            at("2026-12-06 23:00")
        ));
        assert!(due(&s, None, at("2026-12-06 21:00")));
        assert!(!due(
            &BackupSettings::default(),
            None,
            at("2026-12-06 21:00")
        ));
    }

    #[test]
    fn names_round_trip() {
        let t = at("2026-12-06 14:03");
        let n = file_name(t, "my-pc", FileKind::Auto);
        assert_eq!(n, "tuxhub-backup-2026-12-06-1403-my-pc-auto.tuxhub-backup");
        assert_eq!(
            parse_name(&n),
            Some((t.naive_local(), FileKind::Auto, "my-pc".to_string()))
        );
        assert_eq!(
            parse_name(&file_name(t, "pc", FileKind::BeforeRestore))
                .unwrap()
                .1,
            FileKind::BeforeRestore
        );
        assert_eq!(
            parse_name(&file_name(t, "pc", FileKind::Manual)).unwrap().1,
            FileKind::Manual
        );
        for other in [
            "notes.txt",
            "tuxhub-backup-x.tuxhub-backup",
            "tuxhub-backup-2026-12-06-1403.tuxhub-backup",
        ] {
            assert_eq!(parse_name(other), None, "{other}");
        }
        let h = host_name();
        assert!(!h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }

    /// A folder shared by several computers: each thins only its own.
    #[test]
    fn thinning_leaves_other_computers_alone() {
        let now = at("2026-12-06 21:00").naive_local();
        let mut names = vec![];
        for back in 0..40 {
            let t = at("2026-12-06 20:00") - Days::days(back);
            names.push(file_name(t, "desk", FileKind::Auto));
            names.push(file_name(t, "lap", FileKind::Auto));
        }
        names.push(file_name(
            at("2026-10-01 10:00"),
            "lap",
            FileKind::BeforeRestore,
        ));
        let gone = thin(&names, now, "desk");
        assert!(!gone.is_empty());
        assert!(gone.iter().all(|n| n.contains("-desk-")), "{gone:?}");
    }

    /// A computer named like a kind keeps its manual backups.
    #[test]
    fn host_names_never_end_like_a_kind() {
        assert_eq!(clean_host("media-auto"), "media-auto-pc");
        assert_eq!(clean_host("x-before-restore"), "x-before-restore-pc");
        assert_eq!(clean_host("--"), "computer");
        let t = at("2026-12-06 10:00");
        let manual = file_name(t, &clean_host("media-auto"), FileKind::Manual);
        assert_eq!(parse_name(&manual).unwrap().1, FileKind::Manual);
        let auto = file_name(t, &clean_host("media-auto"), FileKind::Auto);
        assert_eq!(parse_name(&auto).unwrap().2, "media-auto-pc");
    }

    /// Edge case 18.
    #[test]
    fn thinning_keeps_7_daily_4_weekly_6_monthly_and_never_manual() {
        let now = at("2026-12-06 21:00").naive_local();
        let mut names = vec![];
        // One automatic backup every day for a year.
        for back in 0..365 {
            let t = at("2026-12-06 20:00") - Days::days(back);
            names.push(file_name(t, "pc", FileKind::Auto));
        }
        // Manual backups, old and new.
        names.push(file_name(at("2025-01-01 10:00"), "pc", FileKind::Manual));
        names.push(file_name(at("2026-12-06 10:00"), "pc", FileKind::Manual));
        // Before a restore: 10 and 40 days ago.
        names.push(file_name(
            at("2026-11-26 10:00"),
            "pc",
            FileKind::BeforeRestore,
        ));
        names.push(file_name(
            at("2026-10-27 10:00"),
            "pc",
            FileKind::BeforeRestore,
        ));
        names.push("holiday-photos.zip".into());
        let gone = thin(&names, now, "pc");
        let kept: Vec<&String> = names.iter().filter(|n| !gone.contains(n)).collect();
        let kept_auto = kept
            .iter()
            .filter(|n| n.ends_with("-auto.tuxhub-backup"))
            .count();
        // 7 days + 3 more weeks + 5 more months (the newest of a week or a
        // month can be one of the days already kept).
        assert!((7..=17).contains(&kept_auto), "{kept_auto}");
        for d in 0..7 {
            assert!(kept.contains(&&file_name(
                at("2026-12-06 20:00") - Days::days(d),
                "pc",
                FileKind::Auto
            )));
        }
        assert!(
            gone.iter()
                .all(|n| n.ends_with("-auto.tuxhub-backup") || n.contains("2026-10-27"))
        );
        assert!(
            kept.iter().any(|n| n.contains("2025-01-01")),
            "manual backups stay"
        );
        assert!(
            kept.iter()
                .any(|n| n.contains("2026-11-26") && n.contains("before-restore"))
        );
        assert!(
            gone.iter().any(|n| n.contains("2026-10-27")),
            "old before-restore goes"
        );
        assert!(kept.iter().any(|n| *n == "holiday-photos.zip"));
        // Six months are covered.
        let months: BTreeSet<_> = kept
            .iter()
            .filter_map(|n| parse_name(n).map(|(t, k, _)| (t, k)))
            .filter(|(_, k)| *k == FileKind::Auto)
            .map(|(t, _)| (t.year(), t.month()))
            .collect();
        assert_eq!(months.len(), 6);
    }

    /// Files with a date to come, or empty ones, take no place of a backup.
    #[test]
    fn planted_files_do_not_push_out_backups() {
        let dir = temp("bk-thin-planted");
        let now = at("2026-12-06 21:00").naive_local();
        let real = file_name(at("2026-12-06 20:00"), "pc", FileKind::Auto);
        std::fs::write(dir.join(&real), b"x").unwrap();
        for m in 1..=8 {
            let n = file_name(at(&format!("2027-{m:02}-03 10:00")), "pc", FileKind::Auto);
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let empty = file_name(at("2026-12-06 20:30"), "pc", FileKind::Auto);
        std::fs::write(dir.join(empty), b"").unwrap();
        assert!(thin_folder(&dir, now, "pc").unwrap().is_empty());
        assert!(dir.join(real).is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn thin_folder_deletes_only_named_files() {
        let dir = temp("bk-thin");
        let now = at("2026-12-06 21:00").naive_local();
        let old = file_name(
            at("2026-12-06 20:00") - Days::days(400),
            "pc",
            FileKind::Auto,
        );
        let manual = file_name(at("2020-01-01 10:00"), "pc", FileKind::Manual);
        for n in [&old, &manual] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        for d in 0..8 {
            std::fs::write(
                dir.join(file_name(
                    at("2026-12-06 20:00") - Days::days(d),
                    "pc",
                    FileKind::Auto,
                )),
                b"x",
            )
            .unwrap();
        }
        // A second automatic backup on the same day: only the newest stays.
        let early = file_name(at("2026-12-06 08:00"), "pc", FileKind::Auto);
        std::fs::write(dir.join(&early), b"x").unwrap();
        let gone = thin_folder(&dir, now, "pc").unwrap();
        assert_eq!(gone, std::slice::from_ref(&early));
        assert!(!dir.join(&early).exists());
        assert!(dir.join(&manual).exists());
        // The old one is the newest of its month: one of the six monthly.
        assert!(dir.join(&old).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
