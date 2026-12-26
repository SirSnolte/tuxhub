# Systems (System in tuxhub)

The crate `tuxhub-systems` of the tuxhub workspace: the background service,
command line and interface behind the **System** page of tuxhub. Since tuxhub
0.18.0 it ships with every package of tuxhub; it has no window, repository or
version of its own. For users it is described in the
[README of tuxhub](../README.md); its history up to 0.6.0, when it was a
separate tool, is in [CHANGELOG.md](CHANGELOG.md).

## How tuxhub ships it

- The packages bring `tuxhub.toml`, `ui/`, `assets/`, `drivers/` and the
  programs `tuxhub-systems`, `tuxhub-systems-helper` and
  `tuxhub-systems-gpuload` (Windows also `lhm/` and `PawnIO_setup.exe`) in
  the resource folder `systems/` (`src-tauri/tauri.systems.conf.json`).
- At every start tuxhub copies them to `<tuxhub data>/tools/systems/files`
  when the version there differs (`src-tauri/src/builtin.rs`), runs
  `tuxhub-systems migrate-standalone` and starts the service. A fixed path
  matters: menu entries started through Systems, the login start and the
  helper point to it, and the AppImage runs from a new folder every time.
- `ui/index.html` loads Web Awesome and the theme from tuxhub
  (`/__tuxhub/webawesome.js`, `/__tuxhub/webawesome.css`,
  `/__tuxhub/theme.css`). Without a parameter it shows every page but the
  settings (System page); `?part=settings` shows only the settings
  (Settings › System), see `ui/part.js`.

## Command line

| Command | What it does |
|---|---|
| `tuxhub-systems` | Open tuxhub on its System page |
| `tuxhub-systems status` | Show whether the service runs |
| `tuxhub-systems specs [--json]` | Print the specs of this PC: system, mainboard, processor, graphics, memory modules, drives, network, sensors |
| `tuxhub-systems cleanup` | Show what uses the space of your home drive, without deleting anything |
| `tuxhub-systems programs list` / `add <file>` | List programs, or add one by its program file or menu entry |
| `tuxhub-systems automations list` / `run <id>` | List automations, or run one |
| `tuxhub-systems helper setup` / `status` / `remove` | Manage the helper for network rules and fan control (with the fan driver, if the mainboard needs one) |
| `tuxhub-systems fans` | List the fans and pumps with speed, output and who sets them |
| `tuxhub-systems fans profile [<name>]` | List the fan profiles, or switch to one |
| `tuxhub-systems backup export <dir> [--groups …]` | Write settings, programs, automations and scripts to a private folder |
| `tuxhub-systems backup import <dir> [--groups …]` | Restore them from such a folder, all or nothing |
| `tuxhub-systems daemon` | Run the service in the foreground |

Backup groups: `settings`, `programs`, `automations`, `scripts`, `fans` and
`history` (left out unless chosen, as it can be large).

Hidden commands for tuxhub itself: `migrate-standalone` removes a copy
installed with the former `install` command (only inside the user's own
folders, settings and data stay); `package-remove` removes the helper as root
for the package scripts of tuxhub.

## How it works

```
 tuxhub: System page and Settings › System (ui/ in a frame)    command line
                                |                                  /
         └── Linux:   $XDG_RUNTIME_DIR/tuxhub/systems.sock (0600)
             Windows: \\.\pipe\tuxhub-systems-<account id> (own account only)
                                |
                   tuxhub-systems daemon (one per user)
```

- One background service per user owns all state; tuxhub and the command
  line are its clients and receive every change at once.
- Messages are JSON, one object per line (tuxhub live protocol 1).
- Files: settings, programs, automations and dropped scripts in
  `~/.config/tuxhub-systems/` (Windows: `%APPDATA%\tuxhub-systems\`), the
  history in `~/.local/share/tuxhub-systems/` (Windows:
  `%LOCALAPPDATA%\tuxhub-systems\`).
- Values are measured every second (adjustable). The last 15 minutes stay
  in memory; the history keeps one mean and maximum per minute for 30 days
  (1–365) and never grows beyond 500 MB.
- Linux reads hardware without administrator rights from `/sys`, the udev
  database (memory modules), `pci.ids` and udisks2 (drive health). Windows
  reads the SMBIOS tables, the registry and performance counters; values
  Windows cannot give yet (temperatures, drive health) show as not
  available, never as 0.
- Active programs: processes are grouped by what started them (Steam game,
  Flatpak, menu entry, systemd unit of the desktop), so a browser is one
  program. Everything else is listed as background.
- Watched programs keep a history and can have rules. Any app, service,
  running process or dropped launcher, shortcut or program file can be
  watched. It is detected by a rule per system (Flatpak id, program file,
  file name, process name, menu entry or Steam app id) and includes the
  child processes it starts. Every start and end is kept as a run.
- In the background Systems reads only new processes once and the values
  of watched programs; all processes are measured only while a page shows
  them. Measured: below 0.5 % of one core and 50 MB with ~680 processes.
- Automations either act (*when … then …*) or keep a state (*while … keep …*)
  that is undone when the conditions end. Two that disagree: the strictest
  limit wins, otherwise the one higher in the list; both get a badge.
- Limits and priorities use a systemd scope per program (Linux) or a job
  object (Windows) and need no administrator rights.
- "Before start" works by a copy of the menu entry (Linux) or a changed
  shortcut of the user (Windows) that starts the program through Systems.
  Shortcuts shared by all users are never changed. If the service does not
  answer, the program starts anyway after two seconds.
- Systems itself never connects to the internet, except to the host of a ping
  monitor you add. "Optimize" asks PackageKit, Flatpak and fwupd for updates,
  and on Fedora the project website for a new release.

## The helper

Blocking the internet, "home network only" and data usage need a small system
service on Linux. It is offered when a rule needs it and asks for the
administrator password once. It

- answers three requests: its status, the network rules of your programs, and
  their byte counters;
- runs no scripts and takes no paths, and only serves the users listed in
  `/etc/tuxhub-systems-helper.conf`, each for their own programs;
- writes only nftables tables named `inet tuxhub_systems_<user id>` and has no
  other right than network administration.

`tuxhub-systems helper remove` (Settings › System › Remove helper) removes it
completely, and so does removing the `.rpm`, `.deb` or Windows package of
tuxhub (`tuxhub-systems package-remove`, run by the package scripts).

On Windows the helper is a service that keeps outbound firewall rules in the
group "tuxhub Systems". Each rule applies only to the programs of the user who
asked for it. Windows asks for administrator rights once (UAC).

## Password dialogs

Systems never asks for your password without saying why. Right before the
system dialog opens, the task in the interface shows one sentence about what is
about to happen, for example "Your system will ask for your password to
delete downloaded package files and old system logs." Closing the dialog is
no error: the task goes back to where it was.

On Linux every task has a polkit action of its own, so the system dialog names
the task instead of a command:

| Action | Dialog text |
| --- | --- |
| `io.github.sirsnolte.tuxhub.systems.setup` | Systems: set up the helper and fan control |
| `io.github.sirsnolte.tuxhub.systems.remove` | Systems: remove the helper and fan control |
| `io.github.sirsnolte.tuxhub.systems.mok` | Systems: confirm the signing key of the fan driver again |
| `io.github.sirsnolte.tuxhub.systems.overdrive` | Systems: switch Overdrive of the AMD graphics card |
| `io.github.sirsnolte.tuxhub.systems.cleanup` | Systems: free up disk space (package cache, old logs) |
| `io.github.sirsnolte.tuxhub.systems.optimize` | Systems: fix what Optimize found |

pkexec starts a fixed program per action from
`/usr/local/libexec/tuxhub-systems/`, which does only that task and checks
every argument (package and unit names, fixed sub-commands) before it does
anything. The programs and the policy
(`/usr/share/polkit-1/actions/io.github.sirsnolte.tuxhub.systems.policy`) are
written along with the first task that asks for the password anyway; that
first dialog still shows the general text, and the note in the interface
says so. `tuxhub-systems helper remove` and removing the package of tuxhub
delete them again. Systems
with a read-only `/usr` (Fedora Atomic, for example) keep the general text.
On Windows, UAC asks.

## Fans

Fans are controlled by their own small system service,
`tuxhub-systems-fans.service` (`tuxhub-systems-helper fans`), so they run
right from boot, without a user logged in and whatever happens to the
service of the user. It

- sets the fans 4 times a second along curves (graph, linear, fixed,
  threshold, mix, follow) with hysteresis, response time, smoothing, fine
  tuning and ramps; groups turn one value into the same speed level through
  each fan's measured characteristic;
- always applies the safety rules: full speed at the emergency limits of
  processor, graphics card and water, for failed sensors and stuck fans, a
  floor for pumps, and the BIOS takes over after three failed writes;
- stores the state of each fan before it first takes it over and gives it
  back on every end: on stop by itself, after a crash or the systemd
  watchdog through `fans-restore`;
- has no capabilities and no network; only the users of
  `/etc/tuxhub-systems-helper.conf` may change its configuration
  (`/var/lib/tuxhub-systems-fans/`).

Many mainboards need a driver to set their fans on Linux. Systems brings
`nct6687d` (MSI) and the `it87` fork (Gigabyte, ASRock) along
(`drivers/`, fixed commits, see `scripts/vendor-drivers.sh`), builds them with
DKMS and signs them for Secure Boot; after a restart you confirm the key once
in MokManager. AMD graphics cards get their curve through Overdrive, which is
one kernel argument, switched on by its own question. NVIDIA cards are set
through NVML when the proprietary driver has it.

"Optimize automatically" loads processor (threads) and graphics card
(`tuxhub-systems-gpuload`, Vulkan) for about 20 minutes, optionally measures
loudness from the microphone (only the level, nothing is stored) and offers
the result as a new profile.

On Windows the helper service controls the fans through LibreHardwareMonitor
(`windows/lhm/`, .NET Framework 4.7.2) and the PawnIO driver, which its setup
installs. Some anti-cheat programs react to PawnIO; without it only graphics
card fans can be set.

### Not on Windows yet

Data usage and what each program sends and receives, do not disturb, tuxhub
tools, temperatures and drive health.

## Building and testing

From the root of the tuxhub workspace:

```bash
cargo build -p tuxhub-systems                    # development build, used by `npm run tauri dev`
cargo build --profile systems -p tuxhub-systems  # the build the packages ship
cargo test -p tuxhub-systems -- --test-threads=1
cargo clippy -p tuxhub-systems --all-targets -- -D warnings
```

The interface needs no build step. Its Lucide icons are bundled into
`ui/icons/` with `scripts/vendor-icons.sh`, uPlot into `ui/vendor/` with
`scripts/vendor-uplot.sh`; the Web Awesome components come from tuxhub
(`src-tauri/tool-kit/vendor-webawesome.sh`). `scripts/test-windows.sh` runs
the tests as Windows programs under Wine. The Windows fan companion builds
with the .NET SDK (`dotnet build windows/lhm -c Release`); its fake mode on
.NET 8 is used by the tests. `scripts/stage-windows.sh` prepares it and the
PawnIO setup for the Windows installer. `scripts/build-shader.sh` compiles the
shader of the graphics load.

## License

[MIT](LICENSE). Bundled: Lucide icons (ISC), uPlot (MIT). The fan drivers in
`drivers/` keep their own license (GPL-2.0); on Windows
LibreHardwareMonitorLib (MPL-2.0) and PawnIO come with tuxhub.
