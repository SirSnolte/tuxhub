//! The helper on Windows: a service that keeps outbound firewall rules in
//! the group "tuxhub Systems". Every rule only applies to the processes of
//! the user who asked for it, so nobody can cut off others or the system.
//!
//! It also controls the fans (spec systems-fans.md §9): the same control
//! logic as on Linux, over the companion `lhm\tuxhub-systems-lhm.exe`
//! (LibreHardwareMonitor with PawnIO). Requests `fans.*` on the same pipe.
//! Stopping the service gives every fan back; after a crash the recovery
//! action runs `tuxhub-systems-helper.exe fans-restore`.

use crate::rules::{
    MAX_ALL_FILES, MAX_FILES, MAX_RULES, Net, PIPE, PROTOCOL, Request, Rule, valid_key,
    valid_program,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows_sys::Win32::Security::{
    GetTokenInformation, RevertToSelf, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, ImpersonateNamedPipeClient, PIPE_NOWAIT,
    PIPE_REJECT_REMOTE_CLIENTS, SetNamedPipeHandleState,
};
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, FOLDERID_System, SHGetKnownFolderPath};

use crate::base::lhm::Lhm;
use crate::base::root::Root;

const SERVICE: &str = "tuxhub-systems-helper";
const MAX_REQUEST: usize = 1 << 20;
/// Time for a whole request, and again for the answer.
const LIMIT: Duration = Duration::from_secs(1);
/// Checksums of the files the installer brings along (`build.rs`).
const SUMS: &str = include_str!(concat!(env!("OUT_DIR"), "/windows-sums"));

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Another folder for tests.
static TEST_FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Only administrators can write here.
fn folder() -> PathBuf {
    TEST_FOLDER
        .get()
        .cloned()
        .unwrap_or_else(|| known_folder(&FOLDERID_ProgramFiles, r"C:\Program Files").join(SERVICE))
}

/// A folder of Windows from Windows itself: the environment of a program
/// started with administrator rights comes from the user.
fn known_folder(id: &windows_sys::core::GUID, usual: &str) -> PathBuf {
    let mut text = std::ptr::null_mut();
    // SAFETY: the text is NUL-terminated, copied and then freed.
    unsafe {
        let ok = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut text) >= 0;
        let path = ok.then(|| {
            let n = (0..).take_while(|i| *text.add(*i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(text, n)).into()
        });
        CoTaskMemFree(text.cast());
        path.unwrap_or_else(|| usual.into())
    }
}

/// A program of Windows by its full path.
fn system_program(name: &str) -> Command {
    Command::new(known_folder(&FOLDERID_System, r"C:\Windows\System32").join(name))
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
    // Another program can hold the name of the pipe for a while.
    loop {
        if let Err(e) = serve() {
            eprintln!("{PIPE}: {e}");
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

fn sc(args: &[&str]) -> bool {
    system_program("sc.exe")
        .args(args)
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn sha256(bytes: &[u8]) -> io::Result<String> {
    let mut hash = [0u8; 32];
    let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    // SAFETY: both buffers have the given lengths.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            len,
            hash.as_mut_ptr(),
            hash.len() as u32,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!("SHA-256: {status:#x}")));
    }
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

/// The files next to the helper program that `sums` lists, read once and
/// checked: every program of the user can write to that folder.
fn checked_files(source: &Path, sums: &str) -> io::Result<Vec<(String, Vec<u8>)>> {
    sums.lines()
        .filter_map(|l| l.split_once(char::is_whitespace))
        .map(|(sum, name)| {
            // `sha256sum` marks binary files with a star.
            let name = name.trim_start().trim_start_matches('*');
            let bytes = std::fs::read(source.join(name))
                .map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
            if sha256(&bytes)? != sum {
                return Err(io::Error::other(format!("{name} is not the shipped file")));
            }
            Ok((name.to_string(), bytes))
        })
        .collect()
}

fn install(sid: &str) -> io::Result<()> {
    let own = std::env::current_exe()?;
    let source = own.parent().ok_or_else(|| io::Error::other("no folder"))?;
    let files = checked_files(source, SUMS)?;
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
    match std::fs::remove_dir_all(dir.join("lhm")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    for (name, bytes) in &files {
        let target = dir.join(name);
        std::fs::create_dir_all(target.parent().unwrap_or(&dir))?;
        std::fs::write(target, bytes)?;
    }
    // PawnIO, the signed driver LibreHardwareMonitor needs for mainboard
    // fans. Its own setup runs visibly; without it only graphics cards work.
    let pawnio = dir.join("PawnIO_setup.exe");
    if files.iter().any(|(n, _)| n == "PawnIO_setup.exe") {
        if !sc(&["query", "PawnIO"]) {
            let _ = Command::new(&pawnio).status();
        }
        let _ = std::fs::remove_file(&pawnio);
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
    // This is the installed program itself: Windows deletes it at the next
    // start, under another name so that a new setup is not affected.
    let dir = folder();
    let own = std::env::current_exe()?;
    if own.starts_with(&dir) {
        let gone = dir.join(format!("removed-{}.exe", std::process::id()));
        std::fs::rename(&own, &gone)?;
        for path in [&gone, &dir] {
            let path = wide(&path.to_string_lossy());
            // SAFETY: the path is NUL-terminated.
            unsafe { MoveFileExW(path.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
        }
        for e in std::fs::read_dir(&dir)?.flatten() {
            let path = e.path();
            if path.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else if path != gone {
                // One of an earlier removal may still wait for the start.
                let _ = std::fs::remove_file(&path);
            }
        }
        return Ok(());
    }
    match std::fs::remove_dir_all(dir) {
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
        // Each client has its own thread and little time, so a slow one
        // stops nobody.
        std::thread::spawn(move || {
            let mode = PIPE_NOWAIT;
            // SAFETY: the pipe is open and the mode outlives the call.
            if unsafe {
                SetNamedPipeHandleState(
                    pipe.as_raw_handle(),
                    &mode,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            } == 0
            {
                return;
            }
            let answer = match handle(&pipe) {
                Ok(v) => json!({ "result": v }),
                Err(e) => json!({ "error": e }),
            };
            let mut end = Within(&pipe, Instant::now() + LIMIT);
            let _ = end.write_all(format!("{answer}\n").as_bytes());
            // Until the client has read it and closes its side.
            let _ = io::copy(&mut end.take(MAX_REQUEST as u64), &mut io::sink());
        });
    }
}

/// A pipe in `PIPE_NOWAIT` mode, read and written until a point in time.
struct Within<'a>(&'a std::fs::File, Instant);

impl Within<'_> {
    fn pause(&self) -> io::Result<()> {
        if Instant::now() >= self.1 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(5));
        Ok(())
    }
}

impl Read for Within<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.0.read(buf) {
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => self.pause()?,
                other => return other,
            }
        }
    }
}

impl Write for Within<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            // Nothing written: the client has not read enough yet.
            match self.0.write(&buf[..buf.len().min(4096)]) {
                Ok(0) => self.pause()?,
                other => return other,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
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

/// The rules of each user; one who changes theirs holds up nobody else.
type Rules = Arc<Mutex<Option<Vec<Rule>>>>;
static RULES: Mutex<BTreeMap<String, Rules>> = Mutex::new(BTreeMap::new());

fn valid_rules(rules: &[Rule]) -> bool {
    let mut keys = std::collections::BTreeSet::new();
    let ok = |r: &Rule| {
        valid_key(&r.key)
            && r.mode != Net::Count
            && r.programs.len() <= MAX_FILES
            && r.programs.iter().all(|p| valid_program(p))
    };
    rules.len() <= MAX_RULES
        && rules.iter().map(|r| r.programs.len()).sum::<usize>() <= MAX_ALL_FILES
        && rules.iter().all(|r| ok(r) && keys.insert(&r.key))
}

fn handle(pipe: &std::fs::File) -> Result<Value, String> {
    let mut line = String::new();
    BufReader::new(Within(pipe, Instant::now() + LIMIT).take(MAX_REQUEST as u64))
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
            if !valid_rules(&rules) {
                return Err("invalid rules".into());
            }
            let own = {
                let mut all = RULES.lock().unwrap_or_else(|e| e.into_inner());
                all.entry(sid.clone()).or_default().clone()
            };
            let mut own = own.lock().unwrap_or_else(|e| e.into_inner());
            if own.as_ref() != Some(&rules) {
                firewall(&sid, &rules)?;
                *own = Some(rules);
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
# With the separator: one user id can be the start of another one.
$mine = if ($sid) { "tuxhub-systems_${sid}_*" } else { 'tuxhub-systems_*' }
foreach ($r in $list) {
  $a = @{ Name = "tuxhub-systems_${sid}_${new}_$i"; DisplayName = "tuxhub Systems: $($r.key)"; Group = 'tuxhub Systems'; Direction = 'Outbound'; Action = 'Block'; Program = $r.program; LocalUser = "D:(A;;CC;;;$sid)" }
  if ($r.lan) { $a.RemoteAddress = $public4 }
  New-NetFirewallRule @a | Out-Null
  $i++
}
Get-NetFirewallRule -Group 'tuxhub Systems' -ErrorAction SilentlyContinue | Where-Object { $_.Name -like $mine -and $_.Name -notlike "*_${new}_*" } | Remove-NetFirewallRule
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
    let mut child = system_program(r"WindowsPowerShell\v1.0\powershell.exe")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_shipped_files_are_installed() {
        let dir = std::env::temp_dir().join(format!("tuxhub-sums-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lhm")).unwrap();
        std::fs::write(dir.join("setup.exe"), "abc").unwrap();
        std::fs::write(dir.join("lhm/a.dll"), "").unwrap();
        std::fs::write(dir.join("lhm/planted.dll"), "x").unwrap();
        let sums = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad *setup.exe\n\
                    e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  lhm/a.dll\n";
        let files = checked_files(&dir, sums).unwrap();
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["setup.exe", "lhm/a.dll"]);
        std::fs::write(dir.join("setup.exe"), "abd").unwrap();
        assert!(checked_files(&dir, sums).is_err());
        assert!(checked_files(&dir, "").unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rules_are_limited_in_total() {
        let rule = |key: String, n: usize| Rule {
            key,
            mode: Net::Block,
            tcp: vec![],
            udp: vec![],
            programs: vec![r"C:\a\b.exe".into(); n],
        };
        let many = |n: usize| {
            (0..n)
                .map(|i| rule(format!("p{i}"), 50))
                .collect::<Vec<_>>()
        };
        assert!(valid_rules(&many(10)));
        assert!(!valid_rules(&many(11)));
        assert!(!valid_rules(&[rule("a".into(), 1), rule("a".into(), 1)]));
    }

    #[test]
    fn folders_come_from_windows() {
        let system = known_folder(&FOLDERID_System, "");
        assert!(system.is_absolute() && system.is_dir(), "{system:?}");
    }
}
