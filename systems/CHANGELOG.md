# Changelog

Since 0.18.0, Systems is part of tuxhub and its changes are in the
[changelog of tuxhub](../CHANGELOG.md). This file keeps the history up to
0.6.0, when Systems was a separate tool.

All notable changes are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [0.6.0] - 2026-12-12

### Added

- Every password dialog says what it is for. Right before it opens, the task
  in the window shows one sentence about what is about to happen: on the fans
  page, in the helper settings, or as the current line of Cleaning up and
  Optimize. Under Windows the same note comes before UAC.

### Changed

- On Linux each task that needs the password has a polkit action of its own
  (`io.github.sirsnolte.tuxhub.systems.setup`, `.remove`, `.mok`,
  `.overdrive`, `.cleanup`, `.optimize`) with an English and a German text,
  instead of a dialog that showed a shell command. pkexec starts a fixed
  program per task from `/usr/local/libexec/tuxhub-systems/` that checks its
  arguments; no shell code is passed to it any more. Programs and policy are
  written with the first task that asks for the password, and `uninstall`
  removes them.
- Closing a password dialog is no error any more: Cleaning up, Optimize, the
  fans setup and the helper go back to where they were.

## [0.5.2] - 2026-12-12

### Fixed

- A program that had used no processor time when Systems first saw it, such
  as one that just started, showed 0 % load until it was seen anew. The load
  is now worked out from the processor time between two readings.

## [0.5.1] - 2026-12-12

### Changed

- Layout matches the shared tuxhub layout: the first tab is named "Systems",
  and the line "Systems <version>" closes every page instead of only the
  settings. The README shows the new look.

### Fixed

- A test of the fans setup failed now and then under load when its script
  exited before reading its input.

## [0.5.0] - 2026-12-12

### Added

- Optimize shows its progress: one bar for the whole run with the step, the
  percentage and the time left, and for the running step what it does right
  now, such as "Downloading 21 of 50: firefox". Read from Flatpak,
  PackageKit and DNF.
- Fans: a missed confirmation of the signing key is recognized, and the
  confirmation can be requested again with one password dialog.

### Changed

- MokManager waits without a time limit for the confirmation of the key, as
  many monitors show a picture only after its 10 seconds. A small unit sets
  the usual 10 seconds again once nothing waits any more; removing Systems
  does the same.
- Clearer texts on the Optimize page: what each point is, what a step does
  and what stays.

### Fixed

- "Open folder" did nothing when the service was started by systemd, which
  gives it no access to the desktop session. Folders open through the file
  manager of the desktop now, and a folder that cannot be opened says so.

## [0.4.0] - 2026-12-11

### Added

- **Fans** tab: every fan and pump with speed and output, the temperatures
  of processor, graphics card, water and mainboard, own names, fan or pump,
  and groups. Fans in Hardware link to their page.
- Fan control by a small root service of its own
  (`tuxhub-systems-fans.service`): curves (graph, linear, fixed, threshold,
  mix, follow) with hysteresis, response time and smoothing, a fixed value
  or the BIOS per fan, fine tuning (minimum, maximum, start value, switch
  off, offset, ramps). Curves are edited by dragging points or with the
  keyboard.
- Safety that cannot be switched off: emergency at set temperatures, full
  speed for failed sensors and stuck fans, a floor for pumps, and the BIOS
  takes over again whenever the service ends, also after a crash.
- Fan profiles: Quiet, Balanced, Game and Full speed, own ones as a copy,
  switched in the tab, by `tuxhub-systems fans profile <name>` or by an
  automation ("Switch fan profile", or hold one while a game runs and go
  back afterwards).
- Measure the characteristic of a fan: speed for every output, where it
  stops and where it starts again, in at most 90 seconds, stopped early when
  it gets hot or the PC is busy. Fans in a group turn the same value into
  the same speed level. "Find" turns one fan up for 5 seconds.
- Fan setup on Linux with one password dialog: Systems finds out what the
  mainboard needs, brings the driver along (nct6687d for MSI, the it87 fork
  for Gigabyte and ASRock), builds it with DKMS, signs it for Secure Boot
  and shows each step for MokManager. Optimize reports a missing driver
  after a kernel update and fans that stand.
- AMD graphics cards with Overdrive get a curve of 5 points; Overdrive is
  switched on by its own question and can be switched back. NVIDIA cards
  are controlled through NVML when the driver has it (not tested on real
  hardware yet).
- Values for the BIOS when Systems cannot set the fans itself.
- "Optimize automatically": about 20 minutes of idle, processor, graphics
  and combined load at a few fan levels, with loudness from the
  microphone if wanted (only the level, nothing is stored); computes the
  quietest curves that keep the chosen limits, checks them under load and
  offers them as a new profile. Stopping brings back the old curves at
  once. The graphics load comes from a small Vulkan program
  (`tuxhub-systems-gpuload`).
- Fans on Windows through LibreHardwareMonitor and PawnIO, run by the
  helper service with the same control and safety (not tested on real
  Windows yet).
- Fan settings are part of the backup. Older backups without them still
  import; a chosen group that is missing is still an error.

## [0.3.0] - Unreleased

### Added

- **Active programs** lists what runs right now, each program once and
  without adding it first. Services are in a closed section below.
- Every program has a button that shows where it is installed, also programs
  in `/usr/bin`, Flatpaks, Steam games and Windows programs under Wine.
- "Always watch" keeps a program listed while it does not run. The most
  wanted rules are switches on its page; a rule turns "Always watch" on.
- Steam games are programs of their own, apart from Steam.
- **Optimize**: updates of the system, drivers and apps, old data, start at
  login, power profile and problems, each with its button and one for
  everything harmless. Problems such as failed services have a "Fix" button
  that checks the result. A new Fedora version can be downloaded and installed
  there as well.
- The tiles of the overview have a small live graph.
- USB devices are part of the hardware list.
- System logs under "Optimize": the journal, log files and, on Windows, the
  event logs, to read, filter and copy.
- Clean up shows everything on a drive: every used gigabyte belongs to a
  category with a page of its own, now also virtual machines and containers.
  The system is listed as well, to look at.
- Explore a drive as a map of tiles and a tree of folders, with search and
  filters by category and size. Your own files and folders can be deleted
  there; what the system, Steam, Flatpak or a running program needs cannot.
- The overview says when everything is fine, shows which programs fill the
  memory and how full the drives are, and names the program that uses the
  most memory when it runs out.

### Changed

- Tabs at the top replace the sidebar, like in the other tuxhub tools.
- Clean up is part of the new tab "Optimize".
- Apps of the tuxhub sidebar are only listed while they run or are watched,
  instead of a second time in Systems.
- Programs are listed in columns; a click on a column name sorts them.
- The list of hardware shows live values, and nothing is listed twice.
- The search opens with the magnifier or Ctrl+F.
- Closing a program asks first.
- What changes on a page moves there: numbers, bars, lists, graphs and the
  map. Off when the system asks for reduced motion.

### Fixed

- The processor load of programs was shown as the share of one core instead
  of all cores. Automations that compare it may need a lower limit.
- Menu entries from the tuxhub sidebar, such as Steam, were "not found".
- Rules for a Steam game added from the menu applied to Steam itself.
- Programs whose long names begin alike were mixed up.
- Flatpaks of OCI registries, such as Fedora's, are no longer counted as
  updates for good.
- The reserve of a file system was counted as used space of a drive.

## [0.2.0] - 2026-12-08

### Added

- Clean up drives: a bar shows what uses the space, one click frees caches
  that programs create again, and suggestions cover build folders, container
  images, app caches, shaders, the trash, unused Flatpak runtimes and data of
  the system (asks for the password).
- Look through games and apps, large and old files, and duplicates. Nothing is
  preselected, and one copy of a duplicate always stays.
- What each program sends and receives, live and today, on its page, in the
  list of programs and in the overview (Linux, TCP connections).
- Storage locations of each program, with a button that opens the folder, also
  in the cleanup lists.
- `tuxhub-systems cleanup` prints the analysis without deleting anything.

## [0.1.0] - 2026-12-08

First release.

### Added

- Background service, one per user, with the tuxhub live interface
  (protocol 1): a Unix socket on Linux, a named pipe on Windows that only the
  own account can open. A second start ends at once.
- Basic settings: sample interval, history length and start at login (systemd
  user unit on Linux, `Run` key on Windows), checked strictly; files edited
  by hand are repaired.
- Backups of settings, programs, automations, scripts and history through
  `backup.describe/export/import` and `tuxhub-systems backup export|import`;
  an import checks every group first and applies all or nothing.
- Window and tuxhub page with the areas Overview, Programs, Hardware and
  Automations, search, settings, light and dark mode, English and German.
- Installation without tuxhub (`install`, `uninstall [--purge]`).
- Hardware: specs of system, mainboard, processor, graphics cards, memory
  modules, drives with partitions and health, network adapters, sensors,
  fans and battery; `tuxhub-systems specs [--json]` and "Copy as text".
- Live values for the pages that are open (`systems.subscribe`), a history
  per minute in `history.sqlite` and graphs for 1 minute to 7 days. Sleep
  leaves a gap, a removed drive stays listed as disconnected, a damaged
  history is set aside and started anew.
- Overview with tiles for processor, graphics, memory and network, drive
  bars, warnings (drive almost full, hardware too hot), recent events and
  the busiest programs right now.
- Programs: list with state, small graph and origin; "Add program" searches
  installed apps, services and running processes; dropped launchers,
  shortcuts and program files are added; the apps of the tuxhub sidebar are
  taken over (`hub.apps`). Each program page shows a graph (processor,
  memory, graphics, disk), its runs and run time per day, its processes,
  open connections and its detection rule, which can be edited; Start and
  Stop. A program that is no longer installed shows as not found.
- Automations: triggers (program starts or ends, time, value over or under a
  limit, login, by hand), conditions with groups, and actions (run file, show
  message, start or close a program, wait, write to the history). Scripts and
  programs are dropped or chosen, copied to Systems and run as the user with
  a time limit; their output is kept. Ready-made properties on the pages of
  programs and hardware. An automation that runs more than ten times a minute
  is stopped.
- State automations: memory, processor and time limits, cores, priority,
  network access, blocked starts, allowed hours, single instance, keep awake,
  do not disturb, power profile, tuxhub tools, output, pinned programs and
  latency; with conflict badges and an order you can change by dragging.
- Files that run before a program starts, restart after a crash, and triggers
  for crashes, the network, new connections, idle time, programs idle in
  the background and tuxhub tools. Automations that run by hand
  can get a hotkey in tuxhub.
- Helper for network rules: block the internet, home network only, and data
  usage (Linux).
- Commands `programs`, `automations` and `helper`.
