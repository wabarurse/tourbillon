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

/// Why [`KeysConfig::patch_file`] refused.
#[derive(Debug, thiserror::Error)]
pub enum SaveRefused {
    /// The mouse settings sent by Settings don't parse.
    #[error("Not saved: invalid mouse settings ({0})")]
    InvalidMouse(String),
    /// The change touches `[mouse]`, but the file's `[mouse]` is invalid:
    /// editing it from Settings would replace it with the defaults.
    /// Carries the file as it is now, for the store to switch to.
    #[error("Not saved: fix [mouse] in the file first ({error}), then click Retry.")]
    MouseLocked {
        error: String,
        disk: Box<KeysConfig>,
    },
    /// A value this save changes was also changed in the file since the
    /// window loaded it (e.g. an app added by hand). Nothing is written;
    /// carries the file as it is now, for the store to switch to.
    #[error(
        "Not saved: the settings were reloaded from the file (it was edited meanwhile). Try again."
    )]
    Conflict(Box<KeysConfig>),
    #[error("Not saved: {0}. Fix the file, then click Retry in General.")]
    Unparseable(ConfigError),
    #[error("Not saved: {0}")]
    Other(String),
}

/// The config a running app works with, its file and the state of both.
/// Every change of `config` bumps `generation`; the Settings window loads
/// `config` together with `generation` and sends that generation back with
/// each save, so a save based on an outdated snapshot is refused instead of
/// writing stale values.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    pub path: PathBuf,
    pub config: KeysConfig,
    /// Shown in Settings next to Retry; while set, Retry re-reads the file.
    pub error: Option<String>,
    pub generation: u64,
}

impl ConfigStore {
    pub fn new(path: PathBuf, config: KeysConfig, error: Option<String>) -> Self {
        Self {
            path,
            config,
            error,
            generation: 1,
        }
    }

    /// Save a change from Settings: `incoming` is the window's config,
    /// loaded at `generation`. Only what it changed is written, onto the
    /// file as it is now ([`KeysConfig::patch_file`]); then it is the
    /// running config. A broken file sets [`Self::error`] (so Retry shows
    /// and re-reads it).
    pub fn save(&mut self, incoming: &KeysConfig, generation: u64) -> Result<(), String> {
        if generation != self.generation {
            return Err(
                "Not saved: the settings were reloaded from the file meanwhile. Try again.".into(),
            );
        }
        let cfg = KeysConfig::patch_file(&self.config, incoming, &self.path).map_err(|e| {
            match &e {
                // Shows Retry, and makes Retry re-read the file.
                SaveRefused::Unparseable(err) => self.error = Some(err.to_string()),
                // Run with the file as it is now; the window reloads (new
                // generation) and shows it, locked if [mouse] is invalid.
                SaveRefused::Conflict(disk) | SaveRefused::MouseLocked { disk, .. } => {
                    self.config = (**disk).clone();
                    self.error = self.config.mouse_error();
                    self.generation += 1;
                }
                SaveRefused::InvalidMouse(_) | SaveRefused::Other(_) => {}
            }
            e.to_string()
        })?;
        cfg.save(&self.path).map_err(|e| e.to_string())?;
        self.error = cfg.mouse_error();
        self.config = cfg;
        self.generation += 1;
        Ok(())
    }

    /// Re-read the file if it had an error (it may have been fixed by hand).
    /// Still broken: the running config stays. Returns whether `config`
    /// changed.
    pub fn reread_if_broken(&mut self) -> bool {
        if self.error.is_none() {
            return false;
        }
        let before = self.config.clone();
        self.error = KeysConfig::reload(&self.path, &mut self.config);
        let changed = self.config != before;
        if changed {
            self.generation += 1;
        }
        changed
    }
}

/// One changed value: its JSON path and the new value (`None` = removed).
type Change = (Vec<String>, Option<serde_json::Value>);

/// The leaves where `new` differs from `old`. Objects are compared key by
/// key; anything else (arrays such as `apps` or `mouse.buttons`, strings,
/// numbers) is one value.
fn json_diff(
    old: &serde_json::Value,
    new: &serde_json::Value,
    path: &mut Vec<String>,
    out: &mut Vec<Change>,
) {
    use serde_json::Value::Object;
    match (old, new) {
        (Object(a), Object(b)) => {
            let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for k in keys {
                path.push(k.clone());
                match (a.get(k), b.get(k)) {
                    (Some(x), Some(y)) => json_diff(x, y, path, out),
                    (_, y) => out.push((path.clone(), y.cloned())),
                }
                path.pop();
            }
        }
        _ if old != new => out.push((path.clone(), Some(new.clone()))),
        _ => {}
    }
}

/// The file a save replaces: `path`, or the final target when `path` is a
/// symlink. A dangling link is an error (replacing it would cut the link).
fn save_target(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!(
                    "it is a symlink to a missing or unreachable file ({e}); not replacing the link"
                ),
            )
        }),
        Ok(_) => Ok(path.to_path_buf()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(e) => Err(e),
    }
}

/// Write `bytes` to a new `tmp`, flushed to disk, with `perms` (the old
/// file's) if given.
fn write_synced(
    tmp: &Path,
    bytes: &[u8],
    perms: Option<std::fs::Permissions>,
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    if let Some(p) = &perms {
        // Never wider than the old file, even for a moment.
        open.mode(p.mode() & 0o777);
    }
    let _ = std::fs::remove_file(tmp); // a leftover of a crashed save
    let mut f = open.open(tmp)?;
    f.write_all(bytes)?;
    if let Some(p) = perms {
        f.set_permissions(p)?;
    }
    f.sync_all()
}

/// The value at `path`, if there is one.
fn json_get<'a>(v: &'a serde_json::Value, path: &[String]) -> Option<&'a serde_json::Value> {
    path.iter().try_fold(v, |at, k| at.get(k))
}

fn json_apply(target: &mut serde_json::Value, (path, value): &Change) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut at = target;
    for p in parents {
        if !at.is_object() {
            *at = serde_json::Value::Object(Default::default());
        }
        at = at
            .as_object_mut()
            .expect("just made an object")
            .entry(p.clone())
            .or_insert_with(|| serde_json::Value::Object(Default::default()));
    }
    if !at.is_object() {
        *at = serde_json::Value::Object(Default::default());
    }
    let obj = at.as_object_mut().expect("just made an object");
    match value {
        Some(v) => {
            obj.insert(last.clone(), v.clone());
        }
        None => {
            obj.remove(last);
        }
    }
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

    /// A Settings save is a patch, not a whole-file write. `base` is the
    /// snapshot the Settings window was given and `incoming` what it sends
    /// back; only the values that differ between the two are applied, to the
    /// file as it is on disk *now*. So nothing the user didn't change in
    /// this save is ever replaced: hand edits since the app read the file
    /// survive, and stale or default settings in memory never reach disk.
    /// Returns the config to write and run with.
    ///
    /// Refused when the file doesn't parse (nothing to patch, and replacing
    /// it would drop everything), when `incoming`'s `[mouse]` doesn't parse,
    /// and when the change touches `[mouse]` while the file's `[mouse]` is
    /// invalid. An untouched invalid `[mouse]` is written back verbatim.
    /// A missing file is patched from `base`.
    pub fn patch_file(
        base: &KeysConfig,
        incoming: &KeysConfig,
        path: &Path,
    ) -> Result<Self, SaveRefused> {
        if let Some(bad) = &incoming.mouse.invalid {
            return Err(SaveRefused::InvalidMouse(bad.error.clone()));
        }
        let disk = if path.exists() {
            Self::load(path).map_err(SaveRefused::Unparseable)?
        } else {
            base.clone()
        };
        let json =
            |c: &KeysConfig| serde_json::to_value(c).map_err(|e| SaveRefused::Other(e.to_string()));
        let mut changes = Vec::new();
        json_diff(
            &json(base)?,
            &json(incoming)?,
            &mut Vec::new(),
            &mut changes,
        );
        let touches_mouse = changes
            .iter()
            .any(|(p, _)| p.first().is_some_and(|k| k == "mouse"));
        if touches_mouse && let Some(bad) = &disk.mouse.invalid {
            return Err(SaveRefused::MouseLocked {
                error: bad.error.clone(),
                disk: Box::new(disk.clone()),
            });
        }
        let (base_json, disk_json, incoming_json) = (json(base)?, json(&disk)?, json(incoming)?);
        // A value changed both here and in the file since the window loaded
        // it: applying ours would silently drop the file's (a whole array,
        // e.g. apps or mouse.buttons, is one value).
        let conflict = changes.iter().any(|(p, _)| {
            let on_disk = json_get(&disk_json, p);
            on_disk != json_get(&base_json, p) && on_disk != json_get(&incoming_json, p)
        });
        if conflict {
            return Err(SaveRefused::Conflict(Box::new(disk)));
        }
        let mut patched = disk_json;
        for change in &changes {
            json_apply(&mut patched, change);
        }
        let mut out: KeysConfig =
            serde_json::from_value(patched).map_err(|e| SaveRefused::Other(e.to_string()))?;
        if !touches_mouse {
            // Keeps an invalid section's raw text (JSON never carries it).
            out.mouse = disk.mouse;
        } else if let Some(bad) = &out.mouse.invalid {
            return Err(SaveRefused::InvalidMouse(bad.error.clone()));
        }
        Ok(out)
    }

    /// Re-read `path` into a running app's `current` config. Returns the new
    /// config error. A file that doesn't parse leaves `current` alone (the
    /// app keeps working as it was, e.g. caps stays as configured); a
    /// missing file keeps it too.
    pub fn reload(path: &Path, current: &mut KeysConfig) -> Option<String> {
        if !path.exists() {
            // No file, so no broken [mouse] either: unlock the mouse settings.
            current.mouse.invalid = None;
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

    /// Write the config, creating parent directories. Atomic: written to a
    /// temporary file next to it, then renamed over it, so a crash or a full
    /// disk never leaves half a file.
    ///
    /// A symlinked file (dotfiles) is written through: the link stays and its
    /// target is replaced. A link to a missing file is refused rather than
    /// replaced by a regular file. The file's permissions are kept.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = self.to_toml()?;
        let err = |p: &Path| {
            let p = p.to_path_buf();
            move |e| ConfigError::Write(p, e)
        };
        let target = save_target(path).map_err(err(path))?;
        let dir = target
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir).map_err(err(dir))?;
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
        let perms = std::fs::metadata(&target).ok().map(|m| m.permissions());
        let written = write_synced(&tmp, text.as_bytes(), perms)
            .and_then(|()| std::fs::rename(&tmp, &target));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written.map_err(err(path))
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
    fn save_writes_through_symlinks_and_keeps_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("tb-config-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let target = dir.join("dotfiles").join("shortcuts.toml");
        let link = dir.join("shortcuts.toml");
        let mut cfg = KeysConfig::default();
        cfg.save(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, &link).unwrap();

        // Saving through the link updates the target; the link stays a link.
        cfg.hide_if_frontmost = true;
        cfg.save(&link).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(KeysConfig::load(&target).unwrap().hide_if_frontmost);
        // Permissions survive the replace (0600 stays 0600).
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // No temporary file is left in either directory.
        for d in [&dir, &dir.join("dotfiles")] {
            let tmp = std::fs::read_dir(d)
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().contains(".tmp-"));
            assert!(!tmp, "{}", d.display());
        }

        // A dangling link is refused and left alone, not replaced by a file.
        std::fs::remove_file(&target).unwrap();
        assert!(cfg.save(&link).is_err());
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!target.exists());
        std::fs::remove_dir_all(&dir).unwrap();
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
