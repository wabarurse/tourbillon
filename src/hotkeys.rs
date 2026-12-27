//! Global hotkeys: an event tap that turns key presses into actions.
//!
//! [`KeyProcessor`] is the pure decision logic (hyper key, bindings, per-app
//! aliases) and is unit tested. [`run`] installs a `CGEventTap` on a
//! background thread, feeds it events and executes actions on the main
//! thread's run loop.
//!
//! Requires the Accessibility permission: an *active* (event-modifying)
//! keyboard tap is only allowed for trusted processes.
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use block2::RcBlock;
use log::{debug, error, info, warn};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType,
};
use objc2_foundation::{NSString, NSURL};

use crate::config::{AppHotkey, HotkeyAction, KeysConfig};
use crate::hyper::{self, HyperOutcome, HyperState, KeyEventKind};
use crate::shortcuts::{CG_FLAGS_HYPER, Modifiers, Shortcut, keycode};
use crate::snap::SnapAction;
use crate::spaces::{self, EVENT_MARKER};
use crate::window;

/// A keyboard event as seen by the tap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub kind: KeyEventKind,
    pub key_code: u16,
    /// Raw `CGEventFlags`.
    pub flags: u64,
    pub autorepeat: bool,
}

/// What the tap should do with an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Let it through unchanged.
    Pass,
    /// Let it through with a new key code / flags.
    Rewrite { key_code: u16, flags: u64 },
    /// Drop it.
    Swallow,
    /// Drop it and run this action.
    Run(HotkeyAction),
    /// Drop it and toggle caps lock (fn + caps).
    ToggleCapsLock,
    /// Drop it and send Escape (caps tapped alone).
    SendEscape,
}

/// The tap's decision logic.
#[derive(Debug)]
pub struct KeyProcessor {
    enabled: bool,
    hyper: HyperState,
    bindings: HashMap<Shortcut, HotkeyAction>,
    aliases: Vec<(String, Shortcut, Shortcut)>,
    /// Keys whose key-down we consumed, so the key-up is consumed too.
    swallowed: HashSet<u16>,
    /// Keys whose key-down was rewritten by an alias.
    aliased: HashMap<u16, Shortcut>,
    /// While true (a shortcut recorder is active) bindings and aliases are
    /// ignored; the hyper key still works so `caps+x` can be recorded.
    pub recording: bool,
}

impl KeyProcessor {
    pub fn new(config: &KeysConfig) -> Self {
        Self {
            enabled: config.enabled,
            hyper: HyperState::new(config.enabled && config.hyper_key, config.hyper_tap_escape),
            bindings: config.bindings(),
            aliases: config
                .aliases
                .iter()
                .map(|a| (a.bundle_id.clone(), a.from, a.to))
                .collect(),
            swallowed: HashSet::new(),
            aliased: HashMap::new(),
            recording: false,
        }
    }

    /// Add bindings owned by the embedding app. Config bindings win on clashes.
    pub fn with_external(mut self, extra: &[(Shortcut, u32)]) -> Self {
        for (shortcut, id) in extra {
            if shortcut.is_usable_as_hotkey() {
                self.bindings
                    .entry(*shortcut)
                    .or_insert(HotkeyAction::External(*id));
            }
        }
        self
    }

    /// Decide what to do with `ev`. `frontmost` returns the bundle id of the
    /// frontmost app; it is only called when an alias could apply.
    pub fn process(&mut self, ev: KeyEvent, frontmost: &dyn Fn() -> Option<String>) -> Outcome {
        if !self.enabled {
            return Outcome::Pass;
        }
        let flags = match self
            .hyper
            .handle(ev.kind, ev.key_code, ev.flags, ev.autorepeat)
        {
            HyperOutcome::Continue { flags } => flags,
            HyperOutcome::Swallow => return Outcome::Swallow,
            HyperOutcome::ToggleCapsLock => return Outcome::ToggleCapsLock,
            HyperOutcome::SendEscape => return Outcome::SendEscape,
        };
        let changed = |key_code, flags| {
            if key_code == ev.key_code && flags == ev.flags {
                Outcome::Pass
            } else {
                Outcome::Rewrite { key_code, flags }
            }
        };
        match ev.kind {
            KeyEventKind::FlagsChanged => Outcome::Pass,
            KeyEventKind::KeyUp => {
                if self.swallowed.remove(&ev.key_code) {
                    return Outcome::Swallow;
                }
                if let Some(to) = self.aliased.remove(&ev.key_code) {
                    let flags = (flags & !CG_FLAGS_HYPER) | to.modifiers.to_cg_flags();
                    return changed(to.key_code, flags);
                }
                changed(ev.key_code, flags)
            }
            KeyEventKind::KeyDown if self.recording => changed(ev.key_code, flags),
            KeyEventKind::KeyDown => {
                let shortcut = Shortcut::new(ev.key_code, Modifiers::from_cg_flags(flags));
                if let Some(action) = self.bindings.get(&shortcut) {
                    self.swallowed.insert(ev.key_code);
                    return if ev.autorepeat {
                        Outcome::Swallow
                    } else {
                        Outcome::Run(action.clone())
                    };
                }
                if self.aliases.iter().any(|(_, from, _)| *from == shortcut)
                    && let Some(bundle) = frontmost()
                    && let Some((_, _, to)) = self
                        .aliases
                        .iter()
                        .find(|(b, from, _)| *from == shortcut && *b == bundle)
                {
                    self.aliased.insert(ev.key_code, *to);
                    let flags = (flags & !CG_FLAGS_HYPER) | to.modifiers.to_cg_flags();
                    return changed(to.key_code, flags);
                }
                changed(ev.key_code, flags)
            }
        }
    }
}

/// Bring an app to the front, launching it if needed (like Gecko's
/// `AppLauncher.open`). With `hide_if_frontmost`, hides it instead when it
/// is already frontmost.
pub fn open_app(app: &AppHotkey, hide_if_frontmost: bool) {
    let ws = NSWorkspace::sharedWorkspace();
    if hide_if_frontmost
        && let Some(front) = ws.frontmostApplication()
        && front
            .bundleIdentifier()
            .is_some_and(|b| b.to_string() == app.bundle_id)
    {
        info!("hiding {}", app.name);
        front.hide();
        return;
    }
    let url = ws
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(&app.bundle_id))
        .or_else(|| {
            app.path
                .as_deref()
                .and_then(|p| NSURL::from_file_path(std::path::Path::new(p)))
        });
    let Some(url) = url else {
        warn!("can't find {} ({})", app.name, app.bundle_id);
        return;
    };
    info!("opening {}", app.name);
    let config = NSWorkspaceOpenConfiguration::configuration();
    config.setActivates(true);
    ws.openApplicationAtURL_configuration_completionHandler(&url, &config, None);
}

/// Execute an action. Must run on the main thread.
pub fn perform(action: &HotkeyAction, config: &KeysConfig, mtm: MainThreadMarker, dry_run: bool) {
    match action {
        HotkeyAction::OpenApp(i) => {
            let Some(app) = config.apps.get(*i) else {
                return;
            };
            if dry_run {
                info!("[dry-run] would open {} ({})", app.name, app.bundle_id);
            } else {
                open_app(app, config.hide_if_frontmost);
            }
        }
        HotkeyAction::Snap(snap) => perform_snap(*snap, mtm, dry_run),
        HotkeyAction::External(id) => fire_external(*id),
    }
}

static EXTERNAL_CALLBACK: std::sync::OnceLock<Box<dyn Fn(u32) + Send + Sync>> =
    std::sync::OnceLock::new();

/// Register the callback for bindings owned by the embedding app. Only the
/// first registration counts.
pub fn set_external_callback(cb: Box<dyn Fn(u32) + Send + Sync>) {
    let _ = EXTERNAL_CALLBACK.set(cb);
}

/// Run the embedding app's binding `id` (see [`set_external_callback`]).
pub fn fire_external(id: u32) {
    if let Some(cb) = EXTERNAL_CALLBACK.get() {
        cb(id);
    }
}

/// Run one snap action on the focused window.
pub fn perform_snap(action: SnapAction, mtm: MainThreadMarker, dry_run: bool) {
    if let Some(step) = action.desktop_step() {
        if dry_run {
            info!("[dry-run] would {action}");
        } else if step.carries_window {
            spaces::slide_window_async(step.right);
        } else {
            spaces::switch_desktop(step.right);
        }
        return;
    }
    let result = if dry_run {
        window::plan_snap(action, mtm).inspect(|p| {
            info!("[dry-run] {action}: {} -> {}", p.from, p.to);
        })
    } else {
        window::snap_focused(action, mtm)
    };
    if let Err(e) = result {
        warn!("{action}: {e}");
    }
}

/// `CFRunLoop` is thread safe for `perform_block`/`wake_up`, which is all
/// the tap thread does with the main run loop.
pub(crate) struct SendRunLoop(pub(crate) CFRetained<CFRunLoop>);
unsafe impl Send for SendRunLoop {}

impl SendRunLoop {
    pub(crate) fn into_inner(self) -> CFRetained<CFRunLoop> {
        self.0
    }
}

/// State shared between the tap thread and the [`Daemon`] handle.
struct TapShared {
    processor: KeyProcessor,
    config: Arc<KeysConfig>,
    dry_run: bool,
    /// False once the daemon was stopped: every event passes untouched.
    active: bool,
}

struct TapContext {
    shared: Arc<Mutex<TapShared>>,
    tap: Option<CFRetained<CFMachPort>>,
    main_loop: CFRetained<CFRunLoop>,
}

pub(crate) fn event_mask(types: &[CGEventType]) -> CGEventMask {
    types.iter().fold(0, |m, t| m | (1 << t.0))
}

unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    let ctx = unsafe { &mut *(user_info as *mut TapContext) };
    let ev_ptr = event.as_ptr();
    let e = unsafe { event.as_ref() };

    if ty == CGEventType::TapDisabledByTimeout || ty == CGEventType::TapDisabledByUserInput {
        let active = ctx.shared.lock().map(|s| s.active).unwrap_or(false);
        if active {
            warn!("event tap was disabled ({}), re-enabling", ty.0);
            if let Some(tap) = &ctx.tap {
                CGEvent::tap_enable(tap, true);
            }
        }
        return ev_ptr;
    }
    if CGEvent::integer_value_field(Some(e), CGEventField::EventSourceUserData) == EVENT_MARKER {
        return ev_ptr;
    }
    let kind = match ty {
        CGEventType::KeyDown => KeyEventKind::KeyDown,
        CGEventType::KeyUp => KeyEventKind::KeyUp,
        CGEventType::FlagsChanged => KeyEventKind::FlagsChanged,
        _ => return ev_ptr,
    };
    let key_code = CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventKeycode) as u16;
    let ev = KeyEvent {
        kind,
        key_code,
        flags: CGEvent::flags(Some(e)).0,
        autorepeat: CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventAutorepeat)
            != 0,
    };
    let frontmost = || {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|a| a.bundleIdentifier())
            .map(|b| b.to_string())
    };
    let Ok(mut shared) = ctx.shared.lock() else {
        return ev_ptr;
    };
    if !shared.active {
        return ev_ptr;
    }
    let outcome = shared.processor.process(ev, &frontmost);
    let dry_run = shared.dry_run;
    let config = shared.config.clone();
    drop(shared);
    if outcome != Outcome::Pass {
        debug!("{ev:?} -> {outcome:?}");
    }
    match outcome {
        Outcome::Pass => ev_ptr,
        Outcome::Rewrite { key_code: k, flags } => {
            CGEvent::set_integer_value_field(
                Some(e),
                CGEventField::KeyboardEventKeycode,
                i64::from(k),
            );
            CGEvent::set_flags(Some(e), CGEventFlags(flags));
            ev_ptr
        }
        Outcome::Swallow => std::ptr::null_mut(),
        Outcome::ToggleCapsLock => {
            if dry_run {
                info!("[dry-run] would toggle caps lock");
            } else {
                info!("caps lock {:?}", hyper::toggle_caps_lock());
            }
            std::ptr::null_mut()
        }
        Outcome::SendEscape => {
            spaces::post_key(keycode::ESCAPE, 0);
            std::ptr::null_mut()
        }
        Outcome::Run(action) => {
            let block = RcBlock::new(move || {
                let mtm = MainThreadMarker::new().expect("runs on the main run loop");
                perform(&action, &config, mtm, dry_run);
            });
            unsafe {
                ctx.main_loop
                    .perform_block(kCFRunLoopCommonModes.map(|m| m.as_ref()), Some(&block));
            }
            ctx.main_loop.wake_up();
            std::ptr::null_mut()
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error(
        "couldn't create the keyboard event tap. Grant Accessibility (and Input Monitoring) \
         to this binary or your terminal in System Settings → Privacy & Security, then restart it"
    )]
    TapFailed,
    #[error("must be started on the main thread")]
    NotMainThread,
}

/// A running keyboard tap. Actions run on the main run loop, so the main
/// thread must run it (`CFRunLoop::run()` or an `NSApplication`).
pub struct Daemon {
    shared: Arc<Mutex<TapShared>>,
    tap_loop: CFRetained<CFRunLoop>,
    extra: Vec<(Shortcut, u32)>,
}

impl Daemon {
    /// Install the tap on a background thread. `extra` are bindings owned by
    /// the caller; when one fires, `on_external(id)` runs on the main thread.
    /// The callback is registered once per process (later ones are ignored).
    pub fn start(
        config: KeysConfig,
        extra: Vec<(Shortcut, u32)>,
        on_external: Option<Box<dyn Fn(u32) + Send + Sync>>,
        dry_run: bool,
    ) -> Result<Daemon, DaemonError> {
        let _mtm = MainThreadMarker::new().ok_or(DaemonError::NotMainThread)?;
        if let Some(cb) = on_external {
            set_external_callback(cb);
        }
        for c in config.conflicts() {
            warn!(
                "{} is bound more than once: {} (the first one wins)",
                c.shortcut,
                c.owners.join(", ")
            );
        }
        let shared = Arc::new(Mutex::new(TapShared {
            processor: KeyProcessor::new(&config).with_external(&extra),
            config: Arc::new(config),
            dry_run,
            active: true,
        }));
        let main_loop = SendRunLoop(CFRunLoop::main().expect("main run loop"));
        let (ready_tx, ready_rx) = mpsc::channel();
        let tap_shared = shared.clone();
        thread::Builder::new()
            .name("tourbillon-keys-tap".into())
            .spawn(move || {
                let main_loop = main_loop.into_inner();
                // Leaked on purpose: the tap callback may run until the thread ends.
                let ctx = Box::into_raw(Box::new(TapContext {
                    shared: tap_shared,
                    tap: None,
                    main_loop,
                }));
                let mask = event_mask(&[
                    CGEventType::KeyDown,
                    CGEventType::KeyUp,
                    CGEventType::FlagsChanged,
                ]);
                let tap = unsafe {
                    CGEvent::tap_create(
                        CGEventTapLocation::SessionEventTap,
                        CGEventTapPlacement::HeadInsertEventTap,
                        CGEventTapOptions::Default,
                        mask,
                        Some(tap_callback),
                        ctx.cast(),
                    )
                };
                let Some(tap) = tap else {
                    let _ = ready_tx.send(None);
                    return;
                };
                let Some(source) = CFMachPort::new_run_loop_source(None, Some(&tap), 0) else {
                    let _ = ready_tx.send(None);
                    return;
                };
                let rl = CFRunLoop::current().expect("tap thread run loop");
                rl.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
                CGEvent::tap_enable(&tap, true);
                unsafe { (*ctx).tap = Some(tap.clone()) };
                let _ = ready_tx.send(Some(SendRunLoop(rl)));
                CFRunLoop::run();
                CGEvent::tap_enable(&tap, false);
                CFMachPort::invalidate(&tap);
                info!("keyboard tap stopped");
            })
            .expect("spawn tap thread");

        let Some(tap_loop) = ready_rx.recv().ok().flatten() else {
            return Err(DaemonError::TapFailed);
        };
        let daemon = Daemon {
            shared,
            tap_loop: tap_loop.into_inner(),
            extra,
        };
        if let Ok(s) = daemon.shared.lock() {
            info!(
                "keyboard tap running: {} bindings, hyper key {}{}",
                s.config.bindings().len(),
                if s.config.hyper_key { "on" } else { "off" },
                if dry_run { " (dry run)" } else { "" }
            );
        }
        Ok(daemon)
    }

    /// Swap in a new config (and caller bindings, if given).
    pub fn update(&mut self, config: KeysConfig, extra: Option<Vec<(Shortcut, u32)>>) {
        if let Some(extra) = extra {
            self.extra = extra;
        }
        if let Ok(mut s) = self.shared.lock() {
            let recording = s.processor.recording;
            s.processor = KeyProcessor::new(&config).with_external(&self.extra);
            s.processor.recording = recording;
            s.config = Arc::new(config);
        }
    }

    /// Ignore bindings while a shortcut recorder is active.
    pub fn set_recording(&self, recording: bool) {
        if let Ok(mut s) = self.shared.lock() {
            s.processor.recording = recording;
        }
    }

    /// Remove the tap. Events pass untouched from now on.
    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut s) = self.shared.lock() {
            s.active = false;
        }
        self.tap_loop.stop();
    }
}

pub fn run(config: KeysConfig, dry_run: bool) -> Result<(), DaemonError> {
    let daemon = Daemon::start(config, Vec::new(), None, dry_run)?;
    CFRunLoop::run();
    error!("main run loop exited");
    drop(daemon);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeyAlias;
    use crate::shortcuts::{CG_FLAG_COMMAND, CG_FLAG_OPTION};
    use KeyEventKind::*;

    fn ev(kind: KeyEventKind, key_code: u16, flags: u64) -> KeyEvent {
        KeyEvent {
            kind,
            key_code,
            flags,
            autorepeat: false,
        }
    }

    fn config() -> KeysConfig {
        let mut cfg = KeysConfig::default();
        cfg.apps.push(AppHotkey {
            name: "ChatGPT".into(),
            bundle_id: "com.openai.codex".into(),
            path: None,
            shortcut: Some("hyper+g".parse().unwrap()),
        });
        cfg.aliases.push(KeyAlias {
            bundle_id: "com.tinyspeck.slackmacgap".into(),
            app_name: "Slack".into(),
            from: "cmd+i".parse().unwrap(),
            to: "cmd+k".parse().unwrap(),
        });
        cfg
    }

    const NONE: &dyn Fn() -> Option<String> = &|| None;

    #[test]
    fn caps_plus_key_opens_app() {
        let mut p = KeyProcessor::new(&config());
        assert_eq!(
            p.process(ev(KeyDown, keycode::F18, 0), NONE),
            Outcome::Swallow
        );
        assert_eq!(
            p.process(ev(KeyDown, 5, 0), NONE),
            Outcome::Run(HotkeyAction::OpenApp(0))
        );
        // Key repeat is swallowed without re-running.
        let mut rep = ev(KeyDown, 5, 0);
        rep.autorepeat = true;
        assert_eq!(p.process(rep, NONE), Outcome::Swallow);
        // Releasing caps first still swallows the matching key-up.
        assert_eq!(
            p.process(ev(KeyUp, keycode::F18, 0), NONE),
            Outcome::Swallow
        );
        assert_eq!(p.process(ev(KeyUp, 5, 0), NONE), Outcome::Swallow);
        // Plain g passes.
        assert_eq!(p.process(ev(KeyDown, 5, 0), NONE), Outcome::Pass);
    }

    #[test]
    fn real_hyper_chord_also_matches() {
        let mut p = KeyProcessor::new(&config());
        assert_eq!(
            p.process(ev(KeyDown, 5, CG_FLAGS_HYPER), NONE),
            Outcome::Run(HotkeyAction::OpenApp(0))
        );
    }

    #[test]
    fn unbound_hyper_keys_get_hyper_flags() {
        let mut p = KeyProcessor::new(&config());
        p.process(ev(KeyDown, keycode::F18, 0), NONE);
        assert_eq!(
            p.process(ev(KeyDown, 40, 0), NONE),
            Outcome::Rewrite {
                key_code: 40,
                flags: CG_FLAGS_HYPER
            }
        );
    }

    #[test]
    fn snap_shortcut_runs() {
        let mut p = KeyProcessor::new(&config());
        assert_eq!(
            p.process(ev(KeyDown, 0, CG_FLAG_OPTION), NONE),
            Outcome::Run(HotkeyAction::Snap(SnapAction::LeftHalf))
        );
        assert_eq!(
            p.process(ev(KeyUp, 0, CG_FLAG_OPTION), NONE),
            Outcome::Swallow
        );
        // opt+a with extra shift is not bound.
        assert_eq!(
            p.process(ev(KeyDown, 0, CG_FLAG_OPTION | 0x2_0000), NONE),
            Outcome::Pass
        );
    }

    #[test]
    fn aliases_apply_only_in_their_app() {
        let mut p = KeyProcessor::new(&config());
        let slack: &dyn Fn() -> Option<String> = &|| Some("com.tinyspeck.slackmacgap".into());
        assert_eq!(
            p.process(ev(KeyDown, 34, CG_FLAG_COMMAND), slack),
            Outcome::Rewrite {
                key_code: 40,
                flags: CG_FLAG_COMMAND
            }
        );
        assert_eq!(
            p.process(ev(KeyUp, 34, CG_FLAG_COMMAND), slack),
            Outcome::Rewrite {
                key_code: 40,
                flags: CG_FLAG_COMMAND
            }
        );
        let other: &dyn Fn() -> Option<String> = &|| Some("com.apple.Safari".into());
        assert_eq!(
            p.process(ev(KeyDown, 34, CG_FLAG_COMMAND), other),
            Outcome::Pass
        );
    }

    #[test]
    fn fn_caps_and_disabled() {
        let mut p = KeyProcessor::new(&config());
        p.process(
            ev(
                FlagsChanged,
                keycode::FUNCTION,
                crate::shortcuts::CG_FLAG_FN,
            ),
            NONE,
        );
        assert_eq!(
            p.process(ev(KeyDown, keycode::F18, 0), NONE),
            Outcome::ToggleCapsLock
        );

        let mut cfg = config();
        cfg.enabled = false;
        let mut p = KeyProcessor::new(&cfg);
        assert_eq!(p.process(ev(KeyDown, keycode::F18, 0), NONE), Outcome::Pass);
        assert_eq!(
            p.process(ev(KeyDown, 0, CG_FLAG_OPTION), NONE),
            Outcome::Pass
        );
    }

    #[test]
    fn mask_covers_key_events() {
        let m = event_mask(&[CGEventType::KeyDown, CGEventType::KeyUp]);
        assert_eq!(m, (1 << 10) | (1 << 11));
    }

    #[test]
    fn external_bindings_fire_and_lose_to_config() {
        let launcher: Shortcut = "opt+space".parse().unwrap();
        let clash: Shortcut = "opt+a".parse().unwrap(); // = left_half
        let mut p = KeyProcessor::new(&config()).with_external(&[(launcher, 1), (clash, 2)]);
        assert_eq!(
            p.process(ev(KeyDown, 49, CG_FLAG_OPTION), NONE),
            Outcome::Run(HotkeyAction::External(1))
        );
        assert_eq!(
            p.process(ev(KeyUp, 49, CG_FLAG_OPTION), NONE),
            Outcome::Swallow
        );
        assert_eq!(
            p.process(ev(KeyDown, 0, CG_FLAG_OPTION), NONE),
            Outcome::Run(HotkeyAction::Snap(SnapAction::LeftHalf))
        );
    }

    #[test]
    fn recording_ignores_bindings_but_keeps_hyper() {
        let mut p = KeyProcessor::new(&config());
        p.recording = true;
        assert_eq!(
            p.process(ev(KeyDown, keycode::F18, 0), NONE),
            Outcome::Swallow
        );
        // caps+g reaches the recorder as a hyper chord instead of opening ChatGPT.
        assert_eq!(
            p.process(ev(KeyDown, 5, 0), NONE),
            Outcome::Rewrite {
                key_code: 5,
                flags: CG_FLAGS_HYPER
            }
        );
        p.process(ev(KeyUp, keycode::F18, 0), NONE);
        p.recording = false;
        assert_eq!(
            p.process(ev(KeyDown, 0, CG_FLAG_OPTION), NONE),
            Outcome::Run(HotkeyAction::Snap(SnapAction::LeftHalf))
        );
    }
}
