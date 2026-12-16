<p align="center">
  <img src="art/logo_wordmark.png" alt="NEONTOOLS" width="520" />
</p>

<p align="center"><b>One neon launcher for every Neon app: install, update, uninstall, start with Windows and arrange them on screen.</b><br/>
Windows 10/11.</p>

<p align="center"><img src="art/splash.png" alt="" width="860" /></p>

---

## Quick start

1. **Download** `NEONTOOLS_<version>_x64-setup.exe` from [Releases](../../releases/latest) and run it.
2. Open NEONTOOLS. It checks GitHub for the latest release of each Neon app.
3. Press **Install** on any app. NEONTOOLS downloads it and installs it **silently, right in its own window**: no installer pops up and there's nothing to click through. The app opens when it's done.

<p align="center"><img src="docs/img/neontools-apps.png" alt="The Apps tab: a row per app with Install, Open, Update, Uninstall and Start with Windows" width="980" /></p>
<p align="center"><sub>Shown with demo data.</sub></p>

## The apps

| App | What it does |
|---|---|
| [NEONCAP](https://github.com/ArshiaJahan/NeonCap) | Screen recorder: a region, a window or the whole screen, with system audio and mic |
| [NEONREMEMBER](https://github.com/ArshiaJahan/NeonRemember) | Clock, calendar, alarms, timers and always-on-top sticky notes |
| [NEONCLIPBOARD](https://github.com/ArshiaJahan/NeonClipboard) | The last 5 things you copied (text, images, files), one click away |
| [NEONTASKS](https://github.com/ArshiaJahan/NeonTasks) | Task manager: processes and where each came from, performance, startup, services, ports |
| [NEONWORKSPACE](https://github.com/ArshiaJahan/NeonWorkspaceManager) | Every project in one window: side-by-side panes, built-in editor, agent CLI and MCP |
| [NEONDISK](https://github.com/ArshiaJahan/NeonDisk) | Storage summary: biggest folders, apps and files, colour-coded |

## Apps tab

Each app has its own row, one under the other (the list scrolls if your window is short):

- **Install**: downloads the latest release and installs it in the background, with a progress bar in its row. The download's size and checksum are verified before it runs.
- **Open / Show**: starts the app, or brings it to the front if it's already running. A green **running** (or **in tray**) chip shows which apps are open.
- **Update**: appears when there's a newer version, or a newer build of the same version. A running app is closed for the update and reopened afterwards. **Update all** does every app at once.
- **Close**: quits a running app.
- **Uninstall**: press it, then **Confirm?**. The app is removed silently. Its own data (notes, settings, clipboard history) is kept, so reinstalling picks up where you left off.
- **Start with Windows**: switch each app on or off. NEONTOOLS changes the app's own setting too, so the two always agree.

Apps you installed earlier with their own installers show up as installed too. The silent installers add a desktop shortcut; NEONTOOLS removes it unless **Desktop shortcuts** is on. The Start menu entry always stays.

## Arrange tab

<p align="center"><img src="docs/img/neontools-arrange.png" alt="The Arrange tab: live screen map, panel spots, stack order and window layout buttons" width="980" /></p>
<p align="center"><sub>Shown with demo data.</sub></p>

- **Screen**: a live map of the Neon apps on the screen NEONTOOLS is on: the corner stack, edge panels, big windows and the free space the big windows may use.
- **Bottom-right stack**: the order of NEONREMEMBER and NEONCAP in the corner above the taskbar. Use ▲ ▼; the first one sits at the bottom.
- **NEONCAP**: in the corner stack, or on the left edge.
- **NEONCLIPBOARD**: docked right, left, top or bottom, or free to move.
- **Windows**: put NEONTASKS, NEONWORKSPACE or NEONDISK on the **left** or **right** half of the free space, or **fill** it. **Side by side** splits the free space between every open big window.

Every change applies the moment you click it. Running panels move live, with no restart, and panels that aren't running open in their new spot next time. Each panel shows whether it's running. (App builds from before live moves get restarted instead.) Big windows move straight away too.

## How it works with the apps

- **Releases** come from each app's public GitHub repo (`/releases/latest`), checked when NEONTOOLS opens and every 10 minutes after. No GitHub account is needed.
- **Installing** runs each app's own NSIS installer with `/S` (silent). They install per user to `%LOCALAPPDATA%\<APP>`, with no admin prompt.
- **Running apps** are found through NeonDock, the small shared file every Neon app writes so they can stay out of each other's way.
- **Start with Windows** uses the same sign-in entry the apps use themselves (`HKCU\…\Run`).
- Each app also works on its own. NEONTOOLS is optional.

Every app repo has a `neontools.json` manifest describing it; its format is in [`schemas/neontools-plugin.schema.json`](schemas/neontools-plugin.schema.json).

## Build from source

Needs Rust (stable), Node 18+ and the Tauri 2 prerequisites for Windows.

```
npm install
npm run tauri build
```

The installer lands in `src-tauri/target/release/bundle/nsis/`. Tests: `cargo test --lib` in `src-tauri`.

`neontools --cli status|install|update|uninstall|startup-on|startup-off <app>` runs the same operations without the window (use a debug build to see the output).

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
