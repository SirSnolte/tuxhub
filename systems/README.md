<h1 align="center">
  <img src="assets/readme/hero.svg" alt="Systems" width="100%">
</h1>

<p align="center">
  Watch and control your whole PC: programs, hardware, drives and automations.
</p>

<p align="center">
  <a href="https://github.com/SirSnolte/tuxhub-systems/releases/latest"><img src="https://img.shields.io/github/v/release/SirSnolte/tuxhub-systems?style=for-the-badge&color=36a466&labelColor=15181d&label=release" alt="Latest release"></a>
  <a href="https://github.com/SirSnolte/tuxhub-systems/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/SirSnolte/tuxhub-systems/ci.yml?style=for-the-badge&labelColor=15181d&label=tests" alt="Test status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/SirSnolte/tuxhub-systems?style=for-the-badge&color=36a466&labelColor=15181d" alt="License: MIT"></a>
  <br>
  <img src="https://img.shields.io/badge/Linux-supported-5fd08e?style=flat-square&logo=linux&logoColor=white&labelColor=15181d" alt="Linux supported">
  <img src="https://img.shields.io/badge/Windows%2010%20%7C%2011-supported-5fd08e?style=flat-square&logo=windows&logoColor=white&labelColor=15181d" alt="Windows 10 and 11 supported">
  <a href="https://github.com/SirSnolte/tuxhub"><img src="https://img.shields.io/badge/Part%20of-tuxhub-5fd08e?style=flat-square&labelColor=15181d" alt="Part of tuxhub"></a>
</p>

<p align="center">
  <b><a href="#installation">Installation</a></b> ·
  <a href="#usage">Usage</a> ·
  <a href="#building">Building</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center">
  <img src="assets/readme/overview.png" alt="The Systems window" width="880">
</p>

Systems shows what runs on your PC right now, helps you keep its drives clean
and gives every program and every piece of hardware a page with live graphs,
history and **rules**: ready-made automations such as
"block internet", "run a script before start", "RAM limit" or "time limit".
Free automations work like in Home Assistant: *when* something happens, *then*
do something, or *while* a condition holds, *keep* a state. A full summary of
your PC lists the mainboard, processor, graphics cards, memory, drives with
free space and network adapters.

Systems is part of the [tuxhub](https://github.com/SirSnolte/tuxhub) family
of tools. It runs on Linux and Windows, on its own and inside tuxhub, with the
same interface and the same state.

> **Windows is new:** Systems is still young. The Windows version passes
> its automated tests, but has had little use on real PCs so far. Some values
> are [not available on Windows yet](#not-on-windows-yet).

## Features

<table>
  <tr>
    <td width="33%" valign="top">
      <h3>📈 Live and history</h3>
      Processor, graphics, memory, drives and network, per device and per
      program, from the last minute to the last week.
    </td>
    <td width="33%" valign="top">
      <h3>🧩 Rules</h3>
      Block the internet, limit memory or processor, set allowed hours or a
      time limit: one click on the page of a program.
    </td>
    <td width="33%" valign="top">
      <h3>⚡ Automations</h3>
      <i>When</i> a program starts, crashes or a value gets too high,
      <i>then</i> run a script, show a message or close a program.
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <h3>📜 Your own scripts</h3>
      Drop a script on a program and it runs before the program starts, with
      its output kept.
    </td>
    <td width="33%" valign="top">
      <h3>🖥️ Full specs</h3>
      Mainboard, processor, graphics cards, memory modules, drives with free
      space, network adapters and sensors. Copy them as text.
    </td>
    <td width="33%" valign="top">
      <h3>🔒 Private</h3>
      Everything stays on your PC. Systems only connects to the host of a
      ping monitor you add yourself.
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <h3>🧹 Clean up drives</h3>
      See everything on a drive, by category, as a map or as a tree. Free
      caches with one click, then look through games, large files and
      duplicates. Nothing personal is ever preselected.
    </td>
    <td width="33%" valign="top">
      <h3>🌀 Fans</h3>
      Every fan and pump with curves, groups and profiles, its measured
      characteristic, and "Optimize automatically" for the quietest curves
      that keep your limits. Safety rules always apply.
    </td>
  </tr>
</table>

## Installation

### With tuxhub

Open the Workshop in tuxhub and install **Systems**.

### Without tuxhub (Linux)

Download the archive from the
[latest release](https://github.com/SirSnolte/tuxhub-systems/releases/latest),
extract it and run from the extracted folder:

```bash
./tuxhub-systems install
```

This copies Systems to `~/.local/share/tuxhub-systems/app/`, adds it to the
application menu and starts its background service at login (systemd user
unit). tuxhub finds this installation later by itself. Remove it with
`tuxhub-systems uninstall`, or `uninstall --purge` to also delete settings,
automations, scripts and history.

## Usage

`tuxhub-systems` without arguments opens the window. The service keeps
running in the background, so automations and the history work without an
open window.

### Command line

| Command | What it does |
|---|---|
| `tuxhub-systems` | Open the window |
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
| `tuxhub-systems install` / `uninstall [--purge]` | Install or remove without tuxhub |

Backup groups: `settings`, `programs`, `automations`, `scripts`, `fans` and
`history` (left out unless chosen, as it can be large).

## How it works

```
 window (wry)          tuxhub (ui/ in a frame)          command line
        \                       |                       /
         └── Linux:   $XDG_RUNTIME_DIR/tuxhub/systems.sock (0600)
             Windows: \\.\pipe\tuxhub-systems (own account only)
                                |
                   tuxhub-systems daemon (one per user)
```

- One background service per user owns all state; the window, tuxhub and the
  command line are its clients and receive every change at once.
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
  of watched programs; all processes are measured only while a window shows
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
- writes only the nftables table `inet tuxhub_systems` and has no other right
  than network administration.

`tuxhub-systems helper remove` and `uninstall` remove it completely.

On Windows the helper is a service that keeps outbound firewall rules in the
group "tuxhub Systems". Each rule applies only to the programs of the user who
asked for it. Windows asks for administrator rights once (UAC).

## Password dialogs

Systems never asks for your password without saying why. Right before the
system dialog opens, the task in the window shows one sentence about what is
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
first dialog still shows the general text, and the note in the window says
so. `uninstall` and `tuxhub-systems helper remove` delete them again. Systems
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

## Building

Requires Rust 1.88 or newer, and on Linux `webkit2gtk-4.1` and `gtk3`
development files.

```bash
cargo build --release
cargo test -- --test-threads=1
cargo clippy --all-targets -- -D warnings
```

The interface needs no build step. Its Web Awesome components and Lucide
icons are bundled into `ui/vendor/` and `ui/icons/` with
`scripts/vendor-webawesome.sh` and `scripts/vendor-icons.sh` (fixed
versions). `scripts/test-windows.sh` runs the tests as Windows programs under
Wine. The Windows fan companion builds with the .NET SDK
(`dotnet build windows/lhm -c Release`); its fake mode on .NET 8 is used by the
tests. `scripts/build-shader.sh` compiles the shader of the graphics load.

## License

[MIT](LICENSE). Bundled: Web Awesome (MIT), Lucide icons (ISC). The fan
drivers in `drivers/` keep their own license (GPL-2.0); on Windows
LibreHardwareMonitorLib (MPL-2.0) and PawnIO come with the release.
