//! Windows side of NEONTOOLS: installed apps (from their uninstall keys), silent install and
//! uninstall, the sign-in Run key, each app's own settings file, and moving/killing windows.

use crate::catalog::App;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[derive(Serialize, Clone, Debug)]
pub struct Installed {
    pub version: String,
    pub dir: String,
    pub exe: String,
    /// Unix seconds of the installed exe (NSIS keeps the build's timestamp).
    pub built: u64,
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

#[cfg(windows)]
pub fn installed(app: &App) -> Option<Installed> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey(format!(r"{UNINSTALL}\{}", app.name)).ok()?;
    let dir = unquote(&k.get_value::<String, _>("InstallLocation").ok()?);
    let bin: String = k.get_value("MainBinaryName").unwrap_or_else(|_| app.exe.to_string());
    let exe = Path::new(&dir).join(&bin);
    if !exe.exists() {
        return None;
    }
    let built = std::fs::metadata(&exe).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    Some(Installed { version: k.get_value("DisplayVersion").unwrap_or_default(), dir, exe: exe.to_string_lossy().into_owned(), built })
}
#[cfg(not(windows))]
pub fn installed(_app: &App) -> Option<Installed> {
    None
}

fn desktop_link(app: &App) -> Option<PathBuf> {
    dirs::desktop_dir().map(|d| d.join(format!("{}.lnk", app.name)))
}

/// Run the app's NSIS installer silently: no window, no questions. A running copy is closed by
/// the installer itself. Removes the desktop shortcut the silent installer adds, unless wanted
/// (or it was already there).
pub fn run_installer(app: &App, setup: &Path, keep_desktop_link: bool) -> Result<(), String> {
    let had_link = desktop_link(app).is_some_and(|p| p.exists());
    let mut c = Command::new(setup);
    c.arg("/S");
    #[cfg(windows)]
    c.creation_flags(CREATE_NO_WINDOW);
    let st = c.status().map_err(|e| format!("couldn't start the installer: {e}"))?;
    if !st.success() {
        return Err(format!("the installer stopped with code {}", st.code().unwrap_or(-1)));
    }
    if !keep_desktop_link && !had_link {
        if let Some(p) = desktop_link(app) {
            let _ = std::fs::remove_file(p);
        }
    }
    if installed(app).is_none() {
        return Err("the installer finished but the app isn't there".into());
    }
    Ok(())
}

/// Silent uninstall. The app's own data (settings, notes, history) is kept.
pub fn run_uninstaller(app: &App) -> Result<(), String> {
    let inst = installed(app).ok_or("not installed")?;
    let un = Path::new(&inst.dir).join("uninstall.exe");
    if !un.exists() {
        return Err("its uninstaller is missing".into());
    }
    // `_?=` keeps the NSIS uninstaller in place so we can wait for it to finish
    let mut c = Command::new(&un);
    c.arg("/S").arg(format!("_?={}", inst.dir));
    #[cfg(windows)]
    c.creation_flags(CREATE_NO_WINDOW);
    let st = c.status().map_err(|e| format!("couldn't start the uninstaller: {e}"))?;
    if !st.success() {
        return Err(format!("the uninstaller stopped with code {}", st.code().unwrap_or(-1)));
    }
    let _ = std::fs::remove_file(&un);
    let _ = std::fs::remove_dir(&inst.dir);
    set_run(app, None);
    Ok(())
}

pub fn launch(app: &App, args: &[&str]) -> Result<(), String> {
    let inst = installed(app).ok_or("not installed")?;
    Command::new(&inst.exe).args(args).current_dir(&inst.dir).spawn().map(|_| ()).map_err(|e| e.to_string())
}

// ───────────────────────── start with Windows ─────────────────────────

#[cfg(windows)]
pub fn run_enabled(app: &App) -> bool {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN).and_then(|k| k.get_value::<String, _>(app.name)).is_ok()
}
#[cfg(not(windows))]
pub fn run_enabled(_app: &App) -> bool {
    false
}

#[cfg(windows)]
fn set_run(app: &App, cmd: Option<String>) {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
    if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_SET_VALUE) {
        let _ = match cmd {
            Some(c) => k.set_value(app.name, &c),
            None => k.delete_value(app.name),
        };
    }
}
#[cfg(not(windows))]
fn set_run(_app: &App, _cmd: Option<String>) {}

fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(std::env::temp_dir)
}
/// An app's own data folder, honouring the same override variable the app itself reads.
fn app_dir(env: &str, name: &str) -> PathBuf {
    std::env::var_os(env).map(PathBuf::from).unwrap_or_else(|| data_dir().join(name))
}

/// Read-modify-write a JSON file atomically. `create`: start from `{}` when it doesn't exist
/// (only for apps whose settings accept missing fields).
fn edit_json(path: &Path, create: bool, f: impl FnOnce(&mut Value)) -> Result<(), String> {
    let mut v: Value = match std::fs::read_to_string(path) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", path.display()))?,
        Err(_) if create => Value::Object(Default::default()),
        Err(_) => return Ok(()),
    };
    if !v.is_object() {
        return Err(format!("{} isn't a settings object", path.display()));
    }
    f(&mut v);
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = path.with_extension("json.neontools");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn set_key(v: &mut Value, path: &[&str], val: Value) {
    let mut cur = v;
    for (i, k) in path.iter().enumerate() {
        if i == path.len() - 1 {
            cur[*k] = val;
            return;
        }
        if !cur[*k].is_object() {
            cur[*k] = Value::Object(Default::default());
        }
        cur = &mut cur[*k];
    }
}

/// Where each app keeps its own "start with Windows" choice, so the app agrees with the Run key
/// the next time it starts. (file, json path, create the file if missing)
fn autostart_setting(app: &App) -> Option<(PathBuf, &'static [&'static str], bool)> {
    match app.id {
        "neonremember" => Some((app_dir("NEONREMEMBER_DATA", "NeonRemember").join("data.json"), &["settings", "autostart"], true)),
        "neonclipboard" => Some((app_dir("NEONCLIP_DATA", "NeonClipboard").join("settings.json"), &["autostart"], true)),
        "neontasks" => Some((app_dir("NEONTASKS_DATA", "NeonTasks").join("settings.json"), &["autostart"], false)),
        "neonworkspace" => Some((app_dir("NEONWS_DATA", "NeonWorkspace").join("registry.json"), &["settings", "autostart"], false)),
        _ => None,
    }
}

pub fn set_startup(app: &App, on: bool) -> Result<(), String> {
    let inst = installed(app).ok_or("install it first")?;
    if let Some((file, path, create)) = autostart_setting(app) {
        // NEONWORKSPACE's settings need every field, so only touch an existing settings object
        let safe = !(app.id == "neonworkspace") || std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).is_some_and(|v| v["settings"].is_object());
        if safe {
            edit_json(&file, create, |v| set_key(v, path, Value::Bool(on)))?;
        }
    }
    let cmd = if app.autostart_arg { format!("\"{}\" --autostart", inst.exe) } else { format!("\"{}\"", inst.exe) };
    set_run(app, on.then_some(cmd));
    Ok(())
}

// ───────────────────────── panel placement (read at app start) ─────────────────────────

fn neoncap_settings() -> PathBuf {
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("NEONCAP").join("settings.json")
}
fn clipboard_settings() -> PathBuf {
    app_dir("NEONCLIP_DATA", "NeonClipboard").join("settings.json")
}
fn read_json(p: &Path) -> Value {
    std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

/// NEONCAP: true = bottom-right corner stack, false = left edge.
pub fn neoncap_right() -> bool {
    read_json(&neoncap_settings())["dock_right"].as_bool().unwrap_or(true)
}
pub fn set_neoncap_right(right: bool) -> Result<(), String> {
    edit_json(&neoncap_settings(), true, |v| v["dock_right"] = Value::Bool(right))
}
/// NEONCLIPBOARD: right | left | top | bottom | float
pub fn clipboard_anchor() -> String {
    read_json(&clipboard_settings())["anchor"].as_str().unwrap_or("right").to_string()
}
pub fn set_clipboard_anchor(a: &str) -> Result<(), String> {
    edit_json(&clipboard_settings(), true, |v| v["anchor"] = Value::String(a.into()))
}

// ───────────────────────── processes and windows ─────────────────────────

#[cfg(windows)]
pub fn kill(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE | 0x0010_0000 /* SYNCHRONIZE */, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = TerminateProcess(h, 0) != 0;
        WaitForSingleObject(h, 3000);
        CloseHandle(h);
        ok
    }
}
#[cfg(not(windows))]
pub fn kill(_pid: u32) -> bool {
    false
}

#[cfg(windows)]
pub fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(h);
        ok
    }
}
#[cfg(not(windows))]
pub fn pid_alive(_pid: u32) -> bool {
    true
}

/// Move the main (largest visible, unowned) top-level window of `pid` to `r` = [x, y, w, h]
/// (physical px), restoring it first if it's maximized or minimized.
#[cfg(windows)]
pub fn move_window(pid: u32, r: [i32; 4]) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    struct Find {
        pid: u32,
        best: HWND,
        area: i64,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> i32 {
        unsafe {
            let f = &mut *(lp as *mut Find);
            let mut p = 0u32;
            GetWindowThreadProcessId(h, &mut p);
            if p == f.pid && IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() {
                let mut rc: RECT = std::mem::zeroed();
                GetWindowRect(h, &mut rc);
                let a = (rc.right - rc.left) as i64 * (rc.bottom - rc.top) as i64;
                if a > f.area {
                    f.area = a;
                    f.best = h;
                }
            }
            1
        }
    }
    let mut f = Find { pid, best: std::ptr::null_mut(), area: 0 };
    unsafe {
        EnumWindows(Some(each), &mut f as *mut Find as LPARAM);
        if f.best.is_null() {
            return Err("its window is hidden".into());
        }
        if IsZoomed(f.best) != 0 || IsIconic(f.best) != 0 {
            ShowWindow(f.best, SW_RESTORE);
        }
        SetWindowPos(f.best, std::ptr::null_mut(), r[0], r[1], r[2], r[3], SWP_NOZORDER | SWP_NOACTIVATE);
    }
    Ok(())
}
#[cfg(not(windows))]
pub fn move_window(_pid: u32, _r: [i32; 4]) -> Result<(), String> {
    Err("Windows only".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn json_edits_keep_other_fields() {
        let d = std::env::temp_dir().join(format!("neontools-test-{}", std::process::id()));
        let f = d.join("data.json");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&f, r#"{"notes":[1,2],"settings":{"accent":"cyan","autostart":true}}"#).unwrap();
        edit_json(&f, false, |v| set_key(v, &["settings", "autostart"], Value::Bool(false))).unwrap();
        let v = read_json(&f);
        assert_eq!(v["settings"]["autostart"], Value::Bool(false));
        assert_eq!(v["settings"]["accent"], "cyan");
        assert_eq!(v["notes"][1], 2);
        // missing + create=false: untouched; create=true: made
        let g = d.join("missing.json");
        edit_json(&g, false, |v| v["a"] = Value::Bool(true)).unwrap();
        assert!(!g.exists());
        edit_json(&g, true, |v| set_key(v, &["settings", "autostart"], Value::Bool(false))).unwrap();
        assert_eq!(read_json(&g)["settings"]["autostart"], Value::Bool(false));
        let _ = std::fs::remove_dir_all(&d);
    }
}
