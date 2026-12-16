//! NEONTOOLS: installs, updates, uninstalls and arranges the Neon apps, all inside its own window.
//!
//! * Releases come from each app's public GitHub repo (`github.rs`); installs run the app's own
//!   NSIS installer silently (`system.rs`), so no installer window ever appears.
//! * "Running" comes from NeonDock: every Neon app publishes its window to the shared dock folder.
//! * Start-with-Windows is the HKCU Run value the apps' own autostart uses, kept in step with the
//!   app's own settings file.
//! * Arranging: panel spots live in the apps' own settings (read at start), so NEONTOOLS restarts
//!   a running panel to apply them; the bottom-right stack order is the order they start in. Big
//!   windows are moved directly, inside the space the docked panels leave free.

mod catalog;
mod github;
mod neondock;
mod system;

use catalog::{APPS, App};
use github::Release;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

const CHECK_EVERY: u64 = 10 * 60;

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct Record {
    asset_id: u64,
    version: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Prefs {
    /// What NEONTOOLS installed: lets it spot a rebuilt release with the same version number.
    records: HashMap<String, Record>,
    desktop_links: bool,
    /// Bottom-right stack, bottom first.
    stack: Vec<String>,
}
impl Default for Prefs {
    fn default() -> Self {
        Prefs { records: HashMap::new(), desktop_links: false, stack: vec!["neonremember".into(), "neoncap".into()] }
    }
}

#[derive(Serialize, Clone, Default)]
struct Busy {
    op: String,
    stage: String,
    got: u64,
    total: u64,
}

struct Hub {
    releases: HashMap<&'static str, Result<Release, String>>,
    checked: u64,
    checking: bool,
    busy: HashMap<&'static str, Busy>,
    prefs: Prefs,
    errors: HashMap<&'static str, String>,
}

fn hub() -> &'static Mutex<Hub> {
    static H: OnceLock<Mutex<Hub>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(Hub { releases: HashMap::new(), checked: 0, checking: false, busy: HashMap::new(), prefs: load_prefs(), errors: HashMap::new() }))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn data_dir() -> std::path::PathBuf {
    std::env::var_os("NEONTOOLS_DATA")
        .map(Into::into)
        .unwrap_or_else(|| dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("NeonTools"))
}
fn load_prefs() -> Prefs {
    std::fs::read_to_string(data_dir().join("hub.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}
fn save_prefs(p: &Prefs) {
    let d = data_dir();
    let _ = std::fs::create_dir_all(&d);
    let tmp = d.join("hub.json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec_pretty(p).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(tmp, d.join("hub.json"));
    }
}

// ───────────────────────── running apps (NeonDock) ─────────────────────────

fn dock_entries() -> Vec<neondock::Entry> {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let mut v = vec![];
    if let Ok(rd) = std::fs::read_dir(neondock::dir()) {
        for f in rd.flatten() {
            let Ok(t) = std::fs::read_to_string(f.path()) else { continue };
            let Ok(e) = serde_json::from_str::<neondock::Entry>(&t) else { continue };
            if ms.saturating_sub(e.updated) < 6500 && system::pid_alive(e.pid) {
                v.push(e);
            }
        }
    }
    v
}
fn entry_of(id: &str) -> Option<neondock::Entry> {
    dock_entries().into_iter().find(|e| e.app == id)
}

// ───────────────────────── status ─────────────────────────

#[derive(Serialize)]
struct AppStatus {
    #[serde(flatten)]
    app: App,
    installed: Option<system::Installed>,
    latest: Option<Release>,
    latest_error: Option<String>,
    update: bool,
    running: bool,
    visible: bool,
    startup: bool,
    busy: Option<Busy>,
    error: Option<String>,
}

#[derive(Serialize)]
struct Status {
    apps: Vec<AppStatus>,
    checked: u64,
    checking: bool,
    desktop_links: bool,
    stack: Vec<String>,
    cap_right: bool,
    clip_anchor: String,
}

fn needs_update(_app: &App, inst: &system::Installed, rel: &Release, rec: Option<&Record>) -> bool {
    if catalog::version_gt(&rel.version, &inst.version) {
        return true;
    }
    if catalog::version_gt(&inst.version, &rel.version) {
        return false;
    }
    match rec {
        Some(r) if r.version == inst.version => r.asset_id != rel.asset_id,
        // installed some other way: a release uploaded well after this build is a rebuild
        _ => rel.uploaded > inst.built + 30 * 60,
    }
}

fn status() -> Status {
    let entries = dock_entries();
    let h = hub().lock().unwrap();
    let apps = APPS
        .iter()
        .map(|a| {
            let installed = system::installed(a);
            let (latest, latest_error) = match h.releases.get(a.id) {
                Some(Ok(r)) => (Some(r.clone()), None),
                Some(Err(e)) => (None, Some(e.clone())),
                None => (None, None),
            };
            let update = match (&installed, &latest) {
                (Some(i), Some(r)) => needs_update(a, i, r, h.prefs.records.get(a.id)),
                _ => false,
            };
            let e = entries.iter().find(|e| e.app == a.id);
            AppStatus {
                app: *a,
                startup: installed.is_some() && system::run_enabled(a),
                installed,
                latest,
                latest_error,
                update,
                running: e.is_some(),
                visible: e.is_some_and(|e| e.visible),
                busy: h.busy.get(a.id).cloned(),
                error: h.errors.get(a.id).cloned(),
            }
        })
        .collect();
    Status {
        apps,
        checked: h.checked,
        checking: h.checking,
        desktop_links: h.prefs.desktop_links,
        stack: {
            // running corner apps in their real order (oldest start = bottom), then the rest
            let mut run: Vec<&neondock::Entry> = entries.iter().filter(|e| h.prefs.stack.contains(&e.app) && e.edge == Some(neondock::Edge::Corner)).collect();
            run.sort_by_key(|e| e.started);
            let mut v: Vec<String> = run.iter().map(|e| e.app.clone()).collect();
            let rest: Vec<String> = h.prefs.stack.iter().filter(|id| !v.contains(id)).cloned().collect();
            v.extend(rest);
            v
        },
        cap_right: system::neoncap_right(),
        clip_anchor: system::clipboard_anchor(),
    }
}

fn notify(app: &AppHandle) {
    let _ = app.emit("status", ());
}

/// Fetch every app's latest release in parallel (cached for 10 minutes unless forced).
fn check_releases(force: bool, app: Option<AppHandle>) {
    {
        let mut h = hub().lock().unwrap();
        if h.checking || (!force && now() - h.checked < CHECK_EVERY) {
            return;
        }
        h.checking = true;
    }
    if let Some(a) = &app {
        notify(a);
    }
    let handles: Vec<_> = APPS.iter().map(|a| std::thread::spawn(move || (a.id, github::latest(a.repo)))).collect();
    let results: Vec<_> = handles.into_iter().filter_map(|t| t.join().ok()).collect();
    {
        let mut h = hub().lock().unwrap();
        for (id, r) in results {
            // keep a good old answer over a transient error
            if r.is_ok() || !matches!(h.releases.get(id), Some(Ok(_))) {
                h.releases.insert(id, r);
            }
        }
        h.checked = now();
        h.checking = false;
    }
    if let Some(a) = &app {
        notify(a);
    }
}

// ───────────────────────── install / update / uninstall ─────────────────────────

fn set_busy(id: &'static str, b: Option<Busy>) {
    let mut h = hub().lock().unwrap();
    match b {
        Some(b) => {
            h.busy.insert(id, b);
        }
        None => {
            h.busy.remove(id);
        }
    }
}

fn progress(app: &Option<AppHandle>, id: &'static str, op: &str, stage: &str, got: u64, total: u64) {
    set_busy(id, Some(Busy { op: op.into(), stage: stage.into(), got, total }));
    if let Some(a) = app {
        let _ = a.emit("progress", serde_json::json!({ "id": id, "op": op, "stage": stage, "got": got, "total": total }));
    }
}

/// Download the latest installer and run it silently. Reopens the app if it was running (update)
/// or opens it after a first install.
fn install(a: &'static App, h: Option<AppHandle>) -> Result<(), String> {
    let was = system::installed(a);
    let op = if was.is_some() { "update" } else { "install" };
    progress(&h, a.id, op, "check", 0, 0);
    let rel = match hub().lock().unwrap().releases.get(a.id) {
        Some(Ok(r)) => Some(r.clone()),
        _ => None,
    };
    let rel = match rel {
        Some(r) => r,
        None => {
            let r = github::latest(a.repo)?;
            hub().lock().unwrap().releases.insert(a.id, Ok(r.clone()));
            r
        }
    };
    let dl = std::env::temp_dir().join("NeonTools");
    std::fs::create_dir_all(&dl).map_err(|e| e.to_string())?;
    let setup = dl.join(&rel.asset);
    github::download(&rel, &setup, |got, total| progress(&h, a.id, op, "download", got, total))?;
    let running = entry_of(a.id);
    progress(&h, a.id, op, "install", 0, 0);
    let keep_link = hub().lock().unwrap().prefs.desktop_links;
    let r = system::run_installer(a, &setup, keep_link);
    let _ = std::fs::remove_file(&setup);
    r?;
    {
        let mut hb = hub().lock().unwrap();
        let version = system::installed(a).map(|i| i.version).unwrap_or(rel.version.clone());
        hb.prefs.records.insert(a.id.into(), Record { asset_id: rel.asset_id, version });
        save_prefs(&hb.prefs);
    }
    if (was.is_none() || running.is_some()) && std::env::var_os("NEONTOOLS_NO_LAUNCH").is_none() {
        progress(&h, a.id, op, "open", 0, 0);
        std::thread::sleep(Duration::from_millis(400));
        let _ = system::launch(a, &[]);
    }
    Ok(())
}

fn uninstall(a: &'static App, h: Option<AppHandle>) -> Result<(), String> {
    progress(&h, a.id, "uninstall", "close", 0, 0);
    if let Some(e) = entry_of(a.id) {
        system::kill(e.pid);
        let _ = std::fs::remove_file(neondock::dir().join(format!("{}.json", a.id)));
    }
    progress(&h, a.id, "uninstall", "remove", 0, 0);
    system::run_uninstaller(a)?;
    let mut hb = hub().lock().unwrap();
    hb.prefs.records.remove(a.id);
    save_prefs(&hb.prefs);
    Ok(())
}

/// Run an operation on its own thread; one at a time per app, installers one at a time overall.
fn run_op(h: AppHandle, id: String, op: &'static str) -> Result<(), String> {
    let a = catalog::get(&id).ok_or("unknown app")?;
    {
        let mut hb = hub().lock().unwrap();
        if hb.busy.contains_key(a.id) {
            return Err("already working on it".into());
        }
        hb.errors.remove(a.id);
        hb.busy.insert(a.id, Busy { op: op.into(), stage: "queued".into(), got: 0, total: 0 });
    }
    notify(&h);
    std::thread::spawn(move || {
        static QUEUE: Mutex<()> = Mutex::new(());
        let _q = QUEUE.lock().unwrap();
        let r = if op == "uninstall" { uninstall(a, Some(h.clone())) } else { install(a, Some(h.clone())) };
        set_busy(a.id, None);
        if let Err(e) = r {
            hub().lock().unwrap().errors.insert(a.id, e);
        }
        notify(&h);
    });
    Ok(())
}

// ───────────────────────── arranging ─────────────────────────

/// Wait until `id` publishes a dock entry (it has placed itself), up to 10 s.
fn wait_for_entry(id: &str) {
    for _ in 0..50 {
        if entry_of(id).is_some() {
            std::thread::sleep(Duration::from_millis(600));
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn stop(id: &str) -> bool {
    match entry_of(id) {
        Some(e) => {
            system::kill(e.pid);
            let _ = std::fs::remove_file(neondock::dir().join(format!("{id}.json")));
            true
        }
        None => false,
    }
}

#[derive(Deserialize)]
struct Panels {
    cap_right: bool,
    clip_anchor: String,
    stack: Vec<String>,
}

/// Send a live command to a running app through the dock folder and wait (up to 2 s) for it to
/// pick it up. False when it didn't (an app build from before live commands): the caller restarts it.
fn send_command(id: &str, cmd: &serde_json::Value) -> bool {
    let dir = neondock::dir();
    let (tmp, path) = (dir.join(format!("{id}.cmd.tmp")), dir.join(format!("{id}.cmd")));
    if std::fs::write(&tmp, cmd.to_string()).is_err() || std::fs::rename(&tmp, &path).is_err() {
        return false;
    }
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(100));
        if !path.exists() {
            return true;
        }
    }
    let _ = std::fs::remove_file(&path);
    false
}

/// Save panel spots and the stack order and move the running panels right away. Settings files
/// are written too, so apps that aren't running open in the new spot. Apps too old for live
/// commands are restarted instead (corner apps bottom first).
fn apply_panels(p: Panels) -> Result<Vec<String>, String> {
    let stack: Vec<String> = p.stack.into_iter().filter(|s| catalog::get(s).is_some_and(|a| a.kind == "corner")).collect();
    if !["right", "left", "top", "bottom", "float"].contains(&p.clip_anchor.as_str()) {
        return Err("unknown spot".into());
    }
    let cap_changed = system::neoncap_right() != p.cap_right;
    let clip_changed = system::clipboard_anchor() != p.clip_anchor;
    system::set_neoncap_right(p.cap_right)?;
    system::set_clipboard_anchor(&p.clip_anchor)?;
    {
        let mut h = hub().lock().unwrap();
        h.prefs.stack = stack.clone();
        save_prefs(&h.prefs);
    }
    let entries = dock_entries();
    let running = |id: &str| entries.iter().find(|e| e.app == id);
    let mut cmds: Vec<(String, serde_json::Value)> = vec![];
    let mut add = |id: &str, key: &str, val: serde_json::Value| {
        if let Some(c) = cmds.iter_mut().find(|c| c.0 == id) {
            if key == "started" { c.1["started"] = val } else { c.1["set"][key] = val }
        } else {
            let mut v = serde_json::json!({ "set": {} });
            if key == "started" { v["started"] = val } else { v["set"][key] = val }
            cmds.push((id.to_string(), v));
        }
    };
    if cap_changed && running("neoncap").is_some() {
        add("neoncap", "dock_right", serde_json::Value::Bool(p.cap_right));
    }
    if clip_changed && running("neonclipboard").is_some() {
        add("neonclipboard", "anchor", serde_json::Value::String(p.clip_anchor.clone()));
    }
    // corner stack order: give the running corner apps start stamps in the chosen order
    let corner: Vec<&neondock::Entry> = stack
        .iter()
        .filter(|id| *id != "neoncap" || p.cap_right)
        .filter_map(|id| running(id))
        .collect();
    let mut current: Vec<&neondock::Entry> = corner.clone();
    current.sort_by_key(|e| e.started);
    if corner.len() > 1 && corner.iter().map(|e| &e.app).ne(current.iter().map(|e| &e.app)) {
        let base = current[0].started;
        for (i, e) in corner.iter().enumerate() {
            add(&e.app, "started", serde_json::Value::from(base + i as u64));
        }
    }
    let mut done = vec![];
    let mut restart = vec![];
    for (id, cmd) in &cmds {
        let name = catalog::get(id).map(|a| a.name).unwrap_or("?");
        if send_command(id, cmd) {
            done.push(format!("{name} moved"));
        } else {
            restart.push(id.clone());
        }
    }
    // fallback for older app builds: restart them (corner apps in stack order, bottom first)
    let mut order: Vec<String> = stack.iter().filter(|id| restart.contains(id)).cloned().collect();
    order.extend(restart.iter().filter(|id| !stack.contains(id)).cloned());
    for id in &order {
        stop(id);
    }
    for id in &order {
        if let Some(a) = catalog::get(id) {
            system::launch(a, &[])?;
            wait_for_entry(id);
            done.push(format!("{} restarted", a.name));
        }
    }
    Ok(done)
}

#[derive(Serialize)]
struct LayoutEntry {
    app: String,
    name: String,
    kind: neondock::Kind,
    edge: Option<neondock::Edge>,
    popup: bool,
    visible: bool,
    rect: [i32; 4],
}

#[derive(Serialize)]
struct Layout {
    monitor: [i32; 4],
    work: [i32; 4],
    free: [i32; 4],
    entries: Vec<LayoutEntry>,
}

fn screen(h: &AppHandle) -> Option<([i32; 4], [i32; 4])> {
    neondock::monitor_of(&h.get_webview_window("main")?)
}

/// The monitor NEONTOOLS is on, its free area and every Neon window on it.
fn layout(h: &AppHandle) -> Option<Layout> {
    let (monitor, work) = screen(h)?;
    let free = neondock::free_area(work, neondock::reserved(monitor, work));
    let entries = dock_entries()
        .into_iter()
        .filter(|e| e.monitor == monitor)
        .map(|e| LayoutEntry {
            name: catalog::get(&e.app).map(|a| a.name.to_string()).unwrap_or_else(|| e.app.to_uppercase()),
            app: e.app,
            kind: e.kind,
            edge: e.edge,
            popup: e.popup,
            visible: e.visible,
            rect: e.rect,
        })
        .collect();
    Some(Layout { monitor, work, free, entries })
}

/// Rects for `n` windows in the free area: "tile" (side by side), "fill", "left", "right".
fn tiles(mode: &str, n: usize, free: [i32; 4]) -> Vec<[i32; 4]> {
    let [x, y, w, h] = free;
    match mode {
        "fill" => vec![free; n],
        "left" => vec![[x, y, w / 2, h]; n],
        "right" => vec![[x + w / 2, y, w - w / 2, h]; n],
        _ => {
            let n = n.max(1) as i32;
            (0..n).map(|i| [x + w * i / n, y, w * (i + 1) / n - w * i / n, h]).collect()
        }
    }
}

fn arrange(h: &AppHandle, mode: &str, ids: Vec<String>) -> Result<usize, String> {
    let l = layout(h).ok_or("no screen")?;
    let targets: Vec<neondock::Entry> = dock_entries()
        .into_iter()
        .filter(|e| e.kind == neondock::Kind::Window && e.visible && e.monitor == l.monitor && (ids.is_empty() || ids.contains(&e.app)) && e.app != "neontools")
        .collect();
    if targets.is_empty() {
        return Err("open one of the big windows first (NEONTASKS, NEONWORKSPACE or NEONDISK)".into());
    }
    // catalogue order, so "side by side" is stable
    let mut targets = targets;
    targets.sort_by_key(|e| APPS.iter().position(|a| a.id == e.app).unwrap_or(99));
    let rects = tiles(mode, targets.len(), l.free);
    for (e, r) in targets.iter().zip(rects) {
        system::move_window(e.pid, r)?;
    }
    Ok(targets.len())
}

// ───────────────────────── commands ─────────────────────────

#[tauri::command(async)]
fn get_status() -> Status {
    status()
}

#[tauri::command(async)]
fn refresh(app: AppHandle, force: bool) {
    check_releases(force, Some(app));
}

#[tauri::command(async)]
fn install_app(app: AppHandle, id: String) -> Result<(), String> {
    run_op(app, id, "install")
}

#[tauri::command(async)]
fn uninstall_app(app: AppHandle, id: String) -> Result<(), String> {
    run_op(app, id, "uninstall")
}

#[tauri::command(async)]
fn open_app(id: String) -> Result<(), String> {
    let a = catalog::get(&id).ok_or("unknown app")?;
    system::launch(a, &[])
}

#[tauri::command(async)]
fn close_app(app: AppHandle, id: String) -> bool {
    let r = stop(&id);
    notify(&app);
    r
}

#[tauri::command(async)]
fn set_startup(app: AppHandle, id: String, on: bool) -> Result<(), String> {
    let a = catalog::get(&id).ok_or("unknown app")?;
    let r = system::set_startup(a, on);
    notify(&app);
    r
}

#[tauri::command(async)]
fn set_desktop_links(on: bool) {
    let mut h = hub().lock().unwrap();
    h.prefs.desktop_links = on;
    save_prefs(&h.prefs);
}

#[tauri::command(async)]
fn get_layout(app: AppHandle) -> Option<Layout> {
    layout(&app)
}

#[tauri::command(async)]
fn set_panels(app: AppHandle, panels: Panels) -> Result<Vec<String>, String> {
    let r = apply_panels(panels);
    notify(&app);
    r
}

#[tauri::command(async)]
fn arrange_windows(app: AppHandle, mode: String, ids: Vec<String>) -> Result<usize, String> {
    arrange(&app, &mode, ids)
}

#[tauri::command(async)]
fn open_url(url: String) {
    if url.starts_with("https://github.com/ArshiaJahan/") {
        let _ = tauri_plugin_opener::open_url(url, None::<&str>);
    }
}

#[tauri::command(async)]
fn toggle_max(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        neondock::toggle_max(&w);
    }
}

#[tauri::command(async)]
fn quit(app: AppHandle) {
    neondock::shutdown();
    app.exit(0);
}

/// `neontools --cli <status|install|uninstall|startup-on|startup-off> [id]` or `--cli panels <json>`: the same operations
/// without the window (for testing and scripting).
pub fn cli(args: &[String]) -> i32 {
    let cmd = args.first().map(String::as_str).unwrap_or("status");
    let one = |f: &dyn Fn(&'static App) -> Result<(), String>| -> i32 {
        let Some(a) = args.get(1).and_then(|id| catalog::get(id)) else {
            eprintln!("which app? {}", APPS.iter().map(|a| a.id).collect::<Vec<_>>().join(", "));
            return 2;
        };
        match f(a) {
            Ok(()) => {
                println!("ok");
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        }
    };
    match cmd {
        "install" | "update" => one(&|a| install(a, None)),
        "uninstall" => one(&|a| uninstall(a, None)),
        "startup-on" => one(&|a| system::set_startup(a, true)),
        "startup-off" => one(&|a| system::set_startup(a, false)),
        "panels" => match args.get(1).map(|j| serde_json::from_str::<Panels>(j)) {
            Some(Ok(p)) => match apply_panels(p) {
                Ok(done) => {
                    println!("{}", serde_json::to_string(&done).unwrap_or_default());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            },
            _ => {
                eprintln!(r#"usage: --cli panels '{{"cap_right":true,"clip_anchor":"right","stack":["neonremember","neoncap"]}}'"#);
                2
            }
        },
        _ => {
            check_releases(true, None);
            println!("{}", serde_json::to_string_pretty(&status()).unwrap_or_default());
            0
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            neondock::start(app.handle(), "neontools", "main", neondock::Kind::Window, None, None);
            // Dev/CI aid: NEONTOOLS_TEST=arrange:<mode> | panels:<json> runs one arrange step on
            // the real window, writes the layout before/after to NEONTOOLS_TEST_OUT and quits.
            if let Ok(t) = std::env::var("NEONTOOLS_TEST") {
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(4));
                    let before = serde_json::to_value(layout(&h)).unwrap_or_default();
                    let result = if let Some(m) = t.strip_prefix("arrange:") {
                        serde_json::to_value(arrange(&h, m, vec![])).unwrap_or_default()
                    } else if let Some(j) = t.strip_prefix("panels:") {
                        match serde_json::from_str::<Panels>(j) {
                            Ok(p) => serde_json::to_value(apply_panels(p)).unwrap_or_default(),
                            Err(e) => serde_json::Value::String(e.to_string()),
                        }
                    } else {
                        serde_json::Value::Null
                    };
                    std::thread::sleep(Duration::from_secs(3));
                    let after = serde_json::to_value(layout(&h)).unwrap_or_default();
                    if let Some(out) = std::env::var_os("NEONTOOLS_TEST_OUT") {
                        let _ = std::fs::write(out, serde_json::json!({ "before": before, "result": result, "after": after }).to_string());
                    }
                    neondock::shutdown();
                    h.exit(0);
                });
            }
            let h = app.handle().clone();
            std::thread::spawn(move || {
                check_releases(true, Some(h.clone()));
                loop {
                    std::thread::sleep(Duration::from_secs(60));
                    check_releases(false, Some(h.clone()));
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            refresh,
            install_app,
            uninstall_app,
            open_app,
            close_app,
            set_startup,
            set_desktop_links,
            get_layout,
            set_panels,
            arrange_windows,
            open_url,
            toggle_max,
            quit
        ])
        .run(tauri::generate_context!())
        .expect("error while running NEONTOOLS");
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rel(v: &str, id: u64, up: u64) -> Release {
        Release { tag: format!("v{v}"), version: v.into(), asset: String::new(), asset_id: id, size: 0, url: String::new(), uploaded: up, digest: None, page: String::new() }
    }
    fn inst(v: &str, built: u64) -> system::Installed {
        system::Installed { version: v.into(), dir: String::new(), exe: String::new(), built }
    }
    #[test]
    fn update_rules() {
        let a = &APPS[0];
        // newer version
        assert!(needs_update(a, &inst("0.1.0", 0), &rel("1.0.0", 1, 0), None));
        // same version, installed by us, same upload: no
        let r = Record { asset_id: 7, version: "1.0.0".into() };
        assert!(!needs_update(a, &inst("1.0.0", 0), &rel("1.0.0", 7, 9_999_999), Some(&r)));
        // same version, rebuilt release (new asset id): yes
        assert!(needs_update(a, &inst("1.0.0", 0), &rel("1.0.0", 8, 0), Some(&r)));
        // installed elsewhere: compare the build time with the upload time
        assert!(needs_update(a, &inst("1.0.0", 1000), &rel("1.0.0", 8, 1000 + 3 * 3600), None));
        assert!(!needs_update(a, &inst("1.0.0", 1000), &rel("1.0.0", 8, 1000 + 10 * 60), None));
        // a newer local build never asks to downgrade
        assert!(!needs_update(a, &inst("1.1.0", 0), &rel("1.0.0", 8, 99_999_999), None));
    }
    #[test]
    fn tiling() {
        let f = [0, 0, 1000, 800];
        assert_eq!(tiles("tile", 3, f), vec![[0, 0, 333, 800], [333, 0, 333, 800], [666, 0, 334, 800]]);
        assert_eq!(tiles("right", 1, f), vec![[500, 0, 500, 800]]);
        assert_eq!(tiles("fill", 1, f), vec![f]);
    }
}
