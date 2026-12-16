//! Query routing for the Tourbillon.app launcher panel.
//!
//! One flat ranked list per query:
//! * `?term` → exactly one "Search the web for “term”" row,
//! * `/cmd` → the launcher's own commands (Clipboard, Snapping, Settings…),
//! * otherwise: an "Open …" row for URL-like input, a calculator row for
//!   math/unit conversions (fend), apps / system actions / window commands
//!   ranked by the [`Engine`], and a web search row last.
//!
//! Everything except [`Launcher::new`]/[`Launcher::activate`] is pure and unit
//! tested (the engine is fed test data).
use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::app::{Actions, App};
use crate::config::KeysConfig;
use crate::engine::Engine;
use crate::index::RawIndex;
use crate::shortcuts::{Modifiers, Shortcut, key_name};
use crate::snap::SnapAction;
use crate::system::SystemAction;

/// At most this many local rows (before the web row), like the mockup.
pub const MAX_LOCAL_ROWS: usize = 6;

/// Something the engine can find: an installed app or a system action.
pub enum Item {
    App(App),
    System(SystemAction),
}

impl Actions for Item {
    fn call_action(&self) {
        match self {
            Item::App(a) => a.call_action(),
            Item::System(s) => s.call_action(),
        }
    }

    fn index_for_action(&self) -> RawIndex<'_> {
        match self {
            Item::App(a) => a.index_for_action(),
            Item::System(s) => s.index_for_action(),
        }
    }
}

impl Item {
    pub fn title(&self) -> &str {
        match self {
            Item::App(a) => &a.name,
            Item::System(s) => s.title(),
        }
    }
}

/// One row of the launcher list (serialized to the UI).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    /// What activating the row does: `app:<n>`, `sys:<name>`, `url:<url>`,
    /// `math:<result>`, `web:<term>`, `cmd:<clip|snap|perf|settings>`, `snap:<action>`.
    pub id: String,
    pub kind: &'static str,
    pub title: String,
    /// Byte range of `title` that matched the query (drawn bold).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight: Option<(usize, usize)>,
    /// App bundle path, used for the full colour icon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Keycap glyphs shown on the right, e.g. `["✦", "C"]`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
}

impl Row {
    fn new(id: impl Into<String>, kind: &'static str, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            title: title.into(),
            highlight: None,
            path: None,
            keys: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct QueryResult {
    pub rows: Vec<Row>,
    /// Full app name that Tab completes to (when the top app starts with the query).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion: Option<String>,
}

// ---------------------------------------------------------------- keycaps

/// Keycap glyphs for a shortcut: hyper is a single ✦.
pub fn shortcut_glyphs(s: &Shortcut) -> Vec<String> {
    let mut out = Vec::new();
    let m = s.modifiers;
    if m == Modifiers::HYPER {
        out.push("✦".to_string());
    } else {
        for (bit, g) in [
            (Modifiers::CONTROL, "⌃"),
            (Modifiers::OPTION, "⌥"),
            (Modifiers::SHIFT, "⇧"),
            (Modifiers::COMMAND, "⌘"),
        ] {
            if m.contains(bit) {
                out.push(g.to_string());
            }
        }
    }
    out.push(key_glyph(s.key_code));
    out
}

/// Display name of a key: letters upper case, arrows as arrows.
pub fn key_glyph(code: u16) -> String {
    let name = key_name(code);
    match name.as_str() {
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "space" => "Space".into(),
        "return" => "↩".into(),
        "enter" => "⌤".into(),
        "tab" => "⇥".into(),
        "delete" => "⌫".into(),
        "forwarddelete" => "⌦".into(),
        "escape" => "⎋".into(),
        "pageup" => "⇞".into(),
        "pagedown" => "⇟".into(),
        "home" => "↖".into(),
        "end" => "↘".into(),
        n if n.len() == 1 => n.to_uppercase(),
        n if n.starts_with('f') && n[1..].parse::<u8>().is_ok() => n.to_uppercase(),
        n => {
            let mut c = n.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

// ---------------------------------------------------------------- snapping

/// Title and settings group of a window command.
pub fn snap_title(a: SnapAction) -> (&'static str, &'static str) {
    use SnapAction::*;
    match a {
        LeftHalf => ("Left Half", "Halves"),
        RightHalf => ("Right Half", "Halves"),
        TopHalf => ("Top Half", "Halves"),
        BottomHalf => ("Bottom Half", "Halves"),
        LeftThird => ("First Third", "Thirds"),
        CenterThird => ("Center Third", "Thirds"),
        RightThird => ("Last Third", "Thirds"),
        LeftTwoThirds => ("First Two Thirds", "Thirds"),
        RightTwoThirds => ("Last Two Thirds", "Thirds"),
        Maximize => ("Maximize", "Maximize"),
        AlmostMaximize => ("Almost Maximize", "Maximize"),
        DisplayLeft => ("Previous Display", "Displays & Spaces"),
        DisplayRight => ("Next Display", "Displays & Spaces"),
        SlideLeft => ("Move Window to Left Space", "Displays & Spaces"),
        SlideRight => ("Move Window to Right Space", "Displays & Spaces"),
        DesktopLeft => ("Switch to Left Space", "Displays & Spaces"),
        DesktopRight => ("Switch to Right Space", "Displays & Spaces"),
    }
}

/// Window commands in display order (as in the Snapping settings tab).
pub const SNAP_ORDER: [SnapAction; 17] = {
    use SnapAction::*;
    [
        LeftHalf,
        RightHalf,
        TopHalf,
        BottomHalf,
        LeftThird,
        CenterThird,
        RightThird,
        LeftTwoThirds,
        RightTwoThirds,
        Maximize,
        AlmostMaximize,
        DisplayLeft,
        DisplayRight,
        SlideLeft,
        SlideRight,
        DesktopLeft,
        DesktopRight,
    ]
};

#[derive(Debug, Clone, Serialize)]
pub struct SnapRow {
    pub id: String,
    pub title: &'static str,
    pub group: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
}

/// Window commands filtered by `q` (empty = all), with their bound keys.
pub fn snap_rows(q: &str, cfg: &KeysConfig) -> Vec<SnapRow> {
    let q = q.trim().to_lowercase();
    SNAP_ORDER
        .iter()
        .filter_map(|&a| {
            let (title, group) = snap_title(a);
            let ok = q.is_empty()
                || title.to_lowercase().contains(&q)
                || a.config_name().contains(&q)
                || group.to_lowercase().contains(&q)
                || score_name(title, &q, true) > 0;
            ok.then(|| SnapRow {
                id: format!("snap:{a}"),
                title,
                group,
                keys: cfg.snap.get(&a).map(shortcut_glyphs).unwrap_or_default(),
            })
        })
        .collect()
}

// ---------------------------------------------------------------- URLs

const TLDS: &[&str] = &[
    "com", "org", "net", "io", "dev", "app", "ai", "co", "me", "sh", "gg", "xyz", "edu", "gov",
    "uk", "de", "fr", "jp", "ca", "us", "info", "tv", "so", "rs", "fm", "ly", "to", "nz", "au",
    "in", "it", "es", "nl", "se", "ch", "page", "site", "tech", "cloud", "new", "wtf", "lol",
    "zone", "run", "tools", "design", "ink", "md", "ws", "cc", "eu", "ru", "cn", "br", "kr",
];

fn is_port(s: &str) -> bool {
    (2..=5).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// `host[:port][/path…]` split; the path keeps its leading `/`, `?` or `#`.
fn split_host(s: &str) -> (&str, Option<&str>, &str) {
    let end = s.find(['/', '?', '#']).unwrap_or(s.len());
    let (hostport, path) = s.split_at(end);
    match hostport.rsplit_once(':') {
        Some((h, p)) => (h, Some(p), path),
        None => (hostport, None, path),
    }
}

/// The URL to open for URL-like input (`github.com/x`, `https://…`,
/// `localhost:3000`), or `None`.
pub fn detect_url(q: &str) -> Option<String> {
    let s = q.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    // scheme://anything
    if let Some((scheme, rest)) = s.split_once("://") {
        let ok = !rest.is_empty()
            && scheme
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
        return ok.then(|| s.to_string());
    }
    let (host, port, _path) = split_host(s);
    if port.is_some_and(|p| !is_port(p)) {
        return None;
    }
    let lower = host.to_ascii_lowercase();
    let is_ipv4 = {
        let parts: Vec<&str> = lower.split('.').collect();
        parts.len() == 4
            && parts
                .iter()
                .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    };
    if lower == "localhost" || is_ipv4 {
        return Some(format!("http://{s}"));
    }
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    let tld = labels[labels.len() - 1];
    let labels_ok = labels[..labels.len() - 1]
        .iter()
        .all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if labels_ok && TLDS.contains(&tld) {
        return Some(format!("https://{s}"));
    }
    None
}

/// `https://github.com/` → `github.com`.
pub fn display_url(url: &str) -> String {
    let s = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    s.strip_suffix('/').unwrap_or(s).to_string()
}

// ---------------------------------------------------------------- math

struct Deadline(Instant);

impl fend_core::Interrupt for Deadline {
    fn should_interrupt(&self) -> bool {
        Instant::now() >= self.0
    }
}

const MATH_FUNCTIONS: &[&str] = &[
    "sqrt", "cbrt", "sin", "cos", "tan", "ln", "log", "abs", "exp", "pi", "tau", "π",
];

/// Whether the input is worth handing to fend: a digit (or constant) plus an
/// operator, function or unit word. Plain words and plain numbers are not.
pub fn looks_like_math(q: &str) -> bool {
    let s = q.trim();
    if s.is_empty() {
        return false;
    }
    let lower = s.to_lowercase();
    let has_digit = s.chars().any(|c| c.is_ascii_digit());
    let has_fn = MATH_FUNCTIONS.iter().any(|f| lower.contains(f));
    if !has_digit && !has_fn {
        return false;
    }
    if s.parse::<f64>().is_ok() {
        return false;
    }
    let has_op = s.chars().any(|c| "+-*/^%×÷!()·=".contains(c));
    let has_alpha = s.chars().any(char::is_alphabetic);
    has_op || has_fn || (has_digit && has_alpha)
}

/// The calculator result for `q`, if it is math or a unit conversion.
pub fn evaluate_math(q: &str) -> Option<String> {
    if !looks_like_math(q) {
        return None;
    }
    let mut ctx = fend_core::Context::new();
    let deadline = Deadline(Instant::now() + Duration::from_millis(150));
    let res = fend_core::evaluate_with_interrupt(q.trim(), &mut ctx, &deadline).ok()?;
    let out = res.get_main_result().trim().to_string();
    if out.is_empty() || res.output_is_empty() {
        return None;
    }
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    // fend echoes plain quantities ("5 kg" -> "5 kg"); that's not an answer.
    if squash(&out).eq_ignore_ascii_case(&squash(q)) {
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------- matching

/// How well `name` matches `q` (0–100), like the mockup: exact 100, prefix
/// ~90, initials 86, word prefix 72, substring 55, fuzzy subsequence ~38.
pub fn score_name(name: &str, q: &str, fuzzy: bool) -> i32 {
    let n = name.to_lowercase();
    let s = q.to_lowercase();
    if s.is_empty() {
        return 0;
    }
    if n == s {
        return 100;
    }
    if n.starts_with(&s) {
        let extra = n.chars().count().saturating_sub(s.chars().count()) as i32;
        return 90 - (extra / 10).min(5);
    }
    let words: Vec<&str> = n
        .split(|c: char| c.is_whitespace() || c == '-' || c == '.')
        .filter(|w| !w.is_empty())
        .collect();
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    let qlen = s.chars().count();
    if qlen >= 2 && words.len() > 1 && initials.starts_with(&s) {
        return 86;
    }
    if words.iter().any(|w| w.starts_with(&s)) {
        return 72;
    }
    if qlen >= 2 && n.contains(&s) {
        return 55;
    }
    if !fuzzy {
        return 0;
    }
    let mut it = s.chars().peekable();
    for c in n.chars() {
        if it.peek() == Some(&c) {
            it.next();
        }
    }
    if qlen >= 2 && it.peek().is_none() {
        return 38 - (n.chars().count() as i32 / 20);
    }
    0
}

/// Byte range of the first case-insensitive occurrence of `q` in `title`.
fn highlight(title: &str, q: &str) -> Option<(usize, usize)> {
    if q.is_empty() {
        return None;
    }
    let lt = title.to_lowercase();
    let lq = q.to_lowercase();
    // Only safe when lower-casing kept byte offsets (ASCII-ish titles).
    if lt.len() != title.len() {
        return None;
    }
    lt.find(&lq).map(|i| (i, i + lq.len()))
}

// ---------------------------------------------------------------- commands

struct Command {
    key: &'static str,
    title: &'static str,
    aliases: &'static [&'static str],
}

const COMMANDS: &[Command] = &[
    Command {
        key: "clip",
        title: "Clipboard",
        aliases: &["clipboard", "cb", "paste", "history"],
    },
    Command {
        key: "snap",
        title: "Snapping",
        aliases: &["window", "windows", "layout", "snapping"],
    },
    Command {
        key: "settings",
        title: "Settings…",
        aliases: &["preferences", "keys", "shortcuts", "hotkeys", "config"],
    },
    Command {
        key: "perf",
        title: "Performance",
        aliases: &[
            "performance",
            "cpu",
            "gpu",
            "memory",
            "ram",
            "power",
            "monitor",
            "stats",
            "temperature",
        ],
    },
];

/// Rows for `/…` input.
pub fn command_rows(q: &str) -> Vec<Row> {
    let q = q.trim().to_lowercase();
    COMMANDS
        .iter()
        .filter(|c| {
            q.is_empty()
                || c.key.starts_with(&q)
                || c.title.to_lowercase().contains(&q)
                || c.aliases.iter().any(|a| a.starts_with(&q))
        })
        .map(|c| {
            let mut r = Row::new(format!("cmd:{}", c.key), "command", c.title);
            r.keys = vec![format!("/{}", c.key)];
            r
        })
        .collect()
}

/// The web search row for `term`.
pub fn web_row(term: &str) -> Row {
    let shown = if term.is_empty() { "…" } else { term };
    Row::new(
        format!("web:{term}"),
        "web",
        format!("Search the web for “{shown}”"),
    )
}

// ---------------------------------------------------------------- launcher

/// The engine plus the items it searches.
pub struct Launcher {
    items: &'static [Item],
    engine: Engine<'static>,
    /// Address of each item → its index, to map engine results back.
    addr: HashMap<usize, usize>,
}

fn addr_of(a: &dyn Actions) -> usize {
    a as *const dyn Actions as *const () as usize
}

impl Launcher {
    /// Index installed apps and system actions.
    pub fn index_system() -> Self {
        let apps = App::index_system_apps().into_iter().map(Item::App);
        let system = SystemAction::index().into_iter().map(Item::System);
        Self::with_items(apps.chain(system).collect())
    }

    /// A launcher over the given items. They are leaked (the engine borrows
    /// them for `'static`); re-indexing leaks the old set, a few KB.
    pub fn with_items(items: Vec<Item>) -> Self {
        let items: &'static [Item] = Box::leak(items.into_boxed_slice());
        let addr = items
            .iter()
            .enumerate()
            .map(|(i, it)| (addr_of(it), i))
            .collect();
        let engine = Engine::new(items.iter().map(|x| x as &dyn Actions).collect());
        Self {
            items,
            engine,
            addr,
        }
    }

    pub fn items(&self) -> &'static [Item] {
        self.items
    }

    pub fn engine(&self) -> &Engine<'static> {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut Engine<'static> {
        &mut self.engine
    }

    /// Ranked local matches (apps + system actions) as item indices.
    pub fn local_matches(&mut self, q: &str) -> Vec<(usize, i32)> {
        let q = q.trim();
        if q.is_empty() {
            return Vec::new();
        }
        // The engine filters (all query chars in order) and orders by
        // usage; we add match quality so "sa" puts Safari above Slack.
        let found = self.engine.query_actions(q);
        let mut scored: Vec<(usize, i32, bool, usize)> = found
            .iter()
            .enumerate()
            .filter_map(|(order, a)| {
                let idx = *self.addr.get(&addr_of(*a))?;
                let item = &self.items[idx];
                let index = item.index_for_action();
                let mut quality = score_name(item.title(), q, true);
                quality = quality.max(score_name(index.name, q, true) - 4);
                for alt in index.alternate_names {
                    quality = quality.max(score_name(alt, q, false) - 6);
                }
                if quality <= 0 {
                    return None;
                }
                let strong =
                    matches!(item, Item::App(_)) && score_name(item.title(), q, false) >= 84;
                let uses = self.engine.uses(index.name);
                let mut score = quality + (uses * 3).min(24);
                if matches!(item, Item::System(_)) {
                    score -= 4;
                }
                Some((idx, score, strong, order))
            })
            .collect();
        scored.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)).then(a.3.cmp(&b.3)));
        scored.into_iter().map(|(i, s, _, _)| (i, s)).collect()
    }

    /// The full list for the search field.
    pub fn query(&mut self, raw: &str, cfg: &KeysConfig) -> QueryResult {
        if let Some(rest) = raw.strip_prefix('?') {
            return QueryResult {
                rows: vec![web_row(rest.trim())],
                completion: None,
            };
        }
        if let Some(rest) = raw.strip_prefix('/') {
            return QueryResult {
                rows: command_rows(rest),
                completion: None,
            };
        }
        let q = raw.trim();
        if q.is_empty() {
            return QueryResult::default();
        }
        let mut rows = Vec::new();
        let url = detect_url(q);
        if let Some(url) = &url {
            let mut r = Row::new(
                format!("url:{url}"),
                "url",
                format!("Open {}", display_url(url)),
            );
            r.path = None;
            rows.push(r);
        }
        let math = if url.is_none() {
            evaluate_math(q)
        } else {
            None
        };
        if let Some(m) = &math {
            rows.push(Row::new(format!("math:{m}"), "math", m.clone()));
        }

        // Local candidates: engine items and window commands, merged by score.
        let mut local: Vec<(i32, bool, Row)> = Vec::new();
        let mut top_app: Option<(i32, bool, String)> = None;
        for (idx, score) in self.local_matches(q) {
            let item = &self.items[idx];
            let mut r = Row::new("", "app", item.title());
            r.highlight = highlight(item.title(), q);
            let strong = match item {
                Item::App(a) => {
                    r.id = format!("app:{idx}");
                    r.path = Some(a.path.to_string_lossy().into_owned());
                    r.keys = app_keys(a, cfg);
                    score_name(&a.name, q, false) >= 84
                }
                Item::System(s) => {
                    r.id = format!("sys:{}", s.name());
                    r.kind = "system";
                    false
                }
            };
            if let Item::App(a) = item
                && top_app
                    .as_ref()
                    .is_none_or(|t| (strong, score) > (t.1, t.0))
            {
                top_app = Some((score, strong, a.name.clone()));
            }
            local.push((score, strong, r));
        }
        if q.chars().count() >= 2 {
            for a in SNAP_ORDER {
                let (title, _) = snap_title(a);
                let quality = score_name(title, q, false)
                    .max(score_name(&format!("window {title}"), q, false) - 4);
                if quality >= 55 {
                    let mut r = Row::new(format!("snap:{a}"), "snap", title);
                    r.highlight = highlight(title, q);
                    r.keys = cfg.snap.get(&a).map(shortcut_glyphs).unwrap_or_default();
                    local.push((quality - 5, false, r));
                }
            }
        }
        local.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(&a.0)));
        let room = MAX_LOCAL_ROWS.saturating_sub(rows.len());
        let first_local_is_app = local.first().is_some_and(|l| l.2.kind == "app");
        rows.extend(local.into_iter().take(room).map(|l| l.2));
        rows.push(web_row(q));

        let completion = if url.is_none() && math.is_none() && first_local_is_app {
            top_app
                .map(|t| t.2)
                .filter(|n| n.to_lowercase().starts_with(&q.to_lowercase()) && n.len() > q.len())
        } else {
            None
        };
        QueryResult { rows, completion }
    }

    /// Run an `app:`/`sys:` row and count the use. Returns false for unknown ids.
    pub fn activate(&mut self, id: &str) -> bool {
        match self.take_for_activation(id) {
            Some(item) => {
                item.call_action();
                true
            }
            None => false,
        }
    }

    /// Count a use of an `app:`/`sys:` row and return its item, so the caller
    /// can run it after releasing any borrows (system actions may spin a
    /// nested run loop, and "Quit" terminates the app).
    pub fn take_for_activation(&mut self, id: &str) -> Option<&'static Item> {
        let idx = if let Some(n) = id.strip_prefix("app:") {
            n.parse::<usize>().ok()
        } else if let Some(name) = id.strip_prefix("sys:") {
            self.items
                .iter()
                .position(|it| matches!(it, Item::System(s) if s.name() == name))
        } else {
            None
        };
        let items: &'static [Item] = self.items;
        let item = idx.and_then(|i| items.get(i))?;
        let name = item.index_for_action().name.to_string();
        self.engine.record_use(&name);
        Some(item)
    }

    pub fn item_for_id(&self, id: &str) -> Option<&Item> {
        if let Some(n) = id.strip_prefix("app:") {
            return n.parse::<usize>().ok().and_then(|i| self.items.get(i));
        }
        let name = id.strip_prefix("sys:")?;
        self.items
            .iter()
            .find(|it| matches!(it, Item::System(s) if s.name() == name))
    }
}

/// The ✦ hotkey of an app, if `shortcuts.toml` binds one.
fn app_keys(app: &App, cfg: &KeysConfig) -> Vec<String> {
    let path = app.path.to_string_lossy();
    cfg.apps
        .iter()
        .find(|h| h.path.as_deref() == Some(&*path) || h.name.eq_ignore_ascii_case(&app.name))
        .and_then(|h| h.shortcut)
        .map(|s| shortcut_glyphs(&s))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn app(name: &str) -> Item {
        Item::App(App {
            name: name.into(),
            path: PathBuf::from(format!("/Applications/{name}.app")),
        })
    }

    fn launcher() -> Launcher {
        let mut items: Vec<Item> = [
            "Slack",
            "Safari",
            "Spotify",
            "System Settings",
            "Claude",
            "ChatGPT",
            "Calendar",
            "Calculator",
            "Zen",
            "Xcode",
            "Visual Studio Code",
        ]
        .into_iter()
        .map(app)
        .collect();
        items.extend(SystemAction::index().into_iter().map(Item::System));
        Launcher::with_items(items)
    }

    fn titles(r: &QueryResult) -> Vec<&str> {
        r.rows.iter().map(|r| r.title.as_str()).collect()
    }

    #[test]
    fn urls() {
        assert_eq!(
            detect_url("github.com").as_deref(),
            Some("https://github.com")
        );
        assert_eq!(
            detect_url("github.com/wabarurse/tourbillon").as_deref(),
            Some("https://github.com/wabarurse/tourbillon")
        );
        assert_eq!(
            detect_url("https://example.org/x?y").as_deref(),
            Some("https://example.org/x?y")
        );
        assert_eq!(
            detect_url("localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            detect_url("127.0.0.1:8080/a").as_deref(),
            Some("http://127.0.0.1:8080/a")
        );
        assert_eq!(detect_url("docs.rs").as_deref(), Some("https://docs.rs"));
        assert_eq!(detect_url("slack"), None);
        assert_eq!(detect_url("3.14"), None);
        assert_eq!(detect_url("hello world.com"), None);
        assert_eq!(detect_url("file.txt"), None);
        assert_eq!(detect_url("foo.com:abc"), None);
        assert_eq!(display_url("https://github.com/"), "github.com");
    }

    #[test]
    fn math() {
        assert_eq!(evaluate_math("2+2").as_deref(), Some("4"));
        assert_eq!(evaluate_math("12 * 3").as_deref(), Some("36"));
        assert!(evaluate_math("5 km to miles").is_some());
        assert!(evaluate_math("sqrt(16)").is_some());
        assert_eq!(evaluate_math("slack"), None);
        assert_eq!(evaluate_math("42"), None);
        assert_eq!(evaluate_math("s"), None);
        assert_eq!(evaluate_math("1password"), None);
        assert_eq!(evaluate_math(""), None);
    }

    #[test]
    fn scoring() {
        assert_eq!(score_name("Slack", "slack", true), 100);
        assert!(score_name("Slack", "sl", true) >= 85);
        assert_eq!(score_name("Visual Studio Code", "vsc", true), 86);
        assert_eq!(score_name("Visual Studio Code", "code", true), 72);
        assert_eq!(score_name("Safari", "far", true), 55);
        assert!(score_name("Slack", "sk", true) > 0);
        assert_eq!(score_name("Slack", "sk", false), 0);
        assert_eq!(score_name("Slack", "x", true), 0);
    }

    #[test]
    fn glyphs() {
        assert_eq!(shortcut_glyphs(&"hyper+c".parse().unwrap()), vec!["✦", "C"]);
        assert_eq!(
            shortcut_glyphs(&"cmd+shift+v".parse().unwrap()),
            vec!["⇧", "⌘", "V"]
        );
        assert_eq!(
            shortcut_glyphs(&"opt+space".parse().unwrap()),
            vec!["⌥", "Space"]
        );
        assert_eq!(
            shortcut_glyphs(&"ctrl+opt+shift+left".parse().unwrap()),
            vec!["⌃", "⌥", "⇧", "←"]
        );
        assert_eq!(shortcut_glyphs(&"f5".parse().unwrap()), vec!["F5"]);
    }

    #[test]
    fn web_prefix_gives_exactly_one_row() {
        let mut l = launcher();
        let cfg = KeysConfig::default();
        let r = l.query("?rust lifetimes", &cfg);
        assert_eq!(titles(&r), vec!["Search the web for “rust lifetimes”"]);
        assert_eq!(r.rows[0].id, "web:rust lifetimes");
        let r = l.query("?", &cfg);
        assert_eq!(r.rows.len(), 1);
        assert_eq!(r.rows[0].title, "Search the web for “…”");
    }

    #[test]
    fn slash_commands() {
        let mut l = launcher();
        let cfg = KeysConfig::default();
        let r = l.query("/", &cfg);
        assert_eq!(
            titles(&r),
            vec!["Clipboard", "Snapping", "Settings…", "Performance"]
        );
        assert_eq!(l.query("/perf", &cfg).rows[0].id, "cmd:perf");
        assert_eq!(titles(&l.query("/cpu", &cfg)), vec!["Performance"]);
        assert_eq!(titles(&l.query("/cl", &cfg)), vec!["Clipboard"]);
        assert_eq!(titles(&l.query("/set", &cfg)), vec!["Settings…"]);
        assert_eq!(l.query("/clip", &cfg).rows[0].id, "cmd:clip");
    }

    #[test]
    fn apps_rank_then_web_last() {
        let mut l = launcher();
        let cfg = KeysConfig::default();
        let r = l.query("sl", &cfg);
        assert_eq!(r.rows[0].title, "Slack");
        assert_eq!(r.rows.last().unwrap().kind, "web");
        assert_eq!(r.completion.as_deref(), Some("Slack"));
        let r = l.query("saf", &cfg);
        assert_eq!(r.rows[0].title, "Safari");
        assert!(r.rows.len() <= MAX_LOCAL_ROWS + 1);
        // Usage moves an app up among equally good matches.
        let r = l.query("c", &cfg);
        let first = r.rows[0].title.clone();
        let other = r
            .rows
            .iter()
            .find(|x| x.kind == "app" && x.title != first)
            .unwrap()
            .title
            .clone();
        for _ in 0..5 {
            l.engine_mut().record_use(&other);
        }
        assert_eq!(l.query("c", &cfg).rows[0].title, other);
    }

    #[test]
    fn no_local_match_puts_web_on_top() {
        let mut l = launcher();
        let cfg = KeysConfig::default();
        let r = l.query("qqqqzz", &cfg);
        assert_eq!(r.rows.len(), 1);
        assert_eq!(r.rows[0].kind, "web");
        assert_eq!(r.rows[0].title, "Search the web for “qqqqzz”");
        assert_eq!(r.completion, None);
    }

    #[test]
    fn url_and_math_rows_come_first() {
        let mut l = launcher();
        let cfg = KeysConfig::default();
        let r = l.query("github.com", &cfg);
        assert_eq!(r.rows[0].id, "url:https://github.com");
        assert_eq!(r.rows[0].title, "Open github.com");
        assert_eq!(r.rows.last().unwrap().kind, "web");
        let r = l.query("2*21", &cfg);
        assert_eq!(r.rows[0].id, "math:42");
        assert_eq!(r.completion, None);
    }

    #[test]
    fn system_actions_and_snaps() {
        let mut l = launcher();
        let cfg = KeysConfig::default();
        let r = l.query("empty trash", &cfg);
        assert_eq!(r.rows[0].id, "sys:emptytrash");
        assert_eq!(r.rows[0].title, "Empty Trash");
        let r = l.query("left half", &cfg);
        assert_eq!(r.rows[0].id, "snap:left_half");
        assert_eq!(r.rows[0].keys, vec!["⌥", "A"]);
        assert!(snap_rows("third", &cfg).len() >= 5);
        assert_eq!(snap_rows("", &cfg).len(), 17);
    }

    #[test]
    fn app_hotkey_glyphs_on_rows() {
        let mut l = launcher();
        let mut cfg = KeysConfig::default();
        cfg.apps.push(crate::config::AppHotkey {
            name: "Slack".into(),
            bundle_id: "com.tinyspeck.slackmacgap".into(),
            path: None,
            shortcut: Some("hyper+q".parse().unwrap()),
        });
        let r = l.query("slack", &cfg);
        assert_eq!(r.rows[0].keys, vec!["✦", "Q"]);
        assert_eq!(r.rows[0].highlight, Some((0, 5)));
    }
}
