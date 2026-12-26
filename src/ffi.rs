//! C ABI used by the Swift/AppKit launcher (`macos/`).
//!
//! Every function must be called on the main thread. Strings cross as
//! NUL-terminated UTF-8; strings returned by Rust must be released with
//! [`tb_free_string`]. Structured data is JSON.
#![allow(clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::path::PathBuf;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::{Duration, Instant};

use log::{info, warn};
use objc2::MainThreadMarker;
use serde::Serialize;
use serde_json::json;

use crate::app::Actions;
use crate::clipboard::{ClipHistory, Watcher, now_secs};
use crate::config::{ConfigStore, KeysConfig};
use crate::gecko::GeckoConfig;
use crate::hotkeys::{self, Daemon};
use crate::launcher::{Launcher, shortcut_glyphs, snap_rows};
use crate::mouse::{CaptureDetector, MouseConfig};
use crate::mouse_tap::MouseDaemon;
use crate::pasteboard::PasteboardItem;
use crate::shortcuts::{CG_FLAG_COMMAND, Modifiers, Shortcut};
use crate::snap::SnapAction;
use crate::{hyper, spaces, window};

/// Ids passed to the hotkey callback.
pub const HOTKEY_LAUNCHER: u32 = 1;
pub const HOTKEY_CLIPBOARD: u32 = 2;

/// Re-index apps at most this often (on panel open).
const REINDEX_AFTER: Duration = Duration::from_secs(120);

struct State {
    /// The config, its file, its error and its generation.
    store: ConfigStore,
    launcher: Launcher,
    indexed_at: Instant,
    usage_path: PathBuf,
    history: ClipHistory,
    history_path: PathBuf,
    history_dirty: bool,
    watcher: Watcher,
    daemon: Option<Daemon>,
    remapped: bool,
    keys_note: Option<String>,
    mouse: Option<MouseDaemon>,
    mouse_note: Option<String>,
    /// Settings' button-capture field.
    capture: CaptureDetector,
    asked_trust: bool,
    no_keys: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

static HOTKEY_CB: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn out(s: impl Into<String>) -> *mut c_char {
    let s: String = s.into();
    CString::new(s.replace('\0', ""))
        .expect("no NUL bytes")
        .into_raw()
}

fn out_json<T: Serialize>(v: &T) -> *mut c_char {
    out(serde_json::to_string(v).unwrap_or_else(|_| "null".into()))
}

unsafe fn input(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("TOURBILLON_DATA_DIR") {
        return PathBuf::from(d);
    }
    crate::config::home_dir()
        .join("Library")
        .join("Application Support")
        .join("Tourbillon")
}

fn config_path() -> PathBuf {
    std::env::var_os("TOURBILLON_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(KeysConfig::default_path)
}

/// The config file, else Gecko's settings, else defaults. Nothing is written.
fn load_config(path: &std::path::Path) -> (KeysConfig, Option<String>) {
    if path.exists() {
        return match KeysConfig::load(path) {
            Ok(c) => {
                let err = c.mouse_error();
                (c, err)
            }
            Err(e) => {
                warn!("{e}");
                (KeysConfig::default(), Some(e.to_string()))
            }
        };
    }
    let gecko = GeckoConfig::default_path();
    if gecko.exists()
        && let Ok(g) = GeckoConfig::load(&gecko)
    {
        info!("no {}; using Gecko's settings", path.display());
        return (g.to_keys_config(), None);
    }
    (KeysConfig::default(), None)
}

fn app_running(bundle_id: &str) -> bool {
    !objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &objc2_foundation::NSString::from_str(bundle_id),
    )
    .is_empty()
}

pub fn gecko_running() -> bool {
    app_running("app.gecko.Gecko")
}

/// Mac Mouse Fix's helper: the process that taps mouse events (its main
/// app is only the settings window).
pub const MAC_MOUSE_FIX_HELPER: &str = "com.nuebling.mac-mouse-fix.helper";

pub fn mac_mouse_fix_running() -> bool {
    app_running(MAC_MOUSE_FIX_HELPER)
}

fn extra_bindings(cfg: &KeysConfig) -> Vec<(Shortcut, u32)> {
    vec![
        (cfg.launcher.hotkey, HOTKEY_LAUNCHER),
        (cfg.launcher.clipboard_hotkey, HOTKEY_CLIPBOARD),
    ]
}

/// The app doesn't offer "tap Caps Lock for Escape": it is always off here,
/// whatever `hyper_tap_escape` says (that field is only for `tourbillon-keys`).
fn app_keys_config(cfg: &KeysConfig) -> KeysConfig {
    let mut c = cfg.clone();
    c.hyper_tap_escape = false;
    c
}

fn fire_hotkey(id: u32) {
    let p = HOTKEY_CB.load(Ordering::SeqCst);
    if !p.is_null() {
        let f: extern "C" fn(u32) = unsafe { std::mem::transmute(p) };
        f(id);
    }
}

impl State {
    fn sync(&mut self) {
        self.sync_keys();
        self.sync_mouse();
    }

    /// Accessibility, showing the system prompt the first time it's missing.
    fn trusted(&mut self) -> bool {
        if window::is_trusted() {
            return true;
        }
        if !self.asked_trust {
            self.asked_trust = true;
            window::request_trust();
        }
        false
    }

    /// Start, update or stop the mouse tap to match `[mouse]` and the
    /// environment. It pauses while Gecko or Mac Mouse Fix runs so the two
    /// never rewrite the same events.
    fn sync_mouse(&mut self) {
        let want = !self.no_keys && self.store.config.mouse.wants_tap();
        let blocker = if !want {
            None
        } else if mac_mouse_fix_running() {
            Some("Paused: Mac Mouse Fix is running, so Tourbillon's mouse settings do nothing. Open Mac Mouse Fix and turn off “Enable Mac Mouse Fix” (closing its window doesn't stop it). Tourbillon takes over within a few seconds.".to_string())
        } else if gecko_running() {
            Some(
                "Paused: Gecko is running. Quit Gecko to use Tourbillon's mouse settings."
                    .to_string(),
            )
        } else if !self.trusted() {
            Some("Needs Accessibility permission (System Settings → Privacy & Security → Accessibility → Tourbillon).".to_string())
        } else {
            None
        };
        self.mouse_note = blocker;
        if !want || self.mouse_note.is_some() {
            if let Some(d) = self.mouse.take() {
                d.stop();
            }
            return;
        }
        let hide = self.store.config.hide_if_frontmost;
        if let Some(d) = self.mouse.as_mut() {
            d.update(&self.store.config.mouse, hide);
            return;
        }
        match MouseDaemon::start(self.store.config.mouse.clone(), hide) {
            Ok(d) => self.mouse = Some(d),
            Err(e) => self.mouse_note = Some(e.to_string()),
        }
    }

    /// Start, update or stop the keyboard tap to match the config and the
    /// environment (Gecko running, Accessibility).
    fn sync_keys(&mut self) {
        let want = !self.no_keys && self.store.config.enabled;
        let blocker = if self.no_keys {
            Some("Keyboard features disabled (--no-keys)".to_string())
        } else if !self.store.config.enabled {
            Some("Keyboard features are off (enabled = false)".to_string())
        } else if gecko_running() {
            Some("Paused while Gecko is running. Quit Gecko to use Tourbillon's hyper key, app shortcuts and snapping.".to_string())
        } else if !self.trusted() {
            Some("Needs Accessibility permission (System Settings → Privacy & Security → Accessibility → Tourbillon).".to_string())
        } else {
            None
        };
        if !want || blocker.is_some() {
            if let Some(d) = self.daemon.take() {
                d.stop();
            }
            // Never undo a remap while Gecko runs: it uses the same mapping.
            if self.remapped && !gecko_running() {
                let _ = hyper::set_caps_remap(false);
            }
            self.remapped = false;
            self.keys_note = blocker;
            return;
        }
        if self.store.config.hyper_key != self.remapped {
            match hyper::set_caps_remap(self.store.config.hyper_key) {
                Ok(()) => self.remapped = self.store.config.hyper_key,
                Err(e) => warn!("hidutil: {e}"),
            }
        }
        let extra = extra_bindings(&self.store.config);
        let keys_config = app_keys_config(&self.store.config);
        if let Some(d) = self.daemon.as_mut() {
            d.update(keys_config, Some(extra));
            self.keys_note = None;
            return;
        }
        match Daemon::start(keys_config, extra, Some(Box::new(fire_hotkey)), false) {
            Ok(d) => {
                self.daemon = Some(d);
                self.keys_note = None;
            }
            Err(e) => {
                self.keys_note = Some(e.to_string());
                if self.remapped {
                    let _ = hyper::set_caps_remap(false);
                    self.remapped = false;
                }
            }
        }
    }

    fn status(&self) -> serde_json::Value {
        json!({
            "running": self.daemon.is_some(),
            "note": self.keys_note,
            "trusted": window::is_trusted(),
            "gecko_running": gecko_running(),
            "hyper_remapped": self.remapped,
            "mouse_running": self.mouse.is_some(),
            "mouse_wanted": !self.no_keys && self.store.config.mouse.wants_tap(),
            "mouse_note": self.mouse_note,
            "config_path": self.store.path.to_string_lossy(),
            "config_exists": self.store.path.exists(),
            "config_error": self.store.error,
            "mouse_config_error": self.store.config.mouse_error(),
            "history_count": self.history.len(),
        })
    }

    fn save_usage(&self) {
        let map: &HashMap<String, i32> = self.launcher.engine().ranking();
        if let Ok(text) = serde_json::to_string(map) {
            let _ = std::fs::create_dir_all(data_dir());
            let _ = std::fs::write(&self.usage_path, text);
        }
    }

    fn save_history(&mut self) {
        if self.history_dirty {
            self.history_dirty = false;
            if let Err(e) = self.history.save(&self.history_path) {
                warn!("saving clipboard history: {e}");
            }
        }
    }
}

// ------------------------------------------------------------------ lifecycle

/// Load config, index apps, start clipboard history and (unless `no_keys`)
/// the keyboard tap. Returns the status JSON.
#[unsafe(no_mangle)]
pub extern "C" fn tb_init(no_keys: bool) -> *mut c_char {
    let _ = env_logger::Builder::from_env(
        env_logger::Env::default()
            .default_filter_or("info,tourbillon::engine=warn,tourbillon::app=warn"),
    )
    .try_init();
    let config_path = config_path();
    let (config, config_error) = load_config(&config_path);
    let usage_path = data_dir().join("usage.json");
    let mut launcher = Launcher::index_system();
    let usage: HashMap<String, i32> = std::fs::read_to_string(&usage_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    launcher
        .engine_mut()
        .load_aliases_and_ranking(HashMap::new(), usage);
    let history_path = data_dir().join("clipboard.json");
    let history = ClipHistory::load(&history_path, config.clipboard.history);
    info!(
        "indexed {} items, {} clipboard entries, config {}",
        launcher.items().len(),
        history.len(),
        config_path.display()
    );
    let mut state = State {
        store: ConfigStore::new(config_path, config, config_error),
        launcher,
        indexed_at: Instant::now(),
        usage_path,
        history,
        history_path,
        history_dirty: false,
        watcher: Watcher::new(),
        daemon: None,
        remapped: false,
        keys_note: None,
        mouse: None,
        mouse_note: None,
        capture: CaptureDetector::new(&MouseConfig::default()),
        asked_trust: false,
        no_keys,
    };
    // Launcher actions of mouse buttons need it even with the keyboard tap off.
    hotkeys::set_external_callback(Box::new(fire_hotkey));
    state.sync();
    let status = state.status();
    STATE.with(|s| *s.borrow_mut() = Some(state));
    out_json(&status)
}

/// Stop the tap, undo the caps lock remap, save history.
#[unsafe(no_mangle)]
pub extern "C" fn tb_shutdown() {
    with_state(|s| {
        if let Some(d) = s.daemon.take() {
            d.stop();
        }
        if let Some(m) = s.mouse.take() {
            m.stop();
        }
        if s.remapped && !gecko_running() {
            let _ = hyper::set_caps_remap(false);
            s.remapped = false;
        }
        s.history_dirty = true;
        s.save_history();
        s.save_usage();
    });
    tb_perf_stop();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_free_string(s: *mut c_char) {
    if !s.is_null() {
        drop(unsafe { CString::from_raw(s) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_free_bytes(p: *mut u8, len: usize) {
    if !p.is_null() {
        drop(unsafe { Vec::from_raw_parts(p, len, len) });
    }
}

/// Re-index apps if the last index is older than two minutes (or `force`).
#[unsafe(no_mangle)]
pub extern "C" fn tb_reindex(force: bool) {
    with_state(|s| {
        if force || s.indexed_at.elapsed() > REINDEX_AFTER {
            let ranking = s.launcher.engine().ranking().clone();
            s.launcher = Launcher::index_system();
            s.launcher
                .engine_mut()
                .load_aliases_and_ranking(HashMap::new(), ranking);
            s.indexed_at = Instant::now();
        }
    });
}

// ------------------------------------------------------------------ search

/// `{"rows":[…],"completion":"Slack"}` for the search field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_query(q: *const c_char) -> *mut c_char {
    let q = unsafe { input(q) };
    let r = with_state(|s| s.launcher.query(&q, &s.store.config)).unwrap_or_default();
    out_json(&r)
}

/// Whether running the row asks for confirmation first (Shut Down, …).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_needs_confirmation(id: *const c_char) -> bool {
    let id = unsafe { input(id) };
    with_state(|s| {
        matches!(
            s.launcher.item_for_id(&id),
            Some(crate::launcher::Item::System(a)) if a.needs_confirmation()
        )
    })
    .unwrap_or(false)
}

/// Run an `app:`, `sys:`, `math:` or `snap:` row. `pid` is the app that was
/// frontmost before the panel opened (snap target), or 0.
/// Returns `{"ok":bool,"message":…}`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_activate(id: *const c_char, pid: i32) -> *mut c_char {
    let id = unsafe { input(id) };
    let res = activate(&id, pid);
    out_json(&match res {
        Ok(msg) => json!({"ok": true, "message": msg}),
        Err(e) => json!({"ok": false, "message": e}),
    })
}

/// Runs actions outside the state borrow: AppleScript-based system actions can
/// spin a nested run loop (timers call back into the core) and "Quit" ends
/// the process through `applicationWillTerminate` → [`tb_shutdown`].
fn activate(id: &str, pid: i32) -> Result<Option<String>, String> {
    if id.starts_with("app:") || id.starts_with("sys:") {
        let item = with_state(|s| {
            let item = s.launcher.take_for_activation(id);
            if item.is_some() {
                s.save_usage();
            }
            item
        })
        .flatten()
        .ok_or_else(|| format!("unknown item {id}"))?;
        item.call_action();
        return Ok(None);
    }
    if let Some(m) = id.strip_prefix("math:") {
        let value = m.strip_prefix("approx. ").unwrap_or(m).to_string();
        PasteboardItem::Text(value.clone()).write_to_clipboard();
        with_state(|s| {
            s.watcher.skip_current();
            s.history
                .push(PasteboardItem::Text(value.clone()), None, None, now_secs());
            s.history_dirty = true;
        });
        return Ok(Some(format!("Copied {value}")));
    }
    if let Some(name) = id.strip_prefix("snap:") {
        let action: SnapAction = name.parse()?;
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        if let Some(step) = action.desktop_step() {
            if step.carries_window {
                spaces::slide_window_async(step.right);
            } else {
                spaces::switch_desktop(step.right);
            }
            return Ok(None);
        }
        if !window::is_trusted() {
            window::request_trust();
            return Err("Snapping needs Accessibility permission".into());
        }
        let r = if pid > 0 {
            window::snap_app(action, pid, mtm)
        } else {
            window::snap_focused(action, mtm)
        };
        return r.map(|_| None);
    }
    Err(format!("can't run {id}"))
}

/// Window commands for the Snapping list / settings tab.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_snap_list(q: *const c_char) -> *mut c_char {
    let q = unsafe { input(q) };
    let rows = with_state(|s| snap_rows(&q, &s.store.config)).unwrap_or_default();
    out_json(&rows)
}

// ------------------------------------------------------------------ clipboard

/// Record the clipboard if it changed; true when history changed.
#[unsafe(no_mangle)]
pub extern "C" fn tb_clip_poll() -> bool {
    with_state(|s| {
        let changed = s.watcher.poll(&mut s.history, &s.store.config.clipboard);
        if changed {
            s.history_dirty = true;
        }
        changed
    })
    .unwrap_or(false)
}

/// Save history if it changed since the last save (call every few seconds).
#[unsafe(no_mangle)]
pub extern "C" fn tb_clip_save() {
    with_state(State::save_history);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_clip_list(q: *const c_char) -> *mut c_char {
    let q = unsafe { input(q) };
    let rows = with_state(|s| {
        s.history
            .filter(&q)
            .into_iter()
            .map(|e| e.row())
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    out_json(&rows)
}

/// Put an entry back on the clipboard (and move it to the top).
#[unsafe(no_mangle)]
pub extern "C" fn tb_clip_copy(id: u64) -> bool {
    with_state(|s| {
        let Some(e) = s.history.get(id) else {
            return false;
        };
        e.item.write_to_clipboard();
        s.watcher.skip_current();
        s.history.touch(id, now_secs());
        s.history_dirty = true;
        true
    })
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
pub extern "C" fn tb_clip_delete(id: u64) -> bool {
    with_state(|s| {
        let r = s.history.remove(id);
        s.history_dirty |= r;
        r
    })
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
pub extern "C" fn tb_clip_clear() {
    with_state(|s| {
        s.history.clear();
        s.history_dirty = true;
        s.save_history();
    });
}

/// PNG bytes of an image entry (free with [`tb_free_bytes`]), or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_clip_image(id: u64, len: *mut usize) -> *mut u8 {
    let bytes = with_state(|s| match s.history.get(id).map(|e| &e.item) {
        Some(PasteboardItem::Image(b)) => Some(b.clone()),
        _ => None,
    })
    .flatten();
    match bytes {
        Some(b) => {
            let mut b = b.into_boxed_slice();
            if !len.is_null() {
                unsafe { *len = b.len() };
            }
            let p = b.as_mut_ptr();
            std::mem::forget(b);
            p
        }
        None => std::ptr::null_mut(),
    }
}

/// Send ⌘V to the frontmost app (needs Accessibility).
#[unsafe(no_mangle)]
pub extern "C" fn tb_post_paste() {
    spaces::post_key(9, CG_FLAG_COMMAND);
}

// ------------------------------------------------------------------ config

/// The whole `shortcuts.toml` as JSON (shortcuts as strings like "hyper+c").
#[unsafe(no_mangle)]
pub extern "C" fn tb_config_get() -> *mut c_char {
    let v = with_state(|s| serde_json::to_value(&s.store.config).unwrap_or_default())
        .unwrap_or_default();
    out_json(&v)
}

/// [`ConfigStore::generation`]: reload Settings when it changes.
#[unsafe(no_mangle)]
pub extern "C" fn tb_config_generation() -> u64 {
    with_state(|s| s.store.generation).unwrap_or(0)
}

/// Save a change from Settings. `j` is the whole config (JSON in the shape
/// of [`tb_config_get`]) as the window has it, based on the snapshot of
/// `generation`; only what differs from that snapshot is applied, to the
/// file as it is on disk now (see [`KeysConfig::patch_file`]), then the
/// result is saved and applied. A stale generation is refused (the window
/// reloads and the user tries again). Returns `{"ok":bool,"message":…}`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_config_set(j: *const c_char, generation: u64) -> *mut c_char {
    let j = unsafe { input(j) };
    let res = with_state(|s| -> Result<(), String> {
        let incoming: KeysConfig = serde_json::from_str(&j).map_err(|e| e.to_string())?;
        let before = s.store.generation;
        let saved = s.store.save(&incoming, generation);
        // Also on a refused save that switched to the file (a conflict):
        // the taps, hotkeys and history must run what the store now has.
        if s.store.generation != before {
            s.history.set_limit(s.store.config.clipboard.history);
            s.sync();
        }
        saved
    })
    .unwrap_or_else(|| Err("not initialised".into()));
    out_json(&match res {
        Ok(()) => json!({"ok": true}),
        Err(e) => json!({"ok": false, "message": e}),
    })
}

/// Keycap glyphs for a shortcut string: `"hyper+c"` → `["✦","C"]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_shortcut_glyphs(s: *const c_char) -> *mut c_char {
    let s = unsafe { input(s) };
    let glyphs = s
        .parse::<Shortcut>()
        .map(|sc| shortcut_glyphs(&sc))
        .unwrap_or_default();
    out_json(&glyphs)
}

/// A shortcut string from a recorded key: `mods` uses Gecko's bits
/// (1 ctrl, 2 opt, 4 shift, 8 cmd). Null when it can't be a global hotkey.
#[unsafe(no_mangle)]
pub extern "C" fn tb_shortcut_make(key_code: u16, mods: u8) -> *mut c_char {
    let sc = Shortcut::new(key_code, Modifiers::from_bits(mods & 15));
    if sc.is_usable_as_hotkey() {
        out(sc.to_string())
    } else {
        std::ptr::null_mut()
    }
}

/// Like [`tb_shortcut_make`] but any key is allowed (a mouse button can
/// press a bare key like Escape).
#[unsafe(no_mangle)]
pub extern "C" fn tb_key_make(key_code: u16, mods: u8) -> *mut c_char {
    out(Shortcut::new(key_code, Modifiers::from_bits(mods & 15)).to_string())
}

/// `[key_code, mods]` of a shortcut string, mods in Gecko's bits; `null` if invalid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tb_shortcut_parse(s: *const c_char) -> *mut c_char {
    let s = unsafe { input(s) };
    match s.parse::<Shortcut>() {
        Ok(sc) => out_json(&json!([sc.key_code, sc.modifiers.bits()])),
        Err(_) => out("null"),
    }
}

// ------------------------------------------------------------------ keys daemon

#[unsafe(no_mangle)]
pub extern "C" fn tb_set_hotkey_callback(cb: Option<extern "C" fn(u32)>) {
    let p = cb.map(|f| f as *mut ()).unwrap_or(std::ptr::null_mut());
    HOTKEY_CB.store(p, Ordering::SeqCst);
}

/// Re-check Gecko / Mac Mouse Fix / Accessibility and start or stop both
/// taps. Returns status JSON.
#[unsafe(no_mangle)]
pub extern "C" fn tb_keys_refresh() -> *mut c_char {
    let v = with_state(|s| {
        // A broken file may have been fixed by hand since: read it again.
        // Still broken: keep the settings the app runs with.
        if s.store.reread_if_broken() {
            s.history.set_limit(s.store.config.clipboard.history);
        }
        s.sync();
        s.status()
    })
    .unwrap_or_default();
    out_json(&v)
}

/// Re-check only the mouse tap (leaves the keyboard tap and a held hyper
/// key alone); the app calls it every few seconds, since Mac Mouse Fix's
/// helper starting or quitting posts no workspace notification. Cheap and
/// a no-op when nothing changed. Returns status JSON.
/// The pointer entered (true) or left (false) Settings' button-capture
/// field: while true the mouse tap lets presses through untouched, so
/// existing bindings don't fire and the window sees the button.
#[unsafe(no_mangle)]
pub extern "C" fn tb_mouse_set_capturing(on: bool) {
    crate::mouse_tap::CAPTURING.store(on, Ordering::Relaxed);
    with_state(|s| s.capture = CaptureDetector::new(&s.store.config.mouse));
}

/// Feed the capture field: `kind` 0 = button down, 1 = up, 2 = timer tick;
/// `button` 3 = middle; `now` in seconds (NSEvent timestamps / system
/// uptime). Returns `{"button":4,"trigger":"click"}` once a gesture is
/// recognised, else `{"deadline":<when to tick>}` or `{}`.
#[unsafe(no_mangle)]
pub extern "C" fn tb_mouse_capture(kind: u8, button: u8, now: f64) -> *mut c_char {
    let v = with_state(|s| {
        let c = &mut s.capture;
        let done = match kind {
            0 => c.down(button, now),
            1 => c.up(button, now),
            _ => c.tick(now),
        };
        match done {
            Some((button, trigger)) => json!({"button": button, "trigger": trigger}),
            None => match c.next_deadline() {
                Some(d) => json!({"deadline": d}),
                None => json!({}),
            },
        }
    })
    .unwrap_or_default();
    out_json(&v)
}

#[unsafe(no_mangle)]
pub extern "C" fn tb_mouse_refresh() -> *mut c_char {
    let v = with_state(|s| {
        s.sync_mouse();
        s.status()
    })
    .unwrap_or_default();
    out_json(&v)
}

#[unsafe(no_mangle)]
pub extern "C" fn tb_keys_status() -> *mut c_char {
    let v = with_state(|s| s.status()).unwrap_or_default();
    out_json(&v)
}

/// Whether the tap is running (then it also handles the launcher hotkeys).
#[unsafe(no_mangle)]
pub extern "C" fn tb_keys_running() -> bool {
    with_state(|s| s.daemon.is_some()).unwrap_or(false)
}

/// Suspend bindings while a shortcut recorder is active.
#[unsafe(no_mangle)]
pub extern "C" fn tb_keys_set_recording(on: bool) {
    with_state(|s| {
        if let Some(d) = &s.daemon {
            d.set_recording(on);
        }
    });
}

/// Show the Accessibility prompt; true if already trusted.
#[unsafe(no_mangle)]
pub extern "C" fn tb_request_accessibility() -> bool {
    window::request_trust()
}

// ---------------------------------------------------------------- performance

static PERF: std::sync::Mutex<Option<crate::perf::Monitor>> = std::sync::Mutex::new(None);

/// Runs `f` on the monitor. Every Monitor call returns at once (it never
/// joins its thread), so holding this lock is always brief. A poisoned lock
/// is recovered rather than disabling perf for the rest of the session.
fn with_perf<R>(f: impl FnOnce(&mut crate::perf::Monitor) -> R) -> R {
    let mut g = PERF.lock().unwrap_or_else(|p| p.into_inner());
    f(g.get_or_insert_with(|| crate::perf::Monitor::new(crate::perf::HISTORY)))
}

/// Start (or retime) background sampling. `needs`: 1 temperatures,
/// 2 extras (thermal, fans, load), 4 top processes, 8 clocks + bandwidth.
#[unsafe(no_mangle)]
pub extern "C" fn tb_perf_start(interval_ms: u32, needs: u32) {
    with_perf(|m| {
        m.set_needs(crate::perf::Needs::from_bits(needs));
        m.start(Duration::from_millis(interval_ms.clamp(250, 10_000) as u64));
    });
}

/// Stop sampling.
#[unsafe(no_mangle)]
pub extern "C" fn tb_perf_stop() {
    with_perf(|m| m.stop());
}

/// `seq` of the newest sample (0 = none yet): poll this, fetch JSON only
/// when it changes.
#[unsafe(no_mangle)]
pub extern "C" fn tb_perf_seq() -> u64 {
    with_perf(|m| m.seq())
}

/// The latest sample as JSON (`null` before the first one).
#[unsafe(no_mangle)]
pub extern "C" fn tb_perf_latest() -> *mut c_char {
    out_json(&with_perf(|m| m.latest()))
}

/// Every kept sample of this run (oldest first) as a JSON array.
#[unsafe(no_mangle)]
pub extern "C" fn tb_perf_history() -> *mut c_char {
    out_json(&with_perf(|m| m.history()))
}
