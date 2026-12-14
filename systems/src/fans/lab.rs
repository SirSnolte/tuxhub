//! The real PC for "Optimize automatically": fans through the fan service,
//! processor load from threads, graphics load from
//! `tuxhub-systems-gpuload`, loudness from the microphone (`pw-record`, only
//! the level is used, the sound is never stored).

use super::call;
use super::config::Config;
use super::optimize::{Lab, bind};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Holds last this long unless renewed: if Systems stops in the middle,
/// the curves take over again by themselves.
const HOLD_SECONDS: u32 = 5;

pub struct RealLab {
    start: Instant,
    held: Vec<String>,
    cpu: Option<(Arc<AtomicBool>, Vec<std::thread::JoinHandle<()>>)>,
    gpu: Option<Child>,
    mic: Option<(Child, Arc<Mutex<Option<f64>>>)>,
    status: Value,
}

impl RealLab {
    pub fn new(mic: bool) -> Self {
        Self {
            start: Instant::now(),
            held: Vec::new(),
            cpu: None,
            gpu: None,
            mic: if mic { start_mic() } else { None },
            status: Value::Null,
        }
    }

    /// Reads the fan service once per step.
    pub fn refresh(&mut self) {
        if let Ok(s) = call(&json!({ "command": "fans.status" })) {
            self.status = s;
        }
    }

    fn roles(&self) -> BTreeMap<&'static str, String> {
        let mut out = BTreeMap::new();
        for s in self.status["sources"].as_array().into_iter().flatten() {
            let id = s["sensor"].as_str().unwrap_or_default().to_string();
            match s["role"].as_str() {
                Some("cpu") => _ = out.insert("cpu", id),
                Some("gpu") => _ = out.insert("gpu", id),
                Some("water") => _ = out.insert("water", id),
                _ => {}
            }
        }
        out
    }

    /// Everything off: loads, microphone, holds.
    pub fn stop(&mut self) {
        self.load(false, false);
        if let Some((mut child, _)) = self.mic.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.release();
    }
}

impl Drop for RealLab {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Level of the microphone in dB (full scale), over the last half second.
fn start_mic() -> Option<(Child, Arc<Mutex<Option<f64>>>)> {
    let mut child = Command::new("pw-record")
        .args(["--rate", "16000", "--channels", "1", "--format", "s16", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let level = Arc::new(Mutex::new(None));
    let shared = Arc::clone(&level);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 16000];
        while let Ok(n) = out.read(&mut buf) {
            if n < 2 {
                break;
            }
            let samples = buf[..n - n % 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| f64::from(i16::from_le_bytes(*b)) / 32768.0);
            let (sum, count) = samples.fold((0.0, 0usize), |(s, c), x| (s + x * x, c + 1));
            let rms = (sum / count.max(1) as f64).sqrt().max(1e-6);
            *shared.lock().unwrap_or_else(|e| e.into_inner()) = Some(20.0 * rms.log10());
        }
    });
    Some((child, level))
}

fn gpu_program() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.join(format!(
        "tuxhub-systems-gpuload{}",
        std::env::consts::EXE_SUFFIX
    ));
    p.is_file().then_some(p)
}

impl Lab for RealLab {
    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn temps(&mut self) -> BTreeMap<&'static str, f64> {
        let mut out = BTreeMap::new();
        for s in self.status["sources"].as_array().into_iter().flatten() {
            let Some(t) = s["celsius"].as_f64() else {
                continue;
            };
            match s["role"].as_str() {
                Some("cpu") => _ = out.insert("cpu", t),
                Some("gpu") => _ = out.insert("gpu", t),
                Some("water") => _ = out.insert("water", t),
                _ => {}
            }
        }
        out
    }

    fn hold(&mut self, levels: &BTreeMap<String, u8>) -> Result<(), String> {
        self.held = levels.keys().cloned().collect();
        for (fan, percent) in levels {
            call(&json!({ "command": "fans.hold", "fan": fan, "percent": percent, "seconds": HOLD_SECONDS }))
                .map_err(|e| format!("{e:?}"))?;
        }
        Ok(())
    }

    fn release(&mut self) {
        let fans = std::mem::take(&mut self.held);
        if !fans.is_empty() {
            let _ = call(&json!({ "command": "fans.unhold", "fans": fans }));
        }
    }

    fn load(&mut self, cpu: bool, gpu: bool) {
        match (cpu, self.cpu.is_some()) {
            (true, false) => {
                let stop = Arc::new(AtomicBool::new(false));
                let n = std::thread::available_parallelism().map_or(4, |n| n.get());
                let threads = (0..n)
                    .map(|_| {
                        let stop = Arc::clone(&stop);
                        std::thread::spawn(move || {
                            let mut x = 1.0f64;
                            while !stop.load(Ordering::Relaxed) {
                                for _ in 0..100_000 {
                                    x = (x * 1.000_001 + 0.5).sqrt();
                                }
                                std::hint::black_box(x);
                            }
                        })
                    })
                    .collect();
                self.cpu = Some((stop, threads));
            }
            (false, true) => {
                if let Some((stop, threads)) = self.cpu.take() {
                    stop.store(true, Ordering::Relaxed);
                    for t in threads {
                        let _ = t.join();
                    }
                }
            }
            _ => {}
        }
        match (gpu, self.gpu.is_some()) {
            (true, false) => {
                self.gpu = gpu_program().and_then(|p| {
                    Command::new(p)
                        .arg("900")
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .ok()
                });
            }
            (false, true) => {
                if let Some(mut child) = self.gpu.take() {
                    // Closing its input ends it; kill to be sure.
                    drop(child.stdin.take());
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            _ => {}
        }
    }

    fn noise(&mut self) -> Option<f64> {
        let (_, level) = self.mic.as_ref()?;
        *level.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn try_config(&mut self, config: &Config) -> Result<(), String> {
        let mut c = config.clone();
        bind(&mut c, &self.roles())?;
        call(&json!({ "command": "fans.apply", "config": c }))
            .map(|_| ())
            .map_err(|e| format!("{e:?}"))
    }

    fn calibrate(&mut self, fans: &[String]) -> Result<(), String> {
        if fans.is_empty() {
            return Ok(());
        }
        call(&json!({ "command": "fans.calibrate", "fans": fans }))
            .map(|_| ())
            .map_err(|e| format!("{e:?}"))
    }

    fn calibrating(&mut self) -> bool {
        self.status["state"] == json!("calibrating")
    }
}
