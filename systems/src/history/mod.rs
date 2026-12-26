//! The history: live values of the last 15 minutes in memory (every
//! sample), and in `history.sqlite` one row per minute (mean and maximum)
//! and the events.
//!
//! A gap (the PC was asleep, the service did not run) stays a gap: queries
//! return `null` there and never draw a line across it.

use crate::collect::Snapshot;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

/// How long the values of every sample stay in memory.
pub const RING_MS: i64 = 15 * 60 * 1000;
/// The database never grows beyond this; the oldest days go first.
pub const MAX_BYTES: u64 = 500 * 1024 * 1024;
const FORMAT: i64 = 1;
const MINUTE_MS: i64 = 60_000;

type Key = (String, String);

/// The database in the data folder.
pub fn path(data_dir: &Path) -> PathBuf {
    crate::config::history_file(data_dir)
}

#[derive(Default, Clone, Copy)]
struct Minute {
    sum: f64,
    count: u32,
    max: f64,
}

pub struct History {
    path: PathBuf,
    conn: Option<Connection>,
    ring: BTreeMap<Key, VecDeque<(i64, Option<f64>)>>,
    minute: i64,
    acc: BTreeMap<Key, Minute>,
}

/// Creates the tables of a new or existing database.
fn prepare(conn: &Connection) -> rusqlite::Result<()> {
    // Only takes effect in a new, empty database.
    conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS samples(
           subject TEXT NOT NULL, metric TEXT NOT NULL, minute INTEGER NOT NULL,
           avg REAL, max REAL, PRIMARY KEY(subject, metric, minute)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS events(
           id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, kind TEXT NOT NULL,
           subject TEXT, data TEXT);
         CREATE INDEX IF NOT EXISTS events_ts ON events(ts);
         CREATE TABLE IF NOT EXISTS runs(
           id INTEGER PRIMARY KEY, program TEXT NOT NULL, start INTEGER NOT NULL,
           end INTEGER, how TEXT, pids TEXT);
         CREATE INDEX IF NOT EXISTS runs_program ON runs(program, start);",
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES ('format', ?1)",
        params![FORMAT.to_string()],
    )?;
    Ok(())
}

/// Opens the database and checks that it is intact.
fn open_checked(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    let ok: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if ok != "ok" {
        return Err(rusqlite::Error::InvalidQuery);
    }
    prepare(&conn)?;
    // Runs that were open when the service stopped end with it.
    conn.execute(
        "UPDATE runs SET end = (SELECT MAX(minute) * 60000 FROM samples
           WHERE subject = 'prog:' || runs.program), how = 'service-stopped'
         WHERE end IS NULL",
        [],
    )?;
    conn.execute(
        "UPDATE runs SET end = start WHERE end IS NULL OR end < start",
        [],
    )?;
    let format: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| {
            r.get(0)
        })
        .optional()?;
    if format.and_then(|f| f.parse::<i64>().ok()).unwrap_or(0) > FORMAT {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(conn)
}

fn sidecars(path: &Path) -> [PathBuf; 2] {
    let with = |suffix: &str| {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        PathBuf::from(p)
    };
    [with("-wal"), with("-shm")]
}

impl History {
    /// Opens the history at `path`. A damaged file (or one of a newer
    /// version) is set aside as `history.sqlite.broken-<time>` and a new
    /// one is created; the event `history-reset` says so.
    pub fn open(path: &Path, now_ms: i64) -> Self {
        if let Some(dir) = path.parent() {
            // Holds what scripts printed and which programs ran.
            let _ = crate::config::private_dir(dir);
        }
        let mut reset = false;
        let conn = match open_checked(path) {
            Ok(c) => Some(c),
            Err(_) => {
                reset = true;
                let mut aside = path.as_os_str().to_owned();
                aside.push(format!(".broken-{}", now_ms / 1000));
                let _ = std::fs::rename(path, &aside);
                for s in sidecars(path) {
                    let _ = std::fs::remove_file(s);
                }
                open_checked(path).ok()
            }
        };
        let mut h = Self {
            path: path.to_path_buf(),
            conn,
            ring: BTreeMap::new(),
            minute: now_ms / MINUTE_MS,
            acc: BTreeMap::new(),
        };
        if reset {
            h.event(now_ms, "history-reset", None, Value::Null);
        }
        h
    }

    /// Writes the open minute and closes the database, before its file is
    /// replaced by an import.
    pub fn close(&mut self) {
        self.flush();
        self.conn = None;
    }

    /// Opens the database again after `close`.
    pub fn reopen(&mut self, now_ms: i64) {
        let ring = std::mem::take(&mut self.ring);
        *self = Self::open(&self.path, now_ms);
        self.ring = ring;
    }

    /// Adds a measurement.
    pub fn record(&mut self, snap: &Snapshot) {
        let minute = snap.ts_ms / MINUTE_MS;
        if minute != self.minute {
            self.flush();
            self.minute = minute;
        }
        for (subject, metrics) in &snap.subjects {
            for (metric, value) in metrics {
                let key = (subject.clone(), metric.to_string());
                let ring = self.ring.entry(key.clone()).or_default();
                ring.push_back((snap.ts_ms, *value));
                while ring.front().is_some_and(|(t, _)| *t < snap.ts_ms - RING_MS) {
                    ring.pop_front();
                }
                if let Some(v) = value {
                    let a = self.acc.entry(key).or_default();
                    a.max = if a.count == 0 { *v } else { a.max.max(*v) };
                    a.sum += v;
                    a.count += 1;
                }
            }
        }
    }

    /// Adds to a sum of the open minute, such as transferred bytes.
    pub fn add(&mut self, subject: &str, metric: &str, value: f64) {
        let key = (subject.to_string(), metric.to_string());
        let a = self.acc.entry(key).or_default();
        a.sum += value;
        a.max = a.sum;
        // The "mean" of one value is the sum.
        a.count = 1;
    }

    /// The total of what `add` got since `from_ms`.
    pub fn total_since(&self, subject: &str, metric: &str, from_ms: i64) -> f64 {
        let open = self.acc.get(&(subject.to_string(), metric.to_string()));
        self.sum_since(subject, metric, from_ms) + open.map_or(0.0, |a| a.sum)
    }

    /// Marks a gap, after the PC slept: no line is drawn across it.
    pub fn gap(&mut self, ts_ms: i64) {
        for ring in self.ring.values_mut() {
            ring.push_back((ts_ms, None));
        }
    }

    /// Writes the means and maxima of the open minute.
    fn flush(&mut self) {
        let acc = std::mem::take(&mut self.acc);
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let Ok(tx) = conn.transaction() else { return };
        {
            let Ok(mut stmt) = tx.prepare_cached(
                "INSERT OR REPLACE INTO samples(subject, metric, minute, avg, max)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            ) else {
                return;
            };
            for ((subject, metric), a) in &acc {
                let _ = stmt.execute(params![
                    subject,
                    metric,
                    self.minute,
                    a.sum / f64::from(a.count),
                    a.max
                ]);
            }
        }
        let _ = tx.commit();
    }

    /// Stores an event and returns it as JSON.
    pub fn event(&mut self, ts_ms: i64, kind: &str, subject: Option<&str>, data: Value) -> Value {
        let id = self.conn.as_ref().and_then(|c| {
            c.execute(
                "INSERT INTO events(ts, kind, subject, data) VALUES (?1, ?2, ?3, ?4)",
                params![ts_ms, kind, subject, data.to_string()],
            )
            .ok()?;
            Some(c.last_insert_rowid())
        });
        json!({ "id": id, "ts": ts_ms, "kind": kind, "subject": subject, "data": data })
    }

    /// The newest events first, optionally of one subject.
    pub fn events(&self, limit: u32, subject: Option<&str>) -> Vec<Value> {
        let Some(conn) = &self.conn else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, ts, kind, subject, data FROM events
             WHERE ?1 IS NULL OR subject = ?1 ORDER BY ts DESC, id DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![subject, limit], |r| {
            let data: Option<String> = r.get(4)?;
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "ts": r.get::<_, i64>(1)?,
                "kind": r.get::<_, String>(2)?,
                "subject": r.get::<_, Option<String>>(3)?,
                "data": data.and_then(|d| serde_json::from_str::<Value>(&d).ok()).unwrap_or(Value::Null),
            }))
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Values of a metric between two times, as `[ts_ms, value, max]`
    /// points; `null` values mark gaps. Ranges within the last 15 minutes
    /// come from memory with every sample, longer ones per minute.
    pub fn query(&self, subject: &str, metric: &str, from_ms: i64, to_ms: i64) -> Vec<Value> {
        let key = (subject.to_string(), metric.to_string());
        // Everything within the last 15 minutes is in memory: values from
        // before the service started do not exist anyway.
        if let Some(ring) = self.ring.get(&key)
            && ring.back().is_some_and(|(t, _)| from_ms >= t - RING_MS)
        {
            return ring
                .iter()
                .filter(|(t, _)| (from_ms..=to_ms).contains(t))
                .map(|(t, v)| json!([t, v, v]))
                .collect();
        }
        let Some(conn) = &self.conn else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare_cached(
            "SELECT minute, avg, max FROM samples
             WHERE subject = ?1 AND metric = ?2 AND minute BETWEEN ?3 AND ?4 ORDER BY minute",
        ) else {
            return Vec::new();
        };
        let rows: Vec<(i64, Option<f64>, Option<f64>)> = stmt
            .query_map(
                params![subject, metric, from_ms / MINUTE_MS, to_ms / MINUTE_MS],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default();
        let mut out = Vec::with_capacity(rows.len());
        let mut last: Option<i64> = None;
        for (minute, avg, max) in rows {
            if last.is_some_and(|l| minute - l > 2) {
                out.push(json!([(last.unwrap() + 1) * MINUTE_MS, null, null]));
            }
            out.push(json!([minute * MINUTE_MS, avg, max]));
            last = Some(minute);
        }
        out
    }

    /// Removes what is older than `days` and keeps the file below
    /// [`MAX_BYTES`] by removing the oldest days.
    pub fn prune(&mut self, now_ms: i64, days: u64) {
        let Some(conn) = &self.conn else { return };
        let cutoff = now_ms - days as i64 * 24 * 60 * MINUTE_MS;
        let _ = conn.execute(
            "DELETE FROM samples WHERE minute < ?1",
            params![cutoff / MINUTE_MS],
        );
        let _ = conn.execute("DELETE FROM events WHERE ts < ?1", params![cutoff]);
        let _ = conn.execute(
            "DELETE FROM runs WHERE end IS NOT NULL AND end < ?1",
            params![cutoff],
        );
        for _ in 0..365 {
            if size_of(conn) <= MAX_BYTES {
                break;
            }
            let oldest: Option<i64> = conn
                .query_row("SELECT MIN(minute) FROM samples", [], |r| r.get(0))
                .ok()
                .flatten();
            let Some(oldest) = oldest else { break };
            let _ = conn.execute(
                "DELETE FROM samples WHERE minute < ?1",
                params![oldest + 24 * 60],
            );
            let _ = conn.execute(
                "DELETE FROM events WHERE ts < ?1",
                params![(oldest + 24 * 60) * MINUTE_MS],
            );
            let _ = conn.execute_batch("PRAGMA incremental_vacuum;");
        }
        let _ = conn.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);");
    }

    /// Starts a run of a program; returns its id.
    pub fn run_started(&mut self, program: &str, ts_ms: i64, pids: &[(u32, u64)]) -> Option<i64> {
        let c = self.conn.as_ref()?;
        let pids = json!(pids).to_string();
        c.execute(
            "INSERT INTO runs(program, start, pids) VALUES (?1, ?2, ?3)",
            params![program, ts_ms, pids],
        )
        .ok()?;
        Some(c.last_insert_rowid())
    }

    pub fn run_ended(&mut self, id: i64, ts_ms: i64) {
        if let Some(c) = &self.conn {
            let _ = c.execute(
                "UPDATE runs SET end = ?2, how = 'exit' WHERE id = ?1",
                params![id, ts_ms],
            );
        }
    }

    /// The newest runs of a program: `{start, end, how}`; `end` is null
    /// while it runs.
    pub fn runs(&self, program: &str, limit: u32) -> Vec<Value> {
        let Some(c) = &self.conn else {
            return Vec::new();
        };
        let Ok(mut stmt) = c.prepare(
            "SELECT start, end, how FROM runs WHERE program = ?1 ORDER BY start DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![program, limit], |r| {
            Ok(json!({
                "start": r.get::<_, i64>(0)?,
                "end": r.get::<_, Option<i64>>(1)?,
                "how": r.get::<_, Option<String>>(2)?,
            }))
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Run time of a program since `from_ms`.
    pub fn runtime_since(&self, program: &str, from_ms: i64, now_ms: i64) -> i64 {
        self.conn
            .as_ref()
            .and_then(|c| {
                c.query_row(
                    "SELECT SUM(MIN(COALESCE(end, ?3), ?3) - MAX(start, ?2)) FROM runs
                     WHERE program = ?1 AND COALESCE(end, ?3) > ?2",
                    params![program, from_ms, now_ms],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .ok()
            })
            .flatten()
            .unwrap_or(0)
    }

    /// Sum of the minute means of a metric since `from_ms`.
    pub fn sum_since(&self, subject: &str, metric: &str, from_ms: i64) -> f64 {
        self.conn
            .as_ref()
            .and_then(|c| {
                c.query_row(
                    "SELECT TOTAL(avg) FROM samples WHERE subject = ?1 AND metric = ?2 AND minute >= ?3",
                    params![subject, metric, from_ms / MINUTE_MS],
                    |r| r.get(0),
                )
                .ok()
            })
            .unwrap_or(0.0)
    }

    /// Run time per local day for the last `days` days: `[day start, ms]`.
    /// `offset_ms` is the local time zone's offset from UTC.
    pub fn runtime_per_day(
        &self,
        program: &str,
        now_ms: i64,
        days: i64,
        offset_ms: i64,
    ) -> Vec<Value> {
        let day = 24 * 3600 * 1000;
        let today = (now_ms + offset_ms).div_euclid(day) * day - offset_ms;
        let first = today - (days - 1) * day;
        let mut totals = vec![0i64; days as usize];
        if let Some(c) = &self.conn
            && let Ok(mut stmt) = c.prepare(
                "SELECT start, COALESCE(end, ?2) FROM runs WHERE program = ?1 AND COALESCE(end, ?2) > ?3",
            )
        {
            let rows = stmt
                .query_map(params![program, now_ms, first], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
                .map(|rows| rows.flatten().collect::<Vec<_>>())
                .unwrap_or_default();
            for (start, end) in rows {
                for (i, total) in totals.iter_mut().enumerate() {
                    let (a, b) = (first + i as i64 * day, first + (i as i64 + 1) * day);
                    *total += (end.min(b) - start.max(a)).max(0);
                }
            }
        }
        totals
            .iter()
            .enumerate()
            .map(|(i, ms)| json!([first + i as i64 * day, ms]))
            .collect()
    }

    /// Size of the database file in bytes.
    pub fn size(&self) -> u64 {
        self.conn.as_ref().map_or(0, size_of)
    }
}

fn size_of(conn: &Connection) -> u64 {
    let get = |p: &str| -> u64 {
        conn.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, i64>(0))
            .map_or(0, |v| v as u64)
    };
    get("page_count") * get("page_size")
}

/// Writes a consistent copy of the database at `from` to `to` (which must
/// not exist), also while the service writes to it.
pub fn export_file(from: &Path, to: &Path) -> io::Result<bool> {
    if !from.is_file() {
        return Ok(false);
    }
    let conn = Connection::open_with_flags(from, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(io::Error::other)?;
    conn.execute("VACUUM INTO ?1", params![to.to_string_lossy()])
        .map_err(io::Error::other)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::Metrics;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tuxhub-systems-history-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("history.sqlite")
    }

    fn snap(ts_ms: i64, usage: Option<f64>) -> Snapshot {
        Snapshot {
            ts_ms,
            subjects: BTreeMap::from([("cpu".to_string(), Metrics::from([("usage", usage)]))]),
        }
    }

    const T0: i64 = 1_800_000_000_000;

    #[test]
    fn recent_values_come_from_memory_and_minutes_from_the_database() {
        let path = temp("minutes");
        let mut h = History::open(&path, T0);
        for i in 0..120 {
            h.record(&snap(T0 + i * 1000, Some(i as f64)));
        }
        let recent = h.query("cpu", "usage", T0 + 110_000, T0 + 119_000);
        assert_eq!(recent.len(), 10);
        assert_eq!(recent[0], json!([T0 + 110_000, 110.0, 110.0]));

        // A minute later the first full minutes are in the database.
        h.record(&snap(T0 + 200_000, Some(1.0)));
        let day = h.query("cpu", "usage", T0 - 86_400_000, T0 + 200_000);
        assert!(day.len() >= 2, "{day:?}");
        let first = &day[0];
        assert_eq!(first[0].as_i64().unwrap() % MINUTE_MS, 0);
        assert!(first[2].as_f64().unwrap() >= first[1].as_f64().unwrap());
    }

    /// Edge case 19: after sleep there is a gap, no line across it.
    /// Right after the start, the last minute comes from memory although the
    /// memory holds less than the range.
    #[test]
    fn a_young_service_answers_from_memory() {
        let path = temp("young");
        let mut h = History::open(&path, T0);
        h.record(&snap(T0, Some(5.0)));
        h.record(&snap(T0 + 1000, Some(6.0)));
        assert_eq!(h.query("cpu", "usage", T0 - 60_000, T0 + 1000).len(), 2);
    }

    #[test]
    fn gaps_stay_gaps() {
        let path = temp("gaps");
        let mut h = History::open(&path, T0);
        h.record(&snap(T0, Some(10.0)));
        h.gap(T0 + 1000);
        h.record(&snap(T0 + 300_000, Some(20.0)));
        let recent = h.query("cpu", "usage", T0, T0 + 300_000);
        assert_eq!(recent[1][1], Value::Null);
        // In minute values, missing minutes are a gap as well.
        h.record(&snap(T0 + 400_000, Some(30.0)));
        let long = h.query("cpu", "usage", T0 - 86_400_000, T0 + 400_000);
        assert!(long.iter().any(|p| p[1].is_null()), "{long:?}");
    }

    /// Edge case 23: a damaged file is set aside and a new one is created.
    #[test]
    fn a_damaged_file_is_set_aside() {
        let path = temp("broken");
        std::fs::write(&path, b"SQLite format 3\0 but then garbage").unwrap();
        let h = History::open(&path, T0);
        let events = h.events(20, None);
        assert_eq!(events[0]["kind"], json!("history-reset"));
        let aside = path.with_file_name(format!("history.sqlite.broken-{}", T0 / 1000));
        assert!(aside.is_file());
        assert!(path.is_file());
    }

    #[test]
    fn events_are_kept_and_pruned_with_the_history() {
        let path = temp("events");
        let mut h = History::open(&path, T0);
        h.event(T0 - 40 * 86_400_000, "old", None, Value::Null);
        h.event(
            T0,
            "drive-disconnected",
            Some("drive:sdb"),
            json!({ "name": "USB" }),
        );
        h.record(&snap(T0 - 40 * 86_400_000, Some(1.0)));
        h.record(&snap(T0, Some(1.0)));
        h.prune(T0, 30);
        let events = h.events(20, None);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["data"]["name"], json!("USB"));
        assert_eq!(h.events(20, Some("drive:sdb")).len(), 1);
        assert!(h.events(20, Some("cpu")).is_empty());
        assert!(
            h.query("cpu", "usage", 0, T0)
                .iter()
                .all(|p| p[0].as_i64().unwrap() >= T0 - 30 * 86_400_000)
        );
    }

    #[test]
    fn runs_give_history_and_time_per_day() {
        let path = temp("runs");
        let mut h = History::open(&path, T0);
        let day = 86_400_000;
        let a = h
            .run_started("steam", T0 - 2 * 3_600_000, &[(10, 5)])
            .unwrap();
        h.run_ended(a, T0 - 3_600_000);
        let b = h.run_started("steam", T0 - 60_000, &[(11, 6)]).unwrap();
        let runs = h.runs("steam", 10);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["end"], Value::Null);
        assert_eq!(runs[1]["how"], json!("exit"));
        let per_day = h.runtime_per_day("steam", T0, 7, 0);
        assert_eq!(per_day.len(), 7);
        let total: i64 = per_day.iter().map(|d| d[1].as_i64().unwrap()).sum();
        assert_eq!(total, 3_600_000 + 60_000);
        assert!(per_day.iter().all(|d| d[0].as_i64().unwrap() % day == 0));
        // A run left open when the service stopped is closed on the next start.
        h.close();
        let h = History::open(&path, T0);
        assert_eq!(h.runs("steam", 1)[0]["how"], json!("service-stopped"));
        let _ = b;
    }

    #[test]
    fn export_writes_a_consistent_copy() {
        let path = temp("export");
        let mut h = History::open(&path, T0);
        h.event(T0, "service-started", None, Value::Null);
        let copy = path.with_file_name("copy.sqlite");
        assert!(export_file(&path, &copy).unwrap());
        let c = History::open(&copy, T0);
        assert_eq!(c.events(5, None).len(), 1);
        assert!(!export_file(&path.with_file_name("missing"), &copy).unwrap());
        h.close();
        h.reopen(T0);
        assert_eq!(h.events(5, None).len(), 1);
    }

    /// A short transfer counts its bytes, not a whole minute at its speed.
    #[test]
    fn transferred_bytes_add_up() {
        let dir = std::env::temp_dir().join(format!("tuxhub-systems-sum-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = History::open(&dir.join("h.sqlite"), T0);
        h.add("prog:a", "rx_bytes", 30.0);
        h.add("prog:a", "rx_bytes", 20.0);
        assert_eq!(h.total_since("prog:a", "rx_bytes", T0 - MINUTE_MS), 50.0);
        h.flush();
        h.add("prog:a", "rx_bytes", 5.0);
        assert_eq!(h.total_since("prog:a", "rx_bytes", T0 - MINUTE_MS), 55.0);
        drop(h);
        let _ = std::fs::remove_dir_all(dir);
    }
}
