//! Keyboard shortcut primitives shared by the hotkey daemon.
//!
//! A [`Shortcut`] is a macOS virtual key code plus a set of [`Modifiers`].
//!
//! The modifier bitmask uses the same encoding as Gecko's `config.json`
//! (read from `GeckoCore.Modifiers` in the Gecko binary):
//!
//! | bit | value | modifier |
//! |-----|-------|----------|
//! | 0   | 1     | control  |
//! | 1   | 2     | option   |
//! | 2   | 4     | shift    |
//! | 3   | 8     | command  |
//!
//! So `15` is all four ("hyper"), `2` is option, `3` is control+option,
//! `7` is control+option+shift and `11` is control+option+command.
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// `kCGEventFlagMaskShift`
pub const CG_FLAG_SHIFT: u64 = 0x0002_0000;
/// `kCGEventFlagMaskControl`
pub const CG_FLAG_CONTROL: u64 = 0x0004_0000;
/// `kCGEventFlagMaskAlternate`
pub const CG_FLAG_OPTION: u64 = 0x0008_0000;
/// `kCGEventFlagMaskCommand`
pub const CG_FLAG_COMMAND: u64 = 0x0010_0000;
/// `kCGEventFlagMaskSecondaryFn`
pub const CG_FLAG_FN: u64 = 0x0080_0000;
/// All four modifiers that make up the hyper key, as `CGEventFlags`.
pub const CG_FLAGS_HYPER: u64 = CG_FLAG_SHIFT | CG_FLAG_CONTROL | CG_FLAG_OPTION | CG_FLAG_COMMAND;

/// A set of modifiers, encoded like Gecko's `modifiers` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Modifiers(pub u8);

impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const CONTROL: Self = Self(1);
    pub const OPTION: Self = Self(2);
    pub const SHIFT: Self = Self(4);
    pub const COMMAND: Self = Self(8);
    pub const HYPER: Self = Self(15);

    /// Build from a raw Gecko bitmask. Unknown bits are dropped.
    pub fn from_bits(bits: u8) -> Self {
        Self(bits & 0b1111)
    }

    pub fn bits(self) -> u8 {
        self.0
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Extract the four relevant modifiers from `CGEventFlags`.
    pub fn from_cg_flags(flags: u64) -> Self {
        let mut bits = 0;
        if flags & CG_FLAG_CONTROL != 0 {
            bits |= Self::CONTROL.0;
        }
        if flags & CG_FLAG_OPTION != 0 {
            bits |= Self::OPTION.0;
        }
        if flags & CG_FLAG_SHIFT != 0 {
            bits |= Self::SHIFT.0;
        }
        if flags & CG_FLAG_COMMAND != 0 {
            bits |= Self::COMMAND.0;
        }
        Self(bits)
    }

    /// Convert to the `CGEventFlags` bits for these modifiers.
    pub fn to_cg_flags(self) -> u64 {
        let mut flags = 0;
        if self.contains(Self::CONTROL) {
            flags |= CG_FLAG_CONTROL;
        }
        if self.contains(Self::OPTION) {
            flags |= CG_FLAG_OPTION;
        }
        if self.contains(Self::SHIFT) {
            flags |= CG_FLAG_SHIFT;
        }
        if self.contains(Self::COMMAND) {
            flags |= CG_FLAG_COMMAND;
        }
        flags
    }
}

impl fmt::Display for Modifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Self::HYPER {
            return f.write_str("hyper");
        }
        let mut parts = Vec::new();
        if self.contains(Self::CONTROL) {
            parts.push("ctrl");
        }
        if self.contains(Self::OPTION) {
            parts.push("opt");
        }
        if self.contains(Self::SHIFT) {
            parts.push("shift");
        }
        if self.contains(Self::COMMAND) {
            parts.push("cmd");
        }
        f.write_str(&parts.join("+"))
    }
}

/// Virtual key codes (ANSI layout) and their names, as used in the
/// `shortcuts.toml` file.
const KEY_NAMES: &[(u16, &str)] = &[
    (0, "a"),
    (1, "s"),
    (2, "d"),
    (3, "f"),
    (4, "h"),
    (5, "g"),
    (6, "z"),
    (7, "x"),
    (8, "c"),
    (9, "v"),
    (10, "section"),
    (11, "b"),
    (12, "q"),
    (13, "w"),
    (14, "e"),
    (15, "r"),
    (16, "y"),
    (17, "t"),
    (18, "1"),
    (19, "2"),
    (20, "3"),
    (21, "4"),
    (22, "6"),
    (23, "5"),
    (24, "="),
    (25, "9"),
    (26, "7"),
    (27, "-"),
    (28, "8"),
    (29, "0"),
    (30, "]"),
    (31, "o"),
    (32, "u"),
    (33, "["),
    (34, "i"),
    (35, "p"),
    (36, "return"),
    (37, "l"),
    (38, "j"),
    (39, "'"),
    (40, "k"),
    (41, ";"),
    (42, "\\"),
    (43, ","),
    (44, "/"),
    (45, "n"),
    (46, "m"),
    (47, "."),
    (48, "tab"),
    (49, "space"),
    (50, "`"),
    (51, "delete"),
    (53, "escape"),
    (63, "fn"),
    (64, "f17"),
    (65, "keypad."),
    (67, "keypad*"),
    (69, "keypad+"),
    (71, "keypadclear"),
    (75, "keypad/"),
    (76, "enter"),
    (78, "keypad-"),
    (79, "f18"),
    (80, "f19"),
    (81, "keypad="),
    (82, "keypad0"),
    (83, "keypad1"),
    (84, "keypad2"),
    (85, "keypad3"),
    (86, "keypad4"),
    (87, "keypad5"),
    (88, "keypad6"),
    (89, "keypad7"),
    (90, "f20"),
    (91, "keypad8"),
    (92, "keypad9"),
    (96, "f5"),
    (97, "f6"),
    (98, "f7"),
    (99, "f3"),
    (100, "f8"),
    (101, "f9"),
    (103, "f11"),
    (105, "f13"),
    (106, "f16"),
    (107, "f14"),
    (109, "f10"),
    (111, "f12"),
    (113, "f15"),
    (114, "help"),
    (115, "home"),
    (116, "pageup"),
    (117, "forwarddelete"),
    (118, "f4"),
    (119, "end"),
    (120, "f2"),
    (121, "pagedown"),
    (122, "f1"),
    (123, "left"),
    (124, "right"),
    (125, "down"),
    (126, "up"),
];

/// Common virtual key codes.
pub mod keycode {
    pub const ESCAPE: u16 = 53;
    pub const FUNCTION: u16 = 63;
    pub const F18: u16 = 79;
    pub const LEFT_ARROW: u16 = 123;
    pub const RIGHT_ARROW: u16 = 124;
    pub const DOWN_ARROW: u16 = 125;
    pub const UP_ARROW: u16 = 126;
}

/// The name of a key code, e.g. `0` → `"a"`, `123` → `"left"`.
/// Unknown codes are written as `key<N>`.
pub fn key_name(code: u16) -> String {
    KEY_NAMES
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, n)| n.to_string())
        .unwrap_or_else(|| format!("key{code}"))
}

/// Parse a key name (or `key<N>`) back into a key code.
pub fn key_code(name: &str) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    let alias = match lower.as_str() {
        "esc" => "escape",
        "enter" | "return" => lower.as_str(),
        "backspace" => "delete",
        "leftarrow" | "arrowleft" | "←" => "left",
        "rightarrow" | "arrowright" | "→" => "right",
        "uparrow" | "arrowup" | "↑" => "up",
        "downarrow" | "arrowdown" | "↓" => "down",
        "minus" => "-",
        "equal" | "equals" => "=",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "semicolon" => ";",
        "quote" => "'",
        "grave" | "backtick" => "`",
        "leftbracket" => "[",
        "rightbracket" => "]",
        other => other,
    };
    if let Some((code, _)) = KEY_NAMES.iter().find(|(_, n)| *n == alias) {
        return Some(*code);
    }
    lower.strip_prefix("key").and_then(|n| n.parse().ok())
}

/// True for F1–F20 (these can be bound without modifiers).
pub fn is_function_key(code: u16) -> bool {
    KEY_NAMES.iter().any(|(c, n)| {
        *c == code && n.starts_with('f') && n.len() > 1 && n[1..].parse::<u8>().is_ok()
    })
}

/// A key code plus modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Shortcut {
    pub key_code: u16,
    pub modifiers: Modifiers,
}

impl Shortcut {
    pub fn new(key_code: u16, modifiers: Modifiers) -> Self {
        Self {
            key_code,
            modifiers,
        }
    }

    /// Mirrors Gecko's `isUsableAsHotkey`: a global hotkey needs at least one
    /// modifier, unless it is a function key.
    pub fn is_usable_as_hotkey(&self) -> bool {
        !self.modifiers.is_empty() || is_function_key(self.key_code)
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.is_empty() {
            write!(f, "{}", key_name(self.key_code))
        } else {
            write!(f, "{}+{}", self.modifiers, key_name(self.key_code))
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShortcutParseError {
    #[error("empty shortcut")]
    Empty,
    #[error("unknown modifier `{0}`")]
    UnknownModifier(String),
    #[error("unknown key `{0}`")]
    UnknownKey(String),
}

impl FromStr for Shortcut {
    type Err = ShortcutParseError;

    /// Parses strings such as `hyper+g`, `opt+a`, `ctrl+opt+shift+left`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.is_empty() {
            return Err(ShortcutParseError::Empty);
        }
        // Split on '+', but allow the key itself to be "+" (e.g. "cmd++") or
        // end in one ("keypad+", "cmd+keypad+").
        let (mods_part, key_part) = match split_plus_key(s) {
            Some(split) => split,
            None => match s.strip_suffix("++") {
                Some(rest) => (rest, "+"),
                None => match s.rfind('+') {
                    Some(i) => (&s[..i], &s[i + 1..]),
                    None => ("", s),
                },
            },
        };
        let mut modifiers = Modifiers::NONE;
        for m in mods_part.split('+').filter(|m| !m.is_empty()) {
            let bit = match m.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "⌃" => Modifiers::CONTROL,
                "opt" | "option" | "alt" | "⌥" => Modifiers::OPTION,
                "shift" | "⇧" => Modifiers::SHIFT,
                "cmd" | "command" | "⌘" => Modifiers::COMMAND,
                "hyper" | "✦" => Modifiers::HYPER,
                other => return Err(ShortcutParseError::UnknownModifier(other.to_string())),
            };
            modifiers = modifiers.union(bit);
        }
        let key_code = key_code(key_part.trim())
            .ok_or_else(|| ShortcutParseError::UnknownKey(key_part.to_string()))?;
        Ok(Self {
            key_code,
            modifiers,
        })
    }
}

/// `(modifiers, key)` when `s` ends in a key name that itself ends in '+'
/// (`keypad+`), which the plain split on the last '+' would cut apart.
fn split_plus_key(s: &str) -> Option<(&str, &str)> {
    KEY_NAMES
        .iter()
        .map(|(_, n)| *n)
        .filter(|n| n.len() > 1 && n.ends_with('+'))
        .find_map(|name| {
            let at = s.len().checked_sub(name.len())?;
            let key = s.get(at..)?;
            if !key.eq_ignore_ascii_case(name) {
                return None;
            }
            let rest = &s[..at];
            match rest.strip_suffix('+') {
                Some(mods) => Some((mods, key)),
                None if rest.is_empty() => Some(("", key)),
                None => None,
            }
        })
}

impl Serialize for Shortcut {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Shortcut {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gecko_modifier_bits() {
        assert_eq!(Modifiers::from_bits(15), Modifiers::HYPER);
        assert_eq!(Modifiers::from_bits(2), Modifiers::OPTION);
        assert_eq!(
            Modifiers::from_bits(3),
            Modifiers::CONTROL.union(Modifiers::OPTION)
        );
        assert_eq!(Modifiers::from_bits(7).to_string(), "ctrl+opt+shift");
        assert_eq!(Modifiers::from_bits(11).to_string(), "ctrl+opt+cmd");
        assert_eq!(Modifiers::from_bits(15).to_string(), "hyper");
    }

    #[test]
    fn cg_flag_roundtrip() {
        for bits in 0..16 {
            let m = Modifiers::from_bits(bits);
            assert_eq!(Modifiers::from_cg_flags(m.to_cg_flags()), m);
        }
        assert_eq!(Modifiers::HYPER.to_cg_flags(), CG_FLAGS_HYPER);
        // Unrelated flags (fn, caps lock, device bits) are ignored.
        assert_eq!(
            Modifiers::from_cg_flags(CG_FLAG_OPTION | CG_FLAG_FN | 0x0001_0000 | 0x20),
            Modifiers::OPTION
        );
    }

    #[test]
    fn every_key_name_roundtrips() {
        // Regression: "keypad+" (recordable for a mouse button) didn't parse.
        for (code, name) in KEY_NAMES {
            for mods in [
                Modifiers::NONE,
                Modifiers::COMMAND,
                Modifiers::from_bits(7),
                Modifiers::HYPER,
            ] {
                let sc = Shortcut::new(*code, mods);
                let text = sc.to_string();
                assert_eq!(text.parse::<Shortcut>(), Ok(sc), "{name}: {text}");
            }
        }
        assert_eq!(
            "cmd+KEYPAD+".parse::<Shortcut>(),
            Ok(Shortcut::new(69, Modifiers::COMMAND))
        );
        assert!("cmdkeypad+".parse::<Shortcut>().is_err());
    }

    #[test]
    fn shortcut_string_roundtrip() {
        let cases = [
            (Shortcut::new(5, Modifiers::HYPER), "hyper+g"),
            (Shortcut::new(0, Modifiers::OPTION), "opt+a"),
            (
                Shortcut::new(123, Modifiers::from_bits(7)),
                "ctrl+opt+shift+left",
            ),
            (
                Shortcut::new(124, Modifiers::from_bits(11)),
                "ctrl+opt+cmd+right",
            ),
            (Shortcut::new(122, Modifiers::NONE), "f1"),
            (Shortcut::new(24, Modifiers::COMMAND), "cmd+="),
            (Shortcut::new(250, Modifiers::COMMAND), "cmd+key250"),
        ];
        for (shortcut, text) in cases {
            assert_eq!(shortcut.to_string(), text);
            assert_eq!(text.parse::<Shortcut>().unwrap(), shortcut);
        }
    }

    #[test]
    fn shortcut_parse_aliases() {
        assert_eq!(
            "Control+Alt+Command+Shift+C".parse::<Shortcut>().unwrap(),
            Shortcut::new(8, Modifiers::HYPER)
        );
        assert_eq!(
            "cmd+opt+esc".parse::<Shortcut>().unwrap(),
            Shortcut::new(53, Modifiers::from_bits(10))
        );
        assert_eq!(
            "meta+a".parse::<Shortcut>(),
            Err(ShortcutParseError::UnknownModifier("meta".into()))
        );
        assert!(matches!(
            "opt+nope".parse::<Shortcut>(),
            Err(ShortcutParseError::UnknownKey(_))
        ));
    }

    #[test]
    fn usable_as_hotkey() {
        assert!(Shortcut::new(0, Modifiers::OPTION).is_usable_as_hotkey());
        assert!(!Shortcut::new(0, Modifiers::NONE).is_usable_as_hotkey());
        assert!(Shortcut::new(122, Modifiers::NONE).is_usable_as_hotkey());
        assert!(!Shortcut::new(123, Modifiers::NONE).is_usable_as_hotkey());
    }
}
