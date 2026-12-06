//! The backup password in the system keyring (Secret Service on Linux,
//! Windows Credential Manager), so scheduled backups run without asking.
//! It is never written anywhere else and never logged.

use super::{BackupError, Result};

const SERVICE: &str = "io.github.sirsnolte.tuxhub";
const USER: &str = "backup";
/// Shortest password the hub accepts.
pub const MIN_LENGTH: usize = 12;

/// Where the password is kept.
pub trait SecretStore: Send + Sync {
    /// `Ok(None)` when no password is stored; `Err` with
    /// `backup.no-keyring` when there is no keyring.
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, password: &str) -> Result<()>;
    /// Whether the store can keep a password. Some systems answer "no
    /// entry" to every read although nothing can be stored.
    fn writable(&self) -> bool;
}

/// (a password is stored, there is a usable keyring).
pub fn state(store: &dyn SecretStore) -> (bool, bool) {
    match store.get() {
        Ok(Some(_)) => (true, true),
        Ok(None) => (false, store.writable()),
        Err(_) => (false, false),
    }
}

fn keyring_error(e: keyring::Error) -> BackupError {
    match e {
        keyring::Error::NoStorageAccess(_)
        | keyring::Error::PlatformFailure(_)
        | keyring::Error::NoDefaultStore => {
            BackupError::new("backup.no-keyring", "no keyring is available")
        }
        // Never the error text: some variants carry the stored bytes.
        _ => BackupError::new("backup.keyring", "the keyring refused the request"),
    }
}

/// The keyring of the system.
#[derive(Default)]
pub struct Keyring {
    /// Last answer of [`SecretStore::writable`] and when it was found.
    writable: std::sync::Mutex<Option<(std::time::Instant, bool)>>,
}

/// How long the answer whether the keyring can store is kept.
const WRITABLE_FOR: std::time::Duration = std::time::Duration::from_secs(300);

impl Keyring {
    fn entry() -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, USER).map_err(keyring_error)
    }
}

impl SecretStore for Keyring {
    fn get(&self) -> Result<Option<String>> {
        match Self::entry()?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(e)),
        }
    }

    fn set(&self, password: &str) -> Result<()> {
        Self::entry()?
            .set_password(password)
            .map_err(keyring_error)?;
        *self.writable.lock().unwrap() = Some((std::time::Instant::now(), true));
        Ok(())
    }

    fn writable(&self) -> bool {
        if let Some((at, ok)) = *self.writable.lock().unwrap()
            && at.elapsed() < WRITABLE_FOR
        {
            return ok;
        }
        let ok = Self::probe();
        *self.writable.lock().unwrap() = Some((std::time::Instant::now(), ok));
        ok
    }
}

impl Keyring {
    /// Stores and removes a throwaway entry.
    fn probe() -> bool {
        // A throwaway entry, removed again at once.
        let Ok(probe) = keyring::Entry::new(SERVICE, "probe") else {
            return false;
        };
        let ok = probe.set_password("probe").is_ok();
        let _ = probe.delete_credential();
        ok
    }
}

/// Checks a new password: both entries match and it is long enough.
pub fn check_new(password: &str, repeated: &str) -> Result<()> {
    if password != repeated {
        return Err(BackupError::new(
            "backup.password-mismatch",
            "the passwords differ",
        ));
    }
    if password.chars().count() < MIN_LENGTH {
        return Err(BackupError::new(
            "backup.password-short",
            format!("the password needs at least {MIN_LENGTH} characters"),
        ));
    }
    Ok(())
}

/// A store in memory, for tests.
#[cfg(test)]
#[derive(Default)]
pub struct Memory {
    value: std::sync::Mutex<Option<String>>,
    /// Behaves like a computer without keyring.
    pub missing: bool,
    /// Reads "no entry" but cannot store, like a missing Secret Service.
    pub read_only: bool,
}

#[cfg(test)]
impl SecretStore for Memory {
    fn get(&self) -> Result<Option<String>> {
        if self.missing {
            return Err(BackupError::new(
                "backup.no-keyring",
                "no keyring is available",
            ));
        }
        Ok(self.value.lock().unwrap().clone())
    }

    fn set(&self, password: &str) -> Result<()> {
        if self.missing {
            return Err(BackupError::new(
                "backup.no-keyring",
                "no keyring is available",
            ));
        }
        if self.read_only {
            return Err(BackupError::new(
                "backup.no-keyring",
                "no keyring is available",
            ));
        }
        *self.value.lock().unwrap() = Some(password.to_string());
        Ok(())
    }

    fn writable(&self) -> bool {
        !self.missing && !self.read_only
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_passwords_are_checked() {
        assert_eq!(
            check_new("abcdefghijkl", "abcdefghijkx").unwrap_err().code,
            "backup.password-mismatch"
        );
        assert_eq!(
            check_new("short", "short").unwrap_err().code,
            "backup.password-short"
        );
        // Twelve characters, counted as characters, not bytes.
        assert!(check_new("äöüäöüäöüäöü", "äöüäöüäöüäöü").is_ok());
        assert!(check_new("äöüäöüäöüäö", "äöüäöüäöüäö").is_err());
    }

    /// Edge case 14: a keyring that reads "no entry" but cannot store counts
    /// as no keyring.
    #[test]
    fn a_keyring_that_cannot_store_is_no_keyring() {
        let m = Memory {
            read_only: true,
            ..Default::default()
        };
        assert_eq!(m.get().unwrap(), None);
        assert_eq!(state(&m), (false, false));
        let m = Memory::default();
        assert_eq!(state(&m), (false, true));
        m.set("a long password").unwrap();
        assert_eq!(state(&m), (true, true));
        let m = Memory {
            missing: true,
            ..Default::default()
        };
        assert_eq!(state(&m), (false, false));
    }

    #[test]
    fn memory_store_without_keyring() {
        let m = Memory {
            missing: true,
            ..Default::default()
        };
        assert_eq!(m.get().unwrap_err().code, "backup.no-keyring");
        let m = Memory::default();
        assert_eq!(m.get().unwrap(), None);
        m.set("a long password").unwrap();
        assert_eq!(m.get().unwrap().as_deref(), Some("a long password"));
    }
}
