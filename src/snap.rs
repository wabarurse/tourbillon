//! Window snapping: the actions and the rectangle math behind them.
//!
//! Everything here is pure geometry so it can be unit tested. The code that
//! talks to the Accessibility API lives in [`crate::window`], and Spaces
//! switching lives in [`crate::spaces`].
//!
//! All rectangles use the *global top-left* coordinate space used by the
//! Accessibility API and Quartz events: the origin is the top-left corner of
//! the primary display and `y` grows downwards. `NSScreen` frames use a
//! bottom-left origin, so convert them with [`flip`] first.
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A plain rectangle (origin + size) in global top-left coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn min_x(&self) -> f64 {
        self.x
    }
    pub fn min_y(&self) -> f64 {
        self.y
    }
    pub fn max_x(&self) -> f64 {
        self.x + self.w
    }
    pub fn max_y(&self) -> f64 {
        self.y + self.h
    }
    pub fn mid_x(&self) -> f64 {
        self.x + self.w / 2.0
    }
    pub fn mid_y(&self) -> f64 {
        self.y + self.h / 2.0
    }

    pub fn area(&self) -> f64 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    /// Intersection of two rectangles (zero sized when they don't overlap).
    pub fn intersection(&self, other: &Rect) -> Rect {
        let x0 = self.min_x().max(other.min_x());
        let y0 = self.min_y().max(other.min_y());
        let x1 = self.max_x().min(other.max_x());
        let y1 = self.max_y().min(other.max_y());
        if x1 <= x0 || y1 <= y0 {
            Rect::new(x0, y0, 0.0, 0.0)
        } else {
            Rect::new(x0, y0, x1 - x0, y1 - y0)
        }
    }

    pub fn contains_point(&self, x: f64, y: f64) -> bool {
        x >= self.min_x() && x < self.max_x() && y >= self.min_y() && y < self.max_y()
    }

    /// Like `CGRectIntegral`: the smallest integral rectangle containing this one.
    pub fn integral(&self) -> Rect {
        let x0 = self.min_x().floor();
        let y0 = self.min_y().floor();
        let x1 = self.max_x().ceil();
        let y1 = self.max_y().ceil();
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    /// Approximate equality (within one point), used to detect "already there".
    pub fn approx_eq(&self, other: &Rect) -> bool {
        (self.x - other.x).abs() <= 1.0
            && (self.y - other.y).abs() <= 1.0
            && (self.w - other.w).abs() <= 1.0
            && (self.h - other.h).abs() <= 1.0
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {}) {}x{}", self.x, self.y, self.w, self.h)
    }
}

/// Fraction of the visible frame used by [`SnapAction::AlmostMaximize`]
/// (`GeckoCore.SnapAction.almostMaximizeScale` is 0.9).
pub const ALMOST_MAXIMIZE_SCALE: f64 = 0.9;

/// Every window action that can be bound to a shortcut.
///
/// The first fifteen are exactly Gecko's `SnapAction` cases (same names in
/// Gecko's `config.json`). `DisplayLeft`/`DisplayRight` are tourbillon extras
/// that move the window to the neighbouring display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapAction {
    Maximize,
    AlmostMaximize,
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    LeftThird,
    CenterThird,
    RightThird,
    LeftTwoThirds,
    RightTwoThirds,
    /// Carry the focused window to the Space on the left.
    SlideLeft,
    /// Carry the focused window to the Space on the right.
    SlideRight,
    /// Switch to the Space on the left (like ctrl+←).
    DesktopLeft,
    /// Switch to the Space on the right (like ctrl+→).
    DesktopRight,
    /// Move the focused window to the display on the left (tourbillon extra).
    DisplayLeft,
    /// Move the focused window to the display on the right (tourbillon extra).
    DisplayRight,
}

/// What a Spaces action does (mirrors `GeckoCore.SnapAction.DesktopStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopStep {
    pub right: bool,
    /// When true the focused window is dragged along to the new Space.
    pub carries_window: bool,
}

impl SnapAction {
    pub const ALL: [SnapAction; 17] = [
        SnapAction::Maximize,
        SnapAction::AlmostMaximize,
        SnapAction::LeftHalf,
        SnapAction::RightHalf,
        SnapAction::TopHalf,
        SnapAction::BottomHalf,
        SnapAction::LeftThird,
        SnapAction::CenterThird,
        SnapAction::RightThird,
        SnapAction::LeftTwoThirds,
        SnapAction::RightTwoThirds,
        SnapAction::SlideLeft,
        SnapAction::SlideRight,
        SnapAction::DesktopLeft,
        SnapAction::DesktopRight,
        SnapAction::DisplayLeft,
        SnapAction::DisplayRight,
    ];

    /// Gecko's camelCase name for the action (the key in `snapShortcuts`).
    pub fn gecko_name(self) -> &'static str {
        match self {
            SnapAction::Maximize => "maximize",
            SnapAction::AlmostMaximize => "almostMaximize",
            SnapAction::LeftHalf => "leftHalf",
            SnapAction::RightHalf => "rightHalf",
            SnapAction::TopHalf => "topHalf",
            SnapAction::BottomHalf => "bottomHalf",
            SnapAction::LeftThird => "leftThird",
            SnapAction::CenterThird => "centerThird",
            SnapAction::RightThird => "rightThird",
            SnapAction::LeftTwoThirds => "leftTwoThirds",
            SnapAction::RightTwoThirds => "rightTwoThirds",
            SnapAction::SlideLeft => "slideLeft",
            SnapAction::SlideRight => "slideRight",
            SnapAction::DesktopLeft => "desktopLeft",
            SnapAction::DesktopRight => "desktopRight",
            SnapAction::DisplayLeft => "displayLeft",
            SnapAction::DisplayRight => "displayRight",
        }
    }

    /// The snake_case name used in `shortcuts.toml`.
    pub fn config_name(self) -> String {
        let mut out = String::new();
        for c in self.gecko_name().chars() {
            if c.is_ascii_uppercase() {
                out.push('_');
                out.push(c.to_ascii_lowercase());
            } else {
                out.push(c);
            }
        }
        out
    }

    /// Spaces behaviour, for the actions that switch desktops.
    pub fn desktop_step(self) -> Option<DesktopStep> {
        match self {
            SnapAction::SlideLeft => Some(DesktopStep {
                right: false,
                carries_window: true,
            }),
            SnapAction::SlideRight => Some(DesktopStep {
                right: true,
                carries_window: true,
            }),
            SnapAction::DesktopLeft => Some(DesktopStep {
                right: false,
                carries_window: false,
            }),
            SnapAction::DesktopRight => Some(DesktopStep {
                right: true,
                carries_window: false,
            }),
            _ => None,
        }
    }

    /// Target frame for this action inside `visible` (a screen's visible
    /// frame, i.e. without the menu bar and Dock).
    ///
    /// Returns `None` for actions that are not a simple placement on the
    /// current screen (Spaces and display moves).
    ///
    /// This follows `GeckoCore.SnapAction.frame(in:)`: the visible frame is
    /// made integral first and halves/thirds are floored, so windows always
    /// land on whole points and the right-hand pieces are flush with the edge.
    pub fn frame(self, visible: Rect) -> Option<Rect> {
        let r = visible.integral();
        let half_w = (r.w * 0.5).floor();
        let half_h = (r.h * 0.5).floor();
        let third = (r.w / 3.0).floor();
        let two_thirds = (r.w * 2.0 / 3.0).floor();
        let frame = match self {
            SnapAction::Maximize => r,
            SnapAction::AlmostMaximize => {
                let w = (r.w * ALMOST_MAXIMIZE_SCALE).floor();
                let h = (r.h * ALMOST_MAXIMIZE_SCALE).floor();
                Rect::new(
                    r.x + ((r.w - w) * 0.5).floor(),
                    r.y + ((r.h - h) * 0.5).floor(),
                    w,
                    h,
                )
            }
            SnapAction::LeftHalf => Rect::new(r.x, r.y, half_w, r.h),
            SnapAction::RightHalf => Rect::new(r.max_x() - half_w, r.y, half_w, r.h),
            SnapAction::TopHalf => Rect::new(r.x, r.y, r.w, half_h),
            SnapAction::BottomHalf => Rect::new(r.x, r.max_y() - half_h, r.w, half_h),
            SnapAction::LeftThird => Rect::new(r.x, r.y, third, r.h),
            SnapAction::CenterThird => Rect::new(r.x + third, r.y, third, r.h),
            SnapAction::RightThird => Rect::new(r.max_x() - third, r.y, third, r.h),
            SnapAction::LeftTwoThirds => Rect::new(r.x, r.y, two_thirds, r.h),
            SnapAction::RightTwoThirds => Rect::new(r.max_x() - two_thirds, r.y, two_thirds, r.h),
            SnapAction::SlideLeft
            | SnapAction::SlideRight
            | SnapAction::DesktopLeft
            | SnapAction::DesktopRight
            | SnapAction::DisplayLeft
            | SnapAction::DisplayRight => return None,
        };
        Some(frame)
    }
}

impl fmt::Display for SnapAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.config_name())
    }
}

impl FromStr for SnapAction {
    type Err = String;

    /// Accepts Gecko's camelCase names and tourbillon's snake_case names.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        SnapAction::ALL
            .into_iter()
            .find(|a| a.gecko_name() == s || a.config_name() == s)
            .ok_or_else(|| format!("unknown snap action `{s}`"))
    }
}

/// One display: its full frame and its visible frame (both top-left global).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub frame: Rect,
    pub visible: Rect,
}

/// Convert an AppKit (bottom-left origin) rectangle to global top-left
/// coordinates. `primary_height` is the height of the primary display
/// (`NSScreen.screens[0].frame.size.height`). Mirrors `ScreenGeometry.flip`.
pub fn flip(rect: Rect, primary_height: f64) -> Rect {
    Rect::new(rect.x, primary_height - rect.y - rect.h, rect.w, rect.h)
}

/// The screen a window "belongs" to: the one it overlaps the most, falling
/// back to the one containing its centre, then to the nearest one.
/// Mirrors `ScreenGeometry.bestScreen(for:among:)`.
pub fn best_screen(window: Rect, screens: &[Rect]) -> Option<usize> {
    if screens.is_empty() {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for (i, s) in screens.iter().enumerate() {
        let area = s.intersection(&window).area();
        if area > 0.0 && best.is_none_or(|(_, a)| area > a) {
            best = Some((i, area));
        }
    }
    if let Some((i, _)) = best {
        return Some(i);
    }
    let (cx, cy) = (window.mid_x(), window.mid_y());
    if let Some(i) = screens.iter().position(|s| s.contains_point(cx, cy)) {
        return Some(i);
    }
    screens
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let dx = cx - cx.clamp(s.min_x(), s.max_x());
            let dy = cy - cy.clamp(s.min_y(), s.max_y());
            (i, dx * dx + dy * dy)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The display to the left/right of `current`: the nearest screen whose
/// centre lies strictly on that side, preferring vertical overlap.
pub fn adjacent_screen(screens: &[Screen], current: usize, right: bool) -> Option<usize> {
    let cur = screens.get(current)?.frame;
    screens
        .iter()
        .enumerate()
        .filter(|(i, s)| {
            *i != current
                && if right {
                    s.frame.mid_x() > cur.mid_x()
                } else {
                    s.frame.mid_x() < cur.mid_x()
                }
        })
        .map(|(i, s)| {
            let overlaps = s.frame.min_y() < cur.max_y() && s.frame.max_y() > cur.min_y();
            let dx = (s.frame.mid_x() - cur.mid_x()).abs();
            let dy = (s.frame.mid_y() - cur.mid_y()).abs();
            (i, !overlaps, dx + dy)
        })
        .min_by(|a, b| a.1.cmp(&b.1).then(a.2.total_cmp(&b.2)))
        .map(|(i, _, _)| i)
}

/// Map a window from one visible frame to another, keeping its relative
/// position and size (clamped so it fits).
pub fn move_between(window: Rect, from: Rect, to: Rect) -> Rect {
    let sx = if from.w > 0.0 { to.w / from.w } else { 1.0 };
    let sy = if from.h > 0.0 { to.h / from.h } else { 1.0 };
    let w = (window.w * sx).round().min(to.w);
    let h = (window.h * sy).round().min(to.h);
    let x = (to.x + (window.x - from.x) * sx).round();
    let y = (to.y + (window.y - from.y) * sy).round();
    Rect::new(
        x.clamp(to.min_x(), to.max_x() - w),
        y.clamp(to.min_y(), to.max_y() - h),
        w,
        h,
    )
}

/// Where a window should go for `action`, given all screens.
///
/// `window` is the window's current frame; returns `None` when the action
/// does not resize/move the window on a display (Spaces actions) or when
/// there's no adjacent display.
pub fn target_frame(action: SnapAction, window: Rect, screens: &[Screen]) -> Option<Rect> {
    let frames: Vec<Rect> = screens.iter().map(|s| s.frame).collect();
    let idx = best_screen(window, &frames)?;
    match action {
        SnapAction::DisplayLeft | SnapAction::DisplayRight => {
            let right = action == SnapAction::DisplayRight;
            let to = adjacent_screen(screens, idx, right)?;
            Some(move_between(
                window,
                screens[idx].visible,
                screens[to].visible,
            ))
        }
        _ => action.frame(screens[idx].visible),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1512x982 MacBook display with a 33pt menu bar and no Dock.
    const LAPTOP_VISIBLE: Rect = Rect::new(0.0, 33.0, 1512.0, 949.0);

    #[test]
    fn halves() {
        let v = LAPTOP_VISIBLE;
        assert_eq!(
            SnapAction::LeftHalf.frame(v),
            Some(Rect::new(0.0, 33.0, 756.0, 949.0))
        );
        assert_eq!(
            SnapAction::RightHalf.frame(v),
            Some(Rect::new(756.0, 33.0, 756.0, 949.0))
        );
        assert_eq!(
            SnapAction::TopHalf.frame(v),
            Some(Rect::new(0.0, 33.0, 1512.0, 474.0))
        );
        assert_eq!(
            SnapAction::BottomHalf.frame(v),
            Some(Rect::new(0.0, 508.0, 1512.0, 474.0))
        );
    }

    #[test]
    fn odd_sizes_stay_flush_with_right_and_bottom_edges() {
        let v = Rect::new(10.0, 25.0, 1001.0, 701.0);
        let right = SnapAction::RightHalf.frame(v).unwrap();
        assert_eq!(right.max_x(), v.max_x());
        assert_eq!(right.w, 500.0);
        let bottom = SnapAction::BottomHalf.frame(v).unwrap();
        assert_eq!(bottom.max_y(), v.max_y());
        let rt = SnapAction::RightThird.frame(v).unwrap();
        assert_eq!(rt.max_x(), v.max_x());
        assert_eq!(rt.w, 333.0);
        let r23 = SnapAction::RightTwoThirds.frame(v).unwrap();
        assert_eq!(r23.max_x(), v.max_x());
        assert_eq!(r23.w, 667.0);
    }

    #[test]
    fn thirds() {
        let v = Rect::new(0.0, 25.0, 1920.0, 1055.0);
        assert_eq!(
            SnapAction::LeftThird.frame(v),
            Some(Rect::new(0.0, 25.0, 640.0, 1055.0))
        );
        assert_eq!(
            SnapAction::CenterThird.frame(v),
            Some(Rect::new(640.0, 25.0, 640.0, 1055.0))
        );
        assert_eq!(
            SnapAction::RightThird.frame(v),
            Some(Rect::new(1280.0, 25.0, 640.0, 1055.0))
        );
        assert_eq!(
            SnapAction::LeftTwoThirds.frame(v),
            Some(Rect::new(0.0, 25.0, 1280.0, 1055.0))
        );
        assert_eq!(
            SnapAction::RightTwoThirds.frame(v),
            Some(Rect::new(640.0, 25.0, 1280.0, 1055.0))
        );
    }

    #[test]
    fn maximize_and_almost() {
        let v = LAPTOP_VISIBLE;
        assert_eq!(SnapAction::Maximize.frame(v), Some(v));
        // 0.9 * 1512 = 1360.8 → 1360, margin (1512-1360)/2 = 76
        // 0.9 * 949 = 854.1 → 854, margin floor(95/2) = 47
        assert_eq!(
            SnapAction::AlmostMaximize.frame(v),
            Some(Rect::new(76.0, 80.0, 1360.0, 854.0))
        );
    }

    #[test]
    fn fractional_visible_frames_are_made_integral() {
        let v = Rect::new(0.0, 24.5, 1440.0, 875.5);
        assert_eq!(
            SnapAction::Maximize.frame(v),
            Some(Rect::new(0.0, 24.0, 1440.0, 876.0))
        );
    }

    #[test]
    fn spaces_actions_have_no_frame() {
        for a in [
            SnapAction::SlideLeft,
            SnapAction::SlideRight,
            SnapAction::DesktopLeft,
            SnapAction::DesktopRight,
            SnapAction::DisplayLeft,
            SnapAction::DisplayRight,
        ] {
            assert_eq!(a.frame(LAPTOP_VISIBLE), None);
        }
        assert_eq!(
            SnapAction::SlideLeft.desktop_step(),
            Some(DesktopStep {
                right: false,
                carries_window: true
            })
        );
        assert_eq!(
            SnapAction::DesktopRight.desktop_step(),
            Some(DesktopStep {
                right: true,
                carries_window: false
            })
        );
        assert_eq!(SnapAction::Maximize.desktop_step(), None);
    }

    #[test]
    fn names() {
        for a in SnapAction::ALL {
            assert_eq!(a.gecko_name().parse::<SnapAction>().unwrap(), a);
            assert_eq!(a.config_name().parse::<SnapAction>().unwrap(), a);
        }
        assert_eq!(SnapAction::LeftTwoThirds.config_name(), "left_two_thirds");
        assert!("sideways".parse::<SnapAction>().is_err());
    }

    #[test]
    fn flip_converts_appkit_to_top_left() {
        // Primary 1512x982. A 1920x1080 external display above-right of it,
        // as AppKit reports it (bottom-left origin, y up).
        let appkit = Rect::new(1512.0, 500.0, 1920.0, 1080.0);
        assert_eq!(
            flip(appkit, 982.0),
            Rect::new(1512.0, -598.0, 1920.0, 1080.0)
        );
        // The primary screen maps to itself.
        let primary = Rect::new(0.0, 0.0, 1512.0, 982.0);
        assert_eq!(flip(primary, 982.0), primary);
        // Visible frame with a 33pt menu bar at the top.
        assert_eq!(
            flip(Rect::new(0.0, 0.0, 1512.0, 949.0), 982.0),
            LAPTOP_VISIBLE
        );
    }

    fn two_screens() -> Vec<Screen> {
        vec![
            Screen {
                frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
                visible: LAPTOP_VISIBLE,
            },
            Screen {
                frame: Rect::new(1512.0, -98.0, 1920.0, 1080.0),
                visible: Rect::new(1512.0, -73.0, 1920.0, 1055.0),
            },
        ]
    }

    #[test]
    fn best_screen_prefers_largest_overlap() {
        let frames: Vec<Rect> = two_screens().iter().map(|s| s.frame).collect();
        // Mostly on the external display.
        assert_eq!(
            best_screen(Rect::new(1400.0, 100.0, 800.0, 600.0), &frames),
            Some(1)
        );
        // Mostly on the laptop.
        assert_eq!(
            best_screen(Rect::new(1000.0, 100.0, 800.0, 600.0), &frames),
            Some(0)
        );
        // Entirely off-screen: nearest display.
        assert_eq!(
            best_screen(Rect::new(5000.0, 0.0, 100.0, 100.0), &frames),
            Some(1)
        );
        assert_eq!(best_screen(Rect::default(), &[]), None);
    }

    #[test]
    fn snapping_uses_the_windows_screen() {
        let screens = two_screens();
        let win = Rect::new(2000.0, 100.0, 800.0, 600.0);
        assert_eq!(
            target_frame(SnapAction::LeftHalf, win, &screens),
            Some(Rect::new(1512.0, -73.0, 960.0, 1055.0))
        );
        let win = Rect::new(100.0, 100.0, 800.0, 600.0);
        assert_eq!(
            target_frame(SnapAction::RightHalf, win, &screens),
            Some(Rect::new(756.0, 33.0, 756.0, 949.0))
        );
    }

    #[test]
    fn adjacent_display_moves() {
        let screens = two_screens();
        assert_eq!(adjacent_screen(&screens, 0, true), Some(1));
        assert_eq!(adjacent_screen(&screens, 0, false), None);
        assert_eq!(adjacent_screen(&screens, 1, false), Some(0));

        // Left half on the laptop → left half on the external display.
        let win = Rect::new(0.0, 33.0, 756.0, 949.0);
        let moved = target_frame(SnapAction::DisplayRight, win, &screens).unwrap();
        assert_eq!(moved, Rect::new(1512.0, -73.0, 960.0, 1055.0));
        // And back.
        let back = target_frame(SnapAction::DisplayLeft, moved, &screens).unwrap();
        assert_eq!(back, win);
        // No display to the left of the laptop.
        assert_eq!(target_frame(SnapAction::DisplayLeft, win, &screens), None);
    }

    #[test]
    fn move_between_clamps_into_target() {
        let from = Rect::new(0.0, 0.0, 2000.0, 1000.0);
        let to = Rect::new(0.0, 0.0, 1000.0, 500.0);
        let r = move_between(Rect::new(1900.0, 900.0, 400.0, 400.0), from, to);
        assert!(r.max_x() <= to.max_x() && r.max_y() <= to.max_y());
        assert!(r.x >= to.x && r.y >= to.y);
    }
}
