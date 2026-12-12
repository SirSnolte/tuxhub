//! Fans and pumps: finding them, showing them and (from the root service)
//! controlling them. Spec: `tuxhub-intern/specs/systems-fans.md`.
//!
//! The service of the user answers `systems.fans.*` from the interface.
//! Reading hwmon needs no rights, so this part works without the root
//! service.

pub mod base;
#[cfg(unix)]
mod lab;
pub mod optimize;
#[cfg(unix)]
pub mod setup;

#[cfg(unix)]
pub use base::hwmon;
pub use base::roles::{Source, sources};
pub use base::{config, model};

use crate::config::write_atomic;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub use config::Config;

pub use model::{Device, Inventory, Sensor};

pub fn config_file(config: &Path) -> PathBuf {
    config.join("fans.json")
}

/// Root of sysfs. Debug builds (tests, development) may point it at a fake
/// tree with `TUXHUB_SYSTEMS_SYS_ROOT`; release builds always use `/sys`.
#[cfg(unix)]
pub fn sys_root() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(root) = std::env::var_os("TUXHUB_SYSTEMS_SYS_ROOT") {
        return PathBuf::from(root);
    }
    PathBuf::from("/sys")
}

/// Reads all fans and sensors of this PC.
pub fn inventory() -> Inventory {
    #[cfg(unix)]
    {
        hwmon::scan(&sys_root())
    }
    #[cfg(windows)]
    {
        Inventory::default()
    }
}

/// Socket of the root fan service. Debug builds may move it (tests).
#[cfg(unix)]
pub fn socket() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("TUXHUB_SYSTEMS_FANS_SOCKET") {
        return PathBuf::from(p);
    }
    PathBuf::from("/run/tuxhub-systems-fans/socket")
}

/// Why the root service could not answer.
#[derive(Debug, PartialEq)]
pub enum Unreachable {
    /// Not installed or not running.
    Missing,
    /// It answered with an error.
    Refused(String),
}

/// One request to the root service, answered within a few seconds.
#[cfg(unix)]
pub fn call(request: &Value) -> Result<Value, Unreachable> {
    use std::io::{BufRead, BufReader, Write};
    let stream =
        std::os::unix::net::UnixStream::connect(socket()).map_err(|_| Unreachable::Missing)?;
    let timeout = Some(std::time::Duration::from_secs(3));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    (&stream)
        .write_all(format!("{request}\n").as_bytes())
        .map_err(|_| Unreachable::Missing)?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|_| Unreachable::Missing)?;
    let answer: Value = serde_json::from_str(&line).map_err(|_| Unreachable::Missing)?;
    match answer.get("error") {
        Some(e) => Err(Unreachable::Refused(
            e.as_str().unwrap_or("error").to_string(),
        )),
        None => Ok(answer["result"].clone()),
    }
}

/// On Windows the helper service runs fan control; its pipe takes the same
/// requests.
#[cfg(windows)]
pub fn call(request: &Value) -> Result<Value, Unreachable> {
    match crate::helper::send(request) {
        Ok(v) => Ok(v),
        Err(e) if e == crate::helper::MISSING => Err(Unreachable::Missing),
        Err(e) => Err(Unreachable::Refused(
            e.trim_start_matches("helper: ").to_string(),
        )),
    }
}

fn failure(message: impl Into<String>) -> (String, String) {
    ("fans".to_string(), message.into())
}

/// The part of the service of the user that answers the interface. The
/// root service controls; this part shows, keeps the copy for the backup
/// and passes changes on.
pub struct Fans {
    file: PathBuf,
    pub config: Config,
}

impl Fans {
    /// Loads `{config}/fans.json`. A broken file is kept aside and the
    /// defaults are used, so a bad file never stops the service.
    pub fn load(config_dir: &Path) -> Self {
        let file = config_file(config_dir);
        let config = match std::fs::read_to_string(&file) {
            Ok(text) => Config::parse(&text).unwrap_or_else(|(field, message)| {
                eprintln!("fans.json is invalid ({field}: {message}); using defaults");
                let _ = std::fs::rename(&file, file.with_extension("json.invalid"));
                Config::default()
            }),
            Err(_) => Config::default(),
        };
        Self { file, config }
    }

    fn store(&mut self, config: Config) -> Result<(), (String, String)> {
        let mut text = serde_json::to_string_pretty(&config).expect("serializable");
        text.push('\n');
        write_atomic(&self.file, text.as_bytes())
            .map_err(|e| ("config".to_string(), format!("could not save: {e}")))?;
        self.config = config;
        Ok(())
    }

    /// The configuration of the root service counts (another user may have
    /// changed it). Only when it still has the defaults, the own copy goes
    /// there (first start, restored backup).
    fn sync(&mut self, status: &mut Value) {
        let Ok(theirs) = serde_json::from_value::<Config>(status["config"].clone()) else {
            return;
        };
        if theirs == self.config {
            return;
        }
        if theirs == Config::default() {
            if call(&json!({ "command": "fans.apply", "config": self.config })).is_ok() {
                status["config"] = json!(self.config);
            }
        } else if theirs.validate().is_ok() {
            let _ = self.store(theirs);
        }
    }

    pub fn get(&mut self) -> Value {
        match call(&json!({ "command": "fans.status" })) {
            Ok(mut status) => {
                self.sync(&mut status);
                status["service"] = json!("running");
                status
            }
            Err(why) => {
                let inv = inventory();
                let fans: Vec<Value> = inv
                    .fans
                    .iter()
                    .map(|f| {
                        let mut v = json!(f);
                        v["controllable"] = json!(matches!(
                            f.control,
                            model::Control::Pwm | model::Control::PwmOnly
                        ));
                        v
                    })
                    .collect();
                json!({
                    "service": if why == Unreachable::Missing { "missing" } else { "refused" },
                    "state": "none",
                    "sources": sources(&inv.sensors),
                    "fans": fans,
                    "sensors": inv.sensors,
                    "warnings": [],
                    "messages": [],
                    "config": self.config,
                })
            }
        }
    }

    /// Checks and stores a new configuration from the interface; the root
    /// service checks it again and must accept it first.
    pub fn save(&mut self, params: &Value) -> Result<Value, (String, String)> {
        let raw = params
            .get("config")
            .ok_or_else(|| ("config".to_string(), "`config` is missing".to_string()))?;
        let config = Config::parse(&raw.to_string())?;
        match call(&json!({ "command": "fans.apply", "config": config })) {
            Ok(_) | Err(Unreachable::Missing) => {}
            Err(Unreachable::Refused(e)) => return Err(("config".to_string(), e)),
        }
        self.store(config)?;
        Ok(json!(self.config))
    }

    /// Sends the own copy to the root service (after a restored backup).
    pub fn push(&self) -> Result<(), String> {
        match call(&json!({ "command": "fans.apply", "config": self.config })) {
            Ok(_) | Err(Unreachable::Missing) => Ok(()),
            Err(Unreachable::Refused(e)) => Err(e),
        }
    }

    /// What the setup card shows: plan, driver state, MokManager password.
    #[cfg(unix)]
    pub fn setup_status(&self, config: &Path) -> Value {
        let detected = setup::detect(Path::new("/"));
        let inv = inventory();
        let mut record = read_setup(config);
        // The driver runs: the password has done its job.
        let module = record
            .as_ref()
            .and_then(|r| r["module"].as_str().map(str::to_string));
        let loaded = module
            .as_deref()
            .is_some_and(|m| Path::new("/sys/module").join(m).exists());
        if let Some(r) = record.as_mut()
            && loaded
        {
            r["state"] = json!("loaded");
            r["mok_password"] = Value::Null;
        }
        // Built for another kernel and missing now: DKMS failed after an
        // update (spec §8.5.6).
        if let Some(r) = record.as_mut()
            && !loaded
            && module.is_some()
            && r["state"] == json!("loaded")
            && r["kernel"].as_str() != Some(detected.kernel.as_str())
        {
            r["state"] = json!("missing");
        }
        let password = record
            .as_ref()
            .and_then(|r| r["mok_password"].as_str().map(str::to_string));
        let waits = record
            .as_ref()
            .is_some_and(|r| r["state"] == json!("reboot"));
        let mut v = setup::status(&detected, &inv, record.as_ref(), password.as_deref());
        // Whether MokManager still waits for the key, or the start passed
        // without the confirmation.
        if waits && !loaded {
            v["mok"] = json!(mok_state());
        }
        v["helper"] = crate::helper::status();
        v
    }

    /// Windows: fan control comes with the helper, LibreHardwareMonitor and
    /// PawnIO (spec §9).
    #[cfg(windows)]
    pub fn setup_status(&self, _config: &Path) -> Value {
        let helper = crate::helper::status();
        let need = if helper["state"] == json!("ready") {
            "nothing"
        } else {
            "pawnio"
        };
        json!({ "plan": { "need": need }, "helper": helper })
    }

    /// "Apply" after "Optimize automatically": the new profile with its
    /// curves, bound to the sensors of this PC, becomes active.
    pub fn optimize_apply(&mut self, run: &Optimizing) -> Result<Value, (String, String)> {
        let mut config = run
            .lock()
            .ok()
            .and_then(|r| r.outcome.clone())
            .ok_or_else(|| failure("nothing to apply"))?;
        let status = call(&json!({ "command": "fans.status" }))
            .map_err(|_| failure("fan control is not set up"))?;
        let roles: std::collections::BTreeMap<&str, String> = status["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let role = match s["role"].as_str()? {
                    "cpu" => "cpu",
                    "gpu" => "gpu",
                    "water" => "water",
                    _ => return None,
                };
                Some((role, s["sensor"].as_str()?.to_string()))
            })
            .collect();
        optimize::bind(&mut config, &roles).map_err(failure)?;
        let saved = self.save(&json!({ "config": config }))?;
        if let Ok(mut r) = run.lock() {
            r.outcome = None;
        }
        Ok(saved)
    }

    /// `systems.fans.profile|hold|release|take|calibrate|abort|identify` go
    /// to the root service as
    /// they are; only known fields pass.
    pub fn command(&mut self, method: &str, params: &Value) -> Result<Value, (String, String)> {
        let request = match method {
            "systems.fans.profile" => json!({ "command": "fans.profile", "name": params["name"] }),
            "systems.fans.hold" => json!({
                "command": "fans.hold",
                "fan": params["fan"],
                "percent": params["percent"],
                "seconds": params["seconds"],
            }),
            "systems.fans.release" => json!({ "command": "fans.release" }),
            "systems.fans.calibrate" => {
                json!({ "command": "fans.calibrate", "fans": params["fans"] })
            }
            "systems.fans.abort" => json!({ "command": "fans.abort" }),
            "systems.fans.unhold" => json!({ "command": "fans.unhold", "fans": params["fans"] }),
            // "Find": only this fan turns up for 5 s (spec §5).
            "systems.fans.identify" => json!({
                "command": "fans.hold",
                "fan": params["fan"],
                "percent": 100,
                "seconds": 5,
            }),
            "systems.fans.take" => json!({ "command": "fans.take" }),
            other => return Err(failure(format!("unknown method {other:?}"))),
        };
        let result = call(&request).map_err(|e| match e {
            Unreachable::Missing => failure("fan control is not set up"),
            Unreachable::Refused(m) => failure(m),
        })?;
        if method == "systems.fans.profile"
            && let Some(name) = params["name"].as_str()
        {
            let mut next = self.config.clone();
            next.profile = name.to_string();
            self.store(next)?;
        }
        Ok(result)
    }
}

/// The user's record of the last setup: driver state and the one-time
/// password for MokManager, shown until the driver runs.
pub fn setup_file(config: &Path) -> PathBuf {
    config.join("fans-setup.json")
}

pub fn read_setup(config: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(setup_file(config)).ok()?).ok()
}

fn write_private(path: &Path, value: &Value) -> std::io::Result<()> {
    write_atomic(path, format!("{value}\n").as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// With a fake `/sys` (development, tests) nothing may change the real PC.
fn refuse_with_test_root() -> Result<(), String> {
    if cfg!(debug_assertions) && std::env::var_os("TUXHUB_SYSTEMS_SYS_ROOT").is_some() {
        return Err("not with a test root".into());
    }
    Ok(())
}

/// First start of Systems (spec §13): one password dialog for helper,
/// fan service and driver, without opening the tab. Asked once; afterwards
/// the tab offers it.
pub fn first_start(config: &Path) -> bool {
    if read_setup(config).is_some() || crate::helper::status()["state"] == json!("ready") {
        return false;
    }
    let _ = write_private(&setup_file(config), &json!({ "state": "offered" }));
    true
}

/// Sets up helper, fan service and, if the mainboard needs one, its fan
/// driver: one password dialog (spec §8.5). Returns the driver state.
pub fn run_setup(config: &Path) -> Result<String, String> {
    refuse_with_test_root()?;
    #[cfg(unix)]
    {
        let detected = setup::detect(Path::new("/"));
        let plan = setup::plan(&detected, &inventory());
        let board = match &plan {
            setup::Plan::Driver { board } => Some(board.clone()),
            _ => None,
        };
        let password = setup::mok_password();
        let state = crate::helper::setup(board.as_ref(), &password)?;
        let record = json!({
            "state": state,
            "driver": board.as_ref().map(|b| b.driver.clone()),
            "module": board.as_ref().map(|b| b.module.clone()),
            "mok_password": (state == "reboot").then_some(password),
            "kernel": detected.kernel,
            "time": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        });
        write_private(&setup_file(config), &record).map_err(|e| e.to_string())?;
        Ok(state)
    }
    #[cfg(windows)]
    {
        let _ = config;
        crate::helper::setup().map(|()| "none".to_string())
    }
}

/// Where the confirmation of the signing key stands: `enrolled`, `pending`
/// (MokManager asks at the next start) or `missed` (a start passed without
/// it; MokManager forgets the request then). `None` without the key.
#[cfg(unix)]
fn mok_state() -> Option<&'static str> {
    if std::env::var_os("TUXHUB_SYSTEMS_TEST_HELPER").is_some() {
        return None;
    }
    let key = Path::new("/var/lib/dkms/mok.pub");
    if !key.is_file() {
        return None;
    }
    let output = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase())
            .unwrap_or_default()
    };
    let key_text = key.to_string_lossy();
    if output("mokutil", &["--test-key", &key_text]).contains("already enrolled") {
        return Some("enrolled");
    }
    let sha1 = output("sha1sum", &[&key_text]);
    let sha1 = sha1.split_whitespace().next()?;
    Some(mok_pending(&output("mokutil", &["--list-new"]), sha1))
}

/// Whether the key with this SHA-1 waits in `mokutil --list-new`.
#[cfg(unix)]
pub(crate) fn mok_pending(list: &str, sha1: &str) -> &'static str {
    let plain = list.to_lowercase().replace(':', "");
    if !sha1.is_empty() && plain.contains(&sha1.to_lowercase()) {
        "pending"
    } else {
        "missed"
    }
}

/// Asks MokManager again for a missed confirmation: one password dialog,
/// with a new one-time password. MokManager then waits without a time
/// limit. Returns the new state.
pub fn request_mok(config: &Path) -> Result<String, String> {
    refuse_with_test_root()?;
    #[cfg(unix)]
    {
        let password = setup::mok_password();
        let state = crate::helper::mok_request(&password)?;
        let mut record = read_setup(config).unwrap_or_else(|| json!({}));
        record["state"] = json!(if state == "enrolled" {
            "reboot"
        } else {
            state.as_str()
        });
        record["mok_password"] = json!((state == "reboot").then_some(password));
        write_private(&setup_file(config), &record).map_err(|e| e.to_string())?;
        Ok(state)
    }
    #[cfg(windows)]
    {
        let _ = config;
        Err("only on Linux".into())
    }
}

/// Switches the Overdrive bit of amdgpu on (or back); takes effect after a
/// restart.
pub fn overdrive(on: bool) -> Result<(), String> {
    refuse_with_test_root()?;
    #[cfg(unix)]
    {
        let mask = setup::detect(Path::new("/"))
            .ppfeaturemask
            .ok_or("no AMD graphics card with the amdgpu driver")?;
        crate::helper::overdrive(on, &setup::overdrive_mask(mask))
    }
    #[cfg(windows)]
    {
        let _ = on;
        Err("only on Linux".into())
    }
}

/// Removes helper, fan service, driver, Overdrive setting; a signing key
/// Systems enrolled is requested for deletion with a new password.
pub fn run_remove(config: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        let password = setup::mok_password();
        crate::helper::remove(&password)?;
        let record = json!({ "state": "removed", "mok_password": password });
        let _ = write_private(&setup_file(config), &record);
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = config;
        crate::helper::remove()
    }
}

/// Fan problems for "Optimize" (spec §3): kind, ID and name. A driver that
/// waits for the restart, is missing after a kernel update or failed to
/// build, and fans that stand although they should run.
pub fn problems(config: &Path) -> Vec<(&'static str, String, Option<String>)> {
    let mut out = Vec::new();
    #[cfg(unix)]
    if let Some(r) = read_setup(config) {
        let module = r["module"].as_str().unwrap_or_default();
        let loaded = !module.is_empty() && Path::new("/sys/module").join(module).exists();
        let kernel = setup::detect(Path::new("/")).kernel;
        let state = r["state"].as_str().unwrap_or_default();
        let kind = match state {
            "reboot" if !loaded => Some("fan-driver-reboot"),
            "loaded" if !loaded && r["kernel"].as_str() != Some(kernel.as_str()) => {
                Some("fan-driver-missing")
            }
            s if s.starts_with("failed") => Some("fan-driver-failed"),
            _ => None,
        };
        if let Some(kind) = kind {
            out.push((
                kind,
                module.to_string(),
                r["driver"].as_str().map(str::to_string),
            ));
        }
    }
    #[cfg(windows)]
    let _ = config;
    if let Ok(status) = call(&json!({ "command": "fans.status" })) {
        for w in status["warnings"].as_array().into_iter().flatten() {
            if w["kind"] == json!("stopped") {
                let id = w["fan"].as_str().unwrap_or_default().to_string();
                let name = status["config"]["fans"][&id]["name"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| {
                        status["fans"]
                            .as_array()?
                            .iter()
                            .find(|f| f["id"] == json!(id))?["header"]
                            .as_str()
                            .map(str::to_string)
                    });
                out.push(("fan-stopped", id, name));
            }
        }
    }
    out
}

/// A running or finished "Optimize automatically".
#[derive(Default)]
pub struct OptimizeRun {
    pub status: Value,
    pub running: bool,
    abort: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    outcome: Option<Config>,
}

pub type Optimizing = std::sync::Arc<std::sync::Mutex<OptimizeRun>>;

/// Starts "Optimize automatically" (spec §8.6) in its own thread; `notify`
/// gets every progress.
#[cfg(unix)]
pub fn optimize_start(
    run: &Optimizing,
    config: &Config,
    params: &Value,
    notify: impl Fn(Value) + Send + 'static,
) -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    // Real load on a PC with a fake /sys would be a load test by accident.
    refuse_with_test_root()?;
    let request: optimize::Request =
        serde_json::from_value(params.clone()).map_err(|e| format!("invalid request: {e}"))?;
    request.validate()?;
    let status = call(&json!({ "command": "fans.status" }))
        .map_err(|_| "fan control is not set up".to_string())?;
    if status["state"] != json!("control") {
        return Err("busy".into());
    }
    let fans = status["fans"].as_array().cloned().unwrap_or_default();
    let controllable: Vec<String> = fans
        .iter()
        .filter(|f| f["controllable"] == json!(true) && f["od"] != json!(true))
        .filter_map(|f| f["id"].as_str().map(str::to_string))
        .collect();
    let labels: std::collections::BTreeMap<String, String> = fans
        .iter()
        .filter_map(|f| {
            Some((
                f["id"].as_str()?.to_string(),
                f["header"].as_str()?.to_string(),
            ))
        })
        .collect();
    let uncalibrated: Vec<String> = fans
        .iter()
        .filter(|f| controllable.iter().any(|c| f["id"] == json!(c)))
        .filter(|f| f["rpm"].is_u64() && f["characteristic"].is_null())
        .filter_map(|f| f["id"].as_str().map(str::to_string))
        .collect();
    let mut guard = run.lock().map_err(|_| "busy")?;
    if guard.running {
        return Err("busy".into());
    }
    let mic = request.mic;
    let mut lab = lab::RealLab::new(mic);
    lab.refresh();
    let mut opt = optimize::Optimizer::new(
        request,
        config,
        &controllable,
        &labels,
        uncalibrated,
        optimize::Lab::now(&lab),
    )?;
    let abort = std::sync::Arc::new(AtomicBool::new(false));
    *guard = OptimizeRun {
        status: opt.status(0.0),
        running: true,
        abort: Some(abort.clone()),
        outcome: None,
    };
    drop(guard);
    let run = std::sync::Arc::clone(run);
    std::thread::spawn(move || {
        loop {
            if abort.load(Ordering::SeqCst) {
                opt.abort(&mut lab, "user");
            } else {
                lab.refresh();
                opt.step(&mut lab);
            }
            let now = optimize::Lab::now(&lab);
            let status = opt.status(now);
            let done = !opt.running();
            {
                let mut r = run.lock().unwrap_or_else(|e| e.into_inner());
                r.status = status.clone();
                r.running = !done;
                if done {
                    r.outcome = opt.outcome.as_ref().map(|o| o.config.clone());
                }
            }
            notify(status);
            if done {
                lab.stop();
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
    Ok(())
}

#[cfg(windows)]
pub fn optimize_start(
    _run: &Optimizing,
    _config: &Config,
    _params: &Value,
    _notify: impl Fn(Value) + Send + 'static,
) -> Result<(), String> {
    Err("only on Linux yet".into())
}

pub fn optimize_abort(run: &Optimizing) {
    if let Ok(r) = run.lock()
        && let Some(a) = &r.abort
    {
        a.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A fan profile that "While … keep …" automations hold, and the one that
/// was active before, to go back to when the condition ends (spec §7).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProfileHold {
    held: Option<(String, String)>,
}

impl ProfileHold {
    /// What to switch to now, if anything. `wanted`: the profile the
    /// automations ask for; `current`: the active one.
    pub fn step(&mut self, wanted: Option<&str>, current: &str) -> Option<String> {
        match (wanted, self.held.take()) {
            (Some(w), None) => {
                self.held = Some((w.to_string(), current.to_string()));
                (w != current).then(|| w.to_string())
            }
            (Some(w), Some((held, before))) => {
                self.held = Some((w.to_string(), before));
                (w != held).then(|| w.to_string())
            }
            // Someone chose another profile meanwhile: that one stays.
            (None, Some((held, before))) => (current == held && before != held).then_some(before),
            (None, None) => None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use base::fake::test_dir;

    #[cfg(unix)]
    #[test]
    fn a_waiting_key_is_found_by_its_fingerprint() {
        let list = "[key 1]\nSHA1 Fingerprint: ae:be:e3:e7:c5:99:b0:b7\nCertificate:";
        assert_eq!(mok_pending(list, "AEBEE3E7C599B0B7"), "pending");
        assert_eq!(mok_pending(list, "2bb010e24d94c632"), "missed");
        assert_eq!(mok_pending("", ""), "missed");
    }

    #[test]
    fn saving_checks_and_writes_the_file() {
        let dir = test_dir("save");
        let mut fans = Fans::load(&dir);
        let bad = json!({ "config": { "groups": [{ "id": "a", "name": "" }] } });
        assert!(fans.save(&bad).is_err());
        assert!(!config_file(&dir).exists());
        let good = json!({ "config": { "groups": [{ "id": "front", "name": "Front" }] } });
        fans.save(&good).unwrap();
        assert_eq!(Fans::load(&dir).config.groups[0].name, "Front");
    }

    #[test]
    fn a_broken_file_is_kept_aside() {
        let dir = test_dir("broken");
        std::fs::write(config_file(&dir), "{ nope").unwrap();
        let fans = Fans::load(&dir);
        assert_eq!(fans.config, Config::default());
        assert!(dir.join("fans.json.invalid").exists());
    }

    #[test]
    fn a_held_profile_goes_back_to_the_one_before() {
        let mut h = ProfileHold::default();
        assert_eq!(h.step(None, "balanced"), None);
        assert_eq!(h.step(Some("game"), "balanced"), Some("game".into()));
        assert_eq!(
            h.step(Some("game"), "game"),
            None,
            "nothing new while it holds"
        );
        assert_eq!(h.step(None, "game"), Some("balanced".into()));
        assert_eq!(h.step(None, "balanced"), None);
    }

    #[test]
    fn a_change_of_hold_keeps_the_first_profile_to_go_back_to() {
        let mut h = ProfileHold::default();
        h.step(Some("game"), "quiet");
        assert_eq!(h.step(Some("full"), "game"), Some("full".into()));
        assert_eq!(h.step(None, "full"), Some("quiet".into()));
    }

    #[test]
    fn a_choice_of_the_user_during_the_hold_stays() {
        let mut h = ProfileHold::default();
        h.step(Some("game"), "balanced");
        // The user picks "quiet" by hand while the game runs.
        assert_eq!(h.step(None, "quiet"), None);
        // Already active: nothing to switch.
        let mut h = ProfileHold::default();
        assert_eq!(h.step(Some("game"), "game"), None);
        assert_eq!(h.step(None, "game"), None);
    }
}
