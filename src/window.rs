//! Moving and resizing the focused window through the Accessibility API.
//!
//! Requires the Accessibility permission (System Settings → Privacy &
//! Security → Accessibility) for the process (or the terminal running it).
use std::ffi::c_void;
use std::ptr::{self, NonNull};

use log::{debug, info, warn};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFRetained, CFString, CFType, CGPoint, CGSize,
};

use crate::snap::{self, Rect, Screen, SnapAction};

/// Whether this process is trusted for Accessibility.
pub fn is_trusted() -> bool {
    // SAFETY: no arguments.
    unsafe { objc2_application_services::AXIsProcessTrusted() }
}

/// Like [`is_trusted`], but asks macOS to show the permission prompt.
pub fn request_trust() -> bool {
    // SAFETY: the dictionary holds a CFString key and a CFBoolean value, as
    // AXIsProcessTrustedWithOptions expects.
    unsafe {
        let key: &CFString = objc2_application_services::kAXTrustedCheckOptionPrompt;
        let value = CFBoolean::new(true);
        let dict = CFDictionary::<CFString, CFBoolean>::from_slices(&[key], &[value]);
        objc2_application_services::AXIsProcessTrustedWithOptions(Some(dict.as_opaque()))
    }
}

/// All displays, in AX (top-left origin) coordinates. The first entry is the
/// primary display.
pub fn screens(mtm: MainThreadMarker) -> Vec<Screen> {
    let screens = NSScreen::screens(mtm);
    let Some(primary) = screens.iter().next() else {
        return Vec::new();
    };
    let primary_h = primary.frame().size.height;
    let to_rect = |r: objc2_foundation::NSRect| {
        snap::flip(
            Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height),
            primary_h,
        )
    };
    screens
        .iter()
        .map(|s| Screen {
            frame: to_rect(s.frame()),
            visible: to_rect(s.visibleFrame()),
        })
        .collect()
}

fn attr(name: &'static str) -> CFRetained<CFString> {
    CFString::from_static_str(name)
}

/// An accessibility element (an app or a window).
#[derive(Debug, Clone)]
pub struct Element(pub CFRetained<AXUIElement>);

impl Element {
    /// The application element for `pid`.
    pub fn application(pid: i32) -> Self {
        // SAFETY: any pid is accepted; invalid ones just yield failing calls.
        let el = unsafe { AXUIElement::new_application(pid) };
        // Don't let a hung app block the hotkey thread for the default 6s.
        // SAFETY: valid element.
        unsafe { el.set_messaging_timeout(1.0) };
        Self(el)
    }

    /// Copy an attribute's raw value.
    pub fn get(&self, name: &'static str) -> Result<CFRetained<CFType>, AXError> {
        let mut value: *const CFType = ptr::null();
        // SAFETY: `value` is a valid out pointer; on success it holds a +1 reference.
        let err = unsafe {
            self.0
                .copy_attribute_value(&attr(name), NonNull::from(&mut value))
        };
        if err != AXError::Success {
            return Err(err);
        }
        NonNull::new(value as *mut CFType)
            // SAFETY: Copy rule → we own the reference.
            .map(|v| unsafe { CFRetained::from_raw(v) })
            .ok_or(AXError::NoValue)
    }

    pub fn set(&self, name: &'static str, value: &CFType) -> Result<(), AXError> {
        // SAFETY: valid element, attribute and value.
        let err = unsafe { self.0.set_attribute_value(&attr(name), value) };
        if err == AXError::Success {
            Ok(())
        } else {
            Err(err)
        }
    }

    /// A child element stored in an attribute (e.g. `AXFocusedWindow`).
    pub fn element(&self, name: &'static str) -> Option<Element> {
        let v = self.get(name).ok()?;
        v.downcast::<AXUIElement>().ok().map(Element)
    }

    fn get_value<T: Default>(&self, name: &'static str, ty: AXValueType) -> Option<T> {
        let v = self.get(name).ok()?.downcast::<AXValue>().ok()?;
        let mut out = T::default();
        // SAFETY: `out` has the layout of `ty` (CGPoint/CGSize).
        let ok = unsafe { v.value(ty, NonNull::from(&mut out).cast::<c_void>()) };
        ok.then_some(out)
    }

    fn set_value<T>(
        &self,
        name: &'static str,
        ty: AXValueType,
        mut value: T,
    ) -> Result<(), AXError> {
        // SAFETY: `value` has the layout of `ty`.
        let v = unsafe { AXValue::new(ty, NonNull::from(&mut value).cast::<c_void>()) }
            .ok_or(AXError::Failure)?;
        self.set(name, &v)
    }

    pub fn position(&self) -> Option<CGPoint> {
        self.get_value("AXPosition", AXValueType::CGPoint)
    }

    pub fn size(&self) -> Option<CGSize> {
        self.get_value("AXSize", AXValueType::CGSize)
    }

    /// Frame in AX (top-left global) coordinates.
    pub fn frame(&self) -> Option<Rect> {
        let p = self.position()?;
        let s = self.size()?;
        Some(Rect::new(p.x, p.y, s.width, s.height))
    }

    /// Move and resize. Like Gecko (and Rectangle) this sets the position,
    /// then the size, then the position again: apps clamp a size that doesn't
    /// fit at the old position, and the second move fixes that up.
    pub fn set_frame(&self, r: Rect) -> Result<(), AXError> {
        let pos = CGPoint::new(r.x, r.y);
        let size = CGSize::new(r.w, r.h);
        self.set_value("AXPosition", AXValueType::CGPoint, pos)?;
        self.set_value("AXSize", AXValueType::CGSize, size)?;
        self.set_value("AXPosition", AXValueType::CGPoint, pos)
    }

    pub fn string(&self, name: &'static str) -> Option<String> {
        self.get(name)
            .ok()?
            .downcast::<CFString>()
            .ok()
            .map(|s| s.to_string())
    }

    fn bool_attr(&self, name: &'static str) -> Option<bool> {
        self.get(name)
            .ok()?
            .downcast::<CFBoolean>()
            .ok()
            .map(|b| b.as_bool())
    }
}

/// The frontmost app's focused window.
pub fn focused_window() -> Option<(i32, Element)> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    focused_window_of(app.processIdentifier())
}

/// The focused (or main) window of the app with `pid`.
pub fn focused_window_of(pid: i32) -> Option<(i32, Element)> {
    let el = Element::application(pid);
    let win = el
        .element("AXFocusedWindow")
        .or_else(|| el.element("AXMainWindow"))?;
    Some((pid, win))
}

/// Result of a snap (for logging / dry runs).
#[derive(Debug, Clone, PartialEq)]
pub struct SnapPlan {
    pub action: SnapAction,
    pub from: Rect,
    pub to: Rect,
}

/// Work out where `action` would put the focused window, without moving it.
pub fn plan_snap(action: SnapAction, mtm: MainThreadMarker) -> Result<SnapPlan, String> {
    let (_, win) = focused_window().ok_or("no focused window (is Accessibility granted?)")?;
    let from = win.frame().ok_or("couldn't read the window frame")?;
    let to = snap::target_frame(action, from, &screens(mtm))
        .ok_or_else(|| format!("{action} has no target on this display layout"))?;
    Ok(SnapPlan { action, from, to })
}

/// Snap the focused window. Spaces actions are handled by [`crate::spaces`].
pub fn snap_focused(action: SnapAction, mtm: MainThreadMarker) -> Result<SnapPlan, String> {
    let (pid, win) = focused_window().ok_or("no focused window (is Accessibility granted?)")?;
    snap_window(action, pid, win, mtm)
}

/// Snap the focused window of the app with `pid` (e.g. the app that was
/// frontmost before the launcher opened).
pub fn snap_app(action: SnapAction, pid: i32, mtm: MainThreadMarker) -> Result<SnapPlan, String> {
    let (pid, win) =
        focused_window_of(pid).ok_or("no focused window (is Accessibility granted?)")?;
    snap_window(action, pid, win, mtm)
}

fn snap_window(
    action: SnapAction,
    pid: i32,
    win: Element,
    mtm: MainThreadMarker,
) -> Result<SnapPlan, String> {
    let from = win.frame().ok_or("couldn't read the window frame")?;
    let to = snap::target_frame(action, from, &screens(mtm))
        .ok_or_else(|| format!("{action} has no target on this display layout"))?;
    if from.approx_eq(&to) {
        debug!("{action}: already at {to}");
        return Ok(SnapPlan { action, from, to });
    }
    // AXEnhancedUserInterface (set by VoiceOver-like tools, and by some apps
    // themselves) makes apps animate every AX move, which breaks the
    // position/size/position dance. Turn it off for the duration.
    let app = Element::application(pid);
    let enhanced = app.bool_attr("AXEnhancedUserInterface") == Some(true);
    if enhanced {
        let _ = app.set("AXEnhancedUserInterface", CFBoolean::new(false));
    }
    let result = win.set_frame(to);
    if enhanced {
        let _ = app.set("AXEnhancedUserInterface", CFBoolean::new(true));
    }
    result.map_err(|e| format!("AX error {} moving window", e.0))?;
    match win.frame() {
        Some(now) if !now.approx_eq(&to) => {
            // Windows with a minimum/fixed size end up larger; that's fine.
            info!("{action}: asked for {to}, window settled at {now}")
        }
        Some(_) => info!("{action}: {from} -> {to}"),
        None => warn!("{action}: couldn't read the frame back"),
    }
    Ok(SnapPlan { action, from, to })
}

/// A point inside the focused window's title bar that can be dragged:
/// just right of the zoom (green) button, or near the top-left corner.
pub fn title_bar_grab_point(win: &Element, frame: Rect) -> CGPoint {
    if let Some(zoom) = win.element("AXZoomButton")
        && let Some(zf) = zoom.frame()
    {
        return CGPoint::new(zf.max_x() + 14.0, zf.mid_y());
    }
    CGPoint::new(frame.x + 100.0_f64.min(frame.w / 2.0), frame.y + 12.0)
}
