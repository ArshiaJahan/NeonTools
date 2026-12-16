//! Moving another application's windows on macOS.
//!
//! Windows has SetWindowPos, which any process may call on any window. macOS has no public
//! equivalent: the only supported way to place another app's window is the Accessibility API,
//! and the system gates it behind a permission the user grants per app in System Settings.
//!
//! So this module is two things: a thin binding to the handful of AX calls that do the work,
//! and an honest answer when the permission is missing, since that is the normal first run
//! rather than an error.
//!
//! Only ~6 C functions are needed, and the AX API has been stable for many releases, so they
//! are declared here rather than pulling in a binding crate for them.

use core_foundation::array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef};
use core_foundation::base::{CFRelease, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use std::ffi::c_void;

#[repr(C)]
struct AXUIElementOpaque(c_void);
type AXUIElementRef = *const AXUIElementOpaque;

/// 0 is kAXErrorSuccess; the rest are only reported, never matched on.
type AXError = i32;

const K_AX_VALUE_CGPOINT: u32 = 1;
const K_AX_VALUE_CGSIZE: u32 = 2;

// From AXError.h. Only the ones worth saying something specific about are named.
const AX_INVALID_ELEMENT: AXError = -25202;
const AX_CANNOT_COMPLETE: AXError = -25204;
const AX_ATTRIBUTE_UNSUPPORTED: AXError = -25205;
const AX_API_DISABLED: AXError = -25211;
const AX_NO_VALUE: AXError = -25212;

/// What to tell the user about an AX failure. The permission is the one that actually happens,
/// and it reads as "no windows" from the outside, so it has to be told apart by code.
fn ax_message(e: AXError) -> String {
    match e {
        AX_API_DISABLED => PERMISSION_HINT.into(),
        AX_ATTRIBUTE_UNSUPPORTED => "that app doesn't let its window be moved".into(),
        AX_CANNOT_COMPLETE => "that app didn't respond".into(),
        AX_INVALID_ELEMENT => "its window closed while it was being moved".into(),
        AX_NO_VALUE => "its window is hidden".into(),
        _ => format!("macOS refused to move the window (AX error {e})"),
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(element: AXUIElementRef, attribute: CFStringRef, value: *mut CFTypeRef) -> AXError;
    fn AXUIElementSetAttributeValue(element: AXUIElementRef, attribute: CFStringRef, value: CFTypeRef) -> AXError;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout: f32) -> AXError;
    fn AXValueCreate(value_type: u32, value_ptr: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, value_type: u32, value_ptr: *mut c_void) -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
}

pub const PERMISSION_HINT: &str = "NEONTOOLS needs Accessibility permission to move other apps' windows. \
System Settings › Privacy & Security › Accessibility, then switch NEONTOOLS on.";

/// Whether the user has granted Accessibility, without prompting.
pub fn trusted() -> bool {
    unsafe { AXIsProcessTrustedWithOptions(std::ptr::null()) }
}

/// Ask the system to show its "open System Settings" prompt. Returns whether permission was
/// already held: the prompt is asynchronous and the user answers it in their own time, so a
/// `false` here means "asked", not "refused".
pub fn request_trust() -> bool {
    let key = CFString::from_static_string("AXTrustedCheckOptionPrompt");
    let opts = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), CFBoolean::true_value().as_CFType())]);
    unsafe { AXIsProcessTrustedWithOptions(opts.as_concrete_TypeRef()) }
}

/// An owned CFTypeRef from a Copy call, released on drop.
struct Owned(CFTypeRef);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn attr(element: AXUIElementRef, name: &str) -> Result<Owned, AXError> {
    let key = CFString::new(name);
    let mut out: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(element, key.as_concrete_TypeRef(), &mut out) };
    match () {
        _ if err != 0 => Err(err),
        _ if out.is_null() => Err(AX_NO_VALUE),
        _ => Ok(Owned(out)),
    }
}

fn set_attr(element: AXUIElementRef, name: &str, value: CFTypeRef) -> AXError {
    let key = CFString::new(name);
    unsafe { AXUIElementSetAttributeValue(element, key.as_concrete_TypeRef(), value) }
}

fn set_bool(element: AXUIElementRef, name: &str, on: bool) {
    let v = if on { CFBoolean::true_value() } else { CFBoolean::false_value() };
    set_attr(element, name, v.as_CFTypeRef());
}

/// A window attribute that is a CFBoolean, e.g. AXMinimized. Absent reads as false, which is
/// right for both: a window that cannot say it is minimized is not minimized.
fn flag(window: AXUIElementRef, name: &str) -> bool {
    attr(window, name)
        .map(|v| unsafe { CFBoolean::wrap_under_get_rule(v.0 as _) }.into())
        .unwrap_or(false)
}

fn size_of(window: AXUIElementRef) -> Option<CGSize> {
    let v = attr(window, "AXSize").ok()?;
    let mut s = CGSize::default();
    unsafe { AXValueGetValue(v.0, K_AX_VALUE_CGSIZE, &mut s as *mut CGSize as *mut c_void) }.then_some(s)
}

/// Place the app's main window at `r` = [x, y, w, h] in **physical pixels**, matching the
/// Windows side; `scale` converts to the points the AX API speaks (2.0 on a Retina display,
/// where getting this wrong would place the window at twice the offset and twice the size).
pub fn move_window(pid: u32, r: [i32; 4], scale: f64) -> Result<(), String> {
    if !trusted() {
        return Err(PERMISSION_HINT.into());
    }
    let app = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app.is_null() {
        return Err("couldn't reach that app".into());
    }
    let app = Owned(app as CFTypeRef);
    let app_ref = app.0 as AXUIElementRef;
    // An app that has stopped answering must not take the hub down with it: the default here
    // is 6 seconds per call, and arranging touches several windows.
    unsafe { AXUIElementSetMessagingTimeout(app_ref, 2.0) };

    // A missing permission fails here, and looks exactly like "this app has no windows"
    // unless the error code is checked.
    let windows = attr(app_ref, "AXWindows").map_err(ax_message)?;
    let arr = windows.0 as CFArrayRef;
    let count = unsafe { CFArrayGetCount(arr) };

    // Same rule as the Windows side: the largest one, which is the document window rather than
    // a panel or inspector. Minimized windows report a stale size, so they are skipped.
    let mut best: Option<(AXUIElementRef, f64)> = None;
    for i in 0..count {
        let w = unsafe { CFArrayGetValueAtIndex(arr, i) } as AXUIElementRef;
        if w.is_null() || flag(w, "AXMinimized") {
            continue;
        }
        let area = size_of(w).map(|s| s.width * s.height).unwrap_or(0.0);
        if best.map(|(_, a)| area > a).unwrap_or(true) {
            best = Some((w, area));
        }
    }
    // Every window minimized: unminimize the first, so "tile" still does something sensible.
    let win = match best {
        Some((w, _)) => w,
        None if count > 0 => {
            let w = unsafe { CFArrayGetValueAtIndex(arr, 0) } as AXUIElementRef;
            set_bool(w, "AXMinimized", false);
            w
        }
        None => return Err("its window is hidden".into()),
    };

    // Full screen is its own Space, where a window cannot be placed at all; leaving it is the
    // macOS equivalent of the Windows side's restore-before-move.
    if flag(win, "AXFullScreen") {
        set_bool(win, "AXFullScreen", false);
        std::thread::sleep(std::time::Duration::from_millis(350));
    }

    let pos = CGPoint { x: r[0] as f64 / scale, y: r[1] as f64 / scale };
    let size = CGSize { width: r[2] as f64 / scale, height: r[3] as f64 / scale };

    // Size first, then position, then size again. A window with a minimum width can refuse the
    // size while the old position still sits where it was, and some apps clamp the size to the
    // display the window is currently on, so the second pass lands it once it has moved.
    let v_size = Owned(unsafe { AXValueCreate(K_AX_VALUE_CGSIZE, &size as *const CGSize as *const c_void) });
    let v_pos = Owned(unsafe { AXValueCreate(K_AX_VALUE_CGPOINT, &pos as *const CGPoint as *const c_void) });
    if v_size.0.is_null() || v_pos.0.is_null() {
        return Err("couldn't describe the new frame".into());
    }
    set_attr(win, "AXSize", v_size.0);
    let err = set_attr(win, "AXPosition", v_pos.0);
    set_attr(win, "AXSize", v_size.0);

    if err == 0 { Ok(()) } else { Err(ax_message(err)) }
}
