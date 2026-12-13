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
use std::sync::Arc;
use std::sync::mpsc;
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
        }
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
struct SendRunLoop(CFRetained<CFRunLoop>);
// SAFETY: see above; CFRunLoop references may be used from any thread.
unsafe impl Send for SendRunLoop {}

impl SendRunLoop {
    fn into_inner(self) -> CFRetained<CFRunLoop> {
        self.0
    }
}

struct TapContext {
    processor: KeyProcessor,
    tap: Option<CFRetained<CFMachPort>>,
    main_loop: CFRetained<CFRunLoop>,
    config: Arc<KeysConfig>,
    dry_run: bool,
}

fn event_mask(types: &[CGEventType]) -> CGEventMask {
    types.iter().fold(0, |m, t| m | (1 << t.0))
}

unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: user_info is the leaked TapContext, only used on the tap thread.
    let ctx = unsafe { &mut *(user_info as *mut TapContext) };
    let ev_ptr = event.as_ptr();
    // SAFETY: the event is valid for the duration of the callback.
    let e = unsafe { event.as_ref() };

    if ty == CGEventType::TapDisabledByTimeout || ty == CGEventType::TapDisabledByUserInput {
        warn!("event tap was disabled ({}), re-enabling", ty.0);
        if let Some(tap) = &ctx.tap {
            CGEvent::tap_enable(tap, true);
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
    let outcome = ctx.processor.process(ev, &frontmost);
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
            if ctx.dry_run {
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
            let config = ctx.config.clone();
            let dry_run = ctx.dry_run;
            let block = RcBlock::new(move || {
                let mtm = MainThreadMarker::new().expect("runs on the main run loop");
                perform(&action, &config, mtm, dry_run);
            });
            // SAFETY: the block is 'static and only touches owned data.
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

/// Install the event tap and run forever (until the process is stopped).
///
/// With `dry_run`, actions are logged instead of performed (snaps print the
/// frame they would set), and caps lock is not remapped.
pub fn run(config: KeysConfig, dry_run: bool) -> Result<(), DaemonError> {
    let _mtm = MainThreadMarker::new().ok_or(DaemonError::NotMainThread)?;
    for c in config.conflicts() {
        warn!(
            "{} is bound more than once: {} (the first one wins)",
            c.shortcut,
            c.owners.join(", ")
        );
    }
    let config = Arc::new(config);
    let main_loop = SendRunLoop(CFRunLoop::main().expect("main run loop"));
    let (ready_tx, ready_rx) = mpsc::channel();

    let tap_config = config.clone();
    thread::Builder::new()
        .name("tourbillon-keys-tap".into())
        .spawn(move || {
            let main_loop = main_loop.into_inner();
            let ctx = Box::into_raw(Box::new(TapContext {
                processor: KeyProcessor::new(&tap_config),
                tap: None,
                main_loop,
                config: tap_config,
                dry_run,
            }));
            let mask = event_mask(&[
                CGEventType::KeyDown,
                CGEventType::KeyUp,
                CGEventType::FlagsChanged,
            ]);
            // SAFETY: ctx lives for the rest of the process.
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
                let _ = ready_tx.send(false);
                return;
            };
            let Some(source) = CFMachPort::new_run_loop_source(None, Some(&tap), 0) else {
                let _ = ready_tx.send(false);
                return;
            };
            let rl = CFRunLoop::current().expect("tap thread run loop");
            // SAFETY: kCFRunLoopCommonModes is a valid static mode.
            rl.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
            CGEvent::tap_enable(&tap, true);
            // SAFETY: still only used from this thread.
            unsafe { (*ctx).tap = Some(tap) };
            let _ = ready_tx.send(true);
            CFRunLoop::run();
        })
        .expect("spawn tap thread");

    if !ready_rx.recv().unwrap_or(false) {
        return Err(DaemonError::TapFailed);
    }
    info!(
        "tourbillon-keys running: {} bindings, hyper key {}{}",
        config.bindings().len(),
        if config.hyper_key { "on" } else { "off" },
        if dry_run { " (dry run)" } else { "" }
    );
    CFRunLoop::run();
    error!("main run loop exited");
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
}
