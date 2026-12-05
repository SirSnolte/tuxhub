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
    fn delete(&self) -> Result<()>;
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
pub struct Keyring;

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
        Self::entry()?.set_password(password).map_err(keyring_error)
    }

    fn delete(&self) -> Result<()> {
        match Self::entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error(e)),
        }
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

/// A store in memory, for tests and for a computer without keyring while
/// tuxhub runs.
#[derive(Default)]
pub struct Memory {
    value: std::sync::Mutex<Option<String>>,
    /// Behaves like a computer without keyring.
    pub missing: bool,
}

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
        *self.value.lock().unwrap() = Some(password.to_string());
        Ok(())
    }

    fn delete(&self) -> Result<()> {
        *self.value.lock().unwrap() = None;
        Ok(())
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
        m.delete().unwrap();
        assert_eq!(m.get().unwrap(), None);
    }
}
