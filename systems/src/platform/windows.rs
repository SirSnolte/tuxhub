//! Windows: named pipe, named mutex, registry.
//!
//! The pipe uses overlapped I/O, so one thread can wait for the next line
//! while another one writes a notification on the same connection.

use std::ffi::{OsStr, c_void};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_IO_PENDING,
    ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetLengthSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    GetFileAttributesW, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateEventW, CreateMutexW, DETACHED_PROCESS,
    GetCurrentProcess, INFINITE, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    WaitForSingleObject,
};

const MUTEX_NAME: &str = r"Local\tuxhub-systems";
const BUFFER: u32 = 64 * 1024;

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// Name of the live pipe. Pipes are shared by all accounts, so the name has
/// the id of the own one.
pub fn endpoint() -> io::Result<String> {
    Ok(format!(r"\\.\pipe\tuxhub-systems-{}", own_sid_string()?))
}

// ------------------------------------------------------------------ Stream

struct Inner {
    handle: OwnedHandle,
    /// Set once the other side has closed the connection.
    closed: std::sync::atomic::AtomicBool,
    read_timeout: Mutex<Option<Duration>>,
    write_timeout: Mutex<Option<Duration>>,
}

/// One connection of the live pipe.
#[derive(Clone)]
pub struct Stream(Arc<Inner>);

impl Stream {
    fn new(handle: HANDLE) -> Self {
        // SAFETY: the caller passes a valid handle that it no longer uses.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        Self(Arc::new(Inner {
            handle,
            closed: std::sync::atomic::AtomicBool::new(false),
            read_timeout: Mutex::new(None),
            write_timeout: Mutex::new(None),
        }))
    }

    fn closed(&self) -> bool {
        self.0.closed.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn raw(&self) -> HANDLE {
        self.0.handle.as_raw_handle()
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(self.clone())
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        *self.0.read_timeout.lock().unwrap() = t;
        Ok(())
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        *self.0.write_timeout.lock().unwrap() = t;
        Ok(())
    }

    /// Cancels the pending reads and writes of this connection.
    pub fn shutdown(&self, _how: std::net::Shutdown) -> io::Result<()> {
        // SAFETY: the handle is valid while `self` lives.
        unsafe { CancelIoEx(self.raw(), std::ptr::null()) };
        Ok(())
    }

    /// Runs one overlapped read or write and waits for it, at most `timeout`.
    fn transfer(&self, buf: *mut u8, len: usize, write: bool) -> io::Result<usize> {
        let timeout = if write {
            *self.0.write_timeout.lock().unwrap()
        } else {
            *self.0.read_timeout.lock().unwrap()
        };
        let len = len.min(u32::MAX as usize) as u32;
        // SAFETY: the event and the OVERLAPPED structure live until the
        // operation has completed or was cancelled and waited for; `buf`
        // points to `len` bytes owned by the caller for that time.
        unsafe {
            let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            if event.is_null() {
                return Err(last_error());
            }
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = event;
            let mut n = 0u32;
            let started = if write {
                WriteFile(self.raw(), buf, len, &mut n, &mut ov)
            } else {
                ReadFile(self.raw(), buf, len, &mut n, &mut ov)
            };
            let result = if started == 0 && GetLastError() != ERROR_IO_PENDING {
                Err(last_error())
            } else {
                let ms = timeout.map_or(INFINITE, |t| t.as_millis().clamp(1, 0xFFFF_FFFE) as u32);
                let timed_out = WaitForSingleObject(event, ms) == WAIT_TIMEOUT;
                if timed_out {
                    CancelIoEx(self.raw(), &ov);
                }
                if GetOverlappedResult(self.raw(), &ov, &mut n, 1) != 0 {
                    Ok(n as usize)
                } else if timed_out {
                    Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"))
                } else {
                    Err(last_error())
                }
            };
            CloseHandle(event);
            match result {
                // The other side has closed the connection.
                Err(e)
                    if !write
                        && matches!(
                            e.raw_os_error().map(|c| c as u32),
                            Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA)
                        ) =>
                {
                    self.0
                        .closed
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    Ok(0)
                }
                other => other,
            }
        }
    }
}

impl Read for &Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // The end of a pipe is an error (ERROR_BROKEN_PIPE, mapped to 0
        // above); an empty successful read only means that no data came yet.
        let started = std::time::Instant::now();
        loop {
            match self.transfer(buf.as_mut_ptr(), buf.len(), false)? {
                0 if !self.closed() => {
                    if let Some(t) = *self.0.read_timeout.lock().unwrap()
                        && started.elapsed() >= t
                    {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                n => return Ok(n),
            }
        }
    }
}

impl Write for &Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(buf.as_ptr().cast_mut(), buf.len(), true)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// --------------------------------------------------------------- Accounts

/// The security identifier of the account `process` runs as.
unsafe fn account_of(process: HANDLE) -> Option<Vec<u8>> {
    // SAFETY: the caller passes a valid process handle; the token handle is
    // closed below and the SID is copied out of the buffer before it is freed.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        // u64 elements keep the buffer aligned for the pointers in TOKEN_USER.
        let mut buf = vec![0u64; 64];
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut len,
        ) != 0;
        CloseHandle(token);
        if !ok {
            return None;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let sid = user.User.Sid;
        let n = GetLengthSid(sid) as usize;
        Some(std::slice::from_raw_parts(sid as *const u8, n).to_vec())
    }
}

/// The own account as SID string, such as `S-1-5-21-…`.
pub fn own_sid_string() -> io::Result<String> {
    // SAFETY: the SID buffer lives during the call; the string returned by
    // ConvertSidToStringSidW is copied and then freed.
    unsafe {
        let sid = account_of(GetCurrentProcess())
            .ok_or_else(|| io::Error::other("cannot read the own account"))?;
        sid_string(sid.as_ptr() as *mut c_void)
    }
}

/// The text form of a security identifier.
///
/// # Safety
/// `sid` points to a valid one.
unsafe fn sid_string(sid: *mut c_void) -> io::Result<String> {
    // SAFETY: the caller passes a valid SID; the text is copied, then freed.
    unsafe {
        let mut out: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut out) == 0 {
            return Err(last_error());
        }
        let len = (0..).take_while(|&i| *out.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(out, len));
        LocalFree(out.cast());
        Ok(text)
    }
}

/// Whether the pipe itself belongs to the own account, or to the
/// administrators as what an elevated program creates does. The id of the
/// process that created it is not enough: it may be used again.
unsafe fn owned_by_us(pipe: HANDLE) -> bool {
    /// `S-1-5-32-544`.
    const ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
    /// `S-1-5-18`.
    const SYSTEM: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
    // SAFETY: the caller passes a valid pipe handle; the owner points into the
    // descriptor, which is freed after the SID was copied.
    unsafe {
        let mut owner = std::ptr::null_mut();
        let mut descriptor = std::ptr::null_mut();
        let failed = GetSecurityInfo(
            pipe,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if failed != 0 || owner.is_null() {
            return false;
        }
        let n = GetLengthSid(owner) as usize;
        let sid = std::slice::from_raw_parts(owner as *const u8, n).to_vec();
        LocalFree(descriptor);
        sid == ADMINISTRATORS || sid == SYSTEM || Some(sid) == account_of(GetCurrentProcess())
    }
}

/// Whether the pipe of the helper is one of the system, or an own one.
pub fn is_trusted_pipe(pipe: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: the handle is open.
    unsafe { owned_by_us(pipe.as_raw_handle()) }
}

/// The helper where its setup put it.
pub fn installed_helper() -> Option<std::path::PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath};
    let mut text = std::ptr::null_mut();
    // SAFETY: the text is NUL-terminated, copied and then freed.
    let programs = unsafe {
        let ok = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, std::ptr::null_mut(), &mut text);
        let programs = (ok >= 0).then(|| {
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
        });
        CoTaskMemFree(text.cast());
        programs?
    };
    let file = Path::new(&programs).join(r"tuxhub-systems-helper\tuxhub-systems-helper.exe");
    file.is_file().then_some(file)
}

/// Whether the server of a connected pipe runs as the own account. Any
/// account can create a pipe of any name, so another one could pose as
/// the service.
fn server_is_own_account(pipe: HANDLE) -> bool {
    // SAFETY: the pipe handle is valid; the process handle is closed here.
    unsafe {
        let mut pid = 0u32;
        if GetNamedPipeServerProcessId(pipe, &mut pid) == 0 {
            return false;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let own = account_of(GetCurrentProcess());
        let same = own.is_some() && own == account_of(process) && owned_by_us(pipe);
        CloseHandle(process);
        same
    }
}

// ---------------------------------------------------------------- Listener

/// Security descriptor that grants access to the own account only.
struct OwnAccountOnly(PSECURITY_DESCRIPTOR);

impl OwnAccountOnly {
    fn new() -> io::Result<Self> {
        // Protected DACL with a single entry: full access for the own account.
        Self::from_text(&format!("D:P(A;;GA;;;{})", own_sid_string()?))
    }

    fn from_text(sddl: &str) -> io::Result<Self> {
        let sddl = wide(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `sddl` is a NUL-terminated string; `sd` is freed in Drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(Self(sd))
    }
}

impl Drop for OwnAccountOnly {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.0) };
    }
}

// SAFETY: the descriptor is only read after it was created.
unsafe impl Send for OwnAccountOnly {}
unsafe impl Sync for OwnAccountOnly {}

/// The server side of the live pipe. One instance always waits for the next
/// client while others are connected.
pub struct Listener {
    security: OwnAccountOnly,
    waiting: Mutex<Option<Stream>>,
}

fn create_instance(security: &OwnAccountOnly, first: bool) -> io::Result<Stream> {
    let endpoint = endpoint()?;
    let name = wide(&endpoint);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0,
        bInheritHandle: 0,
    };
    let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        // Fails if anybody else, also another account, already owns the name.
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: all pointers are valid for the call.
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER,
            BUFFER,
            0,
            &attributes,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let e = last_error();
        return Err(if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
            io::Error::new(io::ErrorKind::AddrInUse, format!("{endpoint} is in use"))
        } else {
            e
        });
    }
    Ok(Stream::new(handle))
}

pub fn listen() -> io::Result<Listener> {
    let security = OwnAccountOnly::new()?;
    let first = create_instance(&security, true)?;
    Ok(Listener {
        security,
        waiting: Mutex::new(Some(first)),
    })
}

/// Waits for the next client.
pub fn accept(listener: &Listener) -> io::Result<Stream> {
    let pipe = match listener.waiting.lock().unwrap().take() {
        Some(p) => p,
        // Without an own pipe the name is free for everybody.
        None => create_instance(&listener.security, true)?,
    };
    // SAFETY: the event and OVERLAPPED structure live until the wait ends.
    let connected = unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
        if event.is_null() {
            return Err(last_error());
        }
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.hEvent = event;
        let connected = if ConnectNamedPipe(pipe.raw(), &mut ov) != 0 {
            Ok(())
        } else {
            match GetLastError() {
                ERROR_PIPE_CONNECTED => Ok(()),
                ERROR_IO_PENDING => {
                    let mut n = 0u32;
                    if GetOverlappedResult(pipe.raw(), &ov, &mut n, 1) != 0 {
                        Ok(())
                    } else {
                        Err(last_error())
                    }
                }
                _ => Err(last_error()),
            }
        };
        CloseHandle(event);
        connected
    };
    // The next instance waits before this one is handed out or closed.
    *listener.waiting.lock().unwrap() = Some(create_instance(&listener.security, false)?);
    connected.map(|()| pipe)
}

/// Pipes disappear with the process.
pub fn unlisten() {}

/// Connects to the live pipe of the service of the own account.
pub fn connect() -> io::Result<Stream> {
    let endpoint = endpoint()?;
    let name = wide(&endpoint);
    for _ in 0..20 {
        // SAFETY: `name` is NUL-terminated.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            let stream = Stream::new(handle);
            if !server_is_own_account(stream.raw()) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{endpoint} belongs to another account"),
                ));
            }
            return Ok(stream);
        }
        let e = last_error();
        if e.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) {
            return Err(e);
        }
        // SAFETY: `name` is NUL-terminated.
        unsafe { WaitNamedPipeW(name.as_ptr(), 250) };
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "the service is busy",
    ))
}

// ------------------------------------------------------------ Single lock

/// The named mutex that makes sure only one service runs per user session.
pub struct InstanceLock(#[allow(dead_code)] OwnedHandle);

impl InstanceLock {
    /// `None` if another process holds the lock.
    pub fn try_acquire() -> io::Result<Option<Self>> {
        let name = wide(MUTEX_NAME);
        // SAFETY: `name` is NUL-terminated; the handle is owned below.
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if handle.is_null() {
                return Err(last_error());
            }
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            let handle = OwnedHandle::from_raw_handle(handle);
            Ok((!exists).then_some(Self(handle)))
        }
    }
}

// ------------------------------------------------------------------ Others

/// Starts a process without a console that outlives the caller.
pub fn spawn_detached(cmd: &mut Command) -> io::Result<Child> {
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        .spawn()
}

/// The local time.
pub fn local_time() -> crate::engine::LocalTime {
    // SAFETY: plain data, written by the call.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    crate::engine::LocalTime {
        weekday: t.wDayOfWeek as u8,
        minute: u32::from(t.wHour) * 60 + u32::from(t.wMinute),
        day: i32::from(t.wYear) * 372 + i32::from(t.wMonth) * 31 + i32::from(t.wDay),
    }
}

/// Asks a process to end, as when its windows are closed.
pub fn terminate(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Ends a process at once.
pub fn kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Tells after the end of a process whether it crashed: its exit code is
/// an error status of the system.
pub struct ExitWatch(Option<OwnedHandle>);

impl ExitWatch {
    pub fn new(pid: u32) -> Self {
        // SAFETY: the handle is checked and owned.
        Self(unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            (!h.is_null()).then(|| OwnedHandle::from_raw_handle(h))
        })
    }

    pub fn crashed(&self) -> bool {
        self.0.as_ref().is_some_and(|h| {
            let mut code = 0u32;
            // SAFETY: the handle is valid while it is owned.
            let ok = unsafe {
                windows_sys::Win32::System::Threading::GetExitCodeProcess(
                    h.as_raw_handle(),
                    &mut code,
                )
            };
            // 0xC000013A is Ctrl+C, no crash.
            ok != 0 && code >= 0xC000_0000 && code != 0xC000_013A
        })
    }
}

/// Runs a program with administrator rights (UAC) and waits up to `seconds`
/// for it. `cancelled` when the UAC dialog was declined.
pub fn run_elevated_for(program: &Path, arguments: &str, seconds: u32) -> Result<(), String> {
    shell_execute("runas", program.as_os_str(), arguments, seconds)
}

/// Starts a program as a double click would.
pub fn shell_start(program: &OsStr, arguments: &str) -> Result<(), String> {
    shell_execute("open", program, arguments, 0)
}

fn shell_execute(verb: &str, program: &OsStr, arguments: &str, wait_s: u32) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    let (verb, file, args) = (wide(verb), wide(program), wide(arguments));
    // SAFETY: the structure has its size, the texts are NUL-terminated, and
    // the process handle is owned below.
    unsafe {
        let mut e: SHELLEXECUTEINFOW = std::mem::zeroed();
        e.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        e.fMask = SEE_MASK_NOCLOSEPROCESS;
        e.lpVerb = verb.as_ptr();
        e.lpFile = file.as_ptr();
        e.lpParameters = args.as_ptr();
        e.nShow = i32::from(wait_s == 0);
        if ShellExecuteExW(&mut e) == 0 {
            let error = last_error();
            // ERROR_CANCELLED: the UAC dialog was declined.
            if error.raw_os_error() == Some(1223) {
                return Err(crate::elevate::CANCELLED.into());
            }
            return Err(error.to_string());
        }
        if wait_s == 0 || e.hProcess.is_null() {
            return Ok(());
        }
        let process = OwnedHandle::from_raw_handle(e.hProcess);
        WaitForSingleObject(process.as_raw_handle(), wait_s * 1000);
        let mut code = 1;
        windows_sys::Win32::System::Threading::GetExitCodeProcess(
            process.as_raw_handle(),
            &mut code,
        );
        // 3010: done, complete after the next restart.
        if code == 0 || code == 3010 {
            Ok(())
        } else {
            Err("failed".into())
        }
    }
}

/// Joins arguments the way programs split them again.
pub fn join_arguments(args: &[std::ffi::OsString]) -> String {
    let quote = |a: &str| {
        if !a.is_empty() && !a.contains([' ', '\t', '"']) {
            return a.to_string();
        }
        let (mut out, mut slashes) = (String::from("\""), 0);
        for c in a.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    out += &"\\".repeat(slashes * 2 + 1);
                    slashes = 0;
                }
                _ => {
                    out += &"\\".repeat(slashes);
                    slashes = 0;
                }
            }
            if c != '\\' {
                out.push(c);
            }
        }
        out + &"\\".repeat(slashes * 2) + "\""
    };
    args.iter()
        .map(|a| quote(&a.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Opens an `https://` link in the browser.
pub fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = open_link(url);
    }
}

/// Opens a link of any kind; only for links Systems builds itself.
/// Opens a link or folder; says so when Windows could not.
pub fn open_link(url: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let (op, file) = (wide("open"), wide(url));
    // SAFETY: both strings are NUL-terminated.
    let done = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Above 32 means it worked.
    if done as usize > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open {url}"))
    }
}

/// Shows a folder, or a file selected in its folder, in Explorer.
pub fn show_in_files(path: &std::path::Path, select: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    if std::env::var_os("TUXHUB_SYSTEMS_TEST_HELPER").is_some() {
        return Ok(());
    }
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
    if !select {
        // Without the backslash Windows could start `folder.exe` next to it.
        return open_link(&format!("{}\\", text.trim_end_matches('\\')));
    }
    // A path cannot contain quotes; Explorer wants them after the comma.
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{text}\""))
        .spawn()
        .map(drop)
        .map_err(|_| format!("Explorer could not show {text}"))
}

/// Language of the user, "de" or "en".
pub fn desktop_locale() -> &'static str {
    let name = windows_registry::CURRENT_USER
        .open(r"Control Panel\International")
        .and_then(|k| k.get_string("LocaleName"))
        .unwrap_or_default();
    super::language_of(&name)
}

/// Dark or light mode of the apps, from the personalization settings.
pub fn prefers_dark() -> Option<bool> {
    windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_u32("AppsUseLightTheme"))
        .ok()
        .map(|light| light == 0)
}

/// Whether nobody but the own account, the system and administrators may
/// change what is in `dir`.
fn only_own_writers(dir: &Path) -> io::Result<bool> {
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
    };
    const ACCESS_ALLOWED: u8 = 0;
    // Write or append data, delete (children), change rights or owner, all.
    const CHANGE: u32 = 0x2 | 0x4 | 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x5000_0000;
    let name = wide(dir.as_os_str());
    let own = own_sid_string()?;
    // SAFETY: the pointers into the descriptor are used before it is freed,
    // and `GetAce` gives only entries inside the list.
    unsafe {
        let mut acl: *mut ACL = std::ptr::null_mut();
        let mut descriptor = std::ptr::null_mut();
        let e = GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut acl,
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if e != 0 {
            return Err(io::Error::from_raw_os_error(e as i32));
        }
        // Without a list everybody may do everything.
        let mut fine = !acl.is_null();
        for i in 0..if fine { u32::from((*acl).AceCount) } else { 0 } {
            let mut ace = std::ptr::null_mut();
            if GetAce(acl, i, &mut ace) == 0 {
                fine = false;
                break;
            }
            if (*ace.cast::<ACE_HEADER>()).AceType != ACCESS_ALLOWED {
                continue;
            }
            let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
            if (*ace).Mask & CHANGE == 0 {
                continue;
            }
            let who = sid_string((&raw mut (*ace).SidStart).cast())?;
            // System, administrators, and whoever creates a file in it.
            fine &= who == own || ["S-1-5-18", "S-1-5-32-544", "S-1-3-0"].contains(&who.as_str());
        }
        LocalFree(descriptor);
        Ok(fine)
    }
}

/// Whether `dir` is a real folder, not a link to somewhere else, that only
/// the own account can change.
pub fn check_private_dir(dir: &Path) -> bool {
    let name = wide(dir.as_os_str());
    // SAFETY: `name` is NUL-terminated.
    let attributes = unsafe { GetFileAttributesW(name.as_ptr()) };
    dir.is_dir()
        && attributes != u32::MAX
        && attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
        && only_own_writers(dir).unwrap_or(false)
}

/// Creates a folder for the own account, the system and administrators,
/// whatever its parent allows.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let all = |who: &str| format!("(A;OICI;FA;;;{who})");
    let sddl = format!("D:P{}{}{}", all(&own_sid_string()?), all("SY"), all("BA"));
    let security = OwnAccountOnly::from_text(&sddl)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0,
        bInheritHandle: 0,
    };
    let name = wide(dir.as_os_str());
    // SAFETY: the name is NUL-terminated and the descriptor outlives the call.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::CreateDirectoryW(name.as_ptr(), &attributes)
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_folders_are_only_for_the_own_account() {
        let root = std::env::temp_dir().join(format!("tuxhub-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        create_private_dir(&root).unwrap();
        assert!(check_private_dir(&root));
        std::fs::write(root.join("file"), "x").unwrap();
        assert!(create_private_dir(&root).is_err(), "never an existing one");
        std::fs::remove_dir_all(&root).unwrap();
        assert!(!check_private_dir(&root));
    }

    #[test]
    fn folders_others_can_change_are_not_private() {
        let root = std::env::temp_dir().join(format!("tuxhub-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // S-1-1-0: everybody.
        let security = OwnAccountOnly::from_text("D:P(A;OICI;FA;;;WD)").unwrap();
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.0,
            bInheritHandle: 0,
        };
        let name = wide(root.as_os_str());
        // SAFETY: the name is NUL-terminated and the descriptor is alive.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::CreateDirectoryW(name.as_ptr(), &attributes)
        };
        assert_ne!(ok, 0);
        assert!(!check_private_dir(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
