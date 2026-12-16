//! NeonDock: shared docking between NeonTools windows.
//!
//! VENDORED: this file is identical in every NeonTools app. Change it in one place and copy it to
//! the others, bumping `PROTOCOL` only when the JSON format changes.
//!
//! Every running app publishes its main window to `<app data>/NeonTools/dock/<app>.json`
//! (rewritten on change, plus a heartbeat every 2 s) and reads the files of the others:
//! * **Corner panels** (NEONREMEMBER, NEONCAP) stack upward in the bottom-right corner above the
//!   taskbar, oldest at the bottom (`corner_slot()`).
//! * **Edge panels** (NEONCLIPBOARD) stack along a screen edge, oldest outermost, inside the corner
//!   stack. `offset()` says how far in from the edge a panel must sit so nothing overlaps.
//!   A popup panel (NEONCLIPBOARD while not pinned) always goes innermost and reserves nothing.
//! * **Windows** (NEONWORKSPACE, NEONTASKS, NEONDISK) make room: they are kept out of the space the
//!   docked panels reserve, "maximize" fills only the free area, and they snap to other Neon windows.
//! * **Float** windows (NEONCLIPBOARD set to move freely) only snap.
//!
//! * **Live commands**: NEONTOOLS can drop `<app>.cmd` (JSON) into the dock folder. The app picks it
//!   up on its next tick, deletes it, applies `started` (its place in the corner stack: lower = nearer
//!   the bottom), hands `set` to its `on_command` handler, then re-places itself. No restart needed.
//!
//! All coordinates are physical pixels.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewWindow, WindowEvent};

pub const PROTOCOL: u32 = 1;
const TICK_MS: u64 = 400;
const HEARTBEAT_MS: u64 = 2000;
const STALE_MS: u64 = 6500;
const SNAP_PX: f64 = 22.0;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
    /// Bottom-right corner, just above the taskbar: panels stack upward, oldest at the bottom,
    /// wrapping into a new column to the left when a column is full.
    Corner,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Edge,
    Window,
    Float,
}

/// One app's published state. `monitor` is the full monitor rect, used as the monitor's identity.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Entry {
    pub v: u32,
    pub app: String,
    pub pid: u32,
    pub started: u64,
    pub kind: Kind,
    pub edge: Option<Edge>,
    pub popup: bool,
    pub visible: bool,
    pub monitor: [i32; 4],
    pub rect: [i32; 4],
    #[serde(default)]
    pub updated: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

struct State {
    app: &'static str,
    label: &'static str,
    kind: Kind,
    edge: Option<Edge>,
    popup: bool,
    started: u64,
    others: Vec<Entry>,
    sig: String,
    last_body: String,
    last_write: u64,
    maxed: bool,
    restore: Option<[i32; 4]>,
    /// the size a big window had before docked panels squeezed it (given back when room returns)
    natural: Option<[i32; 4]>,
    moved_at: u64,
    self_set: Option<(i32, i32)>,
    on_change: Option<fn(&AppHandle)>,
}

fn st() -> &'static Mutex<Option<State>> {
    static S: OnceLock<Mutex<Option<State>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

static ON_COMMAND: OnceLock<fn(&AppHandle, &serde_json::Value)> = OnceLock::new();

/// Handle live commands from NEONTOOLS: `f` gets the command's `set` object (app-specific keys).
pub fn on_command(f: fn(&AppHandle, &serde_json::Value)) {
    let _ = ON_COMMAND.set(f);
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("NEONDOCK_DIR") {
        return PathBuf::from(d);
    }
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"));
    base.unwrap_or_else(std::env::temp_dir).join("NeonTools").join("dock")
}

/// Start docking for this app's main window.
/// `on_change` runs (on the dock thread) whenever another app's edge panel appears, moves, resizes
/// or disappears; edge apps re-run their own placement there (using `offset`).
pub fn start(app: &AppHandle, id: &'static str, label: &'static str, kind: Kind, edge: Option<Edge>, on_change: Option<fn(&AppHandle)>) {
    *st().lock().unwrap() = Some(State {
        app: id,
        label,
        kind,
        edge,
        popup: false,
        started: now_ms(),
        others: vec![],
        sig: String::new(),
        last_body: String::new(),
        last_write: 0,
        maxed: false,
        restore: None,
        natural: None,
        moved_at: 0,
        self_set: None,
        on_change,
    });
    let _ = std::fs::create_dir_all(dir());
    if let Some(w) = app.get_webview_window(label) {
        w.on_window_event(|ev| {
            if let WindowEvent::Moved(p) = ev {
                let mut g = st().lock().unwrap();
                if let Some(s) = g.as_mut() {
                    if s.self_set == Some((p.x, p.y)) {
                        s.self_set = None;
                    } else if s.kind != Kind::Edge {
                        s.moved_at = now_ms();
                        s.maxed = false;
                        s.natural = None;
                    }
                }
            }
        });
    }
    // read the others once right away, so the first placement already knows about them
    refresh_others();
    let h = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(TICK_MS));
        tick(&h);
    });
}

/// Change how this app docks (NEONCLIPBOARD: anchor edge, floating, pinned or popup).
pub fn set_mode(kind: Kind, edge: Option<Edge>, popup: bool) {
    if let Some(s) = st().lock().unwrap().as_mut() {
        s.kind = kind;
        s.edge = edge;
        s.popup = popup;
        s.last_body.clear();
    }
}

/// Remove this app's entry (call when quitting); stale entries also expire on their own.
pub fn shutdown() {
    let id = st().lock().unwrap().as_ref().map(|s| s.app);
    if let Some(id) = id {
        let _ = std::fs::remove_file(dir().join(format!("{id}.json")));
    }
}

/// Full rect and work area of the monitor a window is on (physical px).
pub fn monitor_of(w: &WebviewWindow) -> Option<([i32; 4], [i32; 4])> {
    let m = w.current_monitor().ok().flatten().or_else(|| w.primary_monitor().ok().flatten())?;
    let (p, s, wa) = (m.position(), m.size(), m.work_area());
    Some(([p.x, p.y, s.width as i32, s.height as i32], [wa.position.x, wa.position.y, wa.size.width as i32, wa.size.height as i32]))
}

fn thickness(e: &Entry, edge: Edge) -> i32 {
    match edge {
        Edge::Left | Edge::Right | Edge::Corner => e.rect[2],
        Edge::Top | Edge::Bottom => e.rect[3],
    }
}

type Key = (u8, u64, String);

/// Lay corner panels out from the bottom-right of `work`, in order: [x, y, w, h] each.
/// Each panel is (w, h, min_h): when the room left above the stack is less than h but at least
/// min_h, the panel shrinks to fit instead of starting a new column.
fn corner_layout(sizes: &[(i32, i32, i32)], work: [i32; 4]) -> Vec<[i32; 4]> {
    let (right, bottom, top) = (work[0] + work[2], work[1] + work[3], work[1]);
    let (mut col_right, mut y, mut col_w) = (right, bottom, 0);
    let mut out = vec![];
    for &(w, h, min_h) in sizes {
        let mut h = h.min(work[3]);
        if y - h < top {
            if col_w > 0 && y - top >= min_h.min(h) {
                h = y - top;
            } else if col_w > 0 {
                col_right -= col_w;
                y = bottom;
                col_w = 0;
            }
        }
        out.push([col_right - w, y - h, w, h]);
        y -= h;
        col_w = col_w.max(w);
    }
    out
}

/// Visible corner panels on `monitor`, oldest first: (key, w, h, min_h, is_me). Other apps count
/// at their published size; mine is (w, h, min_h).
fn corner_items(s: &State, monitor: [i32; 4], me: Option<(i32, i32, i32)>) -> Vec<(Key, i32, i32, i32, bool)> {
    let mut v: Vec<(Key, i32, i32, i32, bool)> = s
        .others
        .iter()
        .filter(|e| e.visible && e.kind == Kind::Edge && e.edge == Some(Edge::Corner) && e.monitor == monitor)
        .map(|e| ((e.popup as u8, e.started, e.app.clone()), e.rect[2], e.rect[3], e.rect[3], false))
        .collect();
    if let Some((w, h, min_h)) = me {
        v.push(((s.popup as u8, s.started, s.app.to_string()), w, h, min_h, true));
    }
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// Where this app's corner panel goes: [x, y, height]. It wants w x h; if there is less room than
/// that above the panels opened before it, it may shrink down to `min_h` (pass h to never shrink).
pub fn corner_slot(monitor: [i32; 4], work: [i32; 4], w: i32, h: i32, min_h: i32) -> [i32; 3] {
    let g = st().lock().unwrap();
    let Some(s) = g.as_ref() else { return [work[0] + work[2] - w, work[1] + work[3] - h, h] };
    let items = corner_items(s, monitor, Some((w, h, min_h)));
    let rects = corner_layout(&items.iter().map(|i| (i.1, i.2, i.3)).collect::<Vec<_>>(), work);
    let i = items.iter().position(|i| i.4).unwrap_or(0);
    [rects[i][0], rects[i][1], rects[i][3]]
}

/// How wide the other apps' corner stack is (all its columns together).
fn corner_extent(s: &State, monitor: [i32; 4], work: [i32; 4]) -> i32 {
    let items = corner_items(s, monitor, None);
    let rects = corner_layout(&items.iter().map(|i| (i.1, i.2, i.3)).collect::<Vec<_>>(), work);
    rects.iter().map(|r| work[0] + work[2] - r[0]).max().unwrap_or(0)
}

/// How many px in from `edge` this app's panel must sit on `monitor`: the total thickness of the
/// edge panels that are further out (opened earlier; popups always innermost).
/// Panels docked to the right edge also sit inside the bottom-right corner stack.
pub fn offset(edge: Edge, monitor: [i32; 4], work: [i32; 4]) -> i32 {
    let g = st().lock().unwrap();
    let Some(s) = g.as_ref() else { return 0 };
    let me = (s.popup as u8, s.started, s.app.to_string());
    let stacked: i32 = s
        .others
        .iter()
        .filter(|e| e.visible && e.kind == Kind::Edge && e.edge == Some(edge) && e.monitor == monitor)
        .filter(|e| (e.popup as u8, e.started, e.app.clone()) < me)
        .map(|e| thickness(e, edge))
        .sum();
    stacked + if edge == Edge::Right { corner_extent(s, monitor, work) } else { 0 }
}

/// Space the other apps' docked (non-popup) edge panels reserve on `monitor`.
pub fn reserved(monitor: [i32; 4], work: [i32; 4]) -> Insets {
    let g = st().lock().unwrap();
    let mut r = Insets::default();
    if let Some(s) = g.as_ref() {
        r.right += corner_extent(s, monitor, work);
        for e in s.others.iter().filter(|e| e.visible && e.kind == Kind::Edge && !e.popup && e.monitor == monitor) {
            match e.edge {
                Some(Edge::Left) => r.left += e.rect[2],
                Some(Edge::Right) => r.right += e.rect[2],
                Some(Edge::Top) => r.top += e.rect[3],
                Some(Edge::Bottom) => r.bottom += e.rect[3],
                Some(Edge::Corner) | None => {}
            }
        }
    }
    r
}

/// The free area of a monitor's work area once docked panels are taken out.
pub fn free_area(work: [i32; 4], r: Insets) -> [i32; 4] {
    [work[0] + r.left, work[1] + r.top, (work[2] - r.left - r.right).max(200), (work[3] - r.top - r.bottom).max(200)]
}

/// Other visible Neon windows (any kind) on a monitor: (app, rect).
pub fn neighbours(monitor: [i32; 4]) -> Vec<(String, [i32; 4])> {
    let g = st().lock().unwrap();
    g.as_ref().map(|s| s.others.iter().filter(|e| e.visible && e.monitor == monitor).map(|e| (e.app.clone(), e.rect)).collect()).unwrap_or_default()
}

fn rect_of(w: &WebviewWindow) -> Option<[i32; 4]> {
    let p = w.outer_position().ok()?;
    let s = w.outer_size().ok()?;
    Some([p.x, p.y, s.width as i32, s.height as i32])
}

fn place(w: &WebviewWindow, r: [i32; 4]) {
    if let Some(s) = st().lock().unwrap().as_mut() {
        s.self_set = Some((r[0], r[1]));
    }
    if w.outer_size().ok() != Some(PhysicalSize::new(r[2] as u32, r[3] as u32)) {
        let _ = w.set_size(PhysicalSize::new(r[2] as u32, r[3] as u32));
    }
    if w.outer_position().ok() != Some(PhysicalPosition::new(r[0], r[1])) {
        let _ = w.set_position(PhysicalPosition::new(r[0], r[1]));
    }
}

/// Move and size a panel to `r`, kept fully inside `work`, setting the position before the size
/// and checking the result: moving between monitors with different scaling can make Windows
/// resize the window after the move, which would leave part of it off-screen.
pub fn put(w: &WebviewWindow, r: [i32; 4], work: [i32; 4]) {
    let mut r = r;
    r[2] = r[2].clamp(1, work[2].max(1));
    r[3] = r[3].clamp(1, work[3].max(1));
    r[0] = r[0].clamp(work[0], work[0] + work[2] - r[2]);
    r[1] = r[1].clamp(work[1], work[1] + work[3] - r[3]);
    for _ in 0..3 {
        let pos_ok = w.outer_position().ok() == Some(PhysicalPosition::new(r[0], r[1]));
        let size_ok = w.outer_size().ok() == Some(PhysicalSize::new(r[2] as u32, r[3] as u32));
        if pos_ok && size_ok {
            return;
        }
        if !pos_ok {
            let _ = w.set_position(PhysicalPosition::new(r[0], r[1]));
        }
        if !size_ok {
            let _ = w.set_size(PhysicalSize::new(r[2] as u32, r[3] as u32));
        }
    }
}

/// Keep a big window out of the docked panels' space (it moves first, then shrinks if it must).
pub fn fit(w: &WebviewWindow) {
    if w.is_minimized().unwrap_or(false) || !w.is_visible().unwrap_or(false) {
        return;
    }
    let Some((mon, work)) = monitor_of(w) else { return };
    let res = reserved(mon, work);
    let free = free_area(work, res);
    let maxed = st().lock().unwrap().as_ref().map(|s| s.maxed).unwrap_or(false);
    if w.is_maximized().unwrap_or(false) {
        if res == Insets::default() {
            return;
        }
        // an OS-maximized window would sit under the panels: maximize into the free area instead
        if let Some(s) = st().lock().unwrap().as_mut() {
            s.maxed = true;
        }
        let _ = w.unmaximize();
        place(w, free);
        return;
    }
    if maxed {
        place(w, free);
        return;
    }
    let Some(r) = rect_of(w) else { return };
    // start from the size it had before panels squeezed it, so it grows back when they leave
    let natural = st().lock().unwrap().as_ref().and_then(|s| s.natural);
    let base = natural.unwrap_or(r);
    let mut n = base;
    let (fl, ft, fr, fb) = (free[0], free[1], free[0] + free[2], free[1] + free[3]);
    if n[2] > free[2] {
        n[2] = free[2];
    }
    if n[3] > free[3] && (res.top > 0 || res.bottom > 0) {
        n[3] = free[3];
    }
    if res.right > 0 && n[0] + n[2] > fr {
        n[0] = fr - n[2];
    }
    if res.left > 0 && n[0] < fl {
        n[0] = fl;
    }
    if res.bottom > 0 && n[1] + n[3] > fb {
        n[1] = fb - n[3];
    }
    if res.top > 0 && n[1] < ft {
        n[1] = ft;
    }
    if let Some(s) = st().lock().unwrap().as_mut() {
        s.natural = if n != base { Some(base) } else { None };
    }
    if n != r {
        place(w, n);
    }
}

/// The maximize button for big windows: fill the free area (or restore).
pub fn toggle_max(w: &WebviewWindow) {
    let Some((mon, work)) = monitor_of(w) else { return };
    let res = reserved(mon, work);
    let (maxed, restore) = st().lock().unwrap().as_ref().map(|s| (s.maxed, s.restore)).unwrap_or((false, None));
    if maxed || w.is_maximized().unwrap_or(false) {
        if w.is_maximized().unwrap_or(false) {
            let _ = w.unmaximize();
        }
        if let Some(s) = st().lock().unwrap().as_mut() {
            s.maxed = false;
        }
        if let Some(r) = restore {
            place(w, r);
        }
        return;
    }
    let cur = rect_of(w);
    if let Some(s) = st().lock().unwrap().as_mut() {
        s.restore = cur;
    }
    if res == Insets::default() {
        let _ = w.maximize();
    } else {
        if let Some(s) = st().lock().unwrap().as_mut() {
            s.maxed = true;
        }
        place(w, free_area(work, res));
    }
}

/// After a drag: snap edges to nearby Neon windows and to the free area's edges, then make room.
pub fn snap(w: &WebviewWindow) {
    let Some((mon, work)) = monitor_of(w) else { return };
    let Some(r) = rect_of(w) else { return };
    let scale = w.scale_factor().unwrap_or(1.0);
    let th = (SNAP_PX * scale) as i32;
    let free = free_area(work, reserved(mon, work));
    let (l, t, rr, b) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
    let mut xs: Vec<i32> = vec![free[0], free[0] + free[2] - r[2]];
    let mut ys: Vec<i32> = vec![free[1], free[1] + free[3] - r[3]];
    for (_, o) in neighbours(mon) {
        let (ol, ot, or, ob) = (o[0], o[1], o[0] + o[2], o[1] + o[3]);
        let v_overlap = t < ob && b > ot;
        let h_overlap = l < or && rr > ol;
        if v_overlap {
            xs.push(or); // my left edge to its right edge
            xs.push(ol - r[2]); // my right edge to its left edge
            ys.push(ot); // align tops when side by side
            ys.push(ob - r[3]);
        }
        if h_overlap {
            ys.push(ob);
            ys.push(ot - r[3]);
            xs.push(ol);
            xs.push(or - r[2]);
        }
    }
    let pick = |cur: i32, cands: &[i32]| cands.iter().copied().filter(|c| (c - cur).abs() <= th).min_by_key(|c| (c - cur).abs()).unwrap_or(cur);
    let n = [pick(l, &xs), pick(t, &ys), r[2], r[3]];
    if n != r {
        place(w, n);
    }
    fit(w);
}

fn refresh_others() {
    let (me, now) = match st().lock().unwrap().as_ref() {
        Some(s) => (s.app, now_ms()),
        None => return,
    };
    let mut others = vec![];
    if let Ok(rd) = std::fs::read_dir(dir()) {
        for f in rd.flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            if !name.ends_with(".json") || name == format!("{me}.json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(f.path()) else { continue };
            let Ok(e) = serde_json::from_str::<Entry>(&text) else { continue };
            if e.v == PROTOCOL && now.saturating_sub(e.updated) < STALE_MS {
                others.push(e);
            }
        }
    }
    others.sort_by(|a, b| a.app.cmp(&b.app));
    if let Some(s) = st().lock().unwrap().as_mut() {
        s.others = others;
    }
}

fn tick(app: &AppHandle) {
    let Some((id, label, kind, edge, popup, started)) = st().lock().unwrap().as_ref().map(|s| (s.app, s.label, s.kind, s.edge, s.popup, s.started)) else { return };
    let Some(w) = app.get_webview_window(label) else { return };

    // 0. a live command from NEONTOOLS?
    let cmd_path = dir().join(format!("{id}.cmd"));
    if let Ok(text) = std::fs::read_to_string(&cmd_path) {
        let _ = std::fs::remove_file(&cmd_path);
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if let (Some(n), Some(s)) = (v["started"].as_u64(), st().lock().unwrap().as_mut()) {
                s.started = n;
                s.last_body.clear();
            }
            if let Some(f) = ON_COMMAND.get() {
                f(app, &v["set"]);
            }
            let on_change = st().lock().unwrap().as_ref().and_then(|s| s.on_change);
            if let Some(f) = on_change {
                f(app);
            }
        }
        return; // publish the new place on the next tick
    }

    // 1. publish my window
    let visible = w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false);
    if let (Some(rect), Some((monitor, _))) = (rect_of(&w), monitor_of(&w)) {
        let e = Entry { v: PROTOCOL, app: id.into(), pid: std::process::id(), started, kind, edge, popup, visible, monitor, rect, updated: 0 };
        let body = serde_json::to_string(&e).unwrap_or_default();
        let now = now_ms();
        let due = st().lock().unwrap().as_ref().map(|s| s.last_body != body || now - s.last_write > HEARTBEAT_MS).unwrap_or(false);
        if due {
            let stamped = Entry { updated: now, ..e };
            let path = dir().join(format!("{id}.json"));
            let tmp = dir().join(format!("{id}.json.tmp"));
            if std::fs::write(&tmp, serde_json::to_string(&stamped).unwrap_or_default()).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
            if let Some(s) = st().lock().unwrap().as_mut() {
                s.last_body = body;
                s.last_write = now;
            }
        }
    }

    // 2. read the others; react when their edge panels change
    refresh_others();
    let (sig, changed, on_change) = {
        let g = st().lock().unwrap();
        let s = g.as_ref().unwrap();
        let sig: String = s
            .others
            .iter()
            .filter(|e| e.kind == Kind::Edge)
            .map(|e| format!("{}:{}:{:?}:{}:{}:{:?}:{:?};", e.app, e.started, e.edge, e.popup, e.visible, e.monitor, e.rect))
            .collect();
        (sig.clone(), sig != s.sig, s.on_change)
    };
    if changed {
        if let Some(s) = st().lock().unwrap().as_mut() {
            s.sig = sig;
        }
        if let Some(f) = on_change {
            f(app);
        }
        if kind == Kind::Window {
            fit(&w);
        }
    }

    // 3. finished dragging? snap (big and floating windows)
    let moved_at = st().lock().unwrap().as_ref().map(|s| s.moved_at).unwrap_or(0);
    if moved_at > 0 && now_ms() - moved_at > 350 && kind != Kind::Edge {
        if let Some(s) = st().lock().unwrap().as_mut() {
            s.moved_at = 0;
        }
        snap(&w);
    } else if kind == Kind::Window && visible && w.is_maximized().unwrap_or(false) {
        fit(&w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(app: &str, started: u64, edge: Edge, popup: bool, w: i32) -> Entry {
        Entry { v: PROTOCOL, app: app.into(), pid: 1, started, kind: Kind::Edge, edge: Some(edge), popup, visible: true, monitor: [0, 0, 1920, 1080], rect: [1920 - w, 200, w, 600], updated: now_ms() }
    }

    #[test]
    fn stacking_and_reservation() {
        *st().lock().unwrap() = Some(State { app: "neoncap", label: "main", kind: Kind::Edge, edge: Some(Edge::Right), popup: false, started: 200, others: vec![entry("neonremember", 100, Edge::Right, false, 120), entry("neonclipboard", 50, Edge::Right, true, 340), entry("late", 300, Edge::Right, false, 90)], sig: String::new(), last_body: String::new(), last_write: 0, maxed: false, restore: None, natural: None, moved_at: 0, self_set: None, on_change: None });
        let mon = [0, 0, 1920, 1080];
        let work = [0, 0, 1920, 1040];
        // only the older, non-popup panel is outside me
        assert_eq!(offset(Edge::Right, mon, work), 120);
        assert_eq!(offset(Edge::Left, mon, work), 0);
        assert_eq!(offset(Edge::Right, [1920, 0, 1920, 1080], work), 0);
        // popups reserve nothing
        assert_eq!(reserved(mon, work), Insets { left: 0, top: 0, right: 210, bottom: 0 });
        assert_eq!(free_area(work, reserved(mon, work)), [0, 0, 1710, 1040]);
        let e = entry("x", 1, Edge::Top, false, 10);
        let back: Entry = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn corner_stack() {
        let work = [0, 0, 1920, 1040];
        // oldest at the bottom, the next one on top of it, flush with the right edge
        let r = corner_layout(&[(130, 700, 700), (140, 300, 300)], work);
        assert_eq!(r[0], [1790, 340, 130, 700]);
        assert_eq!(r[1], [1780, 40, 140, 300]);
        // not quite enough room above: shrinks to fit when allowed...
        let r = corner_layout(&[(130, 700, 700), (140, 400, 250)], work);
        assert_eq!(r[1], [1780, 0, 140, 340]);
        // ...otherwise wraps into a new column to the left
        let r = corner_layout(&[(130, 700, 700), (140, 800, 800)], work);
        assert_eq!(r[1], [1650, 240, 140, 800]);
        let mk = |app: &str, started: u64, w: i32, h: i32| Entry { v: PROTOCOL, app: app.into(), pid: 1, started, kind: Kind::Edge, edge: Some(Edge::Corner), popup: false, visible: true, monitor: [0, 0, 1920, 1080], rect: [0, 0, w, h], updated: now_ms() };
        *st().lock().unwrap() = Some(State { app: "neoncap", label: "main", kind: Kind::Edge, edge: Some(Edge::Corner), popup: false, started: 200, others: vec![mk("neonremember", 100, 130, 700)], sig: String::new(), last_body: String::new(), last_write: 0, maxed: false, restore: None, natural: None, moved_at: 0, self_set: None, on_change: None });
        let mon = [0, 0, 1920, 1080];
        assert_eq!(corner_slot(mon, work, 140, 300, 300), [1780, 40, 300]);
        // the right-edge panels and big windows keep clear of the stack
        assert_eq!(reserved(mon, work).right, 130);
    }
}
