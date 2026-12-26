//! Setting up fan control on Linux (spec §8.5): finding out without risk
//! what the PC needs, the fixed table of mainboards, the driver sources that
//! come with Systems, and the fixed scripts that run with one password
//! dialog: driver build with DKMS, signing key for Secure Boot (MOK) and
//! the Overdrive bit of AMD graphics cards.
//!
//! Scripts take only values from this module as arguments (driver name from
//! the table, its version, module name); everything they install comes on
//! standard input, read before the password dialog. `@ROOT@` in a script is
//! empty in the program; tests replace it with a test folder and put stub
//! commands first in `PATH`.

use super::model::{Device, Inventory};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The table of mainboards (`assets/fan-drivers.json`), built in.
const TABLE: &str = include_str!("../../assets/fan-drivers.json");

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Board {
    pub vendor: String,
    pub chips: String,
    pub driver: String,
    pub module: String,
    pub blacklist: Vec<String>,
    pub options: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    format: u32,
    #[allow(dead_code)]
    about: String,
    boards: Vec<Board>,
    #[allow(dead_code)]
    kernel: Vec<String>,
}

fn table() -> Table {
    let t: Table = serde_json::from_str(TABLE).expect("assets/fan-drivers.json is valid");
    assert_eq!(t.format, 1);
    t
}

/// Driver sources that come with Systems: name → files.
pub fn sources(driver: &str) -> Option<&'static [(&'static str, &'static [u8])]> {
    const NCT6687D: &[(&str, &[u8])] = &[
        (
            "nct6687.c",
            include_bytes!("../../drivers/nct6687d/nct6687.c"),
        ),
        ("Kbuild", include_bytes!("../../drivers/nct6687d/Kbuild")),
        (
            "Makefile",
            include_bytes!("../../drivers/nct6687d/Makefile"),
        ),
        ("LICENSE", include_bytes!("../../drivers/nct6687d/LICENSE")),
    ];
    const IT87: &[(&str, &[u8])] = &[
        ("it87.c", include_bytes!("../../drivers/it87/it87.c")),
        ("compat.h", include_bytes!("../../drivers/it87/compat.h")),
        ("Makefile", include_bytes!("../../drivers/it87/Makefile")),
        ("COPYING", include_bytes!("../../drivers/it87/COPYING")),
    ];
    match driver {
        "nct6687d" => Some(NCT6687D),
        "it87" => Some(IT87),
        _ => None,
    }
}

/// Version of a driver: the first 12 characters of its commit.
pub fn version(driver: &str) -> Option<&'static str> {
    let source = match driver {
        "nct6687d" => include_str!("../../drivers/nct6687d/SOURCE"),
        "it87" => include_str!("../../drivers/it87/SOURCE"),
        _ => return None,
    };
    source.split_whitespace().nth(1).map(|c| &c[..12])
}

/// What the PC tells without any risk (no module loaded, nothing written).
#[derive(Debug, Clone, Default, Serialize)]
pub struct Detected {
    pub vendor: String,
    pub board: String,
    /// `None`: no UEFI, or it could not be read.
    pub secure_boot: Option<bool>,
    /// Fedora Silverblue, Bazzite and others: no `kernel-devel`, no DKMS.
    pub immutable: bool,
    pub kernel: String,
    /// `amdgpu.ppfeaturemask` now, if an AMD card is driven by amdgpu.
    pub ppfeaturemask: Option<u64>,
    /// The mask on the kernel command line of the next start (what
    /// grubby wrote), else of this one.
    pub ppfeaturemask_cmdline: Option<u64>,
    /// The unit that loads Systems' own driver at start is there.
    pub driver_unit: bool,
}

fn read(path: &Path) -> Option<String> {
    Some(std::fs::read_to_string(path).ok()?.trim().to_string())
}

fn hex(text: &str) -> Option<u64> {
    let t = text.trim();
    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => t.parse().ok(),
    }
}

/// Reads below `root` (normally `/`).
pub fn detect(root: &Path) -> Detected {
    let dmi = |name: &str| read(&root.join("sys/class/dmi/id").join(name)).unwrap_or_default();
    // The EFI variable has 4 bytes of attributes, then the value.
    let secure_boot = std::fs::read_dir(root.join("sys/firmware/efi/efivars"))
        .ok()
        .and_then(|dir| {
            dir.flatten()
                .find(|e| e.file_name().to_string_lossy().starts_with("SecureBoot-"))
        })
        .and_then(|e| std::fs::read(e.path()).ok())
        .and_then(|b| b.get(4).map(|v| *v == 1));
    // The command line of the next start: Fedora keeps it in
    // /etc/kernel/cmdline, GRUB elsewhere in /etc/default/grub.
    let cmdline = read(&root.join("etc/kernel/cmdline"))
        .or_else(|| {
            read(&root.join("etc/default/grub"))?.lines().find_map(|l| {
                Some(
                    l.strip_prefix("GRUB_CMDLINE_LINUX=")?
                        .trim_matches('"')
                        .to_string(),
                )
            })
        })
        .or_else(|| read(&root.join("proc/cmdline")))
        .unwrap_or_default();
    Detected {
        vendor: dmi("board_vendor"),
        board: dmi("board_name"),
        secure_boot,
        immutable: root.join("run/ostree-booted").exists(),
        kernel: read(&root.join("proc/sys/kernel/osrelease")).unwrap_or_default(),
        ppfeaturemask: read(&root.join("sys/module/amdgpu/parameters/ppfeaturemask"))
            .and_then(|t| hex(&t)),
        ppfeaturemask_cmdline: cmdline
            .split_whitespace()
            .find_map(|a| a.strip_prefix("amdgpu.ppfeaturemask="))
            .and_then(hex),
        driver_unit: root
            .join("etc/systemd/system/tuxhub-systems-fans-driver.service")
            .exists(),
    }
}

/// The Overdrive bit of amdgpu.
pub const OVERDRIVE: u64 = 0x4000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "need", rename_all = "snake_case")]
pub enum Plan {
    /// The mainboard fans can be set already.
    Nothing,
    /// A driver of the table, built with DKMS.
    Driver { board: Board },
    /// The system cannot build drivers; the BIOS help remains.
    Immutable { board: Board },
    /// No mainboard fans and no entry in the table.
    Unknown,
}

/// What the mainboard needs, from the table and what is visible.
pub fn plan(d: &Detected, inv: &Inventory) -> Plan {
    let vendor = d.vendor.to_lowercase();
    let board = table()
        .boards
        .into_iter()
        .find(|b| vendor.contains(&b.vendor.to_lowercase()));
    let settable: Vec<_> = inv
        .fans
        .iter()
        .filter(|f| matches!(f.device, Device::Board | Device::Cooler))
        .filter(|f| {
            matches!(
                f.control,
                super::model::Control::Pwm | super::model::Control::PwmOnly
            )
        })
        .collect();
    if !settable.is_empty() {
        // Systems' own driver runs without the unit that loads it at start:
        // the driver step puts the unit back.
        let own = board.as_ref().is_some_and(|b| {
            settable
                .iter()
                .any(|f| f.id.split(':').next() == Some(b.module.as_str()))
        });
        if !(own && !d.driver_unit && !d.immutable) {
            return Plan::Nothing;
        }
    }
    let Some(board) = board else {
        return Plan::Unknown;
    };
    if d.immutable {
        Plan::Immutable { board }
    } else {
        Plan::Driver { board }
    }
}

/// The hash of a one-time password. Everybody can read the arguments of a
/// program, so mokutil gets it on its standard input (`printf` is part of the
/// shell). It asks twice and prints its questions along with the hash.
const MOK_HASH: &str = r#"
mok_hash() { printf '%s\n%s\n' "$1" "$1" | mokutil --generate-hash | grep '^[$]'; }
"#;

/// Lets MokManager wait without a time limit for the next confirmation.
/// Its 10 seconds are often over before a monitor shows a picture. A unit
/// sets the usual 10 seconds again once no request waits any more.
pub const MOK_WAIT: &str = r#"
mok_wait() {
  mokutil --timeout -1 >/dev/null 2>&1 || return 0
  mkdir -p -m 0700 "$R/var/lib/tuxhub-systems-mok"
  : > "$R/var/lib/tuxhub-systems-mok/wait"
  mkdir -p "$R/etc/systemd/system"
  printf '%s\n' '[Unit]' 'Description=Systems: MokManager waits 10 seconds again' \
    'ConditionPathExists=/var/lib/tuxhub-systems-mok/wait' '' '[Service]' 'Type=oneshot' \
    "ExecStart=/bin/sh -c 'ls /sys/firmware/efi/efivars/MokNew-* >/dev/null 2>&1 || { mokutil --timeout 10 && rm -f /var/lib/tuxhub-systems-mok/wait; }'" \
    '' '[Install]' 'WantedBy=multi-user.target' > "$R/etc/systemd/system/tuxhub-systems-mok-wait.service"
  systemctl daemon-reload >/dev/null 2>&1 || true
  systemctl enable tuxhub-systems-mok-wait.service >/dev/null 2>&1 || true
}
"#;

/// Asks MokManager again to confirm the signing key, for a confirmation
/// that was missed. Standard input: the new one-time password.
pub const MOK_REQUEST: &str = r#"
R="@ROOT@"
key="$R/var/lib/dkms/mok.pub"
[ -f "$key" ] || { echo "state=failed:key"; exit 1; }
if mokutil --test-key "$key" 2>/dev/null | grep -qi "already enrolled"; then echo "state=enrolled"; exit 0; fi
hash=$(mktemp)
mok_hash "$(cat)" > "$hash" && mokutil --import "$key" --hash-file "$hash" \
  || { rm -f "$hash"; echo "state=failed:mok"; exit 1; }
rm -f "$hash"
mok_wait
echo "state=reboot"
"#;

/// The files of the drivers Systems ships, as `sha256sum` lists them.
const DRIVER_SUMS: &str = include_str!("../../drivers/SHA256SUMS");

/// The driver part of the setup with what it needs. It knows the drivers by
/// their content: whoever starts it can send any files.
pub fn driver_script() -> String {
    let drivers: std::collections::BTreeSet<String> = table()
        .boards
        .iter()
        .map(|b| {
            let version = version(&b.driver).unwrap_or_default();
            format!("{}:{version}:{}", b.driver, b.module)
        })
        .collect();
    let drivers: Vec<String> = drivers.into_iter().collect();
    let script = DRIVER_SCRIPT
        .replace("@DRIVERS@", &drivers.join("|"))
        .replace("@SUMS@", DRIVER_SUMS);
    format!("{MOK_HASH}{MOK_WAIT}{script}")
}

/// The removal of the driver with what it needs.
pub fn driver_remove_script() -> String {
    format!("{MOK_HASH}{MOK_WAIT}{DRIVER_REMOVE}")
}

/// The script that asks MokManager again.
pub fn mok_request_script(root: &str) -> String {
    format!(
        "{MOK_HASH}{MOK_WAIT}{}",
        MOK_REQUEST.replace("@ROOT@", root)
    )
}

/// The part of the setup script that sets up a driver. Arguments after the
/// helper's: `$3` driver (`none` or one of the table), `$4` version, `$5`
/// module, `$6` modules to block, `$7` module options. After the helper
/// program, standard input holds a tar archive with `<driver>/<files>` and
/// `mok-password`. The last line printed is `state=<…>`.
pub const DRIVER_SCRIPT: &str = r#"
R="@ROOT@"
driver=$3 version=$4 module=$5 blacklist=$6 options=$7
state=none
if [ "$driver" != none ]; then
  case "$driver" in nct6687d|it87) ;; *) echo "state=failed:driver"; exit 1 ;; esac
  case "$version" in *[!0-9a-f]*|"") echo "state=failed:version"; exit 1 ;; esac
  case "$driver:$version:$module" in @DRIVERS@) ;; *) echo "state=failed:driver"; exit 1 ;; esac
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  tar -x -C "$work"
  sums=$(grep " $driver/" <<'SUMS'
@SUMS@SUMS
)
  (cd "$work" && printf '%s\n' "$sums" | sha256sum -c >/dev/null 2>&1) || { echo "state=failed:driver"; exit 1; }
  # The drivers of the kernel first: they ask the chip without risk.
  for m in nct6775 it87 nct6683 asus_ec_sensors; do modprobe -q "$m" 2>/dev/null || true; done
  board_writable() {
    for f in "$R"/sys/class/hwmon/*/pwm[1-9]; do
      [ -e "$f" ] || continue
      # Graphics cards, and Systems' own driver from an earlier setup, are
      # not drivers of the kernel for the mainboard.
      case "$(cat "$(dirname "$f")/name")" in amdgpu|radeon|nouveau|i915|xe|"$module") continue ;; esac
      # Root may write everything; the mode tells what the driver allows.
      case "$(stat -L -c %a "$f")" in [2367]??) return 0 ;; esac
    done
    return 1
  }
  if board_writable; then
    state=kernel
  elif [ -e "$R/run/ostree-booted" ]; then
    state=immutable
  else
    kver=$(uname -r)
    if command -v dnf >/dev/null; then
      dnf -y -q install dkms gcc make "kernel-devel-$kver" || { echo "state=failed:packages"; exit 1; }
    elif command -v apt-get >/dev/null; then
      apt-get -y -q install dkms gcc make "linux-headers-$kver" || { echo "state=failed:packages"; exit 1; }
    elif command -v pacman >/dev/null; then
      pacman -S --needed --noconfirm dkms gcc make linux-headers || { echo "state=failed:packages"; exit 1; }
    else
      echo "state=failed:packages"; exit 1
    fi
    # One signing key for DKMS (it signs with it) and for MokManager; it
    # also serves other DKMS modules such as VMware's.
    secure=no
    if mokutil --sb-state 2>/dev/null | grep -qi "enabled"; then secure=yes; fi
    keydir="$R/var/lib/dkms"
    if [ "$secure" = yes ] && [ ! -f "$keydir/mok.pub" ]; then
      mkdir -p "$keydir"
      openssl req -new -x509 -newkey rsa:2048 -nodes -days 36500 -outform DER \
        -keyout "$keydir/mok.key" -out "$keydir/mok.pub" -subj "/CN=tuxhub Systems kernel modules/" >/dev/null 2>&1 \
        || { echo "state=failed:key"; exit 1; }
      chmod 0600 "$keydir/mok.key"
    fi
    src="$R/usr/src/$driver-$version"
    rm -rf "$src"
    mkdir -p "$src"
    printf '%s\n' "$sums" | while read -r _ f; do cp "$work/$f" "$src/"; done
    printf 'PACKAGE_NAME="%s"\nPACKAGE_VERSION="%s"\nBUILT_MODULE_NAME[0]="%s"\nDEST_MODULE_LOCATION[0]="/updates"\nMAKE[0]="make -C ${kernel_source_dir} M=${dkms_tree}/${PACKAGE_NAME}/${PACKAGE_VERSION}/build modules"\nAUTOINSTALL="yes"\n' "$driver" "$version" "$module" > "$src/dkms.conf"
    dkms status -m "$driver" -v "$version" 2>/dev/null | grep -q . || dkms add -m "$driver" -v "$version" >/dev/null || { echo "state=failed:dkms"; exit 1; }
    dkms build -m "$driver" -v "$version" >/dev/null && dkms install -m "$driver" -v "$version" --force >/dev/null || { echo "state=failed:build"; exit 1; }
    # Loaded at every start by a unit of its own whose failure is ignored:
    # until the key is confirmed in MokManager the kernel refuses the module,
    # and systemd-modules-load would fail at every start.
    rm -f "$R/etc/modules-load.d/tuxhub-systems-fans.conf"
    mkdir -p "$R/etc/modprobe.d" "$R/etc/systemd/system"
    printf '[Unit]\nDescription=Systems fan driver\nBefore=tuxhub-systems-fans.service\n\n[Service]\nType=oneshot\nExecStart=-/usr/sbin/modprobe %s\n\n[Install]\nWantedBy=multi-user.target\n' "$module" > "$R/etc/systemd/system/tuxhub-systems-fans-driver.service"
    systemctl daemon-reload >/dev/null 2>&1 || true
    systemctl enable tuxhub-systems-fans-driver.service >/dev/null 2>&1 || true
    : > "$R/etc/modprobe.d/tuxhub-systems-fans.conf"
    for m in $blacklist; do printf 'blacklist %s\n' "$m" >> "$R/etc/modprobe.d/tuxhub-systems-fans.conf"; done
    [ -n "$options" ] && printf 'options %s %s\n' "$module" "$options" >> "$R/etc/modprobe.d/tuxhub-systems-fans.conf"
    if [ "$secure" = yes ] && ! mokutil --test-key "$keydir/mok.pub" 2>/dev/null | grep -qi "already enrolled"; then
      hash=$(mktemp)
      mok_hash "$(cat "$work/mok-password")" > "$hash" && mokutil --import "$keydir/mok.pub" --hash-file "$hash" \
        || { rm -f "$hash"; echo "state=failed:mok"; exit 1; }
      rm -f "$hash"
      mok_wait
      state=reboot
    else
      for m in $blacklist; do modprobe -r "$m" 2>/dev/null || true; done
      modprobe "$module" && state=loaded || state=failed:load
    fi
  fi
  mkdir -p -m 0700 "$R/var/lib/tuxhub-systems-fans"
  printf '{"driver":"%s","version":"%s","module":"%s","state":"%s"}\n' "$driver" "$version" "$module" "$state" > "$R/var/lib/tuxhub-systems-fans/setup.json"
fi
echo "state=$state"
"#;

/// Removing what the driver part installed. `$1`: driver or `none`.
/// Standard input: the MOK password for the deletion request.
pub const DRIVER_REMOVE: &str = r#"
R="@ROOT@"
if [ -f "$R/var/lib/tuxhub-systems-fans/setup.json" ]; then
  for d in nct6687d it87; do
    for v in $(dkms status -m "$d" 2>/dev/null | sed -n 's|^[^/]*/\([0-9a-f]*\)[,:].*|\1|p'); do
      dkms remove -m "$d" -v "$v" --all >/dev/null 2>&1 || true
      rm -rf "$R/usr/src/$d-$v"
    done
  done
  systemctl disable tuxhub-systems-fans-driver.service >/dev/null 2>&1 || true
  rm -f "$R/etc/modules-load.d/tuxhub-systems-fans.conf" "$R/etc/modprobe.d/tuxhub-systems-fans.conf" "$R/etc/systemd/system/tuxhub-systems-fans-driver.service"
  if [ -f "$R/var/lib/dkms/mok.pub" ] && mokutil --test-key "$R/var/lib/dkms/mok.pub" 2>/dev/null | grep -qi "already enrolled"; then
    hash=$(mktemp)
    mok_hash "$(cat)" > "$hash" && mokutil --delete "$R/var/lib/dkms/mok.pub" --hash-file "$hash" && mok_wait || true
    rm -f "$hash"
  fi
  # No request waits any more: MokManager waits its usual 10 seconds.
  if [ -f "$R/var/lib/tuxhub-systems-mok/wait" ] && ! ls /sys/firmware/efi/efivars/MokNew-* /sys/firmware/efi/efivars/MokDel-* >/dev/null 2>&1; then
    mokutil --timeout 10 >/dev/null 2>&1 || true
    systemctl disable tuxhub-systems-mok-wait.service >/dev/null 2>&1 || true
    rm -rf "$R/var/lib/tuxhub-systems-mok" "$R/etc/systemd/system/tuxhub-systems-mok-wait.service"
  fi
  # The key Systems made goes too; a key of DKMS or of the user stays.
  if [ -f "$R/var/lib/dkms/mok.pub" ] && openssl x509 -inform DER -in "$R/var/lib/dkms/mok.pub" -noout -subject 2>/dev/null | grep -q "tuxhub Systems kernel modules"; then
    rm -f "$R/var/lib/dkms/mok.key" "$R/var/lib/dkms/mok.pub"
  fi
fi
"#;

/// Overdrive of amdgpu on (`$1` = `on`, `$2` = new mask in hex) or back to
/// what it was (`$1` = `off`). Only this one kernel argument changes; the
/// old value is kept to go back to it.
pub const OVERDRIVE_SCRIPT: &str = r#"set -eu
R="@ROOT@"
state="$R/var/lib/tuxhub-systems-fans/overdrive"
mkdir -p -m 0700 "$R/var/lib/tuxhub-systems-fans"
case "$1" in
  on)
    case "$2" in 0x[0-9a-f]*) ;; *) echo "invalid mask"; exit 1 ;; esac
    if [ ! -f "$state" ]; then
      old=$(tr ' ' '\n' < "$R/proc/cmdline" | sed -n 's/^amdgpu\.ppfeaturemask=//p' | head -n 1)
      printf '%s\n' "${old:-none}" > "$state"
    fi
    grubby --update-kernel=ALL --args="amdgpu.ppfeaturemask=$2"
    ;;
  off)
    [ -f "$state" ] || exit 0
    old=$(cat "$state")
    if [ "$old" = none ]; then
      grubby --update-kernel=ALL --remove-args=amdgpu.ppfeaturemask
    else
      grubby --update-kernel=ALL --args="amdgpu.ppfeaturemask=$old"
    fi
    rm -f "$state"
    ;;
  *) exit 1 ;;
esac
"#;

/// The mask with the Overdrive bit, from the one the driver uses now.
pub fn overdrive_mask(current: u64) -> String {
    format!("0x{:x}", current | OVERDRIVE)
}

/// A one-time password for MokManager: 8 digits, easy to type.
pub fn mok_password() -> String {
    let mut bytes = [0u8; 8];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_ok();
    if !ok {
        // Without /dev/urandom (never on Linux): the clock, still one-time.
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = (n as u64).to_le_bytes();
    }
    bytes.iter().map(|b| char::from(b'0' + b % 10)).collect()
}

/// A tar archive with the driver sources and the MOK password, made from a
/// private folder before the password dialog.
pub fn payload(driver: &str, password: &str) -> std::io::Result<Vec<u8>> {
    let files = sources(driver).ok_or_else(|| std::io::Error::other("unknown driver"))?;
    let dir = private_temp()?;
    let result = (|| {
        std::fs::create_dir(dir.join(driver))?;
        for (name, bytes) in files {
            std::fs::write(dir.join(driver).join(name), bytes)?;
        }
        std::fs::write(dir.join("mok-password"), password)?;
        let out = std::process::Command::new("tar")
            .arg("-cf")
            .arg("-")
            .arg("-C")
            .arg(&dir)
            .arg(driver)
            .arg("mok-password")
            .output()?;
        if !out.status.success() {
            return Err(std::io::Error::other("tar failed"));
        }
        Ok(out.stdout)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn private_temp() -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let base = std::env::temp_dir().join(format!(
        "tuxhub-systems-setup-{}-{}",
        std::process::id(),
        mok_password()
    ));
    std::fs::DirBuilder::new().mode(0o700).create(&base)?;
    Ok(base)
}

/// What the interface shows on the setup card.
pub fn status(
    d: &Detected,
    inv: &Inventory,
    setup: Option<&Value>,
    password: Option<&str>,
) -> Value {
    let plan = plan(d, inv);
    let card = inv.fans.iter().any(|f| f.chip == "amdgpu");
    json!({
        "detected": d,
        "plan": plan,
        "setup": setup,
        "mok_password": password,
        "overdrive": card.then(|| json!({
            "enabled": d.ppfeaturemask.is_some_and(|m| m & OVERDRIVE != 0),
            "pending": d.ppfeaturemask_cmdline.is_some_and(|m| m & OVERDRIVE != 0)
                && d.ppfeaturemask.is_some_and(|m| m & OVERDRIVE == 0),
            "mask": d.ppfeaturemask.map(overdrive_mask),
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::super::base::fake::{FakeSys, test_dir};
    use super::super::hwmon;
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn dmi(root: &Path, vendor: &str) {
        let dir = root.join("sys/class/dmi/id");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("board_vendor"), format!("{vendor}\n")).unwrap();
        std::fs::write(dir.join("board_name"), "MAG Z690 TORPEDO (MS-7D32)\n").unwrap();
    }

    #[test]
    fn the_table_is_valid_and_its_drivers_come_with_systems() {
        let t = table();
        assert!(!t.boards.is_empty());
        for b in &t.boards {
            let files = sources(&b.driver).unwrap_or_else(|| panic!("{} is not shipped", b.driver));
            assert!(files.iter().all(|(_, bytes)| !bytes.is_empty()));
            let v = version(&b.driver).unwrap();
            assert_eq!(v.len(), 12);
            assert!(v.bytes().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn detection_reads_board_secure_boot_and_amdgpu() {
        let root = test_dir("setup-detect");
        dmi(&root, "Micro-Star International Co., Ltd.");
        let efi = root.join("sys/firmware/efi/efivars");
        std::fs::create_dir_all(&efi).unwrap();
        std::fs::write(
            efi.join("SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c"),
            [6, 0, 0, 0, 1],
        )
        .unwrap();
        let module = root.join("sys/module/amdgpu/parameters");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("ppfeaturemask"), "0xfff7bfff\n").unwrap();
        std::fs::create_dir_all(root.join("proc/sys/kernel")).unwrap();
        std::fs::write(root.join("proc/cmdline"), "BOOT_IMAGE=x rhgb quiet\n").unwrap();
        std::fs::write(
            root.join("proc/sys/kernel/osrelease"),
            "7.3.8-300.fc45.x86_64\n",
        )
        .unwrap();
        let d = detect(&root);
        assert_eq!(d.vendor, "Micro-Star International Co., Ltd.");
        assert_eq!(d.secure_boot, Some(true));
        assert!(!d.immutable);
        assert_eq!(d.ppfeaturemask, Some(0xfff7bfff));
        assert_eq!(d.ppfeaturemask_cmdline, None);
        assert_eq!(overdrive_mask(0xfff7bfff), "0xfff7ffff");
    }

    // After "Overdrive on" the mask waits for the next start: grubby wrote
    // it to /etc/kernel/cmdline (or /etc/default/grub), not /proc/cmdline.
    // Until the restart the tab asks for one.
    #[test]
    fn overdrive_waits_for_a_restart_after_it_was_set() {
        let root = test_dir("setup-od-next");
        // The fake sysfs first: it starts from an empty folder.
        let mut sys = FakeSys::new(&root.join("sys"));
        sys.chip("amdgpu", Some(("pci/0000:03:00.0", "pci")))
            .fan(1, 900, 100, 5);
        let inv = hwmon::scan(&sys.root);
        let module = root.join("sys/module/amdgpu/parameters");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("ppfeaturemask"), "0xfff7bfff\n").unwrap();
        std::fs::create_dir_all(root.join("proc")).unwrap();
        std::fs::write(root.join("proc/cmdline"), "BOOT_IMAGE=x rhgb quiet\n").unwrap();
        assert_eq!(detect(&root).ppfeaturemask, Some(0xfff7bfff));
        let od = |d: &Detected| status(d, &inv, None, None)["overdrive"]["pending"].clone();
        assert_eq!(od(&detect(&root)), json!(false));
        // Fedora: /etc/kernel/cmdline.
        std::fs::create_dir_all(root.join("etc/kernel")).unwrap();
        std::fs::write(
            root.join("etc/kernel/cmdline"),
            "root=UUID=x ro quiet amdgpu.ppfeaturemask=0xfff7ffff\n",
        )
        .unwrap();
        assert_eq!(od(&detect(&root)), json!(true));
        // Others: GRUB_CMDLINE_LINUX in /etc/default/grub.
        std::fs::remove_file(root.join("etc/kernel/cmdline")).unwrap();
        std::fs::create_dir_all(root.join("etc/default")).unwrap();
        std::fs::write(
            root.join("etc/default/grub"),
            "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"rhgb quiet amdgpu.ppfeaturemask=0xfff7ffff\"\n",
        )
        .unwrap();
        assert_eq!(od(&detect(&root)), json!(true));
    }

    #[test]
    fn the_plan_follows_the_table_and_what_is_visible() {
        let root = test_dir("setup-plan");
        let mut sys = FakeSys::new(&root.join("sys"));
        let msi = Detected {
            vendor: "Micro-Star International Co., Ltd.".into(),
            ..Detected::default()
        };
        // Nothing visible: MSI needs nct6687d.
        let empty = hwmon::scan(&sys.root);
        assert!(
            matches!(plan(&msi, &empty), Plan::Driver { board } if board.driver == "nct6687d" && board.blacklist == ["nct6683"])
        );
        // The kernel's nct6683 reads only: still nct6687d.
        sys.chip("nct6683", Some(("platform/nct6683.2592", "platform")))
            .read_only("pwm1", "100")
            .file("fan1_input", "900");
        assert!(matches!(
            plan(&msi, &hwmon::scan(&sys.root)),
            Plan::Driver { .. }
        ));
        // A board chip that can be set: nothing to do.
        sys.chip("nct6775", Some(("platform/nct6775.656", "platform")))
            .fan(1, 900, 100, 5);
        assert_eq!(plan(&msi, &hwmon::scan(&sys.root)), Plan::Nothing);
        // Unknown vendor without fans; immutable systems.
        let other = Detected {
            vendor: "Some Vendor".into(),
            ..Detected::default()
        };
        assert_eq!(plan(&other, &empty), Plan::Unknown);
        let silverblue = Detected {
            immutable: true,
            vendor: "Gigabyte Technology Co., Ltd.".into(),
            ..Detected::default()
        };
        assert!(
            matches!(plan(&silverblue, &empty), Plan::Immutable { board } if board.driver == "it87")
        );
    }

    // Systems' own driver runs, but the unit that loads it at start is
    // missing (removed by hand, or set up by an older version): the driver
    // step runs again and puts it back. With the unit there is nothing to do.
    #[test]
    fn the_own_driver_without_its_unit_is_set_up_again() {
        let root = test_dir("setup-plan-unit");
        let mut sys = FakeSys::new(&root.join("sys"));
        sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")))
            .fan(1, 900, 100, 5);
        let mut msi = Detected {
            vendor: "Micro-Star International Co., Ltd.".into(),
            ..Detected::default()
        };
        assert!(
            matches!(plan(&msi, &hwmon::scan(&sys.root)), Plan::Driver { board } if board.driver == "nct6687d")
        );
        msi.driver_unit = true;
        assert_eq!(plan(&msi, &hwmon::scan(&sys.root)), Plan::Nothing);
    }

    #[test]
    fn detect_sees_the_driver_unit() {
        let root = test_dir("setup-detect-unit");
        assert!(!detect(&root).driver_unit);
        std::fs::create_dir_all(root.join("etc/systemd/system")).unwrap();
        std::fs::write(
            root.join("etc/systemd/system/tuxhub-systems-fans-driver.service"),
            "",
        )
        .unwrap();
        assert!(detect(&root).driver_unit);
    }

    #[test]
    fn mok_passwords_are_eight_digits_and_differ() {
        let a = mok_password();
        assert_eq!(a.len(), 8);
        assert!(a.bytes().all(|b| b.is_ascii_digit()));
        assert_ne!(a, mok_password());
    }

    /// Runs a script as the normal user against a test root, with stub
    /// commands that log their arguments and answer like on the PC.
    struct Stubs {
        root: PathBuf,
        bin: PathBuf,
        log: PathBuf,
    }

    impl Stubs {
        fn new(name: &str, secure_boot: bool, enrolled: bool) -> Self {
            let base = test_dir(name);
            let root = base.join("root");
            let bin = base.join("bin");
            let log = base.join("calls.log");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(root.join("proc")).unwrap();
            std::fs::write(
                root.join("proc/cmdline"),
                "BOOT_IMAGE=x amdgpu.ppfeaturemask=0xffffffff quiet\n",
            )
            .unwrap();
            let stub = |name: &str, body: &str| {
                let p = bin.join(name);
                std::fs::write(
                    &p,
                    format!(
                        "#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}\n",
                        log.display()
                    ),
                )
                .unwrap();
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            for c in ["dnf", "dkms", "modprobe", "grubby", "systemctl"] {
                stub(c, "");
            }
            // Like the real one: writes the key and the certificate, and
            // `x509 -subject` names the subject (here: the file's text).
            stub(
                "openssl",
                "while [ $# -gt 0 ]; do case \"$1\" in -keyout|-out) shift; : > \"$1\";; -in) shift; echo \"subject=CN=$(cat \"$1\")\";; esac; shift; done",
            );
            stub("uname", "echo 7.3.8-300.fc45.x86_64");
            stub(
                "mokutil",
                &format!(
                    "case \"$1\" in --sb-state) echo 'SecureBoot {}';; --test-key) echo '{}';; --generate-hash) read -r a; read -r b; [ \"$a\" = \"$b\" ] || exit 1; echo 'input password: '; echo \"\\$6\\$$a\";; --import|--delete) echo \"hash $(cat \"$4\")\" >> '{log}';; esac",
                    if secure_boot { "enabled" } else { "disabled" },
                    if enrolled {
                        "x is already enrolled"
                    } else {
                        "x is not enrolled"
                    },
                    log = log.display()
                ),
            );
            Self { root, bin, log }
        }

        fn run(&self, script: &str, args: &[&str], stdin: &[u8]) -> (bool, String) {
            use std::io::Write;
            // As in the real setup script: stop at the first error.
            let text = format!(
                "set -eu\n{}",
                script.replace("@ROOT@", &self.root.display().to_string())
            );
            let mut child = std::process::Command::new("sh")
                .args(["-c", &text, "sh"])
                .args(args)
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            // A script that never reads its input may exit before the write.
            if let Err(e) = child.stdin.take().unwrap().write_all(stdin) {
                assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "{e}");
            }
            let out = child.wait_with_output().unwrap();
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        }

        fn calls(&self) -> String {
            std::fs::read_to_string(&self.log).unwrap_or_default()
        }

        fn file(&self, path: &str) -> String {
            std::fs::read_to_string(self.root.join(path)).unwrap_or_default()
        }
    }

    fn driver_args(driver: &str) -> Vec<String> {
        let b = table()
            .boards
            .into_iter()
            .find(|b| b.driver == driver)
            .unwrap();
        vec![
            "1000".into(),
            "0".into(),
            driver.into(),
            version(driver).unwrap().into(),
            b.module.clone(),
            b.blacklist.join(" "),
            b.options.clone(),
        ]
    }

    fn run_driver(s: &Stubs, driver: &str) -> (bool, String) {
        let args = driver_args(driver);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        s.run(
            &driver_script(),
            &refs,
            &payload(driver, "12345678").unwrap(),
        )
    }

    #[test]
    fn with_secure_boot_the_driver_is_built_signed_and_the_key_waits_for_a_reboot() {
        let s = Stubs::new("script-mok", true, false);
        let (ok, out) = run_driver(&s, "nct6687d");
        assert!(ok, "{out}");
        assert_eq!(out.lines().last(), Some("state=reboot"));
        let v = version("nct6687d").unwrap();
        let calls = s.calls();
        for want in [
            "modprobe -q nct6775",
            "modprobe -q nct6683",
            "dnf -y -q install dkms gcc make kernel-devel-7.3.8-300.fc45.x86_64",
            "openssl req -new -x509",
            &format!("dkms build -m nct6687d -v {v}"),
            &format!("dkms install -m nct6687d -v {v} --force"),
            "hash $6$12345678",
            "mokutil --import",
            // MokManager waits until the key is confirmed, then 10 s again.
            "mokutil --timeout -1",
            "systemctl enable tuxhub-systems-mok-wait.service",
        ] {
            assert!(calls.contains(want), "missing {want:?} in\n{calls}");
        }
        assert!(
            !calls.contains("modprobe nct6687"),
            "not loaded before the key is confirmed"
        );
        assert!(
            s.file(&format!("usr/src/nct6687d-{v}/nct6687.c"))
                .contains("nct6687")
        );
        assert!(
            s.file(&format!("usr/src/nct6687d-{v}/dkms.conf"))
                .contains("BUILT_MODULE_NAME[0]=\"nct6687\"")
        );
        // Loaded by its own unit that may fail until the key is confirmed,
        // instead of systemd-modules-load, which would fail at every start.
        let unit = s.file("etc/systemd/system/tuxhub-systems-fans-driver.service");
        assert!(
            unit.contains("ExecStart=-/usr/sbin/modprobe nct6687"),
            "{unit}"
        );
        assert!(
            unit.contains("Before=tuxhub-systems-fans.service"),
            "{unit}"
        );
        assert!(
            calls.contains("systemctl enable tuxhub-systems-fans-driver.service"),
            "{calls}"
        );
        assert!(
            !s.root
                .join("etc/modules-load.d/tuxhub-systems-fans.conf")
                .exists()
        );
        assert_eq!(
            s.file("etc/modprobe.d/tuxhub-systems-fans.conf"),
            "blacklist nct6683\n"
        );
        assert!(
            s.file("var/lib/tuxhub-systems-fans/setup.json")
                .contains("\"state\":\"reboot\"")
        );
    }

    #[test]
    fn the_wait_without_time_limit_ends_with_the_request() {
        let s = Stubs::new("script-mok-wait", true, false);
        run_driver(&s, "nct6687d");
        let unit = s.file("etc/systemd/system/tuxhub-systems-mok-wait.service");
        assert!(
            unit.contains("ConditionPathExists=/var/lib/tuxhub-systems-mok/wait"),
            "{unit}"
        );
        assert!(
            unit.contains("MokNew-* >/dev/null 2>&1 || { mokutil --timeout 10"),
            "{unit}"
        );
        assert!(s.root.join("var/lib/tuxhub-systems-mok/wait").exists());
        // Removing Systems sets the 10 seconds again when nothing waits.
        s.run(&driver_remove_script(), &[], b"87654321");
        assert!(s.calls().contains("mokutil --timeout 10"), "{}", s.calls());
        assert!(
            !s.root
                .join("etc/systemd/system/tuxhub-systems-mok-wait.service")
                .exists()
        );
    }

    #[test]
    fn a_missed_confirmation_is_asked_for_again() {
        let s = Stubs::new("script-mok-again", true, false);
        std::fs::create_dir_all(s.root.join("var/lib/dkms")).unwrap();
        std::fs::write(s.root.join("var/lib/dkms/mok.pub"), "key").unwrap();
        let root = s.root.display().to_string();
        let script = mok_request_script(&root).replace(&root, "@ROOT@");
        let (ok, out) = s.run(&script, &[], b"24681357");
        assert!(ok, "{out}");
        assert_eq!(out.lines().last(), Some("state=reboot"));
        let calls = s.calls();
        for want in [
            "hash $6$24681357",
            "mokutil --import",
            "mokutil --timeout -1",
        ] {
            assert!(calls.contains(want), "missing {want:?} in\n{calls}");
        }
        // Already confirmed: nothing to ask.
        let s = Stubs::new("script-mok-done", true, true);
        std::fs::create_dir_all(s.root.join("var/lib/dkms")).unwrap();
        std::fs::write(s.root.join("var/lib/dkms/mok.pub"), "key").unwrap();
        let (ok, out) = s.run(&script, &[], b"1");
        assert!(ok && out.ends_with("state=enrolled\n"), "{out}");
        assert!(!s.calls().contains("--import"));
        // Without a key there is nothing to confirm.
        let s = Stubs::new("script-mok-nokey", true, false);
        let (ok, out) = s.run(&script, &[], b"1");
        assert!(!ok && out.ends_with("state=failed:key\n"), "{out}");
    }

    #[test]
    fn without_secure_boot_the_driver_loads_at_once() {
        let s = Stubs::new("script-plain", false, false);
        let (ok, out) = run_driver(&s, "it87");
        assert!(ok, "{out}");
        assert_eq!(out.lines().last(), Some("state=loaded"));
        let calls = s.calls();
        assert!(calls.contains("modprobe it87"));
        assert!(!calls.contains("mokutil --import") && !calls.contains("openssl"));
        assert_eq!(
            s.file("etc/modprobe.d/tuxhub-systems-fans.conf"),
            "options it87 ignore_resource_conflict=1\n"
        );
    }

    #[test]
    fn an_enrolled_key_is_not_imported_again() {
        let s = Stubs::new("script-enrolled", true, true);
        std::fs::create_dir_all(s.root.join("var/lib/dkms")).unwrap();
        std::fs::write(s.root.join("var/lib/dkms/mok.pub"), "key").unwrap();
        let (ok, out) = run_driver(&s, "nct6687d");
        assert!(ok && out.ends_with("state=loaded\n"), "{out}");
        assert!(!s.calls().contains("mokutil --import") && !s.calls().contains("openssl"));
    }

    #[test]
    fn a_writable_kernel_driver_needs_nothing_more() {
        let s = Stubs::new("script-kernel", true, false);
        let mut sys = FakeSys::new(&s.root.join("sys"));
        sys.chip("nct6775", Some(("platform/nct6775.656", "platform")))
            .fan(1, 900, 100, 5);
        let (ok, out) = run_driver(&s, "nct6687d");
        assert!(ok && out.ends_with("state=kernel\n"), "{out}");
        assert!(!s.calls().contains("dkms") && !s.calls().contains("dnf"));
    }

    // Set up again with Systems' own driver already running: that is not
    // a driver of the kernel; the setup goes on (and moves to the unit).
    #[test]
    fn the_own_driver_does_not_count_as_a_kernel_driver() {
        let s = Stubs::new("script-own", true, true);
        std::fs::create_dir_all(s.root.join("var/lib/dkms")).unwrap();
        std::fs::write(s.root.join("var/lib/dkms/mok.pub"), "key").unwrap();
        let mut sys = FakeSys::new(&s.root.join("sys"));
        sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")))
            .fan(1, 900, 100, 5);
        std::fs::create_dir_all(s.root.join("etc/modules-load.d")).unwrap();
        std::fs::write(
            s.root.join("etc/modules-load.d/tuxhub-systems-fans.conf"),
            "nct6687\n",
        )
        .unwrap();
        let (ok, out) = run_driver(&s, "nct6687d");
        assert!(ok && out.ends_with("state=loaded\n"), "{out}");
        assert!(
            !s.root
                .join("etc/modules-load.d/tuxhub-systems-fans.conf")
                .exists()
        );
        assert!(
            s.file("etc/systemd/system/tuxhub-systems-fans-driver.service")
                .contains("modprobe nct6687")
        );
    }

    #[test]
    fn immutable_systems_build_nothing() {
        let s = Stubs::new("script-immutable", true, false);
        std::fs::create_dir_all(s.root.join("run")).unwrap();
        std::fs::write(s.root.join("run/ostree-booted"), "").unwrap();
        let (ok, out) = run_driver(&s, "nct6687d");
        assert!(ok && out.ends_with("state=immutable\n"), "{out}");
        assert!(!s.calls().contains("dnf"));
    }

    #[test]
    fn only_drivers_of_the_table_and_plain_versions_are_accepted() {
        let s = Stubs::new("script-refuse", true, false);
        let mut args = driver_args("nct6687d");
        args[2] = "../../etc".into();
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let (ok, out) = s.run(&driver_script(), &refs, b"");
        assert!(!ok && out.contains("failed:driver"));
        let mut args = driver_args("nct6687d");
        args[3] = "1; rm -rf /".into();
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let (ok, out) = s.run(&driver_script(), &refs, b"");
        assert!(!ok && out.contains("failed:version"));
        assert!(s.calls().is_empty(), "nothing ran: {}", s.calls());
    }

    #[test]
    fn only_the_shipped_files_become_a_driver() {
        // The list knows exactly the files that are sent.
        let mut listed: Vec<String> = (DRIVER_SUMS.lines())
            .map(|l| l.split_once("  ").unwrap().1.to_string())
            .collect();
        let mut sent: Vec<String> = ["nct6687d", "it87"]
            .iter()
            .flat_map(|d| {
                sources(d)
                    .unwrap()
                    .iter()
                    .map(move |(n, _)| format!("{d}/{n}"))
            })
            .collect();
        listed.sort();
        sent.sort();
        assert_eq!(listed, sent);

        let s = Stubs::new("script-foreign", false, false);
        let work = s.root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let tar = |change: &str| {
            let script = "rm -rf nct6687d; tar -x; eval \"$1\"; tar -c nct6687d mok-password";
            let mut child = std::process::Command::new("sh")
                .args(["-c", script, "sh", change])
                .current_dir(&work)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let payload = payload("nct6687d", "1").unwrap();
            std::io::Write::write_all(&mut child.stdin.take().unwrap(), &payload).unwrap();
            child.wait_with_output().unwrap().stdout
        };
        let args = driver_args("nct6687d");
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        for change in ["echo x >> nct6687d/Makefile", "rm nct6687d/Kbuild"] {
            let (ok, out) = s.run(&driver_script(), &refs, &tar(change));
            assert!(!ok && out.contains("failed:driver"), "{change}: {out}");
        }
        assert!(!s.calls().contains("dkms"), "{}", s.calls());
        // A file more is left out.
        let (ok, out) = s.run(&driver_script(), &refs, &tar("echo x > nct6687d/more.c"));
        assert!(ok, "{out}");
        let src = s.root.join(format!("usr/src/nct6687d-{}", args[3]));
        assert!(src.join("Kbuild").exists() && !src.join("more.c").exists());
        // Another module than the driver's own is not loaded.
        let mut other = refs.clone();
        other[4] = "vfat";
        let (ok, out) = s.run(&driver_script(), &other, b"");
        assert!(!ok && out.contains("failed:driver"));
    }

    #[test]
    fn no_driver_means_no_driver_steps() {
        let s = Stubs::new("script-none", true, false);
        let (ok, out) = s.run(
            &driver_script(),
            &["1000", "0", "none", "", "", "", ""],
            b"",
        );
        assert!(ok && out.ends_with("state=none\n"), "{out}");
        assert!(s.calls().is_empty());
    }

    #[test]
    fn overdrive_sets_only_its_bit_and_goes_back_to_the_old_value() {
        let s = Stubs::new("script-overdrive", true, false);
        let (ok, _) = s.run(OVERDRIVE_SCRIPT, &["on", "0xfff7ffff"], b"");
        assert!(ok);
        assert!(
            s.calls()
                .contains("grubby --update-kernel=ALL --args=amdgpu.ppfeaturemask=0xfff7ffff")
        );
        assert_eq!(
            s.file("var/lib/tuxhub-systems-fans/overdrive"),
            "0xffffffff\n"
        );
        let (ok, _) = s.run(OVERDRIVE_SCRIPT, &["off"], b"");
        assert!(ok);
        assert!(
            s.calls()
                .contains("grubby --update-kernel=ALL --args=amdgpu.ppfeaturemask=0xffffffff")
        );
        assert_eq!(s.file("var/lib/tuxhub-systems-fans/overdrive"), "");
        // Without an old value on the command line it is removed again.
        std::fs::write(s.root.join("proc/cmdline"), "quiet\n").unwrap();
        s.run(OVERDRIVE_SCRIPT, &["on", "0xfff7ffff"], b"");
        s.run(OVERDRIVE_SCRIPT, &["off"], b"");
        assert!(
            s.calls()
                .contains("grubby --update-kernel=ALL --remove-args=amdgpu.ppfeaturemask")
        );
        let (ok, _) = s.run(OVERDRIVE_SCRIPT, &["on", "$(reboot)"], b"");
        assert!(!ok);
    }

    #[test]
    fn removal_takes_back_dkms_files_and_asks_to_delete_the_key() {
        let s = Stubs::new("script-remove", true, true);
        std::fs::create_dir_all(s.root.join("var/lib/tuxhub-systems-fans")).unwrap();
        std::fs::write(s.root.join("var/lib/tuxhub-systems-fans/setup.json"), "{}").unwrap();
        std::fs::create_dir_all(s.root.join("var/lib/dkms")).unwrap();
        std::fs::write(s.root.join("var/lib/dkms/mok.pub"), "key").unwrap();
        std::fs::create_dir_all(s.root.join("etc/modules-load.d")).unwrap();
        std::fs::write(
            s.root.join("etc/modules-load.d/tuxhub-systems-fans.conf"),
            "nct6687\n",
        )
        .unwrap();
        std::fs::create_dir_all(s.root.join("etc/systemd/system")).unwrap();
        std::fs::write(
            s.root
                .join("etc/systemd/system/tuxhub-systems-fans-driver.service"),
            "x",
        )
        .unwrap();
        let (ok, _) = s.run(&driver_remove_script(), &[], b"87654321");
        assert!(ok);
        assert!(
            !s.root
                .join("etc/systemd/system/tuxhub-systems-fans-driver.service")
                .exists()
        );
        assert!(
            s.calls()
                .contains("systemctl disable tuxhub-systems-fans-driver.service"),
            "{}",
            s.calls()
        );
        assert!(
            !s.root
                .join("etc/modules-load.d/tuxhub-systems-fans.conf")
                .exists()
        );
        assert!(s.calls().contains("mokutil --delete"), "{}", s.calls());
        assert!(s.calls().contains("hash $6$87654321"));
    }

    #[test]
    fn removal_deletes_the_own_signing_key_but_not_a_foreign_one() {
        for (subject, gone) in [
            ("tuxhub Systems kernel modules", true),
            ("DKMS module signing key", false),
        ] {
            let s = Stubs::new("script-remove-key", true, true);
            std::fs::create_dir_all(s.root.join("var/lib/tuxhub-systems-fans")).unwrap();
            std::fs::write(s.root.join("var/lib/tuxhub-systems-fans/setup.json"), "{}").unwrap();
            std::fs::create_dir_all(s.root.join("var/lib/dkms")).unwrap();
            std::fs::write(s.root.join("var/lib/dkms/mok.pub"), subject).unwrap();
            std::fs::write(s.root.join("var/lib/dkms/mok.key"), "secret").unwrap();
            let (ok, _) = s.run(&driver_remove_script(), &[], b"87654321");
            assert!(ok);
            for f in ["mok.pub", "mok.key"] {
                assert_eq!(
                    !s.root.join("var/lib/dkms").join(f).exists(),
                    gone,
                    "{subject}: {f}"
                );
            }
        }
    }
}
