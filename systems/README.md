<p align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="Systems icon">
</p>

<h1 align="center">Systems</h1>

<p align="center">
  Watch and control your whole PC: programs, hardware, drives and automations.
</p>

Systems gives every program and every piece of hardware of your PC a page
with live graphs, history and **properties**: ready-made automations such as
"block internet", "run a script before start", "RAM limit" or "time limit".
Free automations work like in Home Assistant: *when* something happens, *then*
do something, or *while* a condition holds, *keep* a state. A full summary of
your PC lists the mainboard, processor, graphics cards, memory, drives with
free space and network adapters.

Systems is part of the [tuxhub](https://github.com/SirSnolte/tuxhub) family
of tools. It runs on Linux and Windows, on its own and inside tuxhub, with the
same interface and the same state.

> **Status:** in development towards 0.1.0. The service, backups, settings,
> hardware, programs and automations work on Linux. Windows is built and
> tested under Wine only. See [CHANGELOG.md](CHANGELOG.md).

## Installation

### With tuxhub

Open the Workshop in tuxhub and install **Systems**.

### Without tuxhub (Linux)

Download the release archive, extract it and run from the extracted folder:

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
| `tuxhub-systems programs list` / `add <file>` | List programs, or add one by its program file or menu entry |
| `tuxhub-systems automations list` / `run <id>` | List automations, or run one |
| `tuxhub-systems helper setup` / `status` / `remove` | Manage the helper for network rules |
| `tuxhub-systems backup export <dir> [--groups …]` | Write settings, programs, automations and scripts to a private folder |
| `tuxhub-systems backup import <dir> [--groups …]` | Restore them from such a folder, all or nothing |
| `tuxhub-systems daemon` | Run the service in the foreground |
| `tuxhub-systems install` / `uninstall [--purge]` | Install or remove without tuxhub |

Backup groups: `settings`, `programs`, `automations`, `scripts` and `history`
(left out unless chosen, as it can be large).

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
- Programs: the apps of the tuxhub sidebar appear by themselves; any app,
  service, running process or dropped launcher, shortcut or program file
  can be added. A program is detected by a rule per system (Flatpak id,
  program file, file name, process name or menu entry) and includes the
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
  Shortcuts shared by all users are never changed. If the service does not answer, the program starts anyway
  after two seconds.
- Systems never connects to the internet, except to the host of a ping
  monitor you add.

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

### Not on Windows yet

Data usage, do not disturb, tuxhub tools, temperatures and drive health.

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
Wine.

## License

[MIT](LICENSE). Bundled: Web Awesome (MIT), Lucide icons (ISC).
