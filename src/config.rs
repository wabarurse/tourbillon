//! Configuration for the keyboard daemon (`shortcuts.toml`).
//!
//! The file lives at `~/.config/tourbillon/shortcuts.toml` (or
//! `$XDG_CONFIG_HOME/tourbillon/shortcuts.toml`). It can be written by hand or
//! generated from Gecko's config with [`crate::gecko::import`].
//!
//! ```toml
//! enabled = true
//! hyper_key = true          # caps lock acts as ctrl+opt+shift+cmd while held
//! hyper_tap_escape = false  # tapping caps lock alone sends escape
//! hide_if_frontmost = false # pressing an app hotkey for the frontmost app hides it
//!
//! [snap]
//! left_half = "opt+a"
//! maximize = "opt+e"
//!
//! [[apps]]
//! name = "Claude"
//! bundle_id = "com.anthropic.claudefordesktop"
//! path = "/Applications/Claude.app"
//! shortcut = "hyper+c"
//!
//! [[aliases]]               # in Slack, cmd+i acts as cmd+k
//! bundle_id = "com.tinyspeck.slackmacgap"
//! app_name = "Slack"
//! from = "cmd+i"
//! to = "cmd+k"
//! ```
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::mouse::MouseConfig;
use crate::shortcuts::Shortcut;
use crate::snap::SnapAction;

fn default_true() -> bool {
    true
}

/// An application bound to a global shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppHotkey {
    pub name: String,
    pub bundle_id: String,
    /// Used when the bundle id can't be resolved by LaunchServices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Apps without a shortcut are kept so the list round-trips from Gecko.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<Shortcut>,
}

/// "In this app, `from` acts as `to`" (Gecko's per-app key aliases).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyAlias {
    pub bundle_id: String,
    #[serde(default)]
    pub app_name: String,
    pub from: Shortcut,
    pub to: Shortcut,
}

/// The whole `shortcuts.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeysConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Caps Lock acts as hyper (ctrl+opt+shift+cmd) while held; fn+caps
    /// toggles the real caps lock.
    #[serde(default = "default_true")]
    pub hyper_key: bool,
    /// Tapping Caps Lock on its own sends Escape (Gecko does nothing).
    #[serde(default)]
    pub hyper_tap_escape: bool,
    /// Pressing an app's hotkey while it is already frontmost hides it
    /// (Gecko always just activates).
    #[serde(default)]
    pub hide_if_frontmost: bool,
    #[serde(default)]
    pub snap: BTreeMap<SnapAction, Shortcut>,
    #[serde(default)]
    pub apps: Vec<AppHotkey>,
    #[serde(default)]
    pub aliases: Vec<KeyAlias>,
    /// Settings of the Tourbillon.app launcher (ignored by `tourbillon-keys`).
    #[serde(default)]
    pub launcher: LauncherConfig,
    /// Clipboard history settings of the Tourbillon.app launcher.
    #[serde(default)]
    pub clipboard: ClipboardConfig,
    /// Performance monitor (the island's Performance panel).
    #[serde(default)]
    pub perf: PerfConfig,
    /// Mouse buttons and scroll wheel (Tourbillon.app); see [`crate::mouse`].
    /// A bad section falls back to the defaults without failing the rest.
    #[serde(default, deserialize_with = "crate::mouse::lenient")]
    pub mouse: MouseConfig,
}

fn default_launcher_hotkey() -> Shortcut {
    "opt+space".parse().expect("valid shortcut")
}

fn default_clipboard_hotkey() -> Shortcut {
    "cmd+shift+v".parse().expect("valid shortcut")
}

fn default_search_url() -> String {
    "https://www.google.com/search?q=%s".into()
}

fn default_history() -> usize {
    500
}

/// Apps whose copies are never recorded by default (password managers).
pub fn default_clipboard_ignore() -> Vec<String> {
    [
        "com.1password.1password",
        "com.agilebits.onepassword7",
        "com.apple.keychainaccess",
        "com.bitwarden.desktop",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

/// `[launcher]`: the launcher panel (Tourbillon.app).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherConfig {
    /// Toggles the launcher panel.
    #[serde(default = "default_launcher_hotkey")]
    pub hotkey: Shortcut,
    /// Opens the launcher straight into clipboard history.
    #[serde(default = "default_clipboard_hotkey")]
    pub clipboard_hotkey: Shortcut,
    /// Bundle id of the browser used for URLs and web searches; empty = the
    /// system default browser.
    #[serde(default)]
    pub browser: String,
    /// Web search URL; `%s` is replaced by the URL-encoded query.
    #[serde(default = "default_search_url")]
    pub search_url: String,
    #[serde(default)]
    pub launch_at_login: bool,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            hotkey: default_launcher_hotkey(),
            clipboard_hotkey: default_clipboard_hotkey(),
            browser: String::new(),
            search_url: default_search_url(),
            launch_at_login: false,
        }
    }
}

/// `[clipboard]`: clipboard history (Tourbillon.app).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipboardConfig {
    /// Number of items kept; 0 = unlimited.
    #[serde(default = "default_history")]
    pub history: usize,
    /// Skip items marked concealed/transient (password managers do this).
    #[serde(default = "default_true")]
    pub skip_concealed: bool,
    /// Bundle ids of apps whose copies are not recorded.
    #[serde(default = "default_clipboard_ignore")]
    pub ignore: Vec<String>,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            history: default_history(),
            skip_concealed: true,
            ignore: default_clipboard_ignore(),
        }
    }
}

/// `[perf]`: the island's Performance panel. Unknown keys (such as the
/// removed `shoulders`, `left` and `right`) are ignored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PerfConfig {
    /// Single accent colour for hot (≥ 80 °C) or high load (≥ 90 %).
    #[serde(default)]
    pub accent: bool,
    /// Extra rows (off by default): `thermal`, `fan`, `load`, `procs`.
    #[serde(default)]
    pub extras: Vec<String>,
}

impl Default for KeysConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hyper_key: true,
            hyper_tap_escape: false,
            hide_if_frontmost: false,
            snap: default_snap_shortcuts(),
            apps: Vec::new(),
            aliases: Vec::new(),
            launcher: LauncherConfig::default(),
            clipboard: ClipboardConfig::default(),
            perf: PerfConfig::default(),
            mouse: MouseConfig::default(),
        }
    }
}

/// Default snap bindings, matching the user's Gecko config (option = halves/maximize, ctrl+opt =
/// thirds, ctrl+opt+shift = desktops, ctrl+opt+cmd = slide).
pub fn default_snap_shortcuts() -> BTreeMap<SnapAction, Shortcut> {
    use crate::shortcuts::Modifiers as M;
    let opt = M::OPTION;
    let ctrl_opt = M::from_bits(3);
    let ctrl_opt_shift = M::from_bits(7);
    let ctrl_opt_cmd = M::from_bits(11);
    [
        (SnapAction::LeftHalf, 0, opt),
        (SnapAction::RightHalf, 2, opt),
        (SnapAction::TopHalf, 13, opt),
        (SnapAction::BottomHalf, 1, opt),
        (SnapAction::Maximize, 14, opt),
        (SnapAction::AlmostMaximize, 12, opt),
        (SnapAction::LeftThird, 2, ctrl_opt),
        (SnapAction::CenterThird, 3, ctrl_opt),
        (SnapAction::RightThird, 5, ctrl_opt),
        (SnapAction::LeftTwoThirds, 14, ctrl_opt),
        (SnapAction::RightTwoThirds, 17, ctrl_opt),
        (SnapAction::DesktopLeft, 123, ctrl_opt_shift),
        (SnapAction::DesktopRight, 124, ctrl_opt_shift),
        (SnapAction::SlideLeft, 123, ctrl_opt_cmd),
        (SnapAction::SlideRight, 124, ctrl_opt_cmd),
    ]
    .into_iter()
    .map(|(a, k, m)| (a, Shortcut::new(k, m)))
    .collect()
}

/// What a global shortcut does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyAction {
    Snap(SnapAction),
    /// Index into [`KeysConfig::apps`].
    OpenApp(usize),
    /// A binding owned by the embedding app (e.g. the launcher hotkey); the
    /// id is passed to the callback given to [`crate::hotkeys::Daemon::start`].
    External(u32),
}

/// Two or more bindings on the same shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub shortcut: Shortcut,
    pub owners: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("couldn't read {0}: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("couldn't write {0}: {1}")]
    Write(PathBuf, std::io::Error),
    #[error("invalid TOML in {0}: {1}")]
    Toml(PathBuf, toml::de::Error),
    #[error("invalid Gecko config {0}: {1}")]
    GeckoJson(PathBuf, serde_json::Error),
    #[error("couldn't serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("{0} already exists (pass --force to overwrite)")]
    Exists(PathBuf),
}

/// Why [`KeysConfig::prepare_save`] refused.
#[derive(Debug, thiserror::Error)]
pub enum SaveRefused {
    #[error("Not saved: invalid mouse settings ({0})")]
    InvalidMouse(String),
    #[error("Not saved: {0}. Fix the file, then click Retry in General.")]
    Unparseable(ConfigError),
}

impl KeysConfig {
    /// `~/.config/tourbillon/shortcuts.toml`, honouring `$XDG_CONFIG_HOME`.
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home_dir().join(".config"));
        base.join("tourbillon").join("shortcuts.toml")
    }

    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        let body = match &self.mouse.invalid {
            None => toml::to_string_pretty(self)?,
            // Write the user's broken [mouse] back as it was, not the defaults.
            Some(bad) => {
                let mut table = toml::Table::try_from(self)?;
                table.insert("mouse".into(), bad.raw.clone());
                toml::to_string_pretty(&table)?
            }
        };
        Ok(format!(
            "# tourbillon keyboard shortcuts. Shortcut syntax: [hyper|ctrl|opt|shift|cmd+]...key\n\
             # e.g. \"hyper+g\", \"opt+left\", \"ctrl+opt+shift+right\". See README.md.\n\n{body}"
        ))
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text =
            std::fs::read_to_string(path).map_err(|e| ConfigError::Read(path.to_path_buf(), e))?;
        Self::from_toml(&text).map_err(|e| ConfigError::Toml(path.to_path_buf(), e))
    }

    /// Why `[mouse]` was ignored, if it was.
    pub fn mouse_error(&self) -> Option<String> {
        self.mouse.invalid.as_ref().map(|bad| {
            format!(
                "[mouse] ignored (mouse features use defaults): {}",
                bad.error
            )
        })
    }

    /// Check a config sent by the Settings window (`self`, based on the
    /// in-memory `memory`) before it is written to `path`:
    ///
    /// * its `[mouse]` must be valid (a bad one would silently turn every
    ///   mouse feature off and drop the bindings on the next save);
    /// * a file that doesn't parse is never replaced (that would drop
    ///   everything the user wrote);
    /// * if the mouse settings weren't touched in this save, the file's
    ///   `[mouse]` is kept as it is now: hand edits since the app read it
    ///   survive, and so does an invalid section (written back verbatim).
    pub fn prepare_save(mut self, memory: &KeysConfig, path: &Path) -> Result<Self, SaveRefused> {
        if let Some(bad) = &self.mouse.invalid {
            return Err(SaveRefused::InvalidMouse(bad.error.clone()));
        }
        if !path.exists() {
            return Ok(self);
        }
        let disk = Self::load(path).map_err(SaveRefused::Unparseable)?;
        let untouched = MouseConfig {
            invalid: None,
            ..memory.mouse.clone()
        };
        if self.mouse == untouched {
            self.mouse = disk.mouse;
        }
        Ok(self)
    }

    /// Re-read `path` into a running app's `current` config. Returns the new
    /// config error. A file that doesn't parse leaves `current` alone (the
    /// app keeps working as it was, e.g. caps stays as configured); a
    /// missing file keeps it too.
    pub fn reload(path: &Path, current: &mut KeysConfig) -> Option<String> {
        if !path.exists() {
            return None;
        }
        match Self::load(path) {
            Ok(c) => {
                *current = c;
                current.mouse_error()
            }
            Err(e) => Some(e.to_string()),
        }
    }

    /// Write the config, creating parent directories.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = self.to_toml()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| ConfigError::Write(dir.to_path_buf(), e))?;
        }
        std::fs::write(path, text).map_err(|e| ConfigError::Write(path.to_path_buf(), e))
    }

    /// Every global binding. When two bindings share a shortcut the first one
    /// wins (snap actions before apps, like Gecko's `globalAction(for:)`);
    /// see [`KeysConfig::conflicts`].
    pub fn bindings(&self) -> HashMap<Shortcut, HotkeyAction> {
        let mut map = HashMap::new();
        for (action, shortcut) in &self.snap {
            if shortcut.is_usable_as_hotkey() {
                map.entry(*shortcut).or_insert(HotkeyAction::Snap(*action));
            }
        }
        for (i, app) in self.apps.iter().enumerate() {
            if let Some(shortcut) = app.shortcut.filter(Shortcut::is_usable_as_hotkey) {
                map.entry(shortcut).or_insert(HotkeyAction::OpenApp(i));
            }
        }
        map
    }

    /// Shortcuts claimed by more than one binding.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let mut owners: BTreeMap<Shortcut, Vec<String>> = BTreeMap::new();
        for (action, shortcut) in &self.snap {
            owners
                .entry(*shortcut)
                .or_default()
                .push(format!("snap.{action}"));
        }
        for app in &self.apps {
            if let Some(s) = app.shortcut {
                owners
                    .entry(s)
                    .or_default()
                    .push(format!("app {}", app.name));
            }
        }
        owners
            .into_iter()
            .filter(|(_, o)| o.len() > 1)
            .map(|(shortcut, owners)| Conflict { shortcut, owners })
            .collect()
    }

    /// The alias for `shortcut` in the app with `bundle_id`, if any.
    pub fn alias_for(&self, shortcut: Shortcut, bundle_id: &str) -> Option<Shortcut> {
        self.aliases
            .iter()
            .find(|a| a.from == shortcut && a.bundle_id == bundle_id)
            .map(|a| a.to)
    }
}

pub(crate) fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::Modifiers;

    #[test]
    fn toml_roundtrip() {
        let mut cfg = KeysConfig::default();
        cfg.apps.push(AppHotkey {
            name: "Claude".into(),
            bundle_id: "com.anthropic.claudefordesktop".into(),
            path: Some("/Applications/Claude.app".into()),
            shortcut: Some(Shortcut::new(8, Modifiers::HYPER)),
        });
        cfg.apps.push(AppHotkey {
            name: "Zen".into(),
            bundle_id: "app.zen-browser.zen".into(),
            path: None,
            shortcut: None,
        });
        cfg.aliases.push(KeyAlias {
            bundle_id: "com.tinyspeck.slackmacgap".into(),
            app_name: "Slack".into(),
            from: "cmd+i".parse().unwrap(),
            to: "cmd+k".parse().unwrap(),
        });
        let text = cfg.to_toml().unwrap();
        assert!(text.contains("shortcut = \"hyper+c\""), "{text}");
        assert!(text.contains("left_half = \"opt+a\""), "{text}");
        assert_eq!(KeysConfig::from_toml(&text).unwrap(), cfg);
    }

    #[test]
    fn minimal_toml_uses_defaults() {
        let cfg = KeysConfig::from_toml("[snap]\nmaximize = \"hyper+return\"\n").unwrap();
        assert!(cfg.enabled && cfg.hyper_key && !cfg.hyper_tap_escape);
        assert_eq!(cfg.snap.len(), 1);
        assert_eq!(
            cfg.snap[&SnapAction::Maximize],
            Shortcut::new(36, Modifiers::HYPER)
        );
    }

    #[test]
    fn bad_toml_is_rejected() {
        assert!(KeysConfig::from_toml("[snap]\nsideways = \"opt+a\"\n").is_err());
        assert!(KeysConfig::from_toml("[snap]\nmaximize = \"meta+a\"\n").is_err());
    }

    #[test]
    fn bindings_and_conflicts() {
        let mut cfg = KeysConfig::default();
        cfg.apps.push(AppHotkey {
            name: "Clash".into(),
            bundle_id: "x.clash".into(),
            path: None,
            shortcut: Some(Shortcut::new(0, Modifiers::OPTION)), // = left_half
        });
        cfg.apps.push(AppHotkey {
            name: "Bare".into(),
            bundle_id: "x.bare".into(),
            path: None,
            shortcut: Some(Shortcut::new(0, Modifiers::NONE)), // unusable
        });
        let b = cfg.bindings();
        assert_eq!(
            b[&Shortcut::new(0, Modifiers::OPTION)],
            HotkeyAction::Snap(SnapAction::LeftHalf)
        );
        assert!(!b.contains_key(&Shortcut::new(0, Modifiers::NONE)));
        let c = cfg.conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].owners, vec!["snap.left_half", "app Clash"]);
    }

    #[test]
    fn launcher_sections_default_and_roundtrip() {
        // A daemon-only file (no [launcher]/[clipboard]) still loads.
        let cfg = KeysConfig::from_toml("enabled = true\n").unwrap();
        assert_eq!(cfg.launcher, LauncherConfig::default());
        assert_eq!(cfg.launcher.hotkey.to_string(), "opt+space");
        assert_eq!(cfg.launcher.clipboard_hotkey.to_string(), "shift+cmd+v");
        assert_eq!(cfg.clipboard.history, 500);
        assert!(cfg.clipboard.skip_concealed);

        let mut cfg = KeysConfig::default();
        cfg.launcher.browser = "app.zen-browser.zen".into();
        cfg.launcher.hotkey = "hyper+space".parse().unwrap();
        cfg.clipboard.history = 0;
        cfg.clipboard.ignore = vec!["com.tinyspeck.slackmacgap".into()];
        let text = cfg.to_toml().unwrap();
        assert!(text.contains("[launcher]"), "{text}");
        assert!(text.contains("[clipboard]"), "{text}");
        assert_eq!(KeysConfig::from_toml(&text).unwrap(), cfg);

        // Partial sections fill in the rest.
        let cfg = KeysConfig::from_toml("[clipboard]\nhistory = 100\n").unwrap();
        assert_eq!(cfg.clipboard.history, 100);
        assert_eq!(cfg.clipboard.ignore, default_clipboard_ignore());
    }

    #[test]
    fn perf_section_defaults_and_roundtrip() {
        let cfg = KeysConfig::from_toml("enabled = true\n").unwrap();
        assert!(!cfg.perf.accent);
        assert!(cfg.perf.extras.is_empty());
        let cfg = KeysConfig::from_toml("[perf]\naccent = true\n").unwrap();
        assert!(cfg.perf.accent);
        let text = cfg.to_toml().unwrap();
        assert!(text.contains("[perf]"), "{text}");
        assert_eq!(KeysConfig::from_toml(&text).unwrap(), cfg);
    }

    #[test]
    fn legacy_perf_keys_are_ignored() {
        // Keys of the removed notch readout (`shoulders`, `left`, `right`) still load.
        let cfg = KeysConfig::from_toml("[perf]\nshoulders = false\n").unwrap();
        assert_eq!(cfg.perf, PerfConfig::default());
        let cfg = KeysConfig::from_toml(
            "[perf]\nshoulders = true\nleft = \"temp\"\nright = \"none\"\naccent = true\nextras = [\"fan\"]\n",
        )
        .unwrap();
        assert!(cfg.perf.accent);
        assert_eq!(cfg.perf.extras, vec!["fan".to_string()]);
        let text = cfg.to_toml().unwrap();
        assert!(
            !text.contains("shoulders") && !text.contains("left ="),
            "{text}"
        );
    }

    #[test]
    fn default_snaps_have_no_conflicts() {
        assert!(KeysConfig::default().conflicts().is_empty());
        assert_eq!(default_snap_shortcuts().len(), 15);
    }
}
