//! Mouse buttons and the scroll wheel, the parts of Mac Mouse Fix that
//! tourbillon replaces: button bindings (click / double-click / hold),
//! reverse wheel scrolling and linear (unaccelerated) wheel scrolling.
//!
//! Everything here is pure so it can be unit tested; [`crate::mouse_tap`]
//! feeds it events from a `CGEventTap`.
//!
//! ```toml
//! [mouse]
//! reverse_wheel = false   # flip the wheel direction (trackpads are untouched)
//! linear_wheel = false    # a fixed distance per wheel notch: no acceleration, no inertia
//! wheel_lines = 3         # lines per notch when linear_wheel is on
//! hold_ms = 250           # press this long for a `hold`
//! double_click_ms = 260   # max gap between the clicks of a `double_click`
//!
//! [[mouse.buttons]]
//! button = 4              # 3 = middle, 4 = back, 5 = forward, up to 32
//! trigger = "click"       # click | double_click | hold
//! action = "key:cmd+["    # key:<shortcut> | snap:<action> | app:<bundle id> | launcher | clipboard
//! ```
use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::shortcuts::{CG_FLAG_FN, Shortcut, is_function_key, keycode};
use crate::snap::SnapAction;

/// Mac Mouse Fix's hold threshold.
pub const DEFAULT_HOLD_MS: u32 = 250;
/// Mac Mouse Fix's multi-click window.
pub const DEFAULT_DOUBLE_CLICK_MS: u32 = 260;
/// Three lines (30 px) per notch: the classic wheel step, and what Mac Mouse
/// Fix's "medium" speed gives for a slow notch with smoothing off.
pub const DEFAULT_WHEEL_LINES: u32 = 3;
/// Most lines per notch accepted; larger values are clamped.
pub const MAX_WHEEL_LINES: u32 = 20;
/// Pixels per line in posted wheel events (Mac Mouse Fix uses the same).
pub const PX_PER_LINE: i64 = 10;
/// Left (1) and right (2) are never remapped.
pub const MIN_BUTTON: u8 = 3;
pub const MAX_BUTTON: u8 = 32;

fn default_hold_ms() -> u32 {
    DEFAULT_HOLD_MS
}

fn default_double_click_ms() -> u32 {
    DEFAULT_DOUBLE_CLICK_MS
}

fn default_wheel_lines() -> u32 {
    DEFAULT_WHEEL_LINES
}

/// A `[mouse]` section that didn't parse: kept verbatim so saving the
/// config doesn't throw away what the user wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct InvalidMouse {
    pub error: String,
    pub raw: toml::Value,
}

/// `[mouse]` in `shortcuts.toml`. Unknown keys (a typo like `reverse_weel`
/// or `[[mouse.button]]`) make the section invalid instead of vanishing on
/// the next save.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MouseConfig {
    /// Flip the direction of mouse wheels (not trackpads or Magic Mouse).
    #[serde(default)]
    pub reverse_wheel: bool,
    /// Every wheel notch scrolls exactly `wheel_lines` lines.
    #[serde(default)]
    pub linear_wheel: bool,
    #[serde(default = "default_wheel_lines")]
    pub wheel_lines: u32,
    #[serde(default = "default_hold_ms")]
    pub hold_ms: u32,
    #[serde(default = "default_double_click_ms")]
    pub double_click_ms: u32,
    #[serde(default)]
    pub buttons: Vec<MouseBinding>,
    /// Set when the section in the file was invalid; everything else is
    /// then the defaults.
    #[serde(skip)]
    pub invalid: Option<InvalidMouse>,
}

impl Default for MouseConfig {
    fn default() -> Self {
        Self {
            reverse_wheel: false,
            linear_wheel: false,
            wheel_lines: DEFAULT_WHEEL_LINES,
            hold_ms: DEFAULT_HOLD_MS,
            double_click_ms: DEFAULT_DOUBLE_CLICK_MS,
            buttons: Vec::new(),
            invalid: None,
        }
    }
}

/// Deserialize `[mouse]` without failing the whole config: a bad section
/// gives the defaults plus [`MouseConfig::invalid`].
pub(crate) fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<MouseConfig, D::Error> {
    let raw = toml::Value::deserialize(d)?;
    Ok(match raw.clone().try_into::<MouseConfig>() {
        Ok(c) => c,
        Err(e) => {
            let error = e.to_string().trim().to_string();
            log::warn!("[mouse] ignored, using defaults: {error}");
            MouseConfig {
                invalid: Some(InvalidMouse { error, raw }),
                ..MouseConfig::default()
            }
        }
    })
}

impl MouseConfig {
    /// Whether anything needs the mouse event tap.
    pub fn wants_tap(&self) -> bool {
        self.reverse_wheel || self.linear_wheel || !self.buttons.is_empty()
    }

    /// How wheel ticks are rewritten.
    pub fn wheel(&self) -> WheelRewrite {
        WheelRewrite {
            reverse: self.reverse_wheel,
            lines: self
                .linear_wheel
                .then(|| self.wheel_lines.clamp(1, MAX_WHEEL_LINES)),
        }
    }
}

/// One `[[mouse.buttons]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MouseBinding {
    #[serde(deserialize_with = "button_number")]
    pub button: u8,
    pub trigger: Trigger,
    pub action: MouseAction,
}

fn button_number<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let n = u8::deserialize(d)?;
    if (MIN_BUTTON..=MAX_BUTTON).contains(&n) {
        Ok(n)
    } else {
        Err(serde::de::Error::custom(format!(
            "mouse button {n} can't be bound (use {MIN_BUTTON}–{MAX_BUTTON}; 3 = middle)"
        )))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Click,
    DoubleClick,
    Hold,
}

/// What a mouse button does.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MouseAction {
    /// Press this key combination.
    Key(Shortcut),
    Snap(SnapAction),
    /// Open (or focus) the app with this bundle id.
    App(String),
    /// Toggle the launcher panel.
    Launcher,
    /// Open the launcher in clipboard history.
    Clipboard,
}

impl fmt::Display for MouseAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(s) => write!(f, "key:{s}"),
            Self::Snap(a) => write!(f, "snap:{a}"),
            Self::App(b) => write!(f, "app:{b}"),
            Self::Launcher => f.write_str("launcher"),
            Self::Clipboard => f.write_str("clipboard"),
        }
    }
}

impl FromStr for MouseAction {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        match s.split_once(':') {
            Some(("key", k)) => k.parse().map(Self::Key).map_err(|e| format!("`{s}`: {e}")),
            Some(("snap", a)) => a.parse().map(Self::Snap),
            Some(("app", b)) if !b.trim().is_empty() => Ok(Self::App(b.trim().to_string())),
            None if s == "launcher" => Ok(Self::Launcher),
            None if s == "clipboard" => Ok(Self::Clipboard),
            _ => Err(format!(
                "unknown mouse action `{s}` (use key:<shortcut>, snap:<action>, app:<bundle id>, launcher or clipboard)"
            )),
        }
    }
}

impl Serialize for MouseAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MouseAction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// `CGEventFlags` to post a key action with. Arrows, F-keys and the
/// navigation block carry the fn flag on real keyboards, and some apps
/// only match them with it.
pub fn key_flags(shortcut: Shortcut) -> u64 {
    const NAV_KEYS: [u16; 5] = [115, 116, 117, 119, 121]; // home, page up, fwd delete, end, page down
    let code = shortcut.key_code;
    let fn_key = is_function_key(code)
        || (keycode::LEFT_ARROW..=keycode::UP_ARROW).contains(&code)
        || NAV_KEYS.contains(&code);
    shortcut.modifiers.to_cg_flags() | if fn_key { CG_FLAG_FN } else { 0 }
}

// ------------------------------------------------------------------ scroll wheel

/// A notched mouse wheel, as opposed to a trackpad or Magic Mouse: those
/// send continuous (pixel) deltas and gesture/momentum phases.
pub fn is_wheel(continuous: i64, scroll_phase: i64, momentum_phase: i64) -> bool {
    continuous == 0 && scroll_phase == 0 && momentum_phase == 0
}

/// One axis of a scroll event: `DeltaAxis` (lines), `FixedPtDeltaAxis`
/// (lines, fractional) and `PointDeltaAxis` (pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisDelta {
    pub lines: i64,
    pub fixed: f64,
    pub points: i64,
}

impl AxisDelta {
    /// -1, 0 or 1. macOS's acceleration can leave `lines` at 0 for a slow
    /// notch, so the fractional value decides first.
    pub fn direction(&self) -> i64 {
        if self.fixed != 0.0 {
            self.fixed.signum() as i64
        } else if self.lines != 0 {
            self.lines.signum()
        } else {
            self.points.signum()
        }
    }
}

/// How wheel ticks are changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WheelRewrite {
    pub reverse: bool,
    /// `Some(n)`: every notch scrolls exactly `n` lines, whatever macOS's
    /// acceleration made of it.
    pub lines: Option<u32>,
}

impl WheelRewrite {
    pub fn is_noop(&self) -> bool {
        !self.reverse && self.lines.is_none()
    }

    pub fn apply(&self, d: AxisDelta) -> AxisDelta {
        let dir = d.direction();
        if dir == 0 {
            return d;
        }
        let out = match self.lines {
            Some(n) => {
                let lines = dir * i64::from(n);
                AxisDelta {
                    lines,
                    fixed: lines as f64,
                    points: lines * PX_PER_LINE,
                }
            }
            None => d,
        };
        if self.reverse {
            AxisDelta {
                lines: -out.lines,
                fixed: -out.fixed,
                points: -out.points,
            }
        } else {
            out
        }
    }

    /// Packed into a `u32` so the tap can read it without a lock:
    /// bit 31 = reverse, the low bits = lines (0 = not linear).
    pub fn pack(&self) -> u32 {
        (u32::from(self.reverse) << 31) | self.lines.unwrap_or(0)
    }

    pub fn unpack(bits: u32) -> Self {
        let lines = bits & !(1 << 31);
        Self {
            reverse: bits & (1 << 31) != 0,
            lines: (lines != 0).then_some(lines),
        }
    }
}

// ------------------------------------------------------------------ buttons

/// What the tap does with the button event it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Swallow,
}

/// Moving a pressed button this far (px) turns it into a plain drag
/// (Mac Mouse Fix's drag threshold).
pub const DRAG_THRESHOLD_PX: f64 = 7.0;

/// Where, and with which modifier flags, a button went down.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Press {
    pub x: f64,
    pub y: f64,
    pub flags: u64,
}

/// Side effects of an event or a timer.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Run(MouseAction),
    /// Post a plain click of this button, where and as it was pressed: it
    /// was swallowed, but none of its bound triggers happened.
    Replay(u8, Press),
    /// The pressed button is being dragged: post its real press (where it
    /// was pressed), then the current drag event. The rest of the drag and
    /// the release pass through.
    PressThrough(u8, Press),
}

#[derive(Debug, Clone, Default)]
struct ButtonBindings {
    click: Option<MouseAction>,
    double: Option<MouseAction>,
    hold: Option<MouseAction>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// Pressed, no trigger decided yet.
    Down { since: f64, press: Press },
    /// Released after one click; a second press within the window is a
    /// double-click (only used when a double-click is bound).
    AwaitingSecond { until: f64, press: Press },
    /// An action fired on the press (or the hold timer): swallow the release.
    Fired,
    /// Turned into a drag; its real press was posted, so the release passes.
    Dragging,
}

/// The click / double-click / hold state machine for buttons 3 and up,
/// modelled on Mac Mouse Fix's `ClickCycle`. Times are in seconds.
///
/// When an action fires, depending on what else the button has bound:
/// * click only: on press (no delay)
/// * click + hold: click on release (before the hold time), hold on the timer
/// * double-click bound: click when the double-click window runs out
///
/// Unbound buttons pass untouched. A bound button whose triggers didn't
/// happen (e.g. a quick click on a hold-only button) is replayed as a click,
/// and one that is dragged before anything fired becomes a plain drag.
#[derive(Debug, Clone)]
pub struct ButtonProcessor {
    bindings: HashMap<u8, ButtonBindings>,
    hold: f64,
    double_click: f64,
    phases: HashMap<u8, Phase>,
}

impl ButtonProcessor {
    pub fn new(config: &MouseConfig) -> Self {
        let mut bindings: HashMap<u8, ButtonBindings> = HashMap::new();
        for b in &config.buttons {
            let entry = bindings.entry(b.button).or_default();
            let slot = match b.trigger {
                Trigger::Click => &mut entry.click,
                Trigger::DoubleClick => &mut entry.double,
                Trigger::Hold => &mut entry.hold,
            };
            // The first binding for a button + trigger wins.
            slot.get_or_insert_with(|| b.action.clone());
        }
        Self {
            bindings,
            hold: f64::from(config.hold_ms) / 1000.0,
            double_click: f64::from(config.double_click_ms) / 1000.0,
            phases: HashMap::new(),
        }
    }

    pub fn is_bound(&self, button: u8) -> bool {
        self.bindings.contains_key(&button)
    }

    /// Forget every press in progress (the tap was disabled and may have
    /// missed releases).
    pub fn reset(&mut self) {
        self.phases.clear();
    }

    pub fn down(&mut self, button: u8, now: f64, press: Press, out: &mut Vec<Effect>) -> Verdict {
        self.tick(now, out);
        let Some(b) = self.bindings.get(&button) else {
            return Verdict::Pass;
        };
        match self.phases.get(&button) {
            Some(Phase::AwaitingSecond { .. }) => {
                if let Some(a) = &b.double {
                    out.push(Effect::Run(a.clone()));
                }
                self.phases.insert(button, Phase::Fired);
            }
            Some(Phase::Down { .. }) => {} // a second press without a release: keep the cycle
            // `Fired`/`Dragging` with a new press: the release was missed.
            _ if b.hold.is_none() && b.double.is_none() => {
                if let Some(a) = &b.click {
                    out.push(Effect::Run(a.clone()));
                }
                self.phases.insert(button, Phase::Fired);
            }
            _ => {
                self.phases
                    .insert(button, Phase::Down { since: now, press });
            }
        }
        Verdict::Swallow
    }

    /// The pressed `button` moved to (`x`, `y`). Past [`DRAG_THRESHOLD_PX`]
    /// from where it was pressed, before any trigger fired, the cycle ends
    /// and it becomes an ordinary drag: [`Effect::PressThrough`] and
    /// `Swallow` (the tap re-posts this drag after the press). Every other
    /// drag passes: dropping drags would freeze the cursor.
    pub fn drag(&mut self, button: u8, now: f64, x: f64, y: f64, out: &mut Vec<Effect>) -> Verdict {
        self.tick(now, out);
        if let Some(Phase::Down { press, .. }) = self.phases.get(&button).copied()
            && (x - press.x).hypot(y - press.y) >= DRAG_THRESHOLD_PX
        {
            out.push(Effect::PressThrough(button, press));
            self.phases.insert(button, Phase::Dragging);
            return Verdict::Swallow;
        }
        Verdict::Pass
    }

    pub fn up(&mut self, button: u8, now: f64, out: &mut Vec<Effect>) -> Verdict {
        self.tick(now, out);
        let Some(b) = self.bindings.get(&button) else {
            return Verdict::Pass;
        };
        match self.phases.get(&button).copied() {
            // A press we never saw (bindings changed while it was down).
            None | Some(Phase::AwaitingSecond { .. }) => return Verdict::Pass,
            Some(Phase::Dragging) => {
                self.phases.remove(&button);
                return Verdict::Pass;
            }
            Some(Phase::Fired) => {
                self.phases.remove(&button);
            }
            Some(Phase::Down { press, .. }) if b.double.is_some() => {
                self.phases.insert(
                    button,
                    Phase::AwaitingSecond {
                        until: now + self.double_click,
                        press,
                    },
                );
            }
            Some(Phase::Down { press, .. }) => {
                out.push(click_or_replay(b, button, press));
                self.phases.remove(&button);
            }
        }
        Verdict::Swallow
    }

    /// Fire the triggers whose time has come.
    pub fn tick(&mut self, now: f64, out: &mut Vec<Effect>) {
        let mut buttons: Vec<u8> = self.phases.keys().copied().collect();
        buttons.sort_unstable();
        for button in buttons {
            let Some(b) = self.bindings.get(&button) else {
                self.phases.remove(&button);
                continue;
            };
            match self.phases[&button] {
                Phase::Down { since, .. } if now >= since + self.hold => {
                    if let Some(a) = &b.hold {
                        out.push(Effect::Run(a.clone()));
                        self.phases.insert(button, Phase::Fired);
                    }
                }
                Phase::AwaitingSecond { until, press } if now >= until => {
                    out.push(click_or_replay(b, button, press));
                    self.phases.remove(&button);
                }
                _ => {}
            }
        }
    }

    /// When [`Self::tick`] next has something to do.
    pub fn next_deadline(&self) -> Option<f64> {
        self.phases
            .iter()
            .filter_map(|(button, phase)| match *phase {
                Phase::Down { since, .. } if self.bindings.get(button)?.hold.is_some() => {
                    Some(since + self.hold)
                }
                Phase::AwaitingSecond { until, .. } => Some(until),
                _ => None,
            })
            .min_by(f64::total_cmp)
    }
}

// ------------------------------------------------------------------ capture

/// Settings' "click a mouse button here" field: works out which button and
/// trigger the user just performed, with the same timings as the bindings
/// (Mac Mouse Fix's "+" field). Times are in seconds.
///
/// * held past the hold time → `hold` (reported while still held)
/// * released, then pressed again within the double-click window →
///   `double_click` (reported on the second press)
/// * released and the window runs out → `click`
#[derive(Debug, Clone)]
pub struct CaptureDetector {
    hold: f64,
    double_click: f64,
    state: Capture,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Capture {
    Idle,
    Down {
        button: u8,
        since: f64,
    },
    Released {
        button: u8,
        until: f64,
    },
    /// Reported (hold or double-click); waiting for the release.
    Done {
        button: u8,
    },
}

impl CaptureDetector {
    pub fn new(config: &MouseConfig) -> Self {
        Self {
            hold: f64::from(config.hold_ms) / 1000.0,
            double_click: f64::from(config.double_click_ms) / 1000.0,
            state: Capture::Idle,
        }
    }

    pub fn reset(&mut self) {
        self.state = Capture::Idle;
    }

    /// A button went down. Returns a finished capture, if any.
    pub fn down(&mut self, button: u8, now: f64) -> Option<(u8, Trigger)> {
        if let Some(done) = self.tick(now) {
            // The previous gesture ended before this press (the caller's
            // timer was late): report it; this press is dropped.
            self.state = Capture::Idle;
            return Some(done);
        }
        match self.state {
            Capture::Idle => {
                self.state = Capture::Down { button, since: now };
                None
            }
            Capture::Released { button: b, .. } if b == button => {
                self.state = Capture::Done { button };
                Some((button, Trigger::DoubleClick))
            }
            // Another button after a click: the click stands.
            Capture::Released { button: b, .. } => {
                self.state = Capture::Down { button, since: now };
                Some((b, Trigger::Click))
            }
            // A second button while one is held: ignored.
            Capture::Down { .. } | Capture::Done { .. } => None,
        }
    }

    /// A button went up. Returns a finished capture, if any.
    pub fn up(&mut self, button: u8, now: f64) -> Option<(u8, Trigger)> {
        match self.state {
            Capture::Down { button: b, since } if b == button => {
                if now >= since + self.hold {
                    // The timer was late: it was a hold.
                    self.state = Capture::Idle;
                    return Some((button, Trigger::Hold));
                }
                self.state = Capture::Released {
                    button,
                    until: now + self.double_click,
                };
                None
            }
            Capture::Done { button: b } if b == button => {
                self.state = Capture::Idle;
                None
            }
            _ => None,
        }
    }

    /// Report what the passing of time decided (hold reached, double-click
    /// window over).
    pub fn tick(&mut self, now: f64) -> Option<(u8, Trigger)> {
        match self.state {
            Capture::Down { button, since } if now >= since + self.hold => {
                self.state = Capture::Done { button };
                Some((button, Trigger::Hold))
            }
            Capture::Released { button, until } if now >= until => {
                self.state = Capture::Idle;
                Some((button, Trigger::Click))
            }
            _ => None,
        }
    }

    /// When [`Self::tick`] next has something to decide.
    pub fn next_deadline(&self) -> Option<f64> {
        match self.state {
            Capture::Down { since, .. } => Some(since + self.hold),
            Capture::Released { until, .. } => Some(until),
            _ => None,
        }
    }
}

fn click_or_replay(b: &ButtonBindings, button: u8, press: Press) -> Effect {
    match &b.click {
        Some(a) => Effect::Run(a.clone()),
        None => Effect::Replay(button, press),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::{CG_FLAG_COMMAND, CG_FLAG_OPTION};

    fn cfg(bindings: &[(u8, Trigger, &str)]) -> MouseConfig {
        MouseConfig {
            buttons: bindings
                .iter()
                .map(|(button, trigger, action)| MouseBinding {
                    button: *button,
                    trigger: *trigger,
                    action: action.parse().unwrap(),
                })
                .collect(),
            ..MouseConfig::default()
        }
    }

    fn run(a: &str) -> Effect {
        Effect::Run(a.parse().unwrap())
    }

    #[derive(Debug, Clone, Copy)]
    enum Ev {
        /// Pressed at (0, 0) with no modifiers.
        Down(u8, f64),
        DownAt(u8, f64, Press),
        Up(u8, f64),
        Drag(u8, f64, f64, f64),
        Tick(f64),
        Reset,
    }
    use Ev::*;

    const ORIGIN: Press = Press {
        x: 0.0,
        y: 0.0,
        flags: 0,
    };

    fn replay(button: u8) -> Effect {
        Effect::Replay(button, ORIGIN)
    }

    /// Feed events; returns each event's verdict (None for ticks) and every effect.
    fn feed(p: &mut ButtonProcessor, events: &[Ev]) -> (Vec<Option<Verdict>>, Vec<Effect>) {
        let mut out = Vec::new();
        let verdicts = events
            .iter()
            .map(|e| match *e {
                Down(b, t) => Some(p.down(b, t, ORIGIN, &mut out)),
                DownAt(b, t, press) => Some(p.down(b, t, press, &mut out)),
                Up(b, t) => Some(p.up(b, t, &mut out)),
                Drag(b, t, x, y) => Some(p.drag(b, t, x, y, &mut out)),
                Tick(t) => {
                    p.tick(t, &mut out);
                    None
                }
                Reset => {
                    p.reset();
                    None
                }
            })
            .collect();
        (verdicts, out)
    }

    const S: Option<Verdict> = Some(Verdict::Swallow);
    const P: Option<Verdict> = Some(Verdict::Pass);

    #[test]
    fn button_triggers() {
        use Trigger::*;
        let click = (4, Click, "key:cmd+[");
        let double = (4, DoubleClick, "launcher");
        let hold = (4, Hold, "snap:maximize");
        // (bindings, events, verdicts, effects)
        type Case = (
            Vec<(u8, Trigger, &'static str)>,
            Vec<Ev>,
            Vec<Option<Verdict>>,
            Vec<Effect>,
        );
        let cases: Vec<Case> = vec![
            // Click only: fires on the press, the release is swallowed too.
            (
                vec![click],
                vec![Down(4, 0.0), Up(4, 0.05)],
                vec![S, S],
                vec![run("key:cmd+[")],
            ),
            // Unbound buttons pass untouched.
            (
                vec![click],
                vec![Down(3, 0.0), Up(3, 0.05)],
                vec![P, P],
                vec![],
            ),
            // Click + hold, quick click: click on release.
            (
                vec![click, hold],
                vec![Down(4, 0.0), Up(4, 0.1)],
                vec![S, S],
                vec![run("key:cmd+[")],
            ),
            // Click + hold, held: hold fires on the timer, nothing on release.
            (
                vec![click, hold],
                vec![Down(4, 0.0), Tick(0.2), Tick(0.25), Up(4, 0.6)],
                vec![S, None, None, S],
                vec![run("snap:maximize")],
            ),
            // Hold only, quick click: the click is replayed, not lost.
            (
                vec![hold],
                vec![Down(4, 0.0), Up(4, 0.1)],
                vec![S, S],
                vec![replay(4)],
            ),
            // Hold only, released just before the hold time: still a click.
            (
                vec![hold],
                vec![Down(4, 0.0), Up(4, 0.249)],
                vec![S, S],
                vec![replay(4)],
            ),
            // Double only: a single click is replayed once the window runs out.
            (
                vec![double],
                vec![Down(4, 0.0), Up(4, 0.05), Tick(0.2), Tick(0.32)],
                vec![S, S, None, None],
                vec![replay(4)],
            ),
            // Double only: two quick clicks fire on the second press.
            (
                vec![double],
                vec![
                    Down(4, 0.0),
                    Up(4, 0.05),
                    Down(4, 0.2),
                    Up(4, 0.25),
                    Tick(1.0),
                ],
                vec![S, S, S, S, None],
                vec![run("launcher")],
            ),
            // Second press too late: first click resolves, then a new cycle.
            (
                vec![click, double],
                vec![
                    Down(4, 0.0),
                    Up(4, 0.05),
                    Down(4, 0.4),
                    Up(4, 0.45),
                    Tick(0.8),
                ],
                vec![S, S, S, S, None],
                vec![run("key:cmd+["), run("key:cmd+[")],
            ),
            // Click + double + hold, all three.
            (
                vec![click, double, hold],
                vec![
                    Down(4, 0.0),
                    Up(4, 0.05),
                    Tick(0.4), // click
                    Down(4, 1.0),
                    Up(4, 1.05),
                    Down(4, 1.1),
                    Up(4, 1.2), // double
                    Down(4, 2.0),
                    Tick(2.3),
                    Up(4, 3.0), // hold
                ],
                vec![S, S, None, S, S, S, S, S, None, S],
                vec![run("key:cmd+["), run("launcher"), run("snap:maximize")],
            ),
            // A release whose press was never seen passes.
            (vec![click], vec![Up(4, 0.0)], vec![P], vec![]),
            // Hold only, dragged: small moves pass (the cursor must move), past
            // the threshold the real press is posted and the rest passes;
            // the hold never fires mid-drag.
            (
                vec![hold],
                vec![
                    Down(4, 0.0),
                    Drag(4, 0.05, 3.0, 4.0),
                    Drag(4, 0.1, 5.0, 5.0),
                    Drag(4, 0.15, 9.0, 9.0),
                    Tick(0.5),
                    Up(4, 0.6),
                ],
                vec![S, P, S, P, None, P],
                vec![Effect::PressThrough(4, ORIGIN)],
            ),
            // After the hold fired, dragging is just moving: nothing replayed.
            (
                vec![hold],
                vec![Down(4, 0.0), Tick(0.3), Drag(4, 0.4, 50.0, 0.0), Up(4, 0.5)],
                vec![S, None, P, S],
                vec![run("snap:maximize")],
            ),
            // Click fired on press: a drag afterwards passes, release swallowed.
            (
                vec![click],
                vec![Down(4, 0.0), Drag(4, 0.1, 40.0, 0.0), Up(4, 0.2)],
                vec![S, P, S],
                vec![run("key:cmd+[")],
            ),
            // Replays use where and with which modifiers the button went down.
            (
                vec![double],
                vec![
                    DownAt(
                        4,
                        0.0,
                        Press {
                            x: 100.0,
                            y: 50.0,
                            flags: 0x10_0000,
                        },
                    ),
                    Up(4, 0.05),
                    Tick(0.4),
                ],
                vec![S, S, None],
                vec![Effect::Replay(
                    4,
                    Press {
                        x: 100.0,
                        y: 50.0,
                        flags: 0x10_0000,
                    },
                )],
            ),
            // Tap disabled mid-press: the lost release can't fire a late hold.
            (
                vec![hold],
                vec![Down(4, 0.0), Reset, Tick(1.0), Up(4, 1.1)],
                vec![S, None, None, P],
                vec![],
            ),
            // A missed release after a fired click doesn't eat the next press.
            (
                vec![click],
                vec![Down(4, 0.0), Down(4, 1.0), Up(4, 1.1)],
                vec![S, S, S],
                vec![run("key:cmd+["), run("key:cmd+[")],
            ),
        ];
        for (i, (bindings, events, verdicts, effects)) in cases.into_iter().enumerate() {
            let mut p = ButtonProcessor::new(&cfg(&bindings));
            let (v, e) = feed(&mut p, &events);
            assert_eq!(v, verdicts, "case {i} verdicts");
            assert_eq!(e, effects, "case {i} effects");
            assert_eq!(p.next_deadline(), None, "case {i} leaves no pending timer");
        }
    }

    #[test]
    fn deadlines_follow_the_configured_timings() {
        let mut c = cfg(&[
            (5, Trigger::Hold, "clipboard"),
            (3, Trigger::DoubleClick, "launcher"),
        ]);
        c.hold_ms = 400;
        c.double_click_ms = 300;
        let mut p = ButtonProcessor::new(&c);
        let near = |p: &ButtonProcessor, t: f64| (p.next_deadline().unwrap() - t).abs() < 1e-9;
        let mut out = Vec::new();
        p.down(5, 10.0, ORIGIN, &mut out);
        assert!(near(&p, 10.4));
        p.down(3, 10.1, ORIGIN, &mut out);
        p.up(3, 10.15, &mut out);
        assert!(near(&p, 10.4));
        p.tick(10.41, &mut out);
        assert_eq!(out, vec![run("clipboard")]);
        assert!(near(&p, 10.45));
        p.tick(10.46, &mut out);
        assert_eq!(out, vec![run("clipboard"), replay(3)]);
        // Two buttons at once keep separate cycles.
        assert_eq!(p.up(5, 10.5, &mut out), Verdict::Swallow);
        assert_eq!(p.next_deadline(), None);
    }

    #[test]
    fn first_binding_per_trigger_wins() {
        let p = ButtonProcessor::new(&cfg(&[
            (4, Trigger::Click, "launcher"),
            (4, Trigger::Click, "clipboard"),
        ]));
        let mut p2 = p.clone();
        let mut out = Vec::new();
        p2.down(4, 0.0, ORIGIN, &mut out);
        assert_eq!(out, vec![run("launcher")]);
        assert!(p.is_bound(4) && !p.is_bound(5));
    }

    #[test]
    fn wheel_classification() {
        // (IsContinuous, ScrollPhase, MomentumPhase) → wheel?
        let cases = [
            ((0, 0, 0), true),  // notched wheel
            ((1, 0, 0), false), // trackpad / Magic Mouse pixel scroll
            ((1, 1, 0), false), // trackpad gesture began
            ((0, 4, 0), false), // phase without continuous (defensive)
            ((1, 0, 2), false), // momentum (inertia) after a swipe
            ((0, 0, 3), false), // momentum end
        ];
        for ((c, s, m), wheel) in cases {
            assert_eq!(is_wheel(c, s, m), wheel, "{c} {s} {m}");
        }
    }

    #[test]
    fn wheel_rewrite() {
        let d = |lines, fixed, points| AxisDelta {
            lines,
            fixed,
            points,
        };
        let off = WheelRewrite::default();
        let rev = WheelRewrite {
            reverse: true,
            lines: None,
        };
        let lin = WheelRewrite {
            reverse: false,
            lines: Some(3),
        };
        let both = WheelRewrite {
            reverse: true,
            lines: Some(3),
        };
        let cases = [
            // Nothing to do.
            (off, d(2, 2.4, 24), d(2, 2.4, 24)),
            // Reverse keeps the magnitude (macOS's acceleration).
            (rev, d(1, 0.1, 1), d(-1, -0.1, -1)),
            (rev, d(-5, -5.7, -57), d(5, 5.7, 57)),
            // Linear: a constant per notch whatever macOS accelerated it to.
            (lin, d(1, 0.1, 1), d(3, 3.0, 30)),
            (lin, d(9, 9.8, 98), d(3, 3.0, 30)),
            (lin, d(-4, -4.2, -42), d(-3, -3.0, -30)),
            // A slow notch can carry lines = 0: the fractional sign decides.
            (lin, d(0, 0.3, 3), d(3, 3.0, 30)),
            (lin, d(0, 0.0, -2), d(-3, -3.0, -30)),
            (both, d(7, 7.1, 71), d(-3, -3.0, -30)),
            // An idle axis stays idle.
            (both, d(0, 0.0, 0), d(0, 0.0, 0)),
        ];
        for (rw, input, want) in cases {
            assert_eq!(rw.apply(input), want, "{rw:?} {input:?}");
            assert_eq!(WheelRewrite::unpack(rw.pack()), rw);
        }
        assert!(off.is_noop() && !rev.is_noop() && !lin.is_noop());
    }

    #[test]
    fn mouse_section_parsing() {
        use crate::config::KeysConfig;
        // No [mouse] section: everything off, nothing tapped.
        let c = KeysConfig::from_toml("enabled = true\n").unwrap();
        assert_eq!(c.mouse, MouseConfig::default());
        assert!(!c.mouse.wants_tap());
        assert_eq!(c.mouse.wheel(), WheelRewrite::default());

        let text = r#"
[mouse]
reverse_wheel = true
linear_wheel = true
wheel_lines = 50

[[mouse.buttons]]
button = 4
trigger = "click"
action = "key:cmd+["

[[mouse.buttons]]
button = 5
trigger = "double_click"
action = "snap:left_half"

[[mouse.buttons]]
button = 3
trigger = "hold"
action = "app:com.apple.Safari"
"#;
        let c = KeysConfig::from_toml(text).unwrap();
        assert!(c.mouse.wants_tap());
        assert_eq!(c.mouse.hold_ms, 250);
        assert_eq!(c.mouse.double_click_ms, 260);
        assert_eq!(
            c.mouse.wheel(),
            WheelRewrite {
                reverse: true,
                lines: Some(MAX_WHEEL_LINES)
            }
        );
        assert_eq!(
            c.mouse.buttons[0].action,
            MouseAction::Key("cmd+[".parse().unwrap())
        );
        assert_eq!(
            c.mouse.buttons[1].action,
            MouseAction::Snap(SnapAction::LeftHalf)
        );
        assert_eq!(
            c.mouse.buttons[2].action,
            MouseAction::App("com.apple.Safari".into())
        );
        // Round trip through TOML and through the JSON the Settings window uses.
        let back = KeysConfig::from_toml(&c.to_toml().unwrap()).unwrap();
        assert_eq!(back.mouse, c.mouse);
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains(r#""action":"key:cmd+[""#), "{json}");
        assert_eq!(
            serde_json::from_str::<KeysConfig>(&json).unwrap().mouse,
            c.mouse
        );

        let bad = [
            "[[mouse.buttons]]\nbutton = 1\ntrigger = \"click\"\naction = \"launcher\"\n",
            "[[mouse.buttons]]\nbutton = 4\ntrigger = \"triple\"\naction = \"launcher\"\n",
            "[[mouse.buttons]]\nbutton = 4\ntrigger = \"click\"\naction = \"key:meta+a\"\n",
            "[[mouse.buttons]]\nbutton = 4\ntrigger = \"click\"\naction = \"snap:sideways\"\n",
            "[[mouse.buttons]]\nbutton = 4\ntrigger = \"click\"\naction = \"app:\"\n",
            "[[mouse.buttons]]\nbutton = 4\ntrigger = \"click\"\naction = \"dance\"\n",
        ];
        // Each is rejected, but only [mouse] falls back (see bad_mouse_section_only_resets_mouse).
        for b in bad {
            let c = KeysConfig::from_toml(b).unwrap();
            assert!(c.mouse.invalid.is_some(), "{b}");
            assert!(c.mouse.buttons.is_empty() && !c.mouse.wants_tap(), "{b}");
        }
    }

    #[test]
    fn bad_mouse_section_only_resets_mouse() {
        use crate::config::KeysConfig;
        let text = "hyper_key = false\n[snap]\nmaximize = \"hyper+return\"\n\n[mouse]\nreverse_wheel = true\n\n[[mouse.buttons]]\nbutton = 4\ntrigger = \"clik\"\naction = \"launcher\"\n";
        let c = KeysConfig::from_toml(text).unwrap();
        // The rest of the file still applies.
        assert!(!c.hyper_key);
        assert_eq!(c.snap.len(), 1);
        // [mouse] falls back to the defaults, with a visible reason.
        assert!(!c.mouse.reverse_wheel && c.mouse.buttons.is_empty());
        let err = c.mouse_error().unwrap();
        assert!(err.contains("[mouse]") && err.contains("clik"), "{err}");
        // Saving writes the user's section back, not the defaults.
        let saved = c.to_toml().unwrap();
        assert!(
            saved.contains("clik") && saved.contains("reverse_wheel = true"),
            "{saved}"
        );
        assert_eq!(
            KeysConfig::from_toml(&saved).unwrap().mouse.invalid,
            c.mouse.invalid
        );

        // JSON (what Settings sends) never carries the invalid section.
        let from_ui: KeysConfig =
            serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert!(from_ui.mouse.invalid.is_none());
    }

    /// What the Settings window holds: the config as JSON (what
    /// `tb_config_get` returns) and the generation it was loaded at.
    struct Window {
        config: crate::config::KeysConfig,
        generation: u64,
    }

    fn open(s: &crate::config::ConfigStore) -> Window {
        let json = serde_json::to_string(&s.config).unwrap();
        Window {
            config: serde_json::from_str(&json).unwrap(),
            generation: s.generation,
        }
    }

    /// The Settings save flow the way the app drives it: Settings loads the
    /// config with its generation, edits it and saves it back through
    /// `ConfigStore::save` (tb_config_set); background re-reads (Retry, the
    /// 3 s timer, Gecko launch/quit) go through `reread_if_broken`
    /// (tb_keys_refresh). A save is a patch of the file as it is on disk.
    #[test]
    fn settings_saves_are_patches_of_the_file() {
        use crate::config::{AppHotkey, ConfigStore, KeysConfig};
        let dir = std::env::temp_dir().join(format!("tb-mouse-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shortcuts.toml");
        let write = |t: &str| std::fs::write(&path, t).unwrap();
        let read = || std::fs::read_to_string(&path).unwrap();
        let disk = || KeysConfig::load(&path).unwrap();
        let app = "[[apps]]\nname = \"Zen\"\nbundle_id = \"app.zen\"\nshortcut = \"hyper+z\"\n";
        let broken_mouse = "[mouse]\nreverse_wheel = true\n\n[[mouse.buttons]]\nbutton = 4\ntrigger = \"clik\"\naction = \"launcher\"\n";
        // Like tb_init: the file, else defaults with the load error.
        let start = || match KeysConfig::load(&path) {
            Ok(c) => {
                let e = c.mouse_error();
                ConfigStore::new(path.clone(), c, e)
            }
            Err(e) => ConfigStore::new(path.clone(), KeysConfig::default(), Some(e.to_string())),
        };

        // A missing file is written from the change.
        let _ = std::fs::remove_file(&path);
        let mut store = start();
        let mut w = open(&store);
        w.config.hide_if_frontmost = true;
        store.save(&w.config, w.generation).unwrap();
        assert!(disk().hide_if_frontmost);

        // Flow 2: broken at startup (running on defaults), fixed by hand,
        // then a toggle without Retry: only the toggle is written, the hand
        // fixed file (apps, hyper_key) survives.
        write("hyper_key = fals\n");
        let mut store = start();
        assert!(store.error.is_some() && store.config.apps.is_empty());
        let mut w = open(&store);
        write(&format!("hyper_key = false\n{app}"));
        w.config.clipboard.history = 100;
        store.save(&w.config, w.generation).unwrap();
        let d = disk();
        assert_eq!(
            (d.apps.len(), d.hyper_key, d.clipboard.history),
            (1, false, 100)
        );
        assert_eq!(store.config.apps.len(), 1);
        assert_eq!(store.error, None);

        // Flow 1: [mouse] invalid, Settings open, [mouse] fixed by hand and
        // re-read in the background. The window's outdated snapshot can't
        // be saved; once reloaded (generation changed) its save keeps the fix.
        write(&format!("{app}{broken_mouse}"));
        let mut store = start();
        let old = open(&store);
        write(&format!("{app}[mouse]\nreverse_wheel = true\n"));
        assert!(store.reread_if_broken());
        assert_ne!(store.generation, old.generation, "Settings must notice");
        assert!(store.config.mouse.reverse_wheel && store.error.is_none());
        let mut stale = old;
        stale.config.clipboard.history = 7;
        assert!(store.save(&stale.config, stale.generation).is_err());
        assert!(disk().mouse.reverse_wheel && disk().clipboard.history != 7);
        let mut w = open(&store);
        w.config.clipboard.history = 7;
        store.save(&w.config, w.generation).unwrap();
        let d = disk();
        assert!(d.mouse.reverse_wheel && d.clipboard.history == 7 && d.apps.len() == 1);

        // Flow 4: with [mouse] invalid, a mouse edit is refused (it would
        // replace the section with the defaults); other edits keep the
        // section verbatim.
        write(&format!("{app}{broken_mouse}"));
        let mut store = start();
        let mut w = open(&store);
        w.config.mouse.linear_wheel = true;
        let err = store.save(&w.config, w.generation).unwrap_err();
        assert!(err.contains("fix [mouse]"), "{err}");
        assert!(read().contains("clik"));
        let mut w = open(&store);
        w.config.hide_if_frontmost = true;
        store.save(&w.config, w.generation).unwrap();
        assert!(read().contains("clik") && disk().hide_if_frontmost && disk().apps.len() == 1);

        // Flow 3: unknown keys in [mouse] make it invalid instead of being
        // dropped by the next save.
        for (typo, marker) in [
            ("[mouse]\nreverse_weel = true\n", "reverse_weel"),
            (
                "[[mouse.button]]\nbutton = 4\ntrigger = \"click\"\naction = \"launcher\"\n",
                "[[mouse.button]]",
            ),
            (
                "[[mouse.buttons]]\nbutton = 4\ntrigger = \"click\"\naction = \"launcher\"\nmodifier = \"cmd\"\n",
                "modifier",
            ),
        ] {
            write(typo);
            let mut store = start();
            assert!(
                store
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("[mouse]")),
                "{typo}"
            );
            let mut w = open(&store);
            w.config.hide_if_frontmost = true;
            store.save(&w.config, w.generation).unwrap();
            assert!(read().contains(marker), "{typo} -> {}", read());
        }

        // A [mouse] from Settings that doesn't parse is refused; a recorded
        // keypad + (which didn't parse before) saves.
        write(app);
        let mut store = start();
        let w = open(&store);
        let mut json = serde_json::to_value(&w.config).unwrap();
        json["mouse"]["buttons"] =
            serde_json::json!([{"button": 4, "trigger": "click", "action": "key:bogus"}]);
        let bad: KeysConfig = serde_json::from_value(json.clone()).unwrap();
        assert!(store.save(&bad, w.generation).is_err());
        assert!(disk().mouse.buttons.is_empty());
        json["mouse"]["buttons"][0]["action"] = serde_json::json!("key:keypad+");
        let keypad: KeysConfig = serde_json::from_value(json).unwrap();
        store.save(&keypad, w.generation).unwrap();
        assert_eq!(disk().mouse.buttons.len(), 1);

        // The file breaks while running: the save is refused with an error
        // (so Retry shows), nothing is written, and re-reads keep the
        // running settings until it's fixed.
        write("hyper_key = false\n");
        let mut store = start();
        let mut w = open(&store);
        write("hyper_key = fals\n");
        w.config.hide_if_frontmost = true;
        assert!(store.save(&w.config, w.generation).is_err());
        assert!(store.error.is_some());
        assert_eq!(read(), "hyper_key = fals\n");
        assert!(!store.reread_if_broken());
        assert!(!store.config.hyper_key, "caps must not turn hyper on");
        write(&format!("hyper_key = false\n{app}"));
        assert!(store.reread_if_broken());
        assert_eq!((store.config.apps.len(), store.error.clone()), (1, None));

        // Array edits never replace what the file has in the meantime.
        let add_app = |w: &mut Window, id: &str| {
            w.config.apps.push(AppHotkey {
                name: id.into(),
                bundle_id: id.into(),
                path: None,
                shortcut: None,
            })
        };
        // a) Broken at startup (running on defaults), fixed by hand without
        //    Retry, then an app is added: refused, nothing written, the store
        //    switches to the file; adding again then keeps A and B.
        write("hyper_key = fals\n");
        let mut store = start();
        let mut w = open(&store);
        let fixed = "[[apps]]\nname = \"A\"\nbundle_id = \"a\"\n\n[[apps]]\nname = \"B\"\nbundle_id = \"b\"\n\n[clipboard]\nignore = [\"x.keep\"]\n";
        write(fixed);
        add_app(&mut w, "new");
        let err = store.save(&w.config, w.generation).unwrap_err();
        assert!(err.contains("reloaded from the file"), "{err}");
        assert_eq!(read(), fixed);
        assert_eq!(store.config.apps.len(), 2);
        assert_eq!(store.error, None);
        let mut w = open(&store);
        add_app(&mut w, "new");
        w.config.clipboard.ignore.push("y.new".into());
        store.save(&w.config, w.generation).unwrap();
        let d = disk();
        let ids: Vec<&str> = d.apps.iter().map(|a| a.bundle_id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "new"]);
        assert_eq!(d.clipboard.ignore, ["x.keep", "y.new"]);
        // b) Healthy app: a binding added by hand while it runs, then one
        //    added in Settings: refused and reloaded, never dropped.
        write("[[mouse.buttons]]\nbutton = 4\ntrigger = \"click\"\naction = \"launcher\"\n");
        let mut store = start();
        let mut w = open(&store);
        write(
            "[[mouse.buttons]]\nbutton = 4\ntrigger = \"click\"\naction = \"launcher\"\n\n[[mouse.buttons]]\nbutton = 3\ntrigger = \"hold\"\naction = \"clipboard\"\n",
        );
        w.config.mouse.buttons.push(MouseBinding {
            button: 5,
            trigger: Trigger::Click,
            action: MouseAction::Snap(SnapAction::Maximize),
        });
        assert!(store.save(&w.config, w.generation).is_err());
        assert_eq!(disk().mouse.buttons.len(), 2);
        let mut w = open(&store);
        assert_eq!(w.config.mouse.buttons.len(), 2);
        w.config.mouse.buttons.push(MouseBinding {
            button: 5,
            trigger: Trigger::Click,
            action: MouseAction::Snap(SnapAction::Maximize),
        });
        store.save(&w.config, w.generation).unwrap();
        assert_eq!(disk().mouse.buttons.len(), 3);
        // An array changed only on disk (not in this save) is simply kept.
        let mut w = open(&store);
        let mut hand = disk();
        hand.apps.push(AppHotkey {
            name: "Zen".into(),
            bundle_id: "app.zen".into(),
            path: None,
            shortcut: None,
        });
        hand.save(&path).unwrap();
        w.config.hide_if_frontmost = true;
        store.save(&w.config, w.generation).unwrap();
        assert_eq!((disk().apps.len(), disk().mouse.buttons.len()), (1, 3));

        // [mouse] breaks while running, then a mouse edit: refused, and the
        // store takes the file's state, so the error (and Retry) shows and
        // the Mouse tab locks.
        write("[mouse]\nreverse_wheel = true\n");
        let mut store = start();
        let mut w = open(&store);
        write(broken_mouse);
        w.config.mouse.linear_wheel = true;
        let gen_before = store.generation;
        assert!(store.save(&w.config, w.generation).is_err());
        assert!(
            store
                .error
                .as_deref()
                .is_some_and(|e| e.contains("[mouse]"))
        );
        assert!(store.config.mouse.invalid.is_some() && store.generation > gen_before);
        // Invalid [mouse], then the file is deleted and Retry: unlocked.
        std::fs::remove_file(&path).unwrap();
        assert!(store.reread_if_broken(), "generation must change");
        assert!(store.config.mouse.invalid.is_none() && store.error.is_none());
        let mut w = open(&store);
        w.config.mouse.linear_wheel = true;
        store.save(&w.config, w.generation).unwrap();
        assert!(disk().mouse.linear_wheel);

        // Saves are atomic: no temporary file is left next to the config.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn capture_detects_the_trigger() {
        use Trigger::*;
        #[derive(Clone, Copy)]
        enum C {
            D(u8, f64),
            U(u8, f64),
            T(f64),
        }
        use C::*;
        // (events, what each reports) with the default 250 ms hold / 260 ms window.
        type Reports = Vec<Option<(u8, Trigger)>>;
        let cases: Vec<(Vec<C>, Reports)> = vec![
            // A click is reported once the double-click window is over.
            (
                vec![D(4, 0.0), U(4, 0.1), T(0.3), T(0.37)],
                vec![None, None, None, Some((4, Click))],
            ),
            // Held past the hold time: hold, while still held; release says nothing.
            (
                vec![D(3, 0.0), T(0.2), T(0.25), U(3, 1.0)],
                vec![None, None, Some((3, Hold)), None],
            ),
            // A late timer: released after the hold time is still a hold.
            (vec![D(5, 0.0), U(5, 0.4)], vec![None, Some((5, Hold))]),
            // Double-click: reported on the second press.
            (
                vec![D(4, 0.0), U(4, 0.08), D(4, 0.2), U(4, 0.25), T(1.0)],
                vec![None, None, Some((4, DoubleClick)), None, None],
            ),
            // Second press too late: the first was a click.
            (
                vec![D(4, 0.0), U(4, 0.05), D(4, 0.5)],
                vec![None, None, Some((4, Click))],
            ),
            // Another button right after a click: the click stands.
            (
                vec![D(4, 0.0), U(4, 0.05), D(5, 0.1)],
                vec![None, None, Some((4, Click))],
            ),
            // A second button while one is held is ignored.
            (
                vec![D(4, 0.0), D(5, 0.05), U(5, 0.1), T(0.3)],
                vec![None, None, None, Some((4, Hold))],
            ),
        ];
        let cfg = MouseConfig::default();
        for (i, (events, want)) in cases.into_iter().enumerate() {
            let mut c = CaptureDetector::new(&cfg);
            let got: Vec<_> = events
                .iter()
                .map(|e| match *e {
                    D(b, t) => c.down(b, t),
                    U(b, t) => c.up(b, t),
                    T(t) => c.tick(t),
                })
                .collect();
            assert_eq!(got, want, "case {i}");
        }
        // Deadlines follow the configured timings; reset forgets everything.
        let mut c = CaptureDetector::new(&MouseConfig {
            hold_ms: 400,
            double_click_ms: 300,
            ..MouseConfig::default()
        });
        c.down(4, 10.0);
        assert!((c.next_deadline().unwrap() - 10.4).abs() < 1e-9);
        c.up(4, 10.1);
        assert!((c.next_deadline().unwrap() - 10.4).abs() < 1e-9);
        c.reset();
        assert_eq!((c.next_deadline(), c.tick(99.0)), (None, None));
    }

    #[test]
    fn action_strings_roundtrip() {
        for s in [
            "key:cmd+[",
            "key:escape",
            "snap:desktop_right",
            "app:com.apple.Safari",
            "launcher",
            "clipboard",
        ] {
            assert_eq!(s.parse::<MouseAction>().unwrap().to_string(), s);
        }
    }

    #[test]
    fn posted_key_flags() {
        let f = |s: &str| key_flags(s.parse().unwrap());
        assert_eq!(f("cmd+["), CG_FLAG_COMMAND);
        assert_eq!(f("opt+left"), CG_FLAG_OPTION | CG_FLAG_FN);
        assert_eq!(f("f5"), CG_FLAG_FN);
        assert_eq!(f("escape"), 0);
    }
}
