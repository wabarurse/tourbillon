//! Importer for Gecko's `~/Library/Application Support/Gecko/config.json`.
//!
//! Gecko (`app.gecko.Gecko`) stores:
//!
//! ```json
//! {
//!   "enabled": true,
//!   "hyperKey": true,
//!   "appHotkeys": [{ "id": "…", "bundleID": "…", "name": "…", "path": "…",
//!                    "shortcut": { "keyCode": 5, "modifiers": 15 } }],
//!   "snapShortcuts": { "leftHalf": { "keyCode": 0, "modifiers": 2 } },
//!   "aliases": [{ "id": "…", "bundleID": "…", "appName": "…",
//!                 "from": { … }, "to": { … } }]
//! }
//! ```
//!
//! `keyCode` is a macOS virtual key code and `modifiers` is the bitmask
//! described in [`crate::shortcuts`] (ctrl=1, opt=2, shift=4, cmd=8).
//! The Gecko file is only ever read, never written.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use log::warn;
use serde::Deserialize;

use crate::config::{AppHotkey, ConfigError, KeyAlias, KeysConfig, home_dir};
use crate::shortcuts::{Modifiers, Shortcut};
use crate::snap::SnapAction;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GeckoShortcut {
    pub key_code: u16,
    pub modifiers: u8,
}

impl From<GeckoShortcut> for Shortcut {
    fn from(s: GeckoShortcut) -> Self {
        Shortcut::new(s.key_code, Modifiers::from_bits(s.modifiers))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeckoAppHotkey {
    #[serde(rename = "bundleID")]
    pub bundle_id: String,
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub shortcut: Option<GeckoShortcut>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeckoAlias {
    #[serde(rename = "bundleID")]
    pub bundle_id: String,
    #[serde(default)]
    pub app_name: String,
    #[serde(default)]
    pub from: Option<GeckoShortcut>,
    #[serde(default)]
    pub to: Option<GeckoShortcut>,
}

/// Gecko's `config.json`, as far as tourbillon cares.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeckoConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "yes")]
    pub hyper_key: bool,
    #[serde(default)]
    pub app_hotkeys: Vec<GeckoAppHotkey>,
    /// Keyed by Gecko's camelCase action names; unknown names are skipped.
    #[serde(default)]
    pub snap_shortcuts: BTreeMap<String, GeckoShortcut>,
    #[serde(default)]
    pub aliases: Vec<GeckoAlias>,
}

fn yes() -> bool {
    true
}

impl GeckoConfig {
    /// `~/Library/Application Support/Gecko/config.json`
    pub fn default_path() -> PathBuf {
        home_dir().join("Library/Application Support/Gecko/config.json")
    }

    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text =
            std::fs::read_to_string(path).map_err(|e| ConfigError::Read(path.to_path_buf(), e))?;
        Self::from_json(&text).map_err(|e| ConfigError::GeckoJson(path.to_path_buf(), e))
    }

    /// Convert to tourbillon's config. Unknown snap action names are logged
    /// and skipped; aliases missing either side are dropped (Gecko ignores
    /// them too).
    pub fn to_keys_config(&self) -> KeysConfig {
        let mut snap = BTreeMap::new();
        for (name, shortcut) in &self.snap_shortcuts {
            match name.parse::<SnapAction>() {
                Ok(action) => {
                    snap.insert(action, Shortcut::from(*shortcut));
                }
                Err(e) => warn!("skipping Gecko snap shortcut: {e}"),
            }
        }
        KeysConfig {
            enabled: self.enabled,
            hyper_key: self.hyper_key,
            hyper_tap_escape: false,
            hide_if_frontmost: false,
            snap,
            apps: self
                .app_hotkeys
                .iter()
                .map(|a| AppHotkey {
                    name: a.name.clone(),
                    bundle_id: a.bundle_id.clone(),
                    path: a.path.clone().filter(|p| !p.is_empty()),
                    shortcut: a.shortcut.map(Shortcut::from),
                })
                .collect(),
            aliases: self
                .aliases
                .iter()
                .filter_map(|a| {
                    Some(KeyAlias {
                        bundle_id: a.bundle_id.clone(),
                        app_name: a.app_name.clone(),
                        from: a.from?.into(),
                        to: a.to?.into(),
                    })
                })
                .collect(),
            ..KeysConfig::default()
        }
    }
}

/// Read Gecko's config at `from` and write tourbillon's config to `to`.
/// Refuses to overwrite an existing file unless `force` is set.
pub fn import(from: &Path, to: &Path, force: bool) -> Result<KeysConfig, ConfigError> {
    if to.exists() && !force {
        return Err(ConfigError::Exists(to.to_path_buf()));
    }
    let cfg = GeckoConfig::load(from)?.to_keys_config();
    cfg.save(to)?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed copy of a real Gecko config.json.
    const SAMPLE: &str = r#"{
      "aliases" : [
        { "appName" : "Slack", "bundleID" : "com.tinyspeck.slackmacgap",
          "from" : { "keyCode" : 34, "modifiers" : 8 },
          "id" : "A", "to" : { "keyCode" : 40, "modifiers" : 8 } },
        { "appName" : "Half", "bundleID" : "x.half", "id" : "B",
          "from" : { "keyCode" : 34, "modifiers" : 8 } }
      ],
      "appHotkeys" : [
        { "bundleID" : "com.openai.codex", "id" : "47644FF3", "name" : "ChatGPT",
          "path" : "\/Applications\/ChatGPT.app",
          "shortcut" : { "keyCode" : 5, "modifiers" : 15 } },
        { "bundleID" : "app.zen-browser.zen", "id" : "2D12C58B", "name" : "Zen",
          "path" : "\/Applications\/Zen.app" }
      ],
      "enabled" : true,
      "hyperKey" : true,
      "snapShortcuts" : {
        "almostMaximize" : { "keyCode" : 12, "modifiers" : 2 },
        "centerThird" : { "keyCode" : 3, "modifiers" : 3 },
        "desktopLeft" : { "keyCode" : 123, "modifiers" : 7 },
        "leftHalf" : { "keyCode" : 0, "modifiers" : 2 },
        "slideRight" : { "keyCode" : 124, "modifiers" : 11 },
        "teleport" : { "keyCode" : 1, "modifiers" : 1 }
      }
    }"#;

    #[test]
    fn parses_gecko_config() {
        let g = GeckoConfig::from_json(SAMPLE).unwrap();
        assert!(g.enabled && g.hyper_key);
        assert_eq!(g.app_hotkeys.len(), 2);
        assert_eq!(
            g.app_hotkeys[0].shortcut,
            Some(GeckoShortcut {
                key_code: 5,
                modifiers: 15
            })
        );
        assert!(g.app_hotkeys[1].shortcut.is_none());
    }

    #[test]
    fn converts_to_keys_config() {
        let cfg = GeckoConfig::from_json(SAMPLE).unwrap().to_keys_config();
        assert_eq!(cfg.apps[0].shortcut.unwrap().to_string(), "hyper+g");
        assert_eq!(
            cfg.apps[0].path.as_deref(),
            Some("/Applications/ChatGPT.app")
        );
        assert_eq!(cfg.apps[1].shortcut, None);
        // "teleport" is unknown and skipped.
        assert_eq!(cfg.snap.len(), 5);
        let s = |a| cfg.snap[&a].to_string();
        assert_eq!(s(SnapAction::LeftHalf), "opt+a");
        assert_eq!(s(SnapAction::AlmostMaximize), "opt+q");
        assert_eq!(s(SnapAction::CenterThird), "ctrl+opt+f");
        assert_eq!(s(SnapAction::DesktopLeft), "ctrl+opt+shift+left");
        assert_eq!(s(SnapAction::SlideRight), "ctrl+opt+cmd+right");
        // Incomplete alias dropped.
        assert_eq!(cfg.aliases.len(), 1);
        assert_eq!(cfg.aliases[0].from.to_string(), "cmd+i");
        assert_eq!(cfg.aliases[0].to.to_string(), "cmd+k");
        assert_eq!(
            cfg.alias_for("cmd+i".parse().unwrap(), "com.tinyspeck.slackmacgap"),
            Some("cmd+k".parse().unwrap())
        );
        assert_eq!(cfg.alias_for("cmd+i".parse().unwrap(), "other"), None);
    }

    #[test]
    fn import_writes_toml_and_respects_force() {
        let dir = std::env::temp_dir().join(format!("tourbillon-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("config.json");
        std::fs::write(&src, SAMPLE).unwrap();
        let dst = dir.join("nested/shortcuts.toml");

        let cfg = import(&src, &dst, false).unwrap();
        let reread = KeysConfig::load(&dst).unwrap();
        assert_eq!(reread, cfg);
        // The Gecko file is untouched.
        assert_eq!(std::fs::read_to_string(&src).unwrap(), SAMPLE);
        assert!(matches!(
            import(&src, &dst, false),
            Err(ConfigError::Exists(_))
        ));
        assert!(import(&src, &dst, true).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn imports_the_real_gecko_config_if_present() {
        // Smoke test against the machine's Gecko config (read-only).
        let path = GeckoConfig::default_path();
        if let Ok(g) = GeckoConfig::load(&path) {
            let cfg = g.to_keys_config();
            let text = cfg.to_toml().unwrap();
            assert_eq!(KeysConfig::from_toml(&text).unwrap(), cfg);
        }
    }
}
