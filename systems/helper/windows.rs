//! The helper on Windows: a service that keeps outbound firewall rules in
//! the group "tuxhub Systems". Every rule only applies to the processes of
//! the user who asked for it, so nobody can cut off others or the system.
//!
//! It also controls the fans (spec systems-fans.md §9): the same control
//! logic as on Linux, over the companion `lhm\tuxhub-systems-lhm.exe`
//! (LibreHardwareMonitor with PawnIO). Requests `fans.*` on the same pipe.
//! Stopping the service gives every fan back; after a crash the recovery
//! action runs `tuxhub-systems-helper.exe fans-restore`.

use crate::rules::{MAX_RULES, Net, PIPE, PROTOCOL, Request, Rule, valid_key, valid_program};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, RevertToSelf, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, ImpersonateNamedPipeClient, PIPE_REJECT_REMOTE_CLIENTS,
};
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

use crate::base::lhm::Lhm;
use crate::base::root::Root;

const SERVICE: &str = "tuxhub-systems-helper";
const MAX_REQUEST: u64 = 1 << 20;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Another folder for tests.
static TEST_FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Only administrators can write here.
fn folder() -> PathBuf {
    TEST_FOLDER.get().cloned().unwrap_or_else(|| {
        let programs =
            std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
        PathBuf::from(programs).join(SERVICE)
    })
}

fn valid_sid(s: &str) -> bool {
    s.starts_with("S-1-")
        && s.len() < 190
        && s[2..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

fn users() -> Vec<String> {
    let text = std::fs::read_to_string(folder().join("users.txt")).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|s| valid_sid(s))
        .map(str::to_string)
        .collect()
}

// -------------------------------------------------------------------- Fans

static FANS: OnceLock<Mutex<Root<Lhm>>> = OnceLock::new();

fn companion() -> Command {
    let mut c = Command::new(folder().join(r"lhm\tuxhub-systems-lhm.exe"));
    // No console window for the companion.
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c
}

/// Starts fan control: 4 ticks a second in its own thread.
fn start_fans() {
    let root = Root::new(Lhm::new(companion()), &folder().join("fans"));
    if FANS.set(Mutex::new(root)).is_err() {
        return;
    }
    std::thread::spawn(|| {
        let start = std::time::Instant::now();
        loop {
            if let Some(f) = FANS.get() {
                f.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .tick(start.elapsed().as_secs_f64());
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    });
}

/// Every fan back to the board (service stop, or after a crash).
fn stop_fans() {
    if let Some(f) = FANS.get() {
        f.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
    }
}

fn fans_restore() -> io::Result<()> {
    Lhm::new(companion()).quit();
    Ok(())
}

pub fn run() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["install", sid] if valid_sid(sid) => install(sid),
        ["uninstall"] => uninstall(),
        ["fans-restore"] => fans_restore(),
        // Without the service manager, for tests.
        ["console", folder] => {
            let _ = TEST_FOLDER.set(folder.into());
            start_fans();
            serve()
        }
        [] => {
            let name = wide(SERVICE);
            let table = [
                SERVICE_TABLE_ENTRYW {
                    lpServiceName: name.as_ptr().cast_mut(),
                    lpServiceProc: Some(service_main),
                },
                SERVICE_TABLE_ENTRYW {
                    lpServiceName: std::ptr::null_mut(),
                    lpServiceProc: None,
                },
            ];
            // SAFETY: the table ends with an empty entry and outlives the call.
            if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
        _ => Err(io::Error::other("unknown arguments")),
    }
}

// ----------------------------------------------------------------- Service

static STATUS: OnceLock<usize> = OnceLock::new();

fn report(state: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP
        } else {
            0
        },
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 3000,
    };
    // SAFETY: the handle comes from RegisterServiceCtrlHandlerW.
    unsafe { SetServiceStatus(STATUS.get().copied().unwrap_or(0) as _, &status) };
}

unsafe extern "system" fn control(code: u32) {
    if code == SERVICE_CONTROL_STOP {
        stop_fans();
        report(SERVICE_STOPPED);
        std::process::exit(0);
    }
}

unsafe extern "system" fn service_main(_: u32, _: *mut windows_sys::core::PWSTR) {
    let name = wide(SERVICE);
    // SAFETY: the name is NUL-terminated.
    let h = unsafe { RegisterServiceCtrlHandlerW(name.as_ptr(), Some(control)) };
    let _ = STATUS.set(h as usize);
    report(SERVICE_RUNNING);
    let _ = firewall("", &[]);
    start_fans();
    let _ = serve();
    report(SERVICE_STOPPED);
}

fn sc(args: &[&str]) -> bool {
    Command::new("sc.exe")
        .args(args)
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn install(sid: &str) -> io::Result<()> {
    sc(&["stop", SERVICE]);
    let dir = folder();
    std::fs::create_dir_all(&dir)?;
    let exe = dir.join("tuxhub-systems-helper.exe");
    // The old service needs a moment to let go of its file.
    let mut copied = std::fs::copy(std::env::current_exe()?, &exe);
    for _ in 0..20 {
        if copied.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        copied = std::fs::copy(std::env::current_exe()?, &exe);
    }
    copied?;
    // The companion and LibreHardwareMonitor, next to the helper program.
    let source = std::env::current_exe()?
        .parent()
        .map(|p| p.join("lhm"))
        .filter(|p| p.is_dir());
    if let Some(source) = source {
        let target = dir.join("lhm");
        std::fs::create_dir_all(&target)?;
        for entry in std::fs::read_dir(source)?.flatten() {
            if entry.file_type()?.is_file() {
                std::fs::copy(entry.path(), target.join(entry.file_name()))?;
            }
        }
    }
    // PawnIO, the signed driver LibreHardwareMonitor needs for mainboard
    // fans. Its own setup runs visibly; without it only graphics cards work.
    let pawnio = std::env::current_exe()?
        .parent()
        .map(|p| p.join("PawnIO_setup.exe"))
        .filter(|p| p.is_file());
    if let Some(setup) = pawnio
        && !sc(&["query", "PawnIO"])
    {
        let _ = Command::new(setup).status();
    }
    let mut list = users();
    if !list.iter().any(|s| s == sid) {
        list.push(sid.into());
    }
    std::fs::write(dir.join("users.txt"), list.join("\r\n"))?;
    sc(&[
        "create",
        SERVICE,
        "binPath=",
        &format!("\"{}\"", exe.display()),
        "start=",
        "auto",
        "DisplayName=",
        "Systems helper (network rules for programs)",
    ]);
    // After a crash: give the fans back, then start again.
    sc(&[
        "failure",
        SERVICE,
        "reset=",
        "86400",
        "actions=",
        "run/0/restart/5000",
        "command=",
        &format!("\"{}\" fans-restore", exe.display()),
    ]);
    if sc(&["start", SERVICE]) {
        Ok(())
    } else {
        Err(io::Error::other("the service did not start"))
    }
}

fn uninstall() -> io::Result<()> {
    sc(&["stop", SERVICE]);
    let _ = fans_restore();
    sc(&["delete", SERVICE]);
    let _ = firewall("", &[]);
    std::thread::sleep(std::time::Duration::from_secs(1));
    match std::fs::remove_dir_all(folder()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

// -------------------------------------------------------------------- Pipe

fn serve() -> io::Result<()> {
    // System and administrators, and the listed users without the right to
    // create instances of the pipe themselves.
    let mut sddl = String::from("D:P(A;;GA;;;SY)(A;;GA;;;BA)");
    users()
        .iter()
        .for_each(|u| sddl += &format!("(A;;0x12019b;;;{u})"));
    let (name, sddl) = (wide(PIPE), wide(&sddl));
    let mut sd: *mut c_void = std::ptr::null_mut();
    // SAFETY: the text is NUL-terminated; the descriptor lives as long as the process.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let mut first = FILE_FLAG_FIRST_PIPE_INSTANCE;
    loop {
        // SAFETY: all pointers are valid for the calls; the handle is owned below.
        let pipe = unsafe {
            let h = CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | first,
                PIPE_REJECT_REMOTE_CLIENTS,
                32,
                65536,
                65536,
                0,
                &attributes,
            );
            if h == INVALID_HANDLE_VALUE {
                if first != 0 {
                    return Err(io::Error::last_os_error());
                }
                // Every instance is busy.
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            let pipe = std::fs::File::from_raw_handle(h);
            if ConnectNamedPipe(h, std::ptr::null_mut()) == 0
                && GetLastError() != ERROR_PIPE_CONNECTED
            {
                continue;
            }
            pipe
        };
        first = 0;
        // Each client has its own thread, so a slow one stops nobody.
        std::thread::spawn(move || {
            let answer = match handle(&pipe) {
                Ok(v) => json!({ "result": v }),
                Err(e) => json!({ "error": e }),
            };
            let _ = (&pipe).write_all(format!("{answer}\n").as_bytes());
            let _ = pipe.sync_all();
        });
    }
}

/// Account of the client, from the system.
fn client(pipe: &std::fs::File) -> Option<String> {
    // SAFETY: the thread returns to its own account before anything else;
    // the buffer is aligned and the text is copied before it is freed.
    unsafe {
        if ImpersonateNamedPipeClient(pipe.as_raw_handle()) == 0 {
            return None;
        }
        let mut token: HANDLE = std::ptr::null_mut();
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) != 0;
        if RevertToSelf() == 0 {
            std::process::abort();
        }
        if !opened {
            return None;
        }
        let (mut buf, mut len) = ([0u64; 64], 0);
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut len,
        ) != 0;
        CloseHandle(token);
        let mut text = std::ptr::null_mut();
        if !ok
            || ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text) == 0
        {
            return None;
        }
        let n = (0..).take_while(|i| *text.add(*i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Some(sid)
    }
}

static RULES: Mutex<BTreeMap<String, Vec<Rule>>> = Mutex::new(BTreeMap::new());

fn handle(pipe: &std::fs::File) -> Result<Value, String> {
    let mut line = String::new();
    BufReader::new(pipe.take(MAX_REQUEST))
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let sid = client(pipe)
        .filter(|s| users().contains(s))
        .ok_or("not allowed")?;
    // Fan requests go to the control loop.
    let raw: Value = serde_json::from_str(&line).map_err(|e| format!("invalid request: {e}"))?;
    if raw["command"]
        .as_str()
        .is_some_and(|c| c.starts_with("fans."))
    {
        if line.len() > crate::base::root::MAX_REQUEST {
            return Err("request too large".into());
        }
        let request: crate::base::root::Request =
            serde_json::from_value(raw).map_err(|e| format!("invalid request: {e}"))?;
        let fans = FANS.get().ok_or("fan control is not running")?;
        return fans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(request);
    }
    match serde_json::from_str(&line).map_err(|e| format!("invalid request: {e}"))? {
        Request::Status {} => {
            Ok(json!({ "protocol": PROTOCOL, "version": env!("CARGO_PKG_VERSION") }))
        }
        Request::Counters {} => Err("not available on Windows yet".into()),
        Request::Apply { rules } => {
            let ok = |r: &Rule| {
                valid_key(&r.key)
                    && r.mode != Net::Count
                    && r.programs.len() <= 50
                    && r.programs.iter().all(|p| valid_program(p))
            };
            if rules.len() > MAX_RULES || !rules.iter().all(ok) {
                return Err("invalid rules".into());
            }
            let mut all = RULES.lock().unwrap();
            if all.get(&sid) != Some(&rules) {
                firewall(&sid, &rules)?;
                all.insert(sid, rules);
            }
            Ok(json!(true))
        }
    }
}

// ---------------------------------------------------------------- Firewall

/// Fixed script; user and rules come as data. New rules are added before the
/// old ones go, so there is no gap. Without a user, all rules are removed.
const SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$sid = $env:TUXHUB_SID
$list = ConvertFrom-Json ([Console]::In.ReadToEnd())
$new = [guid]::NewGuid().ToString('N')
$public4 = '0.0.0.1-9.255.255.255','11.0.0.0-126.255.255.255','128.0.0.0-169.253.255.255','169.255.0.0-172.15.255.255','172.32.0.0-192.167.255.255','192.169.0.0-223.255.255.255','2000::/3'
$i = 0
foreach ($r in $list) {
  $a = @{ Name = "tuxhub-systems_${sid}_${new}_$i"; DisplayName = "tuxhub Systems: $($r.key)"; Group = 'tuxhub Systems'; Direction = 'Outbound'; Action = 'Block'; Program = $r.program; LocalUser = "D:(A;;CC;;;$sid)" }
  if ($r.lan) { $a.RemoteAddress = $public4 }
  New-NetFirewallRule @a | Out-Null
  $i++
}
Get-NetFirewallRule -Group 'tuxhub Systems' -ErrorAction SilentlyContinue | Where-Object { $_.Name -like "tuxhub-systems_${sid}*" -and $_.Name -notlike "*_${new}_*" } | Remove-NetFirewallRule
"#;

fn firewall(sid: &str, rules: &[Rule]) -> Result<(), String> {
    let list: Vec<Value> = rules
        .iter()
        .flat_map(|r| {
            r.programs
                .iter()
                .map(|p| json!({ "key": r.key, "program": p, "lan": r.mode == Net::Lan }))
        })
        .collect();
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut child = Command::new(format!(
        r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"
    ))
    .args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        SCRIPT,
    ])
    .env("TUXHUB_SID", sid)
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(|e| format!("firewall: {e}"))?;
    let _ = child
        .stdin
        .take()
        .expect("piped")
        .write_all(json!(list).to_string().as_bytes());
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "firewall: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}
