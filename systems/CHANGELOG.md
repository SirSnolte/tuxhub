# Changelog

All notable changes are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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
