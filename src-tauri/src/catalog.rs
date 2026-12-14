//! The Neon apps NEONTOOLS knows about. Each one lives in its own public GitHub repo and ships a
//! Tauri NSIS installer (`<NAME>_<version>_x64-setup.exe`) on its latest release.

use serde::Serialize;

#[derive(Serialize, Clone, Copy, Debug)]
pub struct App {
    pub id: &'static str,
    /// Tauri productName: also the install folder, the uninstall key and the Run value name.
    pub name: &'static str,
    pub repo: &'static str,
    pub exe: &'static str,
    pub tagline: &'static str,
    /// "corner" (bottom-right stack), "edge" (docks to a screen edge) or "window" (big window).
    pub kind: &'static str,
    /// Uses tauri-plugin-autostart, which launches it with `--autostart` at sign-in.
    pub autostart_arg: bool,
}

pub const APPS: [App; 6] = [
    App {
        id: "neoncap",
        name: "NEONCAP",
        repo: "ArshiaJahan/NeonCap",
        exe: "neoncap.exe",
        tagline: "Screen recorder: a region, a window or the whole screen, with system audio and mic",
        kind: "corner",
        autostart_arg: false,
    },
    App {
        id: "neonremember",
        name: "NEONREMEMBER",
        repo: "ArshiaJahan/NeonRemember",
        exe: "neonremember.exe",
        tagline: "Clock, calendar, alarms, timers and always-on-top sticky notes",
        kind: "corner",
        autostart_arg: true,
    },
    App {
        id: "neonclipboard",
        name: "NEONCLIPBOARD",
        repo: "ArshiaJahan/NeonClipboard",
        exe: "neonclipboard.exe",
        tagline: "The last 5 things you copied (text, images, files), one click away",
        kind: "edge",
        autostart_arg: true,
    },
    App {
        id: "neontasks",
        name: "NEONTASKS",
        repo: "ArshiaJahan/NeonTasks",
        exe: "neontasks.exe",
        tagline: "Task manager: processes and where each came from, performance, startup, services, ports",
        kind: "window",
        autostart_arg: true,
    },
    App {
        id: "neonworkspace",
        name: "NEONWORKSPACE",
        repo: "ArshiaJahan/NeonWorkspaceManager",
        exe: "neonworkspacemanager.exe",
        tagline: "Every project in one window: side-by-side panes, built-in editor, agent CLI and MCP",
        kind: "window",
        autostart_arg: true,
    },
    App {
        id: "neondisk",
        name: "NEONDISK",
        repo: "ArshiaJahan/NeonDisk",
        exe: "neondisk.exe",
        tagline: "Storage summary: biggest folders, apps and files, colour-coded",
        kind: "window",
        autostart_arg: false,
    },
];

pub fn get(id: &str) -> Option<&'static App> {
    APPS.iter().find(|a| a.id == id)
}

/// "1.2.3" > "1.2.0"; non-numeric parts count as 0.
pub fn version_gt(a: &str, b: &str) -> bool {
    let p = |s: &str| -> Vec<u64> { s.trim_start_matches('v').split(['.', '-', '+']).take(3).map(|x| x.parse().unwrap_or(0)).collect() };
    let (a, b) = (p(a), p(b));
    for i in 0..3 {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(version_gt("1.0.0", "0.1.0"));
        assert!(version_gt("v1.10.0", "1.9.9"));
        assert!(!version_gt("1.0.0", "1.0.0"));
        assert!(!version_gt("0.9", "1.0.0"));
        assert_eq!(APPS.iter().filter(|a| a.kind == "corner").count(), 2);
    }
}
