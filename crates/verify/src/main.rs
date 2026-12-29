//! Checks a tuxhub update as root, before the helper `self-update` installs
//! it: `tuxhub-verify rpm|deb <package> <signature>`. It prints the signed
//! version, or says on standard error why it refuses.
//!
//! tuxhub checks the same signature when it downloads the update, but as the
//! user: any program of the user can call the helper with another package.

use minisign_verify::{PublicKey, Signature};
use std::io::Read;
use std::process::ExitCode;

/// The key of tuxhub's updates, the one in `src-tauri/tauri.conf.json`.
const PUBLIC_KEY: &str = "RWTSsDsOAsh1+Xe/yx43qs8oQcTiz56+cNG37bXdm028v/l7CWboPULE";

/// This program comes with tuxhub, so its version is the installed one.
const INSTALLED: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [kind, package, signature] = args.as_slice() else {
        eprintln!("usage: tuxhub-verify rpm|deb <package> <signature>");
        return ExitCode::from(2);
    };
    let checked = std::fs::File::open(package)
        .map_err(|e| format!("could not read the package: {e}"))
        .and_then(|file| signed_version(PUBLIC_KEY, INSTALLED, kind, file, signature));
    match checked {
        Ok(version) => {
            println!("{version}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("tuxhub: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The version `package` was signed for. Fails unless the signature is by
/// `key`, for a package of type `kind` and for a version after `installed`:
/// an old release has a valid signature too.
fn signed_version(
    key: &str,
    installed: &str,
    kind: &str,
    mut package: impl Read,
    signature: &str,
) -> Result<String, String> {
    let key = PublicKey::from_base64(key).map_err(|e| format!("the update key is broken: {e}"))?;
    let signature = Signature::decode(signature)
        .map_err(|e| format!("the signature of the update is not readable: {e}"))?;
    let refused = |e| format!("the update is not signed by tuxhub: {e}");
    let mut verifier = key.verify_stream(&signature).map_err(refused)?;
    let mut buffer = vec![0; 1 << 16];
    loop {
        match package.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => verifier.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("could not read the package: {e}")),
        }
    }
    verifier.finalize().map_err(refused)?;

    // Only now is the comment to be trusted: the signature covers it.
    let comment = signature.trusted_comment();
    let field = |name: &str| {
        comment
            .split('\t')
            .find_map(|f| f.strip_prefix(name)?.strip_prefix(':'))
    };
    if !field("file").is_some_and(|f| f.ends_with(&format!(".{kind}"))) {
        return Err(format!("the update is not signed as a .{kind} package"));
    }
    let version = field("version").ok_or("the signature names no version")?;
    let signed = numbers(version).ok_or("the signature names no release version")?;
    if numbers(installed).is_none_or(|installed| signed <= installed) {
        return Err(format!(
            "the update to {version} is not newer than {installed}"
        ));
    }
    Ok(version.to_string())
}

/// `1.2.3` as numbers. Nothing else: tuxhub has no pre-releases, and the
/// package managers write those in their own ways.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| {
        let digits = part.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| part.parse().ok()).flatten()
    });
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key made for these tests; its secret half is gone.
    const KEY: &str = "RWRMIYCgcWPn5LA2UCnW0AxVACV06Fr5yTuFPPkZCuKe1MS5n3kjFnWK";
    const RPM: &str = "untrusted comment: test\nRURMIYCgcWPn5DDmSS1hj5HOmXJo1nAxS2g8+feYx4+gJEdXmqbrGZtVBboT1LOWqoUupUQeVfnDLMSSxLbj3zKdee19Fmx6xwA=\ntrusted comment: timestamp:1\tfile:tuxhub-9.8.7-1.x86_64.rpm\tversion:9.8.7\n4NkJmzz77lrzauQTWZAE4rHP6xWu1xDU8KtyhobH3PIj8upDIeaCu4DEormWN4iaoWY2/XfDO68O/8NZWXL1CQ==\n";
    const NO_VERSION: &str = "untrusted comment: test\nRURMIYCgcWPn5DDmSS1hj5HOmXJo1nAxS2g8+feYx4+gJEdXmqbrGZtVBboT1LOWqoUupUQeVfnDLMSSxLbj3zKdee19Fmx6xwA=\ntrusted comment: timestamp:1\tfile:tuxhub-9.8.7-1.x86_64.rpm\nrVxSmYAvEwzCHoiLlKBDF+YGcs6kkMzqgqquS5sqOOxUiocBncCMLK9L94jX9kI1qz9TFEK7HTyF3F/JM7qBAg==\n";
    const BETA: &str = "untrusted comment: test\nRURMIYCgcWPn5DDmSS1hj5HOmXJo1nAxS2g8+feYx4+gJEdXmqbrGZtVBboT1LOWqoUupUQeVfnDLMSSxLbj3zKdee19Fmx6xwA=\ntrusted comment: timestamp:1\tfile:tuxhub-9.8.7-1.x86_64.rpm\tversion:9.8.7-beta\nuAV+7R+wLJirQcO7GK/7k/BfthoobnD5LjpU5NErUY9rj2P+NAlFu6k3jYfdea1pSuiBkfzaObDzOHjS8nooDA==\n";
    const OTHER_KEY: &str = "untrusted comment: test\nRURMIYCgcWPn5Kbz2ZdAUiLfH6213szaPB3HxyFvS1gpXQJtl93xanrnU4XsDlbQdtTXj/UxxQhgUKgSy6uX3za2Mi8C70Klxgk=\ntrusted comment: timestamp:1\tfile:tuxhub-9.8.7-1.x86_64.rpm\tversion:9.8.7\nwWmVntEi0c5H+/FfkyMk4PJ4fq2VOifIKNvprlyfFt3cWcz6INW6MJcPtajzg5QuhO+prtG9cygKYwnrWSpUAw==\n";

    fn check(
        installed: &str,
        kind: &str,
        package: &str,
        signature: &str,
    ) -> Result<String, String> {
        signed_version(KEY, installed, kind, package.as_bytes(), signature)
    }

    #[test]
    fn a_signed_newer_package_is_accepted() {
        for installed in ["9.8.6", "9.7.10", "8.99.99"] {
            assert_eq!(
                check(installed, "rpm", "the package", RPM).unwrap(),
                "9.8.7"
            );
        }
    }

    #[test]
    fn a_changed_package_or_comment_is_refused() {
        for package in ["the packagE", "the package ", ""] {
            let e = check("9.8.6", "rpm", package, RPM).unwrap_err();
            assert!(e.contains("not signed by tuxhub"), "{e}");
        }
        let newer = RPM.replace("version:9.8.7", "version:9.9.9");
        let e = check("9.8.6", "rpm", "the package", &newer).unwrap_err();
        assert!(e.contains("not signed by tuxhub"), "{e}");
    }

    #[test]
    fn another_key_is_refused() {
        // It claims the id of the real key.
        let e = check("9.8.6", "rpm", "the package", OTHER_KEY).unwrap_err();
        assert!(e.contains("not signed by tuxhub"), "{e}");
        let e = signed_version(PUBLIC_KEY, "9.8.6", "rpm", &b"the package"[..], RPM).unwrap_err();
        assert!(e.contains("not signed by tuxhub"), "{e}");
    }

    #[test]
    fn a_missing_signature_is_refused() {
        for signature in [
            "",
            "x",
            "untrusted comment: a\nAAAA\ntrusted comment: b\nAAAA",
        ] {
            assert!(check("9.8.6", "rpm", "the package", signature).is_err());
        }
    }

    #[test]
    fn an_old_or_the_same_version_is_refused() {
        for installed in ["9.8.7", "9.8.8", "9.10.0", "10.0.0", "unknown"] {
            let e = check(installed, "rpm", "the package", RPM).unwrap_err();
            assert!(e.contains("not newer"), "{e}");
        }
    }

    #[test]
    fn the_signature_names_the_type_and_a_release_version() {
        let e = check("9.8.6", "deb", "the package", RPM).unwrap_err();
        assert!(e.contains("not signed as a .deb"), "{e}");
        let e = check("9.8.6", "rpm", "the package", NO_VERSION).unwrap_err();
        assert!(e.contains("names no version"), "{e}");
        let e = check("9.8.6", "rpm", "the package", BETA).unwrap_err();
        assert!(e.contains("no release version"), "{e}");
    }

    #[test]
    fn versions_are_three_numbers() {
        assert_eq!(numbers("0.20.0"), Some([0, 20, 0]));
        assert!(
            numbers(INSTALLED).is_some(),
            "this version could never be updated"
        );
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "+1.2.3",
            "1..3",
            "1.2.3-beta",
        ] {
            assert_eq!(numbers(bad), None, "{bad}");
        }
    }
}
