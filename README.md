<p align="center">
  <img src="assets/readme/hero.svg" alt="tuxhub: one hub for all your gaming tools, on Linux and Windows" width="100%">
</p>

<p align="center">
  <a href="https://github.com/SirSnolte/tuxhub/releases/latest"><img src="https://img.shields.io/github/v/release/SirSnolte/tuxhub?style=for-the-badge&color=36a466&labelColor=15181d&label=release" alt="Latest release"></a>
  <a href="https://github.com/SirSnolte/tuxhub/releases"><img src="https://img.shields.io/github/downloads/SirSnolte/tuxhub/total?style=for-the-badge&color=36a466&labelColor=15181d" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/SirSnolte/tuxhub?style=for-the-badge&color=36a466&labelColor=15181d" alt="License: MIT"></a>
  <br>
  <img src="https://img.shields.io/badge/Linux-supported-5fd08e?style=flat-square&logo=linux&logoColor=white&labelColor=15181d" alt="Linux supported">
  <img src="https://img.shields.io/badge/Windows%2010%20%7C%2011-supported-5fd08e?style=flat-square&logo=windows&logoColor=white&labelColor=15181d" alt="Windows 10 and 11 supported">
  <img src="https://img.shields.io/badge/Tauri%202-Rust%20%2B%20Svelte%205-5fd08e?style=flat-square&logo=tauri&logoColor=white&labelColor=15181d" alt="Built with Tauri 2, Rust and Svelte 5">
</p>

<p align="center">
  <b><a href="#-download">Download</a></b> ·
  <a href="#-the-tuxhub-tools">Tools</a> ·
  <a href="#-features">Features</a> ·
  <a href="#%EF%B8%8F-screenshots">Screenshots</a> ·
  <a href="#-for-app-developers">For developers</a> ·
  <a href="#%EF%B8%8F-building-from-source">Build</a>
</p>

<br>

<p align="center">
  <a href="assets/readme/tuxhub-preview.mp4">
    <img src="assets/readme/tuxhub-preview.webp" alt="tuxhub preview: store, tool page and settings" width="880">
  </a>
  <br>
  <sub>▶ <a href="assets/readme/tuxhub-preview.mp4">Watch the full-quality video</a> (1080p, 20 s)</sub>
</p>

<br>

**tuxhub** installs, updates and launches gaming tools from a curated
store, on **Linux and Windows**. Each tool is an independent application
with its own repository. tuxhub downloads it from its official source, keeps
it up to date and lets you use it in its own window or right inside tuxhub,
with settings rendered natively in tuxhub's own design. **System**, built in
and tuxhub's start page, watches and controls your whole PC.

<table>
  <tr>
    <td width="33%" valign="top">
      <h3>🧩 Store and programs</h3>
      One click installs the curated tuxhub tools from GitHub releases,
      distribution packages or Flathub. Everything installed is on one page:
      open, update, move, close and uninstall it there.
    </td>
    <td width="33%" valign="top">
      <h3>🔄 Always current</h3>
      Checks its tools, every Flatpak and every distribution package, and
      updates them all with one click. Self-updates are cryptographically
      signed and verified.
    </td>
    <td width="33%" valign="top">
      <h3>🎛️ Native settings</h3>
      Tools describe their settings over a tiny JSON protocol. tuxhub turns
      them into a live settings page: every change applies instantly.
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <h3>⌨️ Global hotkeys</h3>
      On Wayland through the XDG desktop portal, without reading keyboard
      input; on Windows through the system's hotkey registration.
    </td>
    <td width="33%" valign="top">
      <h3>🛡️ Safe uninstall</h3>
      A preview names exactly what goes. Packages of the system or the
      desktop are never removed; Steam games are uninstalled by Steam.
    </td>
    <td width="33%" valign="top">
      <h3>🐧 + 🪟 Cross-platform</h3>
      The store lists the apps for your system. One setting also shows
      the apps of the other system, clearly marked.
    </td>
  </tr>
  <tr>
    <td colspan="3" valign="top">
      <h3>🖥️ System built in</h3>
      The start page shows your whole PC: live graphs, full specs, cleanup,
      fans, limits and internet blocks per program, and automations that run
      scripts when a program starts. Its settings sit in tuxhub's settings.
    </td>
  </tr>
  <tr>
    <td colspan="3" valign="top">
      <h3>💾 Backup and restore</h3>
      One encrypted file brings everything back on a new PC: drop it on
      tuxhub, untick what should stay away, and your apps, tools, settings and
      scripts are set up again.
    </td>
  </tr>
</table>

## 🧰 The tuxhub tools

<table>
  <tr>
    <td width="46%"><img src="systems/assets/readme/hero.svg" alt="System"></td>
    <td valign="middle"><b>System</b> · Linux, Windows · built in<br>Watch and control your whole PC: live graphs, full specs, limits, internet blocks, scripts and automations per program. Part of tuxhub since 0.18.0 (formerly the tool Systems); it opens at the top left of the sidebar.</td>
  </tr>
  <tr>
    <td width="46%"><a href="https://github.com/SirSnolte/tuxhub-push-to-mute"><img src="https://raw.githubusercontent.com/SirSnolte/tuxhub-push-to-mute/HEAD/assets/readme/hero.svg" alt="Push-to-Mute"></a></td>
    <td valign="middle"><b><a href="https://github.com/SirSnolte/tuxhub-push-to-mute">Push-to-Mute</a></b> · Linux<br>Mutes Discord, TeamSpeak and other voice chats while you talk in game with push-to-talk.</td>
  </tr>
  <tr>
    <td width="46%"><a href="https://github.com/SirSnolte/tuxhub-autoclicker"><img src="https://raw.githubusercontent.com/SirSnolte/tuxhub-autoclicker/HEAD/assets/readme/hero.svg" alt="Autoclicker"></a></td>
    <td valign="middle"><b><a href="https://github.com/SirSnolte/tuxhub-autoclicker">Autoclicker</a></b> · Linux<br>Clicks and keyboard and mouse macros, on Wayland and X11.</td>
  </tr>
  <tr>
    <td width="46%"><a href="https://github.com/SirSnolte/tuxhub-always-online"><img src="https://raw.githubusercontent.com/SirSnolte/tuxhub-always-online/HEAD/assets/readme/hero.svg" alt="Always Online"></a></td>
    <td valign="middle"><b><a href="https://github.com/SirSnolte/tuxhub-always-online">Always Online</a></b> · Linux<br>Keeps Discord, Steam and other apps from setting you to away while you are at the computer.</td>
  </tr>
</table>

Each tool in the store also works on its own, without tuxhub.

## 📥 Download

<table>
  <tr>
    <th>System</th><th>Package</th><th></th>
  </tr>
  <tr>
    <td>🪟 <b>Windows 10, 11</b></td>
    <td><code>tuxhub_*_x64-setup.exe</code></td>
    <td rowspan="4" align="center">
      <a href="https://github.com/SirSnolte/tuxhub/releases/latest"><img src="https://img.shields.io/badge/Download-latest%20release-36a466?style=for-the-badge&labelColor=15181d" alt="Download the latest release"></a>
    </td>
  </tr>
  <tr><td>🐧 <b>Fedora, openSUSE</b></td><td><code>.rpm</code></td></tr>
  <tr><td>🐧 <b>Debian, Ubuntu, Linux Mint</b></td><td><code>.deb</code></td></tr>
  <tr><td>🐧 <b>Other distributions</b></td><td><code>.AppImage</code></td></tr>
</table>

```bash
sudo dnf install ./tuxhub-*.x86_64.rpm      # Fedora
sudo apt install ./tuxhub_*_amd64.deb       # Debian, Ubuntu
```

**Windows:** run the setup program. It installs tuxhub for your user account
without administrator rights. The installer is not code-signed yet, so
Windows SmartScreen asks once: choose *More info*, then *Run anyway*.

From then on tuxhub updates itself. Installing an update of the `.rpm` or
`.deb` package asks for your password once, as for any system package.

Every password prompt says what it is for: right before it appears, tuxhub
names the task in one sentence ("Your system will ask for your password to
install tuxhub 0.17.0."), and the system's own window shows a short title
such as *Remove apps* instead of a raw command. Closing the
prompt changes nothing and is not reported as an error.

<details>
<summary><b>Optional dependencies on Linux</b></summary>

| Feature | Requirement |
|---|---|
| Running applications inside tuxhub | `xpra` (in the repositories of all major distributions) |
| Installing Flatpak applications | `flatpak` |
| Installing distribution packages | `pkexec` (polkit) and dnf, zypper or apt |
| Global hotkeys | A desktop that implements the GlobalShortcuts portal, such as KDE Plasma or GNOME 48 and later |

</details>

## ✨ Features

- **System as the start page:** at the top left of the sidebar. It shows
  live graphs and full specs, cleans up the drive, sets fan curves, limits
  programs or blocks their internet access and runs automations when a
  program starts. It comes with every package of tuxhub; its background
  service keeps working while tuxhub is closed.
- **All your programs in one place:** *System → Programs* lists every
  installed app, the tuxhub tools on top and the others grouped by area
  (gaming tools, games, communication, media, office, graphics, tools,
  development, system). Open, update, move and uninstall them there, see what
  runs now with its load, close it, or clean up the computer. Start menu
  entries of one program, such as LibreOffice or Wine, show as one family.
- **A store for the rest:** it offers the curated tuxhub tools that are not
  installed yet. Apps already on the computer are never installed a second
  time.
- **Your sidebar:** drag any app into the sidebar and reorder it there, with
  undo. Without a mouse: the pin button, the `P` key and `Alt`+arrow keys.
- **Updates for everything:** tuxhub tools, every Flatpak and every
  distribution package of the start menu, with one password prompt for all
  packages.
- **Run inside tuxhub:** on Linux, standalone applications can run on a
  virtual display and appear inside the tuxhub window. A separate window is
  always available, and on Windows apps always run in their own window.
- **Menus of their own for apps that only share a socket:** for the flip
  clock [Fliq](https://github.com/Dav1d-Fn/Fliq-Desktop-Flipclock), tuxhub
  brings Fliq's whole layout editor (blocks, styles, groups, drag and drop,
  calendars, saved layouts) in tuxhub's design.
- **Backup and restore:** one encrypted file holds tuxhub, its tools and the
  apps of your sidebar with their settings. Drop it on a fresh tuxhub, enter
  the password, untick what should not come back, and everything is
  installed and set up again, from Linux to Windows where possible.
  Scheduled backups go to a folder of your choice (USB stick, NAS, synced
  folder).
- **Tray, autostart and close-to-tray**, so hotkeys keep working when the
  window is closed.
- English and German user interface.

## 🖼️ Screenshots

<table>
  <tr>
    <td colspan="2"><img src="assets/readme/workshop.png" alt="The store with tuxhub tools and their integration level"></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/tool.png" alt="The page of an app with its tabs and the button to start it inside tuxhub"></td>
    <td width="50%"><img src="assets/readme/settings.png" alt="Settings with the tabs General, Backup, Hotkeys and Developer"></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><sub>Store · Tool page · Settings (tuxhub 0.14.0 on Windows 11)</sub></td>
  </tr>
</table>

## ⚙️ How it works

```mermaid
flowchart TB
    R["Store index"] --> H((tuxhub))
    S["Official sources"] --> H
    H -->|install, update, launch| T["Your tools"]
    T <-.->|live interface| H
    H --> U["Native settings, hotkeys, tray"]
```

The **store index** ([`registry/index.json`](registry/index.json)) names each tool and its **official source**: GitHub releases, Flathub, dnf or apt, or a Windows setup program. Tools that speak the **live interface** (one JSON object per line over a Unix socket or a Windows named pipe) get a native settings page, hotkeys and tray actions in tuxhub.

<details>
<summary><b>The main page in detail</b></summary>

The tuxhub logo opens the main page. It reads the start menu and the local
AppStream data and needs no network, except for the catalog and the update
check.

- **Toolbar:** search by name, description, package, Flatpak ID, source or
  area (`/` or any letter starts it, `Enter` opens the first result); a
  filter for apps in the sidebar, running apps, updates and the three
  integration levels; tiles or a list with details; sorting by area, name,
  integration or source. The view and the folded areas are remembered.
- **Areas:** each app gets an area from its desktop entry; the details let
  you choose another one. Game shortcuts of Steam, Heroic and Lutris are
  listed under Games and are started, updated and uninstalled through their
  store only.
- **Details** open in a drawer: open, update, sidebar, the members of a
  family, the integration level (own window, inside tuxhub, tuxhub menu),
  where an app runs, its area, source and ID, and uninstall.
- **Multiple apps:** `Ctrl`+click selects; selected apps are dragged,
  pinned, updated or uninstalled together.
- **Running instances:** if an app already runs outside tuxhub, starting it
  inside tuxhub asks first, then quits the running instance and starts it in
  the hub. When tuxhub cannot tell whether an app runs (it starts through a
  script or a shared launcher such as a shell), it opens in its own window.
  tuxhub never starts a second instance.
- **Updates:** Flatpaks are updated with `flatpak update` from the remote
  they came from, packages with one password prompt for all of them.
  Running apps are quit after one question and started again. AppImages and
  other programs update themselves. On Debian-based systems packages are
  updated with your package manager.
- **Uninstall:** Flatpaks with `flatpak uninstall` (keeping their data if you
  like), packages with `dnf remove` after a preview of every package that
  would go with them. Packages of the system or the desktop, the ones dnf
  protects and removals of more than 25 packages are refused, and the
  preview is checked again right before removing. AppImages are removed only
  inside your home folder; scripts and web apps are not removed.

</details>

## 💾 Backup and restore

**Settings → Backup** sets the folder, the schedule (off, daily or weekly)
and the password. The password stays in the system keyring (Secret Service
on Linux, Credential Manager on Windows) and is needed to open a backup:
keep it in your password manager, it cannot be reset.

- **Back up now** shows every app, tool and settings group with its size.
  Scheduled backups end in `-auto`; of these, 7 daily, 4 weekly and 6 monthly
  stay. Manual backups are never deleted.
- **Restore:** drop a `.tuxhub-backup` file on the window, or choose
  *Restore from backup* on the first start. The preview shows what will be
  installed, what is already there and what is not available on this system.
  Before anything changes, tuxhub saves the current state as a backup ending
  in `-before-restore`; restoring that one undoes the restore.
- **What is in it:** the hub's settings and sidebar, the tools' own backups,
  the settings of Flatpaks and of the apps tuxhub knows
  ([`registry/backup.json`](registry/backup.json)), and folders you add on an
  app's page. Games, caches and downloads are not. Added folders must be
  visible folders in your home folder, and their files come back without the
  executable bit.
- **Only restore your own backups.** A tool's backup can hold scripts and
  automations, and they are active after the restore.

The file is an [age](https://age-encryption.org) archive (passphrase) with a
tar.gz inside, so it opens without tuxhub too:

```bash
rage -d tuxhub-backup-2026-12-06-2000-pc.tuxhub-backup | tar xz
```

## 🧑‍💻 For app developers

tuxhub is meant to be the place where gaming software feels at home. Any
application can appear in the store, and with a few lines of code it can
do much more than start and stop:

- **Live settings:** a running application describes its settings and
  actions over a local socket. tuxhub shows them as a native settings page,
  in its own design, in English and German, and every change takes effect
  immediately. Tabs with icons, presets with color swatches, fields that
  appear only when they matter, a folded "Advanced" part and a reset per
  field are all part of the description.
- **Update-proof:** the application describes its settings itself, at
  runtime. When you add, rename or remove a setting in a new release, the
  page in tuxhub follows without any change on our side.
- **No dependencies:** one JSON object per line on a Unix socket (on
  Windows a named pipe). Any language can implement it; the
  [developer documentation](docs/tool-development.md#live-interface-level-3)
  contains the full protocol and a reference application.

**Getting into tuxhub:**

1. Implement the live interface (protocol 1) in your application, or we
   propose it to you as a pull request.
2. You or we open a pull request that adds the store entry: source
   (GitHub release, distribution package or Flathub), icon, description and
   `"live": true`.
3. We review the entry and test it with the current release of your
   application. From then on, every release is picked up automatically.

The live interface is available from tuxhub 0.5.0, its optional additions
(protocol 1.1) from tuxhub 0.6.0.

<details>
<summary><b>Store entry format</b></summary>

The store index is [`registry/index.json`](registry/index.json). Entries
are reviewed before they are added. Third-party tools are developed by their
respective authors; tuxhub installs them only from their official sources and
does not modify them.

Each entry names the systems it runs on in `platforms` (`"linux"`,
`"windows"`; Linux when missing). `source` is the source older tuxhub
versions read; `sources` and `manifests` add a source and a manifest for a
single system:

```json
{
  "id": "fliq",
  "platforms": ["linux", "windows"],
  "source": { "type": "system-package", "package": "fliq", "rpm": "*.x86_64.rpm", "command": "/usr/bin/desktop-flipclock" },
  "sources": { "windows": { "type": "github-release", "asset": "*_x64-setup.exe" } },
  "manifest": { "embed": false, "live": true },
  "manifests": { "windows": { "embed": false } }
}
```

Proposals for new entries are welcome as issues. Please include the
repository, the source (GitHub release or Flathub) and a short description.

</details>

## 🛠️ Building from source

Requirements: Rust (stable), Node.js 20 or later, and on Linux the WebKitGTK
development files. On Windows, Rust needs the Microsoft C++ Build Tools;
WebView2 is part of Windows 10 and 11.

```bash
# Fedora
sudo dnf install webkit2gtk4.1-devel gtk3-devel libappindicator-gtk3-devel librsvg2-devel
# Debian, Ubuntu
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev
```

```bash
npm ci
npm run tauri dev      # development build with live reload, System included
npm run package        # release build and packages, System included
```

System lives in [`systems/`](systems/) as its own crate of the cargo
workspace (`tuxhub-systems`). `npm run package` builds it with the profile
`systems` and bundles it through `src-tauri/tauri.systems.conf.json`; on
Windows use `src-tauri/tauri.systems.windows.conf.json` after
`systems/scripts/stage-windows.sh`.

Tests and checks:

```bash
cargo test -p tuxhub
cargo test -p tuxhub-systems -- --test-threads=1
cargo clippy --all-targets -- -D warnings
npm run check && npm test
```

## 🔒 Security

Tools installed through tuxhub run with the permissions of your user account,
like any other application.

tuxhub itself needs root only to install, update or remove packages. The
`.rpm` and `.deb` packages ship a polkit policy
(`/usr/share/polkit-1/actions/io.github.sirsnolte.tuxhub.policy`) with one
action per task, and for each task a small helper (`/usr/libexec/tuxhub/`,
on Debian `/usr/lib/tuxhub/`) that pkexec runs:

| Action | Helper | What it does |
|---|---|---|
| `io.github.sirsnolte.tuxhub.self-update` | `self-update` | installs a tuxhub update, only a newer version signed with the update key |
| `io.github.sirsnolte.tuxhub.packages-install` | `packages-install` | installs an app's package from the store |
| `io.github.sirsnolte.tuxhub.packages-update` | `packages-update` | installs updates of installed packages |
| `io.github.sirsnolte.tuxhub.packages-remove` | `packages-remove` | removes packages |
| `io.github.sirsnolte.tuxhub.restore-packages` | `restore-packages` | installs the packages of a backup from the repositories |

Each helper accepts only fixed words and package names, runs the package
manager by its full path and never passes an argument to a shell. Packages
arrive on standard input and are checked in a folder only root can read.
For a tuxhub update, root itself checks the signature with the small program
`tuxhub-verify` (`crates/verify`) and refuses anything not signed for a newer
tuxhub. App packages from the store carry no signature root could check; the
password prompt says so.
Every action requires an administrator's password each time. Without the
policy (AppImage, development build) tuxhub runs the package manager
through pkexec directly, with the same note in the app. The AppImage updates
itself as your user, without root.

System sets up its own helper for network rules and fans only when you ask
for it, with its own polkit actions below `/usr/local/libexec/tuxhub-systems`.
Removing the `.rpm` or `.deb` package of tuxhub removes that helper too
(updates keep it); with the AppImage, remove it in Settings › System first.
Settings and history of System stay in your home folder.

Please report vulnerabilities as described in [SECURITY.md](SECURITY.md).

## 🤝 Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## 📄 License

tuxhub is released under the [MIT License](LICENSE). Bundled third-party
components and their licenses are listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

<sub>Linux is a registered trademark of Linus Torvalds. Windows is a
trademark of Microsoft. All other product names are trademarks of their
respective owners. tuxhub is not affiliated with the projects listed in its
store.</sub>
