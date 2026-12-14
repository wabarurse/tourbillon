//! Switching Spaces (desktops), optionally carrying the focused window.
//!
//! macOS has no public API for Spaces, so this does what Gecko does:
//!
//! * **desktopLeft/Right** post ctrl+← / ctrl+→, which triggers the system
//!   shortcut "Move left/right a space" (System Settings → Keyboard →
//!   Keyboard Shortcuts → Mission Control; it must be enabled).
//! * **slideLeft/Right** press the mouse on the focused window's title bar,
//!   switch Space while "holding" the window, then release it — the window
//!   is dragged along to the new Space. The cursor is put back afterwards.
//!
//! Events posted here carry [`EVENT_MARKER`] in `kCGEventSourceUserData` so
//! the daemon's own event tap ignores them.
use std::thread;
use std::time::Duration;

use log::debug;
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton,
    CGWarpMouseCursorPosition,
};

use crate::shortcuts::{CG_FLAG_CONTROL, CG_FLAG_FN, keycode};
use crate::window;

/// Tag for events tourbillon posts itself ("tbln").
pub const EVENT_MARKER: i64 = 0x7462_6c6e;

fn mark_and_post(event: &CGEvent, flags: u64) {
    CGEvent::set_flags(Some(event), CGEventFlags(flags));
    CGEvent::set_integer_value_field(Some(event), CGEventField::EventSourceUserData, EVENT_MARKER);
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
}

/// Post a key press (down + up) with the given `CGEventFlags`.
pub fn post_key(key_code: u16, flags: u64) {
    for down in [true, false] {
        if let Some(e) = CGEvent::new_keyboard_event(None, key_code, down) {
            mark_and_post(&e, flags);
        }
    }
}

fn post_mouse(kind: CGEventType, at: CGPoint) {
    if let Some(e) = CGEvent::new_mouse_event(None, kind, at, CGMouseButton::Left) {
        mark_and_post(&e, 0);
    }
}

/// Switch to the Space on the left/right (ctrl+arrow).
pub fn switch_desktop(right: bool) {
    let key = if right {
        keycode::RIGHT_ARROW
    } else {
        keycode::LEFT_ARROW
    };
    // Arrow keys always carry the fn flag.
    post_key(key, CG_FLAG_CONTROL | CG_FLAG_FN);
}

fn cursor_location() -> CGPoint {
    CGEvent::new(None)
        .map(|e| CGEvent::location(Some(&e)))
        .unwrap_or(CGPoint::new(0.0, 0.0))
}

/// Carry the focused window to the neighbouring Space. Returns false when
/// there is no focused window. Blocks for about half a second, so call it
/// off the main thread (see [`slide_window_async`]).
pub fn slide_window(right: bool) -> bool {
    let Some((_, win)) = window::focused_window() else {
        return false;
    };
    let Some(frame) = win.frame() else {
        return false;
    };
    let grab = window::title_bar_grab_point(&win, frame);
    let restore = cursor_location();
    debug!("slide: grabbing window at ({}, {})", grab.x, grab.y);
    let pause = |ms| thread::sleep(Duration::from_millis(ms));

    post_mouse(CGEventType::MouseMoved, grab);
    post_mouse(CGEventType::LeftMouseDown, grab);
    pause(60);
    post_mouse(
        CGEventType::LeftMouseDragged,
        CGPoint::new(grab.x + 1.0, grab.y),
    );
    pause(60);
    switch_desktop(right);
    pause(400);
    post_mouse(CGEventType::LeftMouseUp, CGPoint::new(grab.x + 1.0, grab.y));
    pause(30);
    let _ = CGWarpMouseCursorPosition(restore);
    true
}

/// [`slide_window`] on a background thread.
pub fn slide_window_async(right: bool) {
    thread::spawn(move || {
        if !slide_window(right) {
            log::warn!("slide: no focused window");
        }
    });
}
