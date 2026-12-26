//! The mouse event tap: button bindings and wheel rewriting from
//! [`crate::mouse`], applied to live events.
//!
//! One active tap at the HID location (ahead of every app, like Mac Mouse
//! Fix) on its own thread, separate from the keyboard tap so a slow mouse
//! callback can never time out the hyper key. Masks `OtherMouseDown/Up`
//! (buttons 3+, left and right are never touched) and `ScrollWheel`.
//!
//! * Scroll: wheel ticks are edited in place (no allocation, no lock: the
//!   settings live in an atomic). Trackpad and Magic Mouse events pass.
//! * Buttons: events of unbound buttons pass untouched. Bound ones go
//!   through [`ButtonProcessor`]; its timers (hold, double-click window)
//!   are a `CFRunLoopTimer` on the same thread, so there are no races.
//!
//! Needs only Accessibility (active taps and posting events).
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use block2::RcBlock;
use log::{debug, info, warn};
use objc2::MainThreadMarker;
use objc2_core_foundation::{
    CFAbsoluteTimeGetCurrent, CFMachPort, CFRetained, CFRunLoop, CFRunLoopTimer,
    kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType, CGMouseButton,
};

use crate::config::AppHotkey;
use crate::hotkeys::{self, SendRunLoop, event_mask};
use crate::mouse::{
    AxisDelta, ButtonProcessor, Effect, MouseAction, MouseConfig, Verdict, WheelRewrite, is_wheel,
    key_flags,
};
use crate::spaces::{self, EVENT_MARKER};

/// Fire date offset for the idle timer (~30 years): it only fires when a
/// deadline is set.
const IDLE: f64 = 1.0e9;

const AXES: [(CGEventField, CGEventField, CGEventField); 2] = [
    (
        CGEventField::ScrollWheelEventDeltaAxis1,
        CGEventField::ScrollWheelEventFixedPtDeltaAxis1,
        CGEventField::ScrollWheelEventPointDeltaAxis1,
    ),
    (
        CGEventField::ScrollWheelEventDeltaAxis2,
        CGEventField::ScrollWheelEventFixedPtDeltaAxis2,
        CGEventField::ScrollWheelEventPointDeltaAxis2,
    ),
];

struct Buttons {
    processor: ButtonProcessor,
    hide_if_frontmost: bool,
}

struct Ctx {
    buttons: Arc<Mutex<Buttons>>,
    wheel: Arc<AtomicU32>,
    active: Arc<AtomicBool>,
    tap: Option<CFRetained<CFMachPort>>,
    timer: Option<CFRetained<CFRunLoopTimer>>,
    main_loop: CFRetained<CFRunLoop>,
}

fn now() -> f64 {
    CFAbsoluteTimeGetCurrent()
}

/// Edit a wheel tick in place; anything else (trackpad, Magic Mouse,
/// momentum) is left alone.
fn rewrite_scroll(e: &CGEvent, rw: WheelRewrite) {
    if rw.is_noop() {
        return;
    }
    let int = |f| CGEvent::integer_value_field(Some(e), f);
    if !is_wheel(
        int(CGEventField::ScrollWheelEventIsContinuous),
        int(CGEventField::ScrollWheelEventScrollPhase),
        int(CGEventField::ScrollWheelEventMomentumPhase),
    ) {
        return;
    }
    for (lines, fixed, points) in AXES {
        let d = AxisDelta {
            lines: int(lines),
            fixed: CGEvent::double_value_field(Some(e), fixed),
            points: int(points),
        };
        let out = rw.apply(d);
        if out != d {
            // Points last: setting the line delta can recompute it.
            CGEvent::set_integer_value_field(Some(e), lines, out.lines);
            CGEvent::set_double_value_field(Some(e), fixed, out.fixed);
            CGEvent::set_integer_value_field(Some(e), points, out.points);
        }
    }
}

/// Post a plain click of `button` (3 = middle) where the cursor is, with
/// the modifiers currently held.
fn post_click(button: u8) {
    let at = CGEvent::new(None)
        .map(|e| CGEvent::location(Some(&e)))
        .unwrap_or_default();
    let flags = CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState);
    let number = u32::from(button.saturating_sub(1));
    for ty in [CGEventType::OtherMouseDown, CGEventType::OtherMouseUp] {
        if let Some(e) = CGEvent::new_mouse_event(None, ty, at, CGMouseButton(number)) {
            CGEvent::set_integer_value_field(
                Some(&e),
                CGEventField::MouseEventButtonNumber,
                i64::from(number),
            );
            CGEvent::set_integer_value_field(Some(&e), CGEventField::MouseEventClickState, 1);
            CGEvent::set_integer_value_field(
                Some(&e),
                CGEventField::EventSourceUserData,
                EVENT_MARKER,
            );
            CGEvent::set_flags(Some(&e), CGEventFlags(flags.0));
            // The session tap sits after our HID tap, so we never see it again.
            CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&e));
        }
    }
}

/// Window, app and launcher actions; runs on the main thread.
fn perform_on_main(action: &MouseAction, hide_if_frontmost: bool) {
    let mtm = MainThreadMarker::new().expect("runs on the main run loop");
    match action {
        MouseAction::Key(s) => spaces::post_key(s.key_code, key_flags(*s)),
        MouseAction::Snap(a) => hotkeys::perform_snap(*a, mtm, false),
        MouseAction::App(bundle_id) => hotkeys::open_app(
            &AppHotkey {
                name: bundle_id.clone(),
                bundle_id: bundle_id.clone(),
                path: None,
                shortcut: None,
            },
            hide_if_frontmost,
        ),
        MouseAction::Launcher => hotkeys::fire_external(crate::ffi::HOTKEY_LAUNCHER),
        MouseAction::Clipboard => hotkeys::fire_external(crate::ffi::HOTKEY_CLIPBOARD),
    }
}

fn run_effects(ctx: &Ctx, effects: Vec<Effect>, hide_if_frontmost: bool) {
    for effect in effects {
        debug!("mouse: {effect:?}");
        match effect {
            Effect::Replay(button) => post_click(button),
            // Keys are posted right here: cheap, and they keep their order.
            Effect::Run(MouseAction::Key(s)) => spaces::post_key(s.key_code, key_flags(s)),
            Effect::Run(action) => {
                let block = RcBlock::new(move || perform_on_main(&action, hide_if_frontmost));
                unsafe {
                    ctx.main_loop
                        .perform_block(kCFRunLoopCommonModes.map(|m| m.as_ref()), Some(&block));
                }
                ctx.main_loop.wake_up();
            }
        }
    }
}

fn schedule(ctx: &Ctx, deadline: Option<f64>) {
    if let Some(t) = &ctx.timer {
        t.set_next_fire_date(deadline.unwrap_or_else(|| now() + IDLE));
    }
}

/// Feed the processor under the lock, then act outside it.
fn with_buttons(
    ctx: &Ctx,
    f: impl FnOnce(&mut ButtonProcessor, &mut Vec<Effect>) -> Verdict,
) -> Verdict {
    let mut effects = Vec::new();
    let Ok(mut b) = ctx.buttons.lock() else {
        return Verdict::Pass;
    };
    let verdict = f(&mut b.processor, &mut effects);
    let deadline = b.processor.next_deadline();
    let hide = b.hide_if_frontmost;
    drop(b);
    schedule(ctx, deadline);
    run_effects(ctx, effects, hide);
    verdict
}

fn on_timer(ctx: &Ctx) {
    if ctx.active.load(Ordering::Relaxed) {
        with_buttons(ctx, |p, out| {
            p.tick(now(), out);
            Verdict::Pass
        });
    }
}

unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    let ctx = unsafe { &*(user_info as *const Ctx) };
    let ev_ptr = event.as_ptr();
    let e = unsafe { event.as_ref() };
    let active = ctx.active.load(Ordering::Relaxed);
    if ty == CGEventType::TapDisabledByTimeout || ty == CGEventType::TapDisabledByUserInput {
        if active {
            warn!("mouse tap was disabled ({}), re-enabling", ty.0);
            if let Some(tap) = &ctx.tap {
                CGEvent::tap_enable(tap, true);
            }
        }
        return ev_ptr;
    }
    if !active
        || CGEvent::integer_value_field(Some(e), CGEventField::EventSourceUserData) == EVENT_MARKER
    {
        return ev_ptr;
    }
    match ty {
        CGEventType::ScrollWheel => {
            rewrite_scroll(e, WheelRewrite::unpack(ctx.wheel.load(Ordering::Relaxed)));
            ev_ptr
        }
        CGEventType::OtherMouseDown | CGEventType::OtherMouseUp => {
            let number =
                CGEvent::integer_value_field(Some(e), CGEventField::MouseEventButtonNumber);
            let Ok(button) = u8::try_from(number + 1) else {
                return ev_ptr;
            };
            let down = ty == CGEventType::OtherMouseDown;
            let t = now();
            let verdict = with_buttons(ctx, |p, out| {
                if down {
                    p.down(button, t, out)
                } else {
                    p.up(button, t, out)
                }
            });
            match verdict {
                Verdict::Pass => ev_ptr,
                Verdict::Swallow => std::ptr::null_mut(),
            }
        }
        _ => ev_ptr,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MouseError {
    #[error("couldn't create the mouse event tap (needs Accessibility)")]
    TapFailed,
}

/// A running mouse tap. Actions other than keys run on the main run loop.
pub struct MouseDaemon {
    buttons: Arc<Mutex<Buttons>>,
    wheel: Arc<AtomicU32>,
    active: Arc<AtomicBool>,
    tap_loop: CFRetained<CFRunLoop>,
    config: MouseConfig,
    hide_if_frontmost: bool,
}

impl MouseDaemon {
    pub fn start(config: MouseConfig, hide_if_frontmost: bool) -> Result<MouseDaemon, MouseError> {
        let buttons = Arc::new(Mutex::new(Buttons {
            processor: ButtonProcessor::new(&config),
            hide_if_frontmost,
        }));
        let wheel = Arc::new(AtomicU32::new(config.wheel().pack()));
        let active = Arc::new(AtomicBool::new(true));
        let main_loop = SendRunLoop(CFRunLoop::main().expect("main run loop"));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (b, w, a) = (buttons.clone(), wheel.clone(), active.clone());
        thread::Builder::new()
            .name("tourbillon-mouse-tap".into())
            .spawn(move || {
                // Leaked on purpose: the callbacks may run until the thread ends.
                let ctx = Box::into_raw(Box::new(Ctx {
                    buttons: b,
                    wheel: w,
                    active: a,
                    tap: None,
                    timer: None,
                    main_loop: main_loop.into_inner(),
                }));
                let mask = event_mask(&[
                    CGEventType::OtherMouseDown,
                    CGEventType::OtherMouseUp,
                    CGEventType::ScrollWheel,
                ]);
                let tap = unsafe {
                    CGEvent::tap_create(
                        CGEventTapLocation::HIDEventTap,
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
                let ctx_ptr = ctx as *const Ctx;
                let handler = RcBlock::new(move |_: *mut CFRunLoopTimer| {
                    on_timer(unsafe { &*ctx_ptr });
                });
                let timer = unsafe {
                    CFRunLoopTimer::with_handler(None, now() + IDLE, IDLE, 0, 0, Some(&handler))
                };
                let rl = CFRunLoop::current().expect("tap thread run loop");
                let modes = unsafe { kCFRunLoopCommonModes };
                rl.add_source(Some(&source), modes);
                if let Some(t) = &timer {
                    rl.add_timer(Some(t), modes);
                }
                unsafe {
                    (*ctx).tap = Some(tap.clone());
                    (*ctx).timer = timer.clone();
                }
                CGEvent::tap_enable(&tap, true);
                let _ = ready_tx.send(Some(SendRunLoop(rl)));
                CFRunLoop::run();
                CGEvent::tap_enable(&tap, false);
                CFMachPort::invalidate(&tap);
                if let Some(t) = &timer {
                    t.invalidate();
                }
                info!("mouse tap stopped");
            })
            .expect("spawn mouse tap thread");

        let Some(tap_loop) = ready_rx.recv().ok().flatten() else {
            return Err(MouseError::TapFailed);
        };
        info!(
            "mouse tap running: {} button bindings, wheel {:?}",
            config.buttons.len(),
            config.wheel()
        );
        Ok(MouseDaemon {
            buttons,
            wheel,
            active,
            tap_loop: tap_loop.into_inner(),
            config,
            hide_if_frontmost,
        })
    }

    /// Swap in a new config. An unchanged config keeps any click in progress.
    pub fn update(&mut self, config: &MouseConfig, hide_if_frontmost: bool) {
        if *config == self.config && hide_if_frontmost == self.hide_if_frontmost {
            return;
        }
        self.wheel.store(config.wheel().pack(), Ordering::Relaxed);
        if let Ok(mut b) = self.buttons.lock() {
            b.processor = ButtonProcessor::new(config);
            b.hide_if_frontmost = hide_if_frontmost;
        }
        self.config = config.clone();
        self.hide_if_frontmost = hide_if_frontmost;
    }

    /// Remove the tap. Events pass untouched from now on.
    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for MouseDaemon {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Relaxed);
        self.tap_loop.stop();
    }
}
