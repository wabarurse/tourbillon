//! macOS features that mouse buttons trigger, done the way Mac Mouse Fix
//! 3.1.0 does them, with Accessibility only:
//!
//! * Mission Control, App Exposé, Show Desktop, Look Up and switching
//!   Spaces post the keyboard shortcut macOS has for them ("symbolic hot
//!   keys", read with the private `CGSGetSymbolicHotKeyValue`). When one is
//!   off or unbound it is enabled and given an out-of-reach key first, like
//!   MMF's `SymbolicHotKeys.m`.
//! * Smart Zoom, pinch zoom and rotate are synthetic gesture events (MMF's
//!   `TouchSimulator.m`).
//! * Volume is the media key's system-defined event.
//! * Launchpad opens the Launchpad app, or Apps on macOS 26 (which replaced
//!   Launchpad).
//! * Back / Forward pick a method per app, like MMF's "universal back and
//!   forward": ⌘[ / ⌘] (with a few exceptions) in Apple apps, mouse buttons
//!   4 / 5 elsewhere.
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSWorkspace};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton,
    CGScrollEventUnit,
};
use objc2_foundation::{NSPoint, NSString, NSURL};

use crate::shortcuts::{CG_FLAG_COMMAND, CG_FLAG_FN, CG_FLAG_OPTION, keycode};
use crate::spaces::EVENT_MARKER;

/// Symbolic hot key ids (CGSHotKeys.h).
pub mod shk {
    pub const MISSION_CONTROL: u32 = 32;
    pub const APP_EXPOSE: u32 = 33;
    pub const SHOW_DESKTOP: u32 = 36;
    pub const LOOK_UP: u32 = 70;
    pub const SPACE_LEFT: u32 = 79;
    pub const SPACE_RIGHT: u32 = 81;
}

#[allow(non_snake_case)]
mod cgs {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        pub fn CGSIsSymbolicHotKeyEnabled(hot_key: u32) -> bool;
        pub fn CGSSetSymbolicHotKeyEnabled(hot_key: u32, enabled: bool) -> i32;
        pub fn CGSGetSymbolicHotKeyValue(
            hot_key: u32,
            key_equivalent: *mut u16,
            virtual_key: *mut u16,
            modifiers: *mut u32,
        ) -> i32;
        pub fn CGSSetSymbolicHotKeyValue(
            hot_key: u32,
            key_equivalent: u16,
            virtual_key: u16,
            modifiers: u32,
        ) -> i32;
    }
}

/// "No key" in the symbolic hot key API.
const NO_KEY: u16 = 0xFFFF;
/// MMF's out-of-reach key codes (no keyboard produces 400+).
const OUT_OF_REACH: u16 = 400;
const NUMERIC_PAD_MASK: u32 = 1 << 21;
const FUNCTION_KEY_MASK: u32 = 1 << 23;

fn post_marked(e: &CGEvent, at: CGEventTapLocation) {
    CGEvent::set_integer_value_field(Some(e), CGEventField::EventSourceUserData, EVENT_MARKER);
    CGEvent::post(at, Some(e));
}

fn post_key(code: u16, flags: u64) {
    for down in [true, false] {
        if let Some(e) = CGEvent::new_keyboard_event(None, code, down) {
            // Modifiers on the press only, so the key-up doesn't leave them
            // looking held (MMF restores the original flags on key-up).
            CGEvent::set_flags(Some(&e), CGEventFlags(if down { flags } else { 0 }));
            post_marked(&e, CGEventTapLocation::SessionEventTap);
        }
    }
}

/// Trigger a macOS feature through its symbolic hot key. Main thread.
pub fn post_symbolic_hot_key(id: u32) {
    let (mut key_eq, mut vkc, mut mods) = (NO_KEY, NO_KEY, 0u32);
    // SAFETY: plain C calls with valid out pointers.
    let enabled = unsafe {
        cgs::CGSGetSymbolicHotKeyValue(id, &mut key_eq, &mut vkc, &mut mods);
        cgs::CGSIsSymbolicHotKeyEnabled(id)
    };
    if enabled && vkc != NO_KEY {
        post_key(vkc, u64::from(mods));
        return;
    }
    // Off or unbound: bind it to a key no keyboard has, then press that.
    let (vkc, mods) = (
        OUT_OF_REACH + id as u16,
        NUMERIC_PAD_MASK | FUNCTION_KEY_MASK,
    );
    // SAFETY: as above.
    let err = unsafe {
        cgs::CGSSetSymbolicHotKeyEnabled(id, true);
        cgs::CGSSetSymbolicHotKeyValue(id, NO_KEY, vkc, mods)
    };
    if err != 0 {
        log::warn!("symbolic hot key {id}: setting a binding failed ({err})");
    }
    post_key(vkc, u64::from(mods));
}

fn frontmost_bundle() -> Option<String> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|a| a.bundleIdentifier())
        .map(|b| b.to_string())
}

/// Look Up (the dictionary panel for the word under the pointer); Quick
/// Look (space) in Finder, like MMF. Main thread.
pub fn look_up() {
    if frontmost_bundle().as_deref() == Some("com.apple.finder") {
        post_key(49, 0); // space
    } else {
        post_symbolic_hot_key(shk::LOOK_UP);
    }
}

/// The trackpad's two-finger double-tap ("smart zoom") gesture.
pub fn smart_zoom() {
    if let Some(e) = CGEvent::new(None) {
        CGEvent::set_integer_value_field(Some(&e), CGEventField(55), 29); // NSEventTypeGesture
        CGEvent::set_integer_value_field(Some(&e), CGEventField(110), 22); // kIOHIDEventTypeZoomToggle
        post_marked(&e, CGEventTapLocation::HIDEventTap);
    }
}

/// One event of a pinch (magnification) gesture.
pub fn magnify(amount: f64, phase: i64) {
    if let Some(e) = CGEvent::new(None) {
        CGEvent::set_type(Some(&e), CGEventType(29)); // NSEventTypeGesture
        CGEvent::set_integer_value_field(Some(&e), CGEventField(110), 8); // kIOHIDEventTypeZoom
        CGEvent::set_integer_value_field(Some(&e), CGEventField(132), phase);
        CGEvent::set_double_value_field(Some(&e), CGEventField(113), amount);
        post_marked(&e, CGEventTapLocation::HIDEventTap);
    }
}

/// One event of a rotate gesture (degrees).
pub fn rotate(degrees: f64, phase: i64) {
    if let Some(e) = CGEvent::new(None) {
        CGEvent::set_type(Some(&e), CGEventType(29)); // NSEventTypeGesture
        CGEvent::set_integer_value_field(Some(&e), CGEventField(110), 5); // kIOHIDEventTypeRotation
        CGEvent::set_double_value_field(Some(&e), CGEventField(114), degrees);
        CGEvent::set_integer_value_field(Some(&e), CGEventField(132), phase);
        post_marked(&e, CGEventTapLocation::HIDEventTap);
    }
}

/// Scroll by whole lines (positive = up / left), like a wheel.
pub fn scroll_lines(v: i64, h: i64) {
    let clamp = |n: i64| n.clamp(-1000, 1000) as i32;
    if let Some(e) =
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Line, 2, clamp(v), clamp(h), 0)
    {
        post_marked(&e, CGEventTapLocation::SessionEventTap);
    }
}

/// Scroll the content under the pointer by pixels (a pan).
pub fn pan(dx: f64, dy: f64) {
    let clamp = |v: f64| v.round().clamp(-10_000.0, 10_000.0) as i32;
    if let Some(e) =
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, clamp(dy), clamp(dx), 0)
    {
        post_marked(&e, CGEventTapLocation::SessionEventTap);
    }
}

/// Volume up or down, as the media keys do (with the on-screen HUD). Main thread.
pub fn volume(up: bool) {
    const NX_KEYTYPE_SOUND_UP: isize = 0;
    const NX_KEYTYPE_SOUND_DOWN: isize = 1;
    let key = if up {
        NX_KEYTYPE_SOUND_UP
    } else {
        NX_KEYTYPE_SOUND_DOWN
    };
    for down in [true, false] {
        let state: isize = if down { 0xA } else { 0xB };
        let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::SystemDefined,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags((state << 8) as usize),
            0.0,
            0,
            None,
            8, // NX_SUBTYPE_AUX_CONTROL_BUTTONS
            (key << 16) | (state << 8),
            -1,
        );
        if let Some(cg) = event.and_then(|e| e.CGEvent()) {
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&cg));
        }
    }
}

/// Open Launchpad, or Apps where it replaced Launchpad (macOS 26).
pub fn launchpad() {
    let ws = NSWorkspace::sharedWorkspace();
    for path in [
        "/System/Applications/Launchpad.app",
        "/System/Applications/Apps.app",
    ] {
        if std::path::Path::new(path).exists() {
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let config = objc2_app_kit::NSWorkspaceOpenConfiguration::configuration();
            config.setActivates(true);
            ws.openApplicationAtURL_configuration_completionHandler(&url, &config, None);
            return;
        }
    }
    log::warn!("neither Launchpad nor Apps was found");
}

/// How an app goes back / forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackForward {
    /// ⌘[ / ⌘]
    CommandBracket,
    /// ⌥⌘[ / ⌥⌘]
    OptionCommandBracket,
    /// ⌘← / ⌘→
    CommandArrow,
    /// Mouse button 4 / 5 (browsers, Electron apps, …).
    MouseButton,
}

/// MMF's per-app table (Actions.m), with navigation swipes (which
/// tourbillon doesn't fake) replaced by ⌘[ / ⌘].
pub fn back_forward_method(bundle_id: Option<&str>) -> BackForward {
    let Some(b) = bundle_id.filter(|b| !b.is_empty()) else {
        return BackForward::MouseButton;
    };
    let is = |prefix: &str| b.starts_with(prefix);
    if is("com.apple.Notes") || is("com.apple.freeform") {
        BackForward::OptionCommandBracket
    } else if is("com.apple.iCal") || is("com.adobe.Acrobat.Pro") {
        BackForward::CommandArrow
    } else if is("com.apple.")
        || is("org.zotero.zotero")
        || is("dev.warp.Warp")
        || is("com.operasoftware.Opera")
        || is("com.binarynights.ForkLift")
    {
        BackForward::CommandBracket
    } else {
        BackForward::MouseButton
    }
}

/// Back (`forward` false) or forward in the frontmost app. Main thread.
pub fn back_forward(forward: bool) {
    const LEFT_BRACKET: u16 = 33;
    const RIGHT_BRACKET: u16 = 30;
    let bracket = if forward { RIGHT_BRACKET } else { LEFT_BRACKET };
    match back_forward_method(frontmost_bundle().as_deref()) {
        BackForward::CommandBracket => post_key(bracket, CG_FLAG_COMMAND),
        BackForward::OptionCommandBracket => post_key(bracket, CG_FLAG_COMMAND | CG_FLAG_OPTION),
        BackForward::CommandArrow => post_key(
            if forward {
                keycode::RIGHT_ARROW
            } else {
                keycode::LEFT_ARROW
            },
            CG_FLAG_COMMAND | CG_FLAG_FN,
        ),
        BackForward::MouseButton => {
            let at = CGEvent::new(None)
                .map(|e| CGEvent::location(Some(&e)))
                .unwrap_or(CGPoint::new(0.0, 0.0));
            let number: u32 = if forward { 4 } else { 3 };
            for ty in [CGEventType::OtherMouseDown, CGEventType::OtherMouseUp] {
                if let Some(e) = CGEvent::new_mouse_event(None, ty, at, CGMouseButton(number)) {
                    CGEvent::set_integer_value_field(
                        Some(&e),
                        CGEventField::MouseEventButtonNumber,
                        i64::from(number),
                    );
                    post_marked(&e, CGEventTapLocation::SessionEventTap);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_forward_follows_mmfs_app_table() {
        use BackForward::*;
        let cases = [
            (Some("com.apple.Safari"), CommandBracket),
            (Some("com.apple.finder"), CommandBracket),
            (Some("com.apple.Notes"), OptionCommandBracket),
            (Some("com.apple.iCal"), CommandArrow),
            (Some("com.adobe.Acrobat.Pro"), CommandArrow),
            (Some("dev.warp.Warp-Stable"), CommandBracket),
            (Some("com.google.Chrome"), MouseButton),
            (Some("org.mozilla.firefox"), MouseButton),
            (Some(""), MouseButton),
            (None, MouseButton),
        ];
        for (bundle, want) in cases {
            assert_eq!(back_forward_method(bundle), want, "{bundle:?}");
        }
    }
}
