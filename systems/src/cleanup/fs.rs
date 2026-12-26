//! File access of the cleanup: identities, sizes, and deleting without ever
//! following a link or leaving the file system.

use std::fs::Metadata;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Folders nested deeper than this are left alone.
const MAX_DEPTH: usize = 200;

/// What a file was during the analysis. Only an unchanged file is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ident {
    pub dev: u64,
    pub ino: u64,
    pub len: u64,
    pub modified: u128,
}

fn nanos(t: io::Result<SystemTime>) -> u128 {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// Total size, free space and whether the file system is read-only.
#[derive(Debug, Clone, Copy, Default)]
pub struct Space {
    pub total: u64,
    /// What files can still use. Some file systems keep a reserve, so used
    /// and free space can be less than the total.
    pub free: u64,
    pub used: u64,
    pub read_only: bool,
}

/// What a deletion did.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Bytes of the deleted files.
    pub freed: u64,
    /// Files and folders that stayed, with the first reason.
    pub skipped: u64,
    pub reason: Option<String>,
}

impl Outcome {
    fn skip(&mut self, e: &io::Error) {
        self.skipped += 1;
        self.reason.get_or_insert_with(|| code(e).into());
    }
}

/// A short reason the interface translates.
pub fn code(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::PermissionDenied => "denied",
        io::ErrorKind::NotFound => "gone",
        io::ErrorKind::ReadOnlyFilesystem => "read-only",
        io::ErrorKind::ResourceBusy => "in-use",
        io::ErrorKind::InvalidData => "changed",
        // ERROR_SHARING_VIOLATION
        _ if cfg!(windows) && e.raw_os_error() == Some(32) => "in-use",
        _ => "failed",
    }
}

fn changed() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// When a file was last used, in milliseconds since the epoch.
pub fn last_used(m: &Metadata) -> i64 {
    let ms = nanos(m.modified()).max(nanos(m.accessed())) / 1_000_000;
    i64::try_from(ms).unwrap_or(0)
}

/// Whether nothing touched the file for `age`. Unpacked files keep an old
/// modification time, so on Windows the creation time counts as well.
pub fn is_older(m: &Metadata, age: Duration) -> bool {
    let mut newest = nanos(m.modified());
    if cfg!(windows) {
        newest = newest.max(nanos(m.created()));
    }
    nanos(Ok(SystemTime::now())).saturating_sub(newest) > age.as_nanos()
}

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix {
    use super::*;
    use std::ffi::{CStr, CString, OsStr};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Component;

    pub fn ident(_path: &Path, m: &Metadata) -> Option<Ident> {
        Some(Ident {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            modified: nanos(m.modified()),
        })
    }

    /// Bytes a file really uses: sparse files count their blocks only.
    pub fn allocated(m: &Metadata) -> u64 {
        m.blocks() * 512
    }

    pub fn device(_path: &Path, m: &Metadata) -> u64 {
        m.dev()
    }

    /// Inode of a file with several names, which counts only once.
    pub fn shared_inode(m: &Metadata) -> Option<(u64, u64)> {
        (m.nlink() > 1 && m.is_file()).then(|| (m.dev(), m.ino()))
    }

    pub fn is_own(m: &Metadata) -> bool {
        // SAFETY: getuid cannot fail.
        m.uid() == unsafe { libc::getuid() }
    }

    /// Links, devices and sockets are neither followed nor offered.
    pub fn is_link(m: &Metadata) -> bool {
        m.file_type().is_symlink()
    }

    pub fn is_hidden(name: &OsStr, _m: &Metadata) -> bool {
        name.as_bytes().starts_with(b".")
    }

    /// A file whose content lives in a cloud; only Windows has them.
    pub fn is_placeholder(_m: &Metadata) -> bool {
        false
    }

    pub fn space(path: &Path) -> io::Result<Space> {
        let p = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: `p` is NUL-terminated and `s` is large enough.
        unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(p.as_ptr(), &mut s) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Space {
                total: s.f_blocks * s.f_frsize,
                free: s.f_bavail * s.f_frsize,
                used: s.f_blocks.saturating_sub(s.f_bfree) * s.f_frsize,
                read_only: s.f_flag & libc::ST_RDONLY != 0,
            })
        }
    }

    /// Writes pending changes, so the free space is up to date.
    pub fn flush(path: &Path) {
        if let Ok(f) = std::fs::File::open(path) {
            // SAFETY: the descriptor is open.
            unsafe { libc::syncfs(f.as_raw_fd()) };
        }
    }

    /// Lets everything else on the PC go first.
    pub fn low_priority() {
        // SAFETY: both calls only change this thread. 1 = this thread,
        // class 2 (best effort), level 7 (lowest).
        unsafe {
            let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
            libc::setpriority(libc::PRIO_PROCESS, tid, 10);
            libc::syscall(libc::SYS_ioprio_set, 1, 0, (2 << 13) | 7);
        }
    }

    fn open_at(dir: i32, name: &CStr) -> io::Result<OwnedFd> {
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `name` is NUL-terminated; the new descriptor is owned.
        unsafe {
            let fd = libc::openat(dir, name.as_ptr(), flags);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedFd::from_raw_fd(fd))
        }
    }

    fn stat_at(dir: &OwnedFd, name: &CStr) -> io::Result<libc::stat> {
        // SAFETY: `name` is NUL-terminated and `s` is large enough.
        unsafe {
            let mut s: libc::stat = std::mem::zeroed();
            let flag = libc::AT_SYMLINK_NOFOLLOW;
            if libc::fstatat(dir.as_raw_fd(), name.as_ptr(), &mut s, flag) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(s)
        }
    }

    fn unlink_at(dir: &OwnedFd, name: &CStr, folder: bool) -> io::Result<()> {
        let flag = if folder { libc::AT_REMOVEDIR } else { 0 };
        // SAFETY: `name` is NUL-terminated.
        if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), flag) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Opens a folder step by step from `/`, so no part of the path can be a
    /// link that was put there after the analysis.
    fn open_dir(path: &Path) -> io::Result<OwnedFd> {
        let mut dir = open_at(libc::AT_FDCWD, c"/")?;
        for part in path.components() {
            match part {
                Component::RootDir => {}
                Component::Normal(n) => {
                    dir = open_at(dir.as_raw_fd(), &CString::new(n.as_bytes())?)?;
                }
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            }
        }
        Ok(dir)
    }

    fn split(path: &Path) -> io::Result<(OwnedFd, CString)> {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        Ok((open_dir(parent)?, CString::new(name.as_bytes())?))
    }

    /// Deletes one file if it is still the one the analysis saw.
    pub fn delete_file(path: &Path, seen: &Ident) -> io::Result<u64> {
        let (dir, name) = split(path)?;
        let s = stat_at(&dir, &name)?;
        let modified = s.st_mtime as u128 * 1_000_000_000 + s.st_mtime_nsec as u128;
        let same = s.st_mode & libc::S_IFMT == libc::S_IFREG
            && (s.st_dev, s.st_ino, s.st_size as u64) == (seen.dev, seen.ino, seen.len)
            && modified == seen.modified;
        if !same {
            return Err(changed());
        }
        unlink_at(&dir, &name, false)?;
        Ok(if s.st_nlink == 1 {
            s.st_blocks as u64 * 512
        } else {
            0
        })
    }

    /// Deletes what is inside a folder, and with `whole` the folder itself.
    /// `seen` is the device and inode of the folder during the analysis.
    pub fn delete_tree(
        path: &Path,
        seen: (u64, u64),
        whole: bool,
        min_age: Option<Duration>,
        stop: &AtomicBool,
        out: &mut Outcome,
    ) {
        let opened = split(path).and_then(|(parent, name)| {
            let s = stat_at(&parent, &name)?;
            if (s.st_dev, s.st_ino) != seen {
                return Err(changed());
            }
            let dir = open_at(parent.as_raw_fd(), &name)?;
            Ok((parent, name, dir))
        });
        match opened {
            Ok((parent, name, dir)) => {
                let clean = empty(dir, seen.0, min_age, stop, 0, out);
                if whole
                    && clean
                    && let Err(e) = unlink_at(&parent, &name, true)
                {
                    out.skip(&e);
                }
            }
            Err(e) => out.skip(&e),
        }
    }

    fn names(dir: &OwnedFd) -> io::Result<Vec<CString>> {
        let copy = dir.try_clone()?;
        let mut list = Vec::new();
        // SAFETY: fdopendir takes over the copied descriptor, closedir
        // releases it, and every entry is copied before the next call.
        unsafe {
            let d = libc::fdopendir(std::os::fd::IntoRawFd::into_raw_fd(copy));
            if d.is_null() {
                return Err(io::Error::last_os_error());
            }
            loop {
                let e = libc::readdir(d);
                if e.is_null() {
                    break;
                }
                let n = CStr::from_ptr((*e).d_name.as_ptr());
                if n != c"." && n != c".." {
                    list.push(n.to_owned());
                }
            }
            libc::closedir(d);
        }
        Ok(list)
    }

    fn is_recent(s: &libc::stat, min_age: Option<Duration>) -> bool {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let age = now
            .map_or(0, |n| n.as_secs())
            .saturating_sub(s.st_mtime.max(0) as u64);
        min_age.is_some_and(|m| age <= m.as_secs())
    }

    /// Returns whether the folder is empty now.
    fn empty(
        dir: OwnedFd,
        dev: u64,
        min_age: Option<Duration>,
        stop: &AtomicBool,
        depth: usize,
        out: &mut Outcome,
    ) -> bool {
        let list = match names(&dir) {
            Ok(l) => l,
            Err(e) => {
                out.skip(&e);
                return false;
            }
        };
        let mut clean = true;
        for name in list {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            let result = stat_at(&dir, &name).and_then(|s| {
                // SAFETY: getuid cannot fail.
                let own = s.st_uid == unsafe { libc::getuid() };
                if s.st_dev != dev || !own {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                if s.st_mode & libc::S_IFMT == libc::S_IFDIR {
                    if depth >= MAX_DEPTH {
                        return Err(io::Error::other("nested too deeply"));
                    }
                    let sub = open_at(dir.as_raw_fd(), &name)?;
                    // Emptying a folder changes its time: look before.
                    let recent = is_recent(&s, min_age);
                    if !empty(sub, dev, min_age, stop, depth + 1, out) || recent {
                        return Ok(false);
                    }
                    return unlink_at(&dir, &name, true).map(|()| true);
                }
                if is_recent(&s, min_age) {
                    return Ok(false);
                }
                unlink_at(&dir, &name, false)?;
                if s.st_nlink == 1 {
                    out.freed += s.st_blocks as u64 * 512;
                }
                Ok(true)
            });
            match result {
                Ok(done) => clean &= done,
                Err(e) => {
                    // Something else deleted it first: fine.
                    if e.kind() != io::ErrorKind::NotFound {
                        out.skip(&e);
                        clean = false;
                    }
                }
            }
        }
        clean
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem as w;

    const READ: u32 = 0x8000_0000;

    /// Opens a file or folder itself, never the target of a link. Without
    /// delete sharing it cannot be renamed or replaced while it is open.
    fn pin(path: &Path, access: u32, share: u32) -> io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(share)
            .custom_flags(w::FILE_FLAG_BACKUP_SEMANTICS | w::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    fn info(f: &std::fs::File) -> io::Result<w::BY_HANDLE_FILE_INFORMATION> {
        // SAFETY: the handle is open and the structure is large enough.
        unsafe {
            let mut i: w::BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if w::GetFileInformationByHandle(f.as_raw_handle(), &mut i) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(i)
        }
    }

    fn key(i: &w::BY_HANDLE_FILE_INFORMATION) -> (u64, u64) {
        let ino = (u64::from(i.nFileIndexHigh) << 32) | u64::from(i.nFileIndexLow);
        (u64::from(i.dwVolumeSerialNumber), ino)
    }

    pub fn ident(path: &Path, m: &Metadata) -> Option<Ident> {
        let share = w::FILE_SHARE_READ | w::FILE_SHARE_WRITE | w::FILE_SHARE_DELETE;
        let (dev, ino) = key(&info(&pin(path, 0, share).ok()?).ok()?);
        Some(Ident {
            dev,
            ino,
            len: m.len(),
            modified: nanos(m.modified()),
        })
    }

    pub fn allocated(m: &Metadata) -> u64 {
        m.len()
    }

    /// Other volumes are only reachable through reparse points, which are
    /// never entered.
    pub fn device(_path: &Path, _m: &Metadata) -> u64 {
        0
    }

    pub fn shared_inode(_m: &Metadata) -> Option<(u64, u64)> {
        None
    }

    pub fn is_own(_m: &Metadata) -> bool {
        true
    }

    pub fn is_link(m: &Metadata) -> bool {
        // Junctions and other folders with special handling are left alone.
        m.file_type().is_symlink()
            || (m.is_dir() && m.file_attributes() & w::FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }

    pub fn is_hidden(name: &OsStr, m: &Metadata) -> bool {
        let hidden = w::FILE_ATTRIBUTE_HIDDEN | w::FILE_ATTRIBUTE_SYSTEM;
        m.file_attributes() & hidden != 0 || name.to_string_lossy().starts_with('.')
    }

    pub fn is_placeholder(m: &Metadata) -> bool {
        let cloud = w::FILE_ATTRIBUTE_OFFLINE
            | w::FILE_ATTRIBUTE_RECALL_ON_OPEN
            | w::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        m.file_attributes() & cloud != 0
    }

    pub fn space(path: &Path) -> io::Result<Space> {
        let p: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: `p` is NUL-terminated and the numbers outlive the call.
        let ok = unsafe {
            w::GetDiskFreeSpaceExW(p.as_ptr(), &mut free, &mut total, std::ptr::null_mut())
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Space {
            total,
            free,
            used: total.saturating_sub(free),
            read_only: false,
        })
    }

    pub fn flush(_path: &Path) {}

    pub fn low_priority() {
        use windows_sys::Win32::System::Threading as t;
        // SAFETY: changes only this thread.
        unsafe { t::SetThreadPriority(t::GetCurrentThread(), t::THREAD_MODE_BACKGROUND_BEGIN) };
    }

    /// Refuses a path with a link in it. The folders stay open: meanwhile
    /// nobody can rename one or turn it into a link.
    fn pin_parents(path: &Path) -> io::Result<Vec<std::fs::File>> {
        path.ancestors()
            .skip(1)
            .filter(|p| p.parent().is_some())
            .map(|p| pin_folder(p).map(|(f, _)| f))
            .collect()
    }

    /// Opens a folder that is no link. While it is open nobody can rename it,
    /// and Windows turns only empty folders into links.
    fn pin_folder(path: &Path) -> io::Result<(std::fs::File, (u64, u64))> {
        let f = pin(path, READ, w::FILE_SHARE_READ)?;
        let i = info(&f)?;
        if i.dwFileAttributes & w::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(changed());
        }
        Ok((f, key(&i)))
    }

    /// Whether a name stays in its folder. A disk written by another system
    /// can hold names such as `C:\\x`, which would replace the whole path.
    pub fn is_plain_name(name: &OsStr) -> bool {
        let mut parts = Path::new(name).components();
        matches!(parts.next(), Some(std::path::Component::Normal(n)) if n == name)
            && parts.next().is_none()
            && !name.to_string_lossy().contains([':', '/', '\\'])
    }

    pub fn delete_file(path: &Path, seen: &Ident) -> io::Result<u64> {
        let _pinned = pin_parents(path)?;
        let m = std::fs::symlink_metadata(path)?;
        if !m.is_file() || is_placeholder(&m) || ident(path, &m).as_ref() != Some(seen) {
            return Err(changed());
        }
        std::fs::remove_file(path)?;
        Ok(m.len())
    }

    pub fn delete_tree(
        path: &Path,
        seen: (u64, u64),
        whole: bool,
        min_age: Option<Duration>,
        stop: &AtomicBool,
        out: &mut Outcome,
    ) {
        let _pinned = match pin_parents(path) {
            Ok(p) => p,
            Err(e) => return out.skip(&e),
        };
        let clean = empty(path, Some(seen), min_age, stop, 0, out);
        if whole
            && clean
            && let Err(e) = std::fs::remove_dir(path)
        {
            out.skip(&e);
        }
    }

    fn empty(
        path: &Path,
        seen: Option<(u64, u64)>,
        min_age: Option<Duration>,
        stop: &AtomicBool,
        depth: usize,
        out: &mut Outcome,
    ) -> bool {
        // Stays open meanwhile, so nobody can swap the folder for a link.
        let opened = pin_folder(path).and_then(|(f, id)| {
            if seen.is_some_and(|s| s != id) {
                return Err(changed());
            }
            Ok((f, std::fs::read_dir(path)?))
        });
        let (_pinned, entries) = match opened {
            Ok(o) => o,
            Err(e) => {
                out.skip(&e);
                return false;
            }
        };
        let mut clean = true;
        for e in entries.flatten() {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            if !is_plain_name(&e.file_name()) {
                out.skip(&io::ErrorKind::InvalidFilename.into());
                clean = false;
                continue;
            }
            let p = e.path();
            let result = std::fs::symlink_metadata(&p).and_then(|m| {
                // Emptying a folder changes its time: look before.
                let recent = min_age.is_some_and(|a| !is_older(&m, a));
                if is_link(&m) {
                    if recent {
                        return Ok(false);
                    }
                    // Removes the link, not what it points to.
                    return if m.is_dir() || m.file_attributes() & w::FILE_ATTRIBUTE_DIRECTORY != 0 {
                        std::fs::remove_dir(&p)
                    } else {
                        std::fs::remove_file(&p)
                    }
                    .map(|()| true);
                }
                if m.is_dir() {
                    if depth >= MAX_DEPTH {
                        return Err(io::Error::other("nested too deeply"));
                    }
                    if !empty(&p, None, min_age, stop, depth + 1, out) || recent {
                        return Ok(false);
                    }
                    return std::fs::remove_dir(&p).map(|()| true);
                }
                if recent {
                    return Ok(false);
                }
                std::fs::remove_file(&p)?;
                out.freed += m.len();
                Ok(true)
            });
            match result {
                Ok(done) => clean &= done,
                Err(e) => {
                    out.skip(&e);
                    clean = false;
                }
            }
        }
        clean
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn names_stay_in_their_folder() {
            for good in ["a", "a b.txt", ".hidden", "ä"] {
                assert!(is_plain_name(OsStr::new(good)), "{good}");
            }
            for bad in [r"C:\x", "C:", r"\x", r"a\b", "a/b", "..", ".", "", "a:b"] {
                assert!(!is_plain_name(OsStr::new(bad)), "{bad}");
            }
        }

        #[test]
        fn trees_and_files_go_while_their_folders_are_held() {
            let root = std::env::temp_dir().join(format!("tuxhub-tree-{}", std::process::id()));
            std::fs::create_dir_all(root.join("a/b/c")).unwrap();
            for f in ["one", "a/two", "a/b/c/three"] {
                std::fs::write(root.join(f), "12345").unwrap();
            }
            let one = root.join("one");
            let seen = ident(&one, &std::fs::symlink_metadata(&one).unwrap()).unwrap();
            assert_eq!(delete_file(&one, &seen).unwrap(), 5);
            let tree = root.join("a");
            let id = ident(&tree, &std::fs::symlink_metadata(&tree).unwrap()).unwrap();
            let mut out = Outcome::default();
            let stop = AtomicBool::new(false);
            delete_tree(&tree, (id.dev, id.ino), true, None, &stop, &mut out);
            assert_eq!((out.freed, out.skipped), (10, 0), "{:?}", out.reason);
            assert!(!tree.exists() && !one.exists());
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}
