//! The mouse event tap: button bindings and wheel rewriting from
//! [`crate::mouse`], applied to live events.
//!
//! One active tap at the HID location (ahead of every app, like Mac Mouse
//! Fix) on its own thread, separate from the keyboard tap so a slow mouse
//! callback can never time out the hyper key. Masks `OtherMouseDown/Up/Dragged`
//! (buttons 3+, left and right are never touched) and `ScrollWheel`.
//!
//! * Scroll: wheel ticks are edited in place (no allocation, no lock: the
//!   settings live in an atomic). Trackpad and Magic Mouse events pass.
//! * Buttons: events of unbound buttons pass untouched. Bound ones go
//!   through [`ButtonProcessor`]; its timers (hold, double-click window)
//!   are a `CFRunLoopTimer` on the same thread, so there are no races.
//!   Dragging a bound button before anything fired posts its real press
//!   and lets the drag through. If the tap gets disabled, every press in
//!   progress is forgotten (releases may have been missed).
//!
//! Needs only Accessibility (active taps and posting events).
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Instant;

use block2::RcBlock;
use log::{debug, info, warn};
use objc2::MainThreadMarker;
use objc2_core_foundation::{
    CFAbsoluteTimeGetCurrent, CFMachPort, CFRetained, CFRunLoop, CFRunLoopTimer, CGPoint,
    kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGAssociateMouseAndMouseCursorPosition, CGEvent, CGEventField, CGEventFlags,
    CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
    CGMouseButton,
};

use crate::config::AppHotkey;
use crate::hotkeys::{self, SendRunLoop, event_mask};
use crate::mouse::{
    AxisDelta, ButtonProcessor, Effect, MouseAction, MouseConfig, Press, Step, Verdict,
    WheelRewrite, is_wheel, key_flags,
};
use crate::spaces::{self, EVENT_MARKER};
use crate::system_actions;

/// Set while the pointer is over Settings' "click a mouse button here"
/// field: button presses then reach the window as they are, so the field
/// sees them and existing bindings don't fire.
pub static CAPTURING: AtomicBool = AtomicBool::new(false);

/// Whether some bound button is held (so wheel events may belong to it).
static BUTTON_HELD: AtomicBool = AtomicBool::new(false);

/// The direction (-1, 0, 1) of a wheel notch, vertical and horizontal;
/// `None` for trackpad / Magic Mouse scrolling.
fn wheel_notch(e: &CGEvent) -> Option<(i64, i64)> {
    let int = |f| CGEvent::integer_value_field(Some(e), f);
    if !is_wheel(
        int(CGEventField::ScrollWheelEventIsContinuous),
        int(CGEventField::ScrollWheelEventScrollPhase),
        int(CGEventField::ScrollWheelEventMomentumPhase),
    ) {
        return None;
    }
    let dir = |(lines, fixed, points)| {
        AxisDelta {
            lines: int(lines),
            fixed: CGEvent::double_value_field(Some(e), fixed),
            points: int(points),
        }
        .direction()
    };
    Some((dir(AXES[0]), dir(AXES[1])))
}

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

/// Monotonic seconds (wall-clock steps from NTP must not fire a hold early
/// or stretch the double-click window).
fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// A timer firing this close to a deadline counts as on time (run loop
/// timers may fire marginally early).
const TIMER_SLACK: f64 = 0.002;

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

/// Mark an event as ours and post it. The session tap sits after our HID
/// tap, so we never see it again.
fn post_marked(e: &CGEvent) {
    CGEvent::set_integer_value_field(Some(e), CGEventField::EventSourceUserData, EVENT_MARKER);
    CGEvent::post(CGEventTapLocation::SessionEventTap, Some(e));
}

fn cursor() -> CGPoint {
    CGEvent::new(None)
        .map(|e| CGEvent::location(Some(&e)))
        .unwrap_or_default()
}

/// Post `ty` (down/up/moved) of `button` (3 = middle) at `at` with `flags`.
fn post_button(ty: CGEventType, button: u8, at: CGPoint, flags: u64) {
    let number = u32::from(button.saturating_sub(1));
    if let Some(e) = CGEvent::new_mouse_event(None, ty, at, CGMouseButton(number)) {
        if ty != CGEventType::MouseMoved {
            CGEvent::set_integer_value_field(
                Some(&e),
                CGEventField::MouseEventButtonNumber,
                i64::from(number),
            );
            CGEvent::set_integer_value_field(Some(&e), CGEventField::MouseEventClickState, 1);
        }
        CGEvent::set_flags(Some(&e), CGEventFlags(flags));
        post_marked(&e);
    }
}

/// Post a plain click of `button` where and with the modifiers it was
/// pressed, then put the cursor back if it has moved since.
fn post_click(button: u8, press: Press) {
    let back = cursor();
    let at = CGPoint::new(press.x, press.y);
    post_button(CGEventType::OtherMouseDown, button, at, press.flags);
    post_button(CGEventType::OtherMouseUp, button, at, press.flags);
    if (back.x - at.x).hypot(back.y - at.y) > 0.5 {
        // A moved event rather than a warp: warping briefly freezes the mouse.
        post_button(CGEventType::MouseMoved, button, back, press.flags);
    }
}

/// Actions that need the main thread (AppKit, the symbolic hot key API).
fn perform_on_main(action: &MouseAction, hide_if_frontmost: bool) {
    use system_actions::shk;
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
        MouseAction::LookUp => system_actions::look_up(),
        MouseAction::SmartZoom => system_actions::smart_zoom(),
        MouseAction::MissionControl => system_actions::post_symbolic_hot_key(shk::MISSION_CONTROL),
        MouseAction::AppExpose => system_actions::post_symbolic_hot_key(shk::APP_EXPOSE),
        MouseAction::ShowDesktop => system_actions::post_symbolic_hot_key(shk::SHOW_DESKTOP),
        MouseAction::Launchpad => system_actions::launchpad(),
        MouseAction::Back => system_actions::back_forward(false),
        MouseAction::Forward => system_actions::back_forward(true),
        MouseAction::MoveLeftSpace => system_actions::post_symbolic_hot_key(shk::SPACE_LEFT),
        MouseAction::MoveRightSpace => system_actions::post_symbolic_hot_key(shk::SPACE_RIGHT),
        // Handled by the processor (replays) or not click actions.
        MouseAction::DefaultClick
        | MouseAction::MiddleClick
        | MouseAction::ScrollHorizontal
        | MouseAction::ScrollRotate
        | MouseAction::ScrollSwift
        | MouseAction::ScrollPrecise
        | MouseAction::DragSpaces
        | MouseAction::DragNavigate
        | MouseAction::ScrollDesktopLaunchpad
        | MouseAction::ScrollZoom
        | MouseAction::ScrollSpaces
        | MouseAction::ScrollVolume => {}
    }
}

fn step_on_main(step: Step) {
    use system_actions::shk;
    match step {
        Step::SpaceLeft => system_actions::post_symbolic_hot_key(shk::SPACE_LEFT),
        Step::SpaceRight => system_actions::post_symbolic_hot_key(shk::SPACE_RIGHT),
        Step::VolumeUp => system_actions::volume(true),
        Step::VolumeDown => system_actions::volume(false),
    }
}

fn on_main(ctx: &Ctx, f: impl Fn() + 'static) {
    let block = RcBlock::new(f);
    unsafe {
        ctx.main_loop
            .perform_block(kCFRunLoopCommonModes.map(|m| m.as_ref()), Some(&block));
    }
    ctx.main_loop.wake_up();
}

fn run_effects(ctx: &Ctx, effects: Vec<Effect>, hide_if_frontmost: bool) {
    for effect in effects {
        debug!("mouse: {effect:?}");
        match effect {
            Effect::Replay(button, press) => post_click(button, press),
            Effect::PressThrough(button, press) => post_button(
                CGEventType::OtherMouseDown,
                button,
                CGPoint::new(press.x, press.y),
                press.flags,
            ),
            // Keys and gesture events are posted right here: cheap, and
            // they keep their order.
            Effect::Run(MouseAction::Key(s)) => spaces::post_key(s.key_code, key_flags(s)),
            Effect::Run(MouseAction::SmartZoom) => system_actions::smart_zoom(),
            Effect::Run(action) => {
                on_main(ctx, move || perform_on_main(&action, hide_if_frontmost))
            }
            Effect::Step(step) => on_main(ctx, move || step_on_main(step)),
            Effect::Cursor(follow) => {
                let _ = CGAssociateMouseAndMouseCursorPosition(follow);
            }
            Effect::Pan { dx, dy } => system_actions::pan(dx, dy),
            Effect::Magnify { amount, phase } => system_actions::magnify(amount, phase),
            Effect::Rotate { amount, phase } => system_actions::rotate(amount, phase),
            Effect::Lines { v, h } => system_actions::scroll_lines(v, h),
        }
    }
}

/// Point the timer at `deadline` (monotonic seconds) or park it.
fn schedule(ctx: &Ctx, deadline: Option<f64>) {
    if let Some(t) = &ctx.timer {
        let wait = deadline.map_or(IDLE, |d| (d - now()).max(0.001));
        t.set_next_fire_date(CFAbsoluteTimeGetCurrent() + wait);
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
    BUTTON_HELD.store(b.processor.any_held(), Ordering::Relaxed);
    let hide = b.hide_if_frontmost;
    drop(b);
    schedule(ctx, deadline);
    run_effects(ctx, effects, hide);
    verdict
}

fn on_timer(ctx: &Ctx) {
    if ctx.active.load(Ordering::Relaxed) {
        with_buttons(ctx, |p, out| {
            p.tick(now() + TIMER_SLACK, out);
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
            // Releases may have been missed while it was off: forget every
            // press so no hold fires late and no next press is eaten.
            with_buttons(ctx, |p, out| {
                p.reset(out);
                Verdict::Pass
            });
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
            // A held button with a scroll binding takes wheel notches; the
            // lock is only taken while some bound button is held.
            if BUTTON_HELD.load(Ordering::Relaxed)
                && let Some((v, h)) = wheel_notch(e)
                && with_buttons(ctx, |p, out| p.scroll(now(), v, h, out)) == Verdict::Swallow
            {
                return std::ptr::null_mut();
            }
            rewrite_scroll(e, WheelRewrite::unpack(ctx.wheel.load(Ordering::Relaxed)));
            ev_ptr
        }
        CGEventType::OtherMouseDown
        | CGEventType::OtherMouseUp
        | CGEventType::OtherMouseDragged => {
            let number =
                CGEvent::integer_value_field(Some(e), CGEventField::MouseEventButtonNumber);
            let Ok(button) = u8::try_from(number + 1) else {
                return ev_ptr;
            };
            // Settings is capturing a button: new presses go to it untouched
            // (no binding fires). Releases and drags still go through the
            // processor so a press it already took finishes cleanly; for
            // presses it never saw they pass anyway.
            if ty == CGEventType::OtherMouseDown && CAPTURING.load(Ordering::Relaxed) {
                return ev_ptr;
            }
            let t = now();
            let at = CGEvent::location(Some(e));
            let verdict = with_buttons(ctx, |p, out| match ty {
                CGEventType::OtherMouseDown => {
                    let flags = CGEvent::flags(Some(e)).0;
                    p.down(
                        button,
                        t,
                        Press {
                            x: at.x,
                            y: at.y,
                            flags,
                        },
                        out,
                    )
                }
                CGEventType::OtherMouseUp => p.up(button, t, out),
                _ => {
                    // Deltas keep coming while the pointer is frozen.
                    let dx = CGEvent::integer_value_field(Some(e), CGEventField::MouseEventDeltaX);
                    let dy = CGEvent::integer_value_field(Some(e), CGEventField::MouseEventDeltaY);
                    p.drag(button, t, at.x, at.y, dx as f64, dy as f64, out)
                }
            });
            match verdict {
                Verdict::Pass => ev_ptr,
                Verdict::Swallow if ty == CGEventType::OtherMouseDragged => {
                    // The drag became real: its press was just posted, so
                    // post this drag after it to keep the order.
                    if let Some(copy) = CGEvent::new_copy(Some(e)) {
                        post_marked(&copy);
                    }
                    std::ptr::null_mut()
                }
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
                // Freed below once the run loop (and so every callback) is done.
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
                    CGEventType::OtherMouseDragged,
                    CGEventType::ScrollWheel,
                ]);
                let fail = |ctx: *mut Ctx| {
                    drop(unsafe { Box::from_raw(ctx) });
                    let _ = ready_tx.send(None);
                };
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
                    return fail(ctx);
                };
                let Some(source) = CFMachPort::new_run_loop_source(None, Some(&tap), 0) else {
                    CFMachPort::invalidate(&tap);
                    return fail(ctx);
                };
                let ctx_ptr = ctx as *const Ctx;
                let handler = RcBlock::new(move |_: *mut CFRunLoopTimer| {
                    on_timer(unsafe { &*ctx_ptr });
                });
                let timer = unsafe {
                    CFRunLoopTimer::with_handler(
                        None,
                        CFAbsoluteTimeGetCurrent() + IDLE,
                        IDLE,
                        0,
                        0,
                        Some(&handler),
                    )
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
                let _ = ready_tx.send(Some(SendRunLoop(rl.clone())));
                CFRunLoop::run();
                CGEvent::tap_enable(&tap, false);
                rl.remove_source(Some(&source), modes);
                CFMachPort::invalidate(&tap);
                if let Some(t) = &timer {
                    t.invalidate();
                }
                // Nothing can call back into ctx any more (same thread, tap
                // and timer invalidated), so it and its retains go now.
                drop(unsafe { Box::from_raw(ctx) });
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
        // Never leave the pointer frozen by a drag action.
        let _ = CGAssociateMouseAndMouseCursorPosition(true);
        BUTTON_HELD.store(false, Ordering::Relaxed);
        self.tap_loop.stop();
    }
}
