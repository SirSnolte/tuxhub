//! Lets programs start through Systems on Windows: shortcuts in the user's
//! start menu and on the desktop point to
//! `tuxhub-systems launch <program> -- <original command>`. The original is
//! kept and put back. Shortcuts that all users share are never changed; the
//! user gets an own copy in their start menu instead.

use crate::programs::Detection;
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows_sys::core::{GUID, HRESULT};

const LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
const ISHELL_LINK: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const IPERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

/// A COM object; methods are called by their place in the interface.
struct Com(*mut c_void);

impl Com {
    /// # Safety
    /// `F` must be the type of method number `n` of this interface.
    unsafe fn method<F: Copy>(&self, n: usize) -> F {
        // SAFETY: a COM object starts with the pointer to its method table.
        unsafe { std::mem::transmute_copy(&*(*self.0.cast::<*const *const c_void>()).add(n)) }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: method 2 of every interface is Release.
        unsafe { self.method::<unsafe extern "system" fn(*mut c_void) -> u32>(2)(self.0) };
    }
}

fn check(r: HRESULT) -> io::Result<()> {
    if r < 0 {
        Err(io::Error::from_raw_os_error(r))
    } else {
        Ok(())
    }
}

type Text = unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT;
type Read = unsafe extern "system" fn(*mut c_void, *mut u16, i32) -> HRESULT;

pub struct Shortcut {
    link: Com,
    file: Com,
}

impl Shortcut {
    pub fn open(path: &Path) -> io::Result<Self> {
        // SAFETY: standard COM calls; every pointer is checked by its result,
        // and the numbers are the places of the methods in IPersistFile.
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let mut p = std::ptr::null_mut();
            check(CoCreateInstance(
                &LINK,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &ISHELL_LINK,
                &mut p,
            ))?;
            let link = Com(p);
            let mut f = std::ptr::null_mut();
            type Query =
                unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
            check(link.method::<Query>(0)(link.0, &IPERSIST_FILE, &mut f))?;
            let s = Self { link, file: Com(f) };
            if path.exists() {
                type Load = unsafe extern "system" fn(*mut c_void, *const u16, u32) -> HRESULT;
                check(s.file.method::<Load>(5)(s.file.0, wide(path).as_ptr(), 0))?;
            }
            Ok(s)
        }
    }

    fn read(&self, n: usize, call: impl Fn(&Com, usize, &mut [u16]) -> HRESULT) -> String {
        let mut buf = vec![0u16; 32768];
        call(&self.link, n, &mut buf);
        String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)])
    }

    pub fn target(&self) -> String {
        type Get =
            unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> HRESULT;
        // SAFETY: method 3 is GetPath; the buffer has the given length.
        self.read(3, |l, n, b| unsafe {
            l.method::<Get>(n)(l.0, b.as_mut_ptr(), b.len() as i32, std::ptr::null_mut(), 0)
        })
    }

    pub fn arguments(&self) -> String {
        // SAFETY: method 10 is GetArguments; the buffer has the given length.
        self.read(10, |l, n, b| unsafe {
            l.method::<Read>(n)(l.0, b.as_mut_ptr(), b.len() as i32)
        })
    }

    fn icon(&self) -> String {
        type Get = unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut i32) -> HRESULT;
        let mut index = 0;
        let index = &raw mut index;
        // SAFETY: method 16 is GetIconLocation; the buffer has the given length.
        self.read(16, |l, n, b| unsafe {
            l.method::<Get>(n)(l.0, b.as_mut_ptr(), b.len() as i32, index)
        })
    }

    pub fn save(&self, path: &Path, target: &str, arguments: &str) -> io::Result<()> {
        // SAFETY: the numbers are SetPath, SetArguments, SetIconLocation and
        // IPersistFile::Save; the texts are NUL-terminated.
        unsafe {
            if self.icon().is_empty() {
                type Set = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT;
                let old = self.target();
                self.link.method::<Set>(17)(
                    self.link.0,
                    wide(if old.is_empty() { target } else { &old }).as_ptr(),
                    0,
                );
            }
            check(self.link.method::<Text>(20)(
                self.link.0,
                wide(target).as_ptr(),
            ))?;
            check(self.link.method::<Text>(11)(
                self.link.0,
                wide(arguments).as_ptr(),
            ))?;
            type Save = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT;
            check(self.file.method::<Save>(6)(
                self.file.0,
                wide(path).as_ptr(),
                1,
            ))
        }
    }
}

/// A shortcut that starts through Systems.
#[derive(Serialize, Deserialize)]
struct Changed {
    path: PathBuf,
    program: String,
    /// The original; `None` for a copy of a shared shortcut.
    backup: Option<PathBuf>,
}

/// Whether a shortcut already starts through Systems.
pub fn is_ours(target: &str, arguments: &str) -> bool {
    target.to_ascii_lowercase().ends_with("tuxhub-systems.exe") && arguments.starts_with("launch ")
}

fn matches(d: &Detection, target: &str) -> bool {
    match d {
        Detection::Exe(p) => p.eq_ignore_ascii_case(target),
        Detection::ExeName(n) => Path::new(target)
            .file_name()
            .is_some_and(|f| f.eq_ignore_ascii_case(n)),
        _ => false,
    }
}

/// Whether a shortcut starts its program as administrator (flag `RunAsUser`
/// in its header). Such a one is left alone: it would start Systems as
/// administrator, from a folder the user can write to.
fn runs_as_admin(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 24];
    let read = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head));
    read.is_ok() && head[21] & 0x20 != 0
}

fn links(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, ty) = (e.path(), e.file_type());
        if ty.as_ref().is_ok_and(|t| t.is_dir()) && depth < 4 {
            links(&path, depth + 1, out);
        } else if path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
        {
            out.push(path);
        }
    }
}

const MENU: &str = r"Microsoft\Windows\Start Menu\Programs";

/// Redirects and restores shortcuts. Returns the programs without any.
pub fn sync(
    wanted: &[(String, Option<Detection>)],
    exe: &Path,
    data: &Path,
) -> io::Result<Vec<String>> {
    let index = data.join("shortcuts.json");
    let old: Vec<Changed> = std::fs::read(&index)
        .ok()
        .and_then(|t| serde_json::from_slice(&t).ok())
        .unwrap_or_default();
    if old.is_empty() && wanted.is_empty() {
        return Ok(Vec::new());
    }
    let mut now: Vec<Changed> = Vec::new();
    for c in old {
        let ours = Shortcut::open(&c.path)
            .is_ok_and(|s| c.path.exists() && is_ours(&s.target(), &s.arguments()));
        if ours && wanted.iter().any(|(p, _)| *p == c.program) {
            now.push(c);
            continue;
        }
        // Back to the original, unless an update already replaced it.
        match &c.backup {
            Some(b) if ours => drop(std::fs::copy(b, &c.path)?),
            None if ours => std::fs::remove_file(&c.path)?,
            _ => {}
        }
        if let Some(b) = c.backup {
            let _ = std::fs::remove_file(b);
        }
    }
    let menu = crate::paths::config_home()?.join(MENU);
    let shared = std::env::var_os("ProgramData").map(|d| PathBuf::from(d).join(MENU));
    let (mut own, mut common) = (Vec::new(), Vec::new());
    links(&menu, 0, &mut own);
    links(&crate::paths::home()?.join("Desktop"), 4, &mut own);
    shared.iter().for_each(|d| links(d, 0, &mut common));
    let exe = exe.to_string_lossy();
    for (path, is_shared) in own
        .into_iter()
        .map(|p| (p, false))
        .chain(common.into_iter().map(|p| (p, true)))
    {
        if runs_as_admin(&path) {
            continue;
        }
        let Ok(s) = Shortcut::open(&path) else {
            continue;
        };
        let (target, arguments) = (s.target(), s.arguments());
        let Some((program, _)) = wanted
            .iter()
            .find(|(_, d)| d.as_ref().is_some_and(|d| matches(d, &target)))
        else {
            continue;
        };
        let place = match (is_shared, &shared) {
            (true, Some(d)) => menu.join(path.strip_prefix(d).unwrap_or(&path)),
            _ => path.clone(),
        };
        if is_shared && place.exists() {
            continue;
        }
        let backup = if is_shared {
            std::fs::create_dir_all(place.parent().unwrap_or(&menu))?;
            None
        } else {
            let dir = data.join("shortcuts");
            std::fs::create_dir_all(&dir)?;
            let b = (0..)
                .map(|n| dir.join(format!("{n}.lnk")))
                .find(|b| !b.exists())
                .expect("a free name");
            std::fs::copy(&path, &b)?;
            Some(b)
        };
        // Written down first, so a crash never loses an original.
        now.push(Changed {
            path: place.clone(),
            program: program.clone(),
            backup,
        });
        crate::config::write_atomic(&index, &serde_json::to_vec(&now)?)?;
        s.save(
            &place,
            &exe,
            format!("launch {program} -- \"{target}\" {arguments}").trim_end(),
        )?;
    }
    crate::config::write_atomic(&index, &serde_json::to_vec(&now)?)?;
    Ok(wanted
        .iter()
        .map(|(p, _)| p)
        .filter(|p| !now.iter().any(|c| c.program == **p))
        .cloned()
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_that_run_as_administrator_are_known() {
        let path = std::env::temp_dir().join(format!("tuxhub-{}.lnk", std::process::id()));
        let cmd = r"C:\windows\system32\cmd.exe";
        Shortcut::open(&path).unwrap().save(&path, cmd, "").unwrap();
        assert!(!runs_as_admin(&path));
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[21] |= 0x20;
        std::fs::write(&path, bytes).unwrap();
        assert!(runs_as_admin(&path));
        std::fs::remove_file(path).unwrap();
    }
}
