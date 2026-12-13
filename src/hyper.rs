//! Caps Lock as a hyper key.
//!
//! This works the same way as Gecko:
//!
//! 1. `hidutil` remaps Caps Lock (HID usage `0x700000039`) to F18
//!    (`0x70000006D`) via the `UserKeyMapping` property. This disables the
//!    caps lock toggle/LED and turns caps into an ordinary key we can see.
//! 2. The event tap ([`crate::hotkeys`]) swallows F18 and, while it is held,
//!    adds ctrl+opt+shift+cmd to every key event (see [`HyperState`]).
//! 3. fn + Caps Lock toggles the real caps lock state through IOKit
//!    (`IOHIDSetModifierLockState`), so you can still type in capitals.
//! 4. Optionally (`hyper_tap_escape`), tapping caps on its own sends Escape.
//!
//! The `hidutil` mapping lasts until logout/reboot. The daemon removes it
//! again on exit (SIGINT/SIGTERM/SIGHUP); if it crashes, run
//! `tourbillon-keys restore-caps`.
use std::process::Command;

use crate::shortcuts::{CG_FLAGS_HYPER, keycode};

/// HID usage for Caps Lock (keyboard page 7, usage 0x39).
pub const HID_CAPS_LOCK: u64 = 0x7_0000_0039;
/// HID usage for F18 (keyboard page 7, usage 0x6D).
pub const HID_F18: u64 = 0x7_0000_006D;

/// One `UserKeyMapping` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemapEntry {
    pub src: u64,
    pub dst: u64,
}

/// Caps Lock → F18.
pub const HYPER_REMAP: RemapEntry = RemapEntry {
    src: HID_CAPS_LOCK,
    dst: HID_F18,
};

/// Parse `hidutil property --get UserKeyMapping` output, which looks like
///
/// ```text
/// (
///         {
///         HIDKeyboardModifierMappingDst = 30064771181;
///         HIDKeyboardModifierMappingSrc = 30064771129;
///     }
/// )
/// ```
///
/// (or `(null)` when nothing is mapped).
pub fn parse_mappings(output: &str) -> Vec<RemapEntry> {
    let mut entries = Vec::new();
    let (mut src, mut dst) = (None, None);
    for line in output.lines() {
        let line = line.trim().trim_end_matches(';');
        if line.starts_with('}') {
            if let (Some(src), Some(dst)) = (src.take(), dst.take()) {
                entries.push(RemapEntry { src, dst });
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let parsed = match value.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16).ok(),
            None => value.parse().ok(),
        };
        match key.trim() {
            "HIDKeyboardModifierMappingSrc" => src = parsed,
            "HIDKeyboardModifierMappingDst" => dst = parsed,
            _ => {}
        }
    }
    entries
}

/// The mapping list with the caps lock entry added or removed, leaving any
/// other user mappings alone (like `KeyRemap.updating(_:hyper:)`).
pub fn updated_mappings(current: &[RemapEntry], hyper: bool) -> Vec<RemapEntry> {
    let mut out: Vec<RemapEntry> = current
        .iter()
        .copied()
        .filter(|e| e.src != HID_CAPS_LOCK)
        .collect();
    if hyper {
        out.push(HYPER_REMAP);
    }
    out
}

/// The JSON accepted by `hidutil property --set`.
pub fn mappings_json(entries: &[RemapEntry]) -> String {
    let items: Vec<String> = entries
        .iter()
        .map(|e| {
            format!(
                "{{\"HIDKeyboardModifierMappingSrc\":{},\"HIDKeyboardModifierMappingDst\":{}}}",
                e.src, e.dst
            )
        })
        .collect();
    format!("{{\"UserKeyMapping\":[{}]}}", items.join(","))
}

fn hidutil(args: &[&str]) -> std::io::Result<String> {
    let out = Command::new("/usr/bin/hidutil").args(args).output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The current `UserKeyMapping`.
pub fn current_mappings() -> std::io::Result<Vec<RemapEntry>> {
    Ok(parse_mappings(&hidutil(&[
        "property",
        "--get",
        "UserKeyMapping",
    ])?))
}

/// Install (`true`) or remove (`false`) the Caps Lock → F18 mapping.
pub fn set_caps_remap(hyper: bool) -> std::io::Result<()> {
    let entries = updated_mappings(&current_mappings()?, hyper);
    hidutil(&["property", "--set", &mappings_json(&entries)]).map(|_| ())
}

/// Whether Caps Lock is currently remapped to F18.
pub fn caps_remap_active() -> bool {
    current_mappings()
        .map(|m| m.contains(&HYPER_REMAP))
        .unwrap_or(false)
}

#[allow(non_upper_case_globals)]
mod iokit {
    use std::ffi::{c_char, c_void};

    pub type IoObject = u32;
    pub type KernReturn = i32;
    pub const kIOHIDParamConnectType: u32 = 1;
    pub const kIOHIDCapsLockState: i32 = 1;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        pub static kIOMainPortDefault: u32;
        pub static mach_task_self_: u32;
        pub fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        pub fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> IoObject;
        pub fn IOServiceOpen(
            service: IoObject,
            owning_task: u32,
            kind: u32,
            connect: *mut IoObject,
        ) -> KernReturn;
        pub fn IOServiceClose(connect: IoObject) -> KernReturn;
        pub fn IOObjectRelease(object: IoObject) -> KernReturn;
        pub fn IOHIDGetModifierLockState(
            handle: IoObject,
            selector: i32,
            state: *mut bool,
        ) -> KernReturn;
        pub fn IOHIDSetModifierLockState(
            handle: IoObject,
            selector: i32,
            state: bool,
        ) -> KernReturn;
    }
}

/// Flip the real Caps Lock state (used for fn + caps). Returns the new state.
pub fn toggle_caps_lock() -> Option<bool> {
    use iokit::*;
    // SAFETY: plain IOKit calls; every object opened here is released.
    unsafe {
        let matching = IOServiceMatching(c"IOHIDSystem".as_ptr());
        let service = IOServiceGetMatchingService(kIOMainPortDefault, matching);
        if service == 0 {
            return None;
        }
        let mut connect: IoObject = 0;
        let kr = IOServiceOpen(
            service,
            mach_task_self_,
            kIOHIDParamConnectType,
            &mut connect,
        );
        IOObjectRelease(service);
        if kr != 0 {
            return None;
        }
        let mut state = false;
        let mut result = None;
        if IOHIDGetModifierLockState(connect, kIOHIDCapsLockState, &mut state) == 0
            && IOHIDSetModifierLockState(connect, kIOHIDCapsLockState, !state) == 0
        {
            result = Some(!state);
        }
        IOServiceClose(connect);
        result
    }
}

/// What to do with a key event as far as the hyper key is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyperOutcome {
    /// Not the hyper key; continue with these (possibly hyper-augmented) flags.
    Continue { flags: u64 },
    /// Hyper key event; drop it.
    Swallow,
    /// fn + caps: drop the event and toggle caps lock.
    ToggleCapsLock,
    /// Caps tapped alone with `tap_escape`: drop the event and send Escape.
    SendEscape,
}

/// Kinds of keyboard events the tap sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEventKind {
    KeyDown,
    KeyUp,
    FlagsChanged,
}

/// Hyper key state machine. Pure, so it can be unit tested.
#[derive(Debug, Default, Clone)]
pub struct HyperState {
    pub enabled: bool,
    pub tap_escape: bool,
    held: bool,
    fn_held: bool,
    /// No other key was pressed since caps went down.
    alone: bool,
}

impl HyperState {
    pub fn new(enabled: bool, tap_escape: bool) -> Self {
        Self {
            enabled,
            tap_escape,
            ..Self::default()
        }
    }

    pub fn is_held(&self) -> bool {
        self.held
    }

    pub fn handle(
        &mut self,
        kind: KeyEventKind,
        key_code: u16,
        flags: u64,
        autorepeat: bool,
    ) -> HyperOutcome {
        if kind == KeyEventKind::FlagsChanged {
            // Function keys carry the fn *flag*, so track the fn key itself.
            if key_code == keycode::FUNCTION {
                self.fn_held = flags & crate::shortcuts::CG_FLAG_FN != 0;
            }
            return HyperOutcome::Continue { flags };
        }
        if !self.enabled {
            return HyperOutcome::Continue { flags };
        }
        if key_code == keycode::F18 {
            return match kind {
                KeyEventKind::KeyDown if autorepeat => HyperOutcome::Swallow,
                KeyEventKind::KeyDown if self.fn_held => HyperOutcome::ToggleCapsLock,
                KeyEventKind::KeyDown => {
                    self.held = true;
                    self.alone = true;
                    HyperOutcome::Swallow
                }
                _ => {
                    let tapped = self.held && self.alone;
                    self.held = false;
                    self.alone = false;
                    if tapped && self.tap_escape {
                        HyperOutcome::SendEscape
                    } else {
                        HyperOutcome::Swallow
                    }
                }
            };
        }
        if self.held {
            if kind == KeyEventKind::KeyDown {
                self.alone = false;
            }
            return HyperOutcome::Continue {
                flags: flags | CG_FLAGS_HYPER,
            };
        }
        HyperOutcome::Continue { flags }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::{CG_FLAG_COMMAND, CG_FLAG_FN};
    use KeyEventKind::*;

    #[test]
    fn parses_hidutil_output() {
        let out = "(\n        {\n        HIDKeyboardModifierMappingDst = 30064771181;\n        HIDKeyboardModifierMappingSrc = 30064771129;\n    },\n        {\n        HIDKeyboardModifierMappingDst = 0x700000029;\n        HIDKeyboardModifierMappingSrc = 0x700000035;\n    }\n)\n";
        assert_eq!(
            parse_mappings(out),
            vec![
                HYPER_REMAP,
                RemapEntry {
                    src: 0x7_0000_0035,
                    dst: 0x7_0000_0029
                }
            ]
        );
        assert!(parse_mappings("(null)\n").is_empty());
        assert_eq!(HID_CAPS_LOCK, 30064771129);
        assert_eq!(HID_F18, 30064771181);
    }

    #[test]
    fn updating_keeps_other_mappings() {
        let other = RemapEntry { src: 1, dst: 2 };
        let stale = RemapEntry {
            src: HID_CAPS_LOCK,
            dst: 99,
        };
        assert_eq!(
            updated_mappings(&[other, stale], true),
            vec![other, HYPER_REMAP]
        );
        assert_eq!(updated_mappings(&[HYPER_REMAP, other], false), vec![other]);
        assert_eq!(
            mappings_json(&[HYPER_REMAP]),
            "{\"UserKeyMapping\":[{\"HIDKeyboardModifierMappingSrc\":30064771129,\"HIDKeyboardModifierMappingDst\":30064771181}]}"
        );
        assert_eq!(mappings_json(&[]), "{\"UserKeyMapping\":[]}");
    }

    #[test]
    fn caps_held_adds_hyper() {
        let mut h = HyperState::new(true, false);
        assert_eq!(
            h.handle(KeyDown, keycode::F18, 0, false),
            HyperOutcome::Swallow
        );
        assert!(h.is_held());
        assert_eq!(
            h.handle(KeyDown, keycode::F18, 0, true),
            HyperOutcome::Swallow
        );
        assert_eq!(
            h.handle(KeyDown, 5, 0, false),
            HyperOutcome::Continue {
                flags: CG_FLAGS_HYPER
            }
        );
        assert_eq!(
            h.handle(KeyUp, 5, 0, false),
            HyperOutcome::Continue {
                flags: CG_FLAGS_HYPER
            }
        );
        assert_eq!(
            h.handle(KeyUp, keycode::F18, 0, false),
            HyperOutcome::Swallow
        );
        assert!(!h.is_held());
        assert_eq!(
            h.handle(KeyDown, 5, CG_FLAG_COMMAND, false),
            HyperOutcome::Continue {
                flags: CG_FLAG_COMMAND
            }
        );
    }

    #[test]
    fn tap_alone_sends_escape_only_when_enabled() {
        let mut h = HyperState::new(true, true);
        h.handle(KeyDown, keycode::F18, 0, false);
        assert_eq!(
            h.handle(KeyUp, keycode::F18, 0, false),
            HyperOutcome::SendEscape
        );
        // Not alone: no escape.
        h.handle(KeyDown, keycode::F18, 0, false);
        h.handle(KeyDown, 0, 0, false);
        assert_eq!(
            h.handle(KeyUp, keycode::F18, 0, false),
            HyperOutcome::Swallow
        );

        let mut h = HyperState::new(true, false);
        h.handle(KeyDown, keycode::F18, 0, false);
        assert_eq!(
            h.handle(KeyUp, keycode::F18, 0, false),
            HyperOutcome::Swallow
        );
    }

    #[test]
    fn fn_caps_toggles_caps_lock() {
        let mut h = HyperState::new(true, false);
        // F18 itself carries the fn flag; that alone must not toggle.
        assert_eq!(
            h.handle(KeyDown, keycode::F18, CG_FLAG_FN, false),
            HyperOutcome::Swallow
        );
        h.handle(KeyUp, keycode::F18, CG_FLAG_FN, false);
        // Hold the fn key, then press caps.
        h.handle(FlagsChanged, keycode::FUNCTION, CG_FLAG_FN, false);
        assert_eq!(
            h.handle(KeyDown, keycode::F18, CG_FLAG_FN, false),
            HyperOutcome::ToggleCapsLock
        );
        assert!(!h.is_held());
        assert_eq!(
            h.handle(KeyUp, keycode::F18, CG_FLAG_FN, false),
            HyperOutcome::Swallow
        );
        h.handle(FlagsChanged, keycode::FUNCTION, 0, false);
        assert_eq!(
            h.handle(KeyDown, keycode::F18, 0, false),
            HyperOutcome::Swallow
        );
        assert!(h.is_held());
    }

    #[test]
    fn disabled_passes_f18_through() {
        let mut h = HyperState::new(false, true);
        assert_eq!(
            h.handle(KeyDown, keycode::F18, 0, false),
            HyperOutcome::Continue { flags: 0 }
        );
    }
}
