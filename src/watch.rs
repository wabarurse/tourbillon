//! `tourbillon watch`: btop-style performance TUI (final.html, terminal T2
//! with a gpu box). No footer: the bottom row stays empty; Ctrl-C quits.
//! Unadvertised keys: 1–5 boxes, ↑↓ core, Enter detail, s sort, +/- interval,
//! a accent, p pause, ? help, Esc closes overlays.

use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use tourbillon::perf::{History, Monitor, Needs, Sample};

const INTERVALS: [u64; 5] = [250, 500, 1000, 2000, 4000];
/// Samples kept for the graphs (enough for a 200-column braille graph).
const KEEP: usize = 420;

#[derive(Clone, Copy, PartialEq)]
enum Cls {
    Dim,
    Mid,
    W,
    B,
    Sel,
    Hot,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sort {
    Id,
    Usage,
    Temp,
}

impl Sort {
    fn next(self) -> Sort {
        match self {
            Sort::Id => Sort::Usage,
            Sort::Usage => Sort::Temp,
            Sort::Temp => Sort::Id,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Sort::Id => "id",
            Sort::Usage => "usage",
            Sort::Temp => "temp",
        }
    }
}

struct Boxes {
    cpu: bool,
    mem: bool,
    gpu: bool,
    power: bool,
    extra: bool,
}

pub struct App {
    boxes: Boxes,
    iv: usize,
    sel: usize,
    sort: Sort,
    accent: bool,
    paused: bool,
    help: bool,
    /// Core id of the open detail overlay.
    detail: Option<String>,
    hist: History,
    quit: bool,
}

fn hot_t(t: f64) -> bool {
    t >= 80.0
}
fn hot_l(l: f64) -> bool {
    l >= 0.9
}

// ---------------------------------------------------------------- drawing helpers

/// Braille graph of the last `w * 2` values scaled to `min..max`, `h` rows.
pub fn braille(vals: &[f64], w: usize, h: usize, max: f64, min: f64) -> Vec<String> {
    let n = w * 2;
    let a = &vals[vals.len().saturating_sub(n)..];
    let pd = n - a.len();
    let span = if max - min <= 0.0 { 1.0 } else { max - min };
    let lv = |k: usize| -> usize {
        if k < pd {
            return 0;
        }
        let f = ((a[k - pd] - min) / span).clamp(0.0, 1.0);
        ((f * (h * 4) as f64).round() as usize).max(1)
    };
    const L: [u32; 4] = [1, 2, 4, 64];
    const R: [u32; 4] = [8, 16, 32, 128];
    (0..h)
        .map(|r| {
            (0..w)
                .map(|x| {
                    let (l, r2) = (lv(2 * x), lv(2 * x + 1));
                    let mut b = 0;
                    for d in 0..4 {
                        let fb = (h - 1 - r) * 4 + (3 - d);
                        if l > fb {
                            b |= L[d];
                        }
                        if r2 > fb {
                            b |= R[d];
                        }
                    }
                    char::from_u32(0x2800 + b).unwrap_or(' ')
                })
                .collect()
        })
        .collect()
}

/// `■■■····` bar of `v` (0–1) over `w` cells.
pub fn tbar(v: f64, w: usize) -> String {
    let n = ((v.clamp(0.0, 1.0)) * w as f64).round() as usize;
    "■".repeat(n) + &"·".repeat(w.saturating_sub(n))
}

fn pct(v: f64) -> String {
    format!("{:>3}", (v * 100.0).round() as i64)
}

fn f1(v: Option<f64>) -> String {
    v.map_or("—".into(), |v| format!("{v:.1}"))
}

fn f2(v: Option<f64>) -> String {
    v.map_or("—".into(), |v| format!("{v:.2}"))
}

fn deg(v: Option<f64>) -> String {
    v.map_or("—".into(), |v| format!("{}", v.round() as i64))
}

fn gib(b: u64) -> f64 {
    b as f64 / (1u64 << 30) as f64
}

struct Scr<'a> {
    buf: &'a mut Buffer,
    area: Rect,
    accent: bool,
}

impl Scr<'_> {
    fn style(&self, c: Cls) -> Style {
        let fg = |n| Style::default().fg(Color::Indexed(n));
        match c {
            Cls::Dim => fg(240),
            Cls::Mid => fg(247),
            Cls::W => fg(255),
            Cls::B => fg(255).add_modifier(Modifier::BOLD),
            Cls::Sel => fg(255).bg(Color::Indexed(237)),
            Cls::Hot if self.accent => fg(214),
            Cls::Hot => fg(255).add_modifier(Modifier::BOLD),
        }
    }

    /// Write `s` at (x, y) clipped to the screen; returns the end column.
    fn put(&mut self, x: usize, y: usize, s: &str, c: Cls) -> usize {
        let (w, h) = (self.area.width as usize, self.area.height as usize);
        let n = s.chars().count();
        if y >= h || x >= w {
            return x + n;
        }
        let shown: String = s.chars().take(w - x).collect();
        let st = self.style(c);
        self.buf
            .set_string(self.area.x + x as u16, self.area.y + y as u16, shown, st);
        x + n
    }

    fn fill(&mut self, x: usize, y: usize, w: usize, c: Cls) {
        self.put(x, y, &" ".repeat(w), c);
    }

    fn clear(&mut self, x: usize, y: usize, w: usize, h: usize) {
        for r in y..y + h {
            self.fill(x, r, w, Cls::W);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn boxed(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        title: &str,
        c: Cls,
        tc: Cls,
        num: &str,
    ) {
        if w < 2 || h < 2 {
            return;
        }
        self.put(x, y, &format!("╭{}╮", "─".repeat(w - 2)), c);
        self.put(x, y + h - 1, &format!("╰{}╯", "─".repeat(w - 2)), c);
        for r in 1..h - 1 {
            self.put(x, y + r, "│", c);
            self.put(x + w - 1, y + r, "│", c);
        }
        if !title.is_empty() {
            let mut e = self.put(x + 1, y, "┐", c);
            if !num.is_empty() {
                e = self.put(e, y, num, Cls::Mid);
            }
            e = self.put(e, y, title, tc);
            self.put(e, y, "┌", c);
        }
    }
}

fn hc(hot: bool) -> Cls {
    if hot { Cls::Hot } else { Cls::W }
}

// ---------------------------------------------------------------- app

impl App {
    fn new() -> App {
        App {
            boxes: Boxes {
                cpu: true,
                mem: true,
                gpu: true,
                power: true,
                extra: false,
            },
            iv: 2,
            sel: 0,
            sort: Sort::Id,
            accent: false,
            paused: false,
            help: false,
            detail: None,
            hist: History::new(KEEP),
            quit: false,
        }
    }

    fn interval(&self) -> Duration {
        Duration::from_millis(INTERVALS[self.iv])
    }

    fn latest(&self) -> Option<&Sample> {
        self.hist.latest()
    }

    /// Core indices (into `Sample::cores`) in list order.
    fn sorted(&self, s: &Sample) -> Vec<usize> {
        let mut v: Vec<usize> = (0..s.cores.len()).collect();
        match self.sort {
            Sort::Id => {}
            Sort::Usage => v.sort_by(|&a, &b| s.cores[b].usage.total_cmp(&s.cores[a].usage)),
            Sort::Temp => v.sort_by(|&a, &b| {
                let t = |i: usize| s.cores[i].temp.unwrap_or(f64::MIN);
                t(b).total_cmp(&t(a))
            }),
        }
        v
    }

    fn series(&self, f: impl Fn(&Sample) -> Option<f64>) -> Vec<f64> {
        self.hist.iter().filter_map(f).collect()
    }

    /// Returns false when the app should exit.
    pub fn key(&mut self, k: KeyEvent) {
        if k.kind == KeyEventKind::Release {
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
        {
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        let n = self.latest().map_or(0, |s| s.cores.len());
        match k.code {
            KeyCode::Esc => self.detail = None,
            KeyCode::Char(c @ '1'..='5') => {
                let b = &mut self.boxes;
                let f = match c {
                    '1' => &mut b.cpu,
                    '2' => &mut b.mem,
                    '3' => &mut b.gpu,
                    '4' => &mut b.power,
                    _ => &mut b.extra,
                };
                *f = !*f;
            }
            KeyCode::Char('+') | KeyCode::Char('=') => self.iv = self.iv.saturating_sub(1),
            KeyCode::Char('-') | KeyCode::Char('_') => {
                self.iv = (self.iv + 1).min(INTERVALS.len() - 1)
            }
            KeyCode::Down | KeyCode::Up => {
                if n > 0 {
                    self.sel = if k.code == KeyCode::Down {
                        (self.sel + 1).min(n - 1)
                    } else {
                        self.sel.saturating_sub(1)
                    };
                    if self.detail.is_some() {
                        self.detail = self.selected_id();
                    }
                }
            }
            KeyCode::Enter => {
                self.detail = if self.detail.is_none() {
                    self.selected_id()
                } else {
                    None
                };
            }
            KeyCode::Char('s') => self.sort = self.sort.next(),
            KeyCode::Char('a') => self.accent = !self.accent,
            KeyCode::Char('p') => self.paused = !self.paused,
            KeyCode::Char('?') => self.help = true,
            _ => {}
        }
    }

    fn selected_id(&self) -> Option<String> {
        let s = self.latest()?;
        let order = self.sorted(s);
        order.get(self.sel).map(|&i| s.cores[i].id.clone())
    }

    // ------------------------------------------------------------ boxes

    pub fn draw(&self, buf: &mut Buffer, area: Rect) {
        let mut x = Scr {
            buf,
            area,
            accent: self.accent,
        };
        let (w, h) = (area.width as usize, area.height as usize);
        let Some(s) = self.latest() else {
            x.put(2, 1, "tourbillon watch · sampling…", Cls::Mid);
            return;
        };
        // The bottom row stays empty.
        let rows = h.saturating_sub(1);
        let b = &self.boxes;
        let bottom: Vec<&str> = [
            ("mem", b.mem),
            ("gpu", b.gpu),
            ("power", b.power),
            ("extra", b.extra),
        ]
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(k, _)| k)
        .collect();
        let cpu_h = if b.cpu {
            if bottom.is_empty() {
                rows
            } else {
                (rows * 17 / 29).max(8).min(rows)
            }
        } else {
            0
        };
        if b.cpu {
            self.draw_cpu(&mut x, 0, 0, w, cpu_h, s);
        }
        if !bottom.is_empty() && rows > cpu_h {
            let y = cpu_h;
            let bh = rows - y;
            let bw = w / bottom.len();
            for (i, k) in bottom.iter().enumerate() {
                let bx = i * bw;
                let ww = if i == bottom.len() - 1 { w - bx } else { bw };
                match *k {
                    "mem" => self.draw_mem(&mut x, bx, y, ww, bh, s),
                    "gpu" => self.draw_gpu(&mut x, bx, y, ww, bh, s),
                    "power" => self.draw_power(&mut x, bx, y, ww, bh, s),
                    _ => self.draw_extra(&mut x, bx, y, ww, bh, s),
                }
            }
        }
        if !b.cpu && bottom.is_empty() {
            let msg = "all boxes hidden · press 1-5 to show one";
            x.put(
                w.saturating_sub(msg.chars().count()) / 2,
                rows / 2,
                msg,
                Cls::Mid,
            );
        }
        if b.cpu
            && let Some(id) = &self.detail
        {
            self.draw_detail(&mut x, s, id);
        }
        if self.help {
            self.draw_help(&mut x);
        }
    }

    fn draw_cpu(&self, x: &mut Scr, bx: usize, by: usize, w: usize, h: usize, s: &Sample) {
        x.boxed(bx, by, w, h, "cpu", Cls::Dim, Cls::B, "¹");
        let ivs = format!(" {}ms ", INTERVALS[self.iv]);
        let e = bx + w.saturating_sub(ivs.chars().count() + 8);
        x.put(e, by, "┐", Cls::Dim);
        x.put(e + 1, by, "-", Cls::B);
        x.put(e + 2, by, &ivs, Cls::W);
        x.put(e + 2 + ivs.len(), by, "+", Cls::B);
        x.put(e + 3 + ivs.len(), by, "┌", Cls::Dim);
        if self.paused {
            x.put(bx + 10, by, "┐PAUSED┌", Cls::B);
        }
        let list_w = 40.min(w.saturating_sub(20));
        let gw = w.saturating_sub(list_w + 4);
        let gh = h.saturating_sub(4);
        x.put(bx + 2, by + 1, &format!("CPU {}%", pct(s.cpu)), Cls::B);
        let clocks: Vec<String> = s
            .clusters
            .iter()
            .filter_map(|c| c.ghz.map(|g| format!("{} {:.2}", c.id, g)))
            .collect();
        if !clocks.is_empty() {
            x.put(
                bx + 13,
                by + 1,
                &format!("{} GHz", clocks.join("  ")),
                Cls::Mid,
            );
        }
        for (k, r) in braille(&self.series(|s| Some(s.cpu)), gw, gh, 1.0, 0.0)
            .iter()
            .enumerate()
        {
            x.put(
                bx + 2,
                by + 2 + k,
                r,
                if k < gh / 3 { Cls::W } else { Cls::Mid },
            );
        }
        let fy = by + h.saturating_sub(2);
        let mut fx = bx + 2;
        if s.temp_max.is_some() {
            fx = x.put(
                fx,
                fy,
                &format!("max {}°C", deg(s.temp_max)),
                hc(s.temp_max.is_some_and(hot_t)),
            );
            fx = x.put(fx, fy, &format!("  avg {}°C  ", deg(s.temp_avg)), Cls::Mid);
        }
        if let Some(p) = s.power.cpu {
            fx = x.put(fx, fy, &format!("cpu {p:.1} W  "), Cls::Mid);
        }
        if self.boxes.extra
            && let Some(l) = s.extra.load
        {
            x.put(
                fx,
                fy,
                &format!("load {:.2} {:.2} {:.2}  ", l[0], l[1], l[2]),
                Cls::Mid,
            );
        }

        // cores list
        if list_w < 30 {
            return;
        }
        let lx = bx + w - list_w - 1;
        x.boxed(lx, by, list_w + 1, h, "cores", Cls::Dim, Cls::Mid, "");
        let sl = format!("┐sort:{}┌", self.sort.name());
        x.put(lx + list_w - sl.chars().count() - 1, by, &sl, Cls::Dim);
        let order = self.sorted(s);
        let rows = order.len().min(h.saturating_sub(2));
        let first_kind = s.cores.first().map(|c| c.cluster);
        for (k, &ci) in order.iter().take(rows).enumerate() {
            let c = &s.cores[ci];
            let y = by + 1 + k;
            let sel = k == self.sel;
            let base = |d: Cls| if sel { Cls::Sel } else { d };
            if sel {
                x.fill(lx + 1, y, list_w - 1, Cls::Sel);
            }
            let fastest = s.clusters.get(c.cluster).map(|cl| cl.id.chars().next())
                == first_kind
                    .and_then(|f| s.clusters.get(f))
                    .map(|cl| cl.id.chars().next());
            x.put(
                lx + 2,
                y,
                &format!("{:>3}", c.id),
                base(if fastest { Cls::B } else { Cls::Mid }),
            );
            let hist: Vec<f64> = self.series(|h| h.cores.get(ci).map(|c| c.usage));
            let spark = braille(&hist, 8, 1, 1.0, 0.0);
            x.put(
                lx + 6,
                y,
                &spark[0],
                base(if hot_l(c.usage) { Cls::Hot } else { Cls::W }),
            );
            x.put(
                lx + 16,
                y,
                &format!("{}%", pct(c.usage)),
                base(hc(hot_l(c.usage))),
            );
            x.put(lx + 22, y, &f2(c.ghz), base(Cls::Mid));
            x.put(
                lx + 29,
                y,
                &format!("{:>3}°C", deg(c.temp)),
                base(hc(c.temp.is_some_and(hot_t))),
            );
        }
        if h.saturating_sub(2) > order.len() + 1 {
            let y0 = by + order.len() + 2;
            for (k, cl) in s.clusters.iter().enumerate() {
                if y0 + k >= by + h - 1 {
                    break;
                }
                let g = cl.ghz.map_or(String::new(), |g| format!("{g:.2} GHz"));
                x.put(
                    lx + 2,
                    y0 + k,
                    &format!("{:<7} {}%  {g}", cl.id, pct(cl.usage)),
                    Cls::Mid,
                );
            }
        }
    }

    fn draw_mem(&self, x: &mut Scr, bx: usize, by: usize, w: usize, h: usize, s: &Sample) {
        x.boxed(bx, by, w, h, "mem", Cls::Dim, Cls::B, "²");
        let m = &s.mem;
        let frac = if m.total > 0 {
            m.used as f64 / m.total as f64
        } else {
            0.0
        };
        let bw = w.saturating_sub(26).max(6);
        x.put(bx + 2, by + 1, "Used:", Cls::Mid);
        x.put(bx + 8, by + 1, &format!("{:.1} GiB", gib(m.used)), Cls::W);
        if w >= 36 {
            x.put(bx + w - bw - 6, by + 1, &tbar(frac, bw - 2), Cls::W);
        }
        x.put(
            bx + w.saturating_sub(6),
            by + 1,
            &format!("{}%", pct(frac)),
            Cls::W,
        );
        x.put(bx + 2, by + 2, "Free:", Cls::Mid);
        x.put(
            bx + 8,
            by + 2,
            &format!("{:.1} GiB", gib(m.total.saturating_sub(m.used))),
            Cls::W,
        );
        let mut y = by + 3;
        x.put(bx + 2, y, "Comp:", Cls::Mid);
        x.put(bx + 8, y, &format!("{:.1} GiB", gib(m.compressed)), Cls::W);
        if w >= 36 {
            let sx = bx + (w / 2).max(20);
            x.put(sx, y, "Swap:", Cls::Mid);
            x.put(sx + 6, y, &format!("{:.2} GiB", gib(m.swap)), Cls::W);
        } else {
            y += 1;
            x.put(bx + 2, y, "Swap:", Cls::Mid);
            x.put(bx + 8, y, &format!("{:.2} GiB", gib(m.swap)), Cls::W);
        }
        y += 1;
        x.put(bx + 2, y, "Bandwidth", Cls::Mid);
        x.put(bx + 12, y, &format!("{} GB/s", f1(m.bandwidth)), Cls::B);
        let bws = self.series(|s| s.mem.bandwidth);
        let peak = bws.iter().copied().fold(0.0, f64::max);
        if w > 40 && peak > 0.0 {
            let t = format!("max {peak:.0} GB/s");
            x.put(bx + w - t.len() - 3, y, &t, Cls::Dim);
        }
        let gh = (by + h).saturating_sub(2 + y).max(1);
        for (k, r) in braille(&bws, w.saturating_sub(4), gh, (peak * 1.1).max(10.0), 0.0)
            .iter()
            .enumerate()
        {
            x.put(bx + 2, y + 1 + k, r, Cls::W);
        }
    }

    fn draw_gpu(&self, x: &mut Scr, bx: usize, by: usize, w: usize, h: usize, s: &Sample) {
        let g = &s.gpu;
        x.boxed(bx, by, w, h, "gpu", Cls::Dim, Cls::B, "³");
        if let Some(n) = g.cores {
            let tag = format!("┐{n}-core┌");
            x.put(bx + w - tag.chars().count() - 1, by, &tag, Cls::Dim);
        }
        let wide = w >= 30;
        let u = g.usage.unwrap_or(0.0);
        x.put(bx + 2, by + 1, if wide { "Usage" } else { "Use" }, Cls::Mid);
        let us = g.usage.map_or(" — ".into(), pct);
        x.put(
            bx + if wide { 8 } else { 6 },
            by + 1,
            &format!("{us}%"),
            hc(hot_l(u)),
        );
        let gs = format!("{:>4}{}", f2(g.ghz), if wide { " GHz" } else { "G" });
        x.put(bx + w - if wide { 12 } else { 9 }, by + 1, &gs, Cls::W);
        x.put(
            bx + 2,
            by + 2,
            &tbar(u, w.saturating_sub(4)),
            if hot_l(u) { Cls::Hot } else { Cls::W },
        );
        x.put(bx + 2, by + 3, if wide { "Power" } else { "Pwr" }, Cls::Mid);
        x.put(
            bx + if wide { 8 } else { 6 },
            by + 3,
            &format!("{} W", f1(g.watts)),
            Cls::B,
        );
        if wide && let Some(m) = g.ghz_max {
            x.put(bx + w - 12, by + 3, &format!("max {m:.2}G"), Cls::Dim);
        }
        let series = self.series(|s| s.gpu.usage);
        for (k, r) in braille(
            &series,
            w.saturating_sub(4),
            h.saturating_sub(6).max(1),
            1.0,
            0.0,
        )
        .iter()
        .enumerate()
        {
            x.put(bx + 2, by + 4 + k, r, Cls::W);
        }
        if wide {
            let secs = (w.saturating_sub(4) * 2) as u64 * INTERVALS[self.iv] / 1000;
            x.put(
                bx + 2,
                by + h - 2,
                &format!("usage % · last {secs} s"),
                Cls::Dim,
            );
        }
    }

    fn draw_power(&self, x: &mut Scr, bx: usize, by: usize, w: usize, h: usize, s: &Sample) {
        x.boxed(bx, by, w, h, "power", Cls::Dim, Cls::B, "⁴");
        let p = &s.power;
        let bw = w.saturating_sub(19).max(6);
        let peak =
            |f: fn(&Sample) -> Option<f64>, d: f64| self.series(f).into_iter().fold(d, f64::max);
        let rails: [(&str, Option<f64>, f64); 4] = [
            ("CPU", p.cpu, peak(|s| s.power.cpu, 40.0)),
            ("GPU", p.gpu, peak(|s| s.power.gpu, 15.0)),
            ("ANE", p.ane, peak(|s| s.power.ane, 3.0)),
            ("DRAM", p.dram, peak(|s| s.power.dram, 8.0)),
        ];
        for (k, (n, v, mx)) in rails.iter().enumerate() {
            x.put(bx + 2, by + 1 + k, &format!("{n:<5}"), Cls::Mid);
            x.put(bx + 7, by + 1 + k, &tbar(v.unwrap_or(0.0) / mx, bw), Cls::W);
            x.put(
                bx + w.saturating_sub(9),
                by + 1 + k,
                &format!("{:>5} W", f1(*v)),
                Cls::W,
            );
        }
        let y = by + 1 + rails.len();
        x.put(bx + 2, y, "Package", Cls::Mid);
        x.put(bx + 10, y, &format!("{} W", f1(p.package)), Cls::B);
        let pk = self.series(|s| s.power.package);
        if w > 30 && !pk.is_empty() {
            let avg = pk.iter().sum::<f64>() / pk.len() as f64;
            x.put(bx + w - 16, y, &format!("avg {avg:.1} W"), Cls::Dim);
        }
        let mx = pk.iter().copied().fold(45.0, f64::max);
        let gh = (by + h).saturating_sub(2 + y).max(1);
        for (k, r) in braille(&pk, w.saturating_sub(4), gh, mx, 0.0)
            .iter()
            .enumerate()
        {
            x.put(bx + 2, y + 1 + k, r, Cls::W);
        }
    }

    fn draw_extra(&self, x: &mut Scr, bx: usize, by: usize, w: usize, h: usize, s: &Sample) {
        x.boxed(bx, by, w, h, "extra", Cls::Dim, Cls::B, "⁵");
        let e = &s.extra;
        let max = by + h - 1;
        let mut y = by + 1;
        let vw = w.saturating_sub(13);
        let line = |x: &mut Scr, y: &mut usize, lab: &str, val: String, c: Cls| {
            if *y >= max {
                return;
            }
            x.put(bx + 2, *y, &format!("{lab:<9}"), Cls::Mid);
            x.put(bx + 11, *y, &val.chars().take(vw).collect::<String>(), c);
            *y += 1;
        };
        if let Some(t) = &e.thermal {
            line(x, &mut y, "thermal", t.to_lowercase(), hc(t != "Nominal"));
        }
        if !e.fans.is_empty() {
            let f: Vec<String> = e
                .fans
                .iter()
                .map(|v| format!("{}", v.round() as i64))
                .collect();
            line(x, &mut y, "fans", format!("{} rpm", f.join(" / ")), Cls::W);
        }
        if let Some(l) = e.load {
            line(
                x,
                &mut y,
                "load",
                format!("{:.2} {:.2} {:.2}", l[0], l[1], l[2]),
                Cls::W,
            );
        }
        if y < max.saturating_sub(1) {
            let nw = w.saturating_sub(12);
            x.put(bx + 2, y, &format!("{:<nw$}%", "top cpu"), Cls::Dim);
            y += 1;
            for p in &e.procs {
                if y >= max {
                    break;
                }
                x.put(
                    bx + 2,
                    y,
                    &p.name.chars().take(nw).collect::<String>(),
                    Cls::W,
                );
                x.put(
                    bx + w.saturating_sub(9),
                    y,
                    &format!("{:>6.1}", p.cpu),
                    Cls::Mid,
                );
                y += 1;
            }
        }
    }

    fn draw_detail(&self, x: &mut Scr, s: &Sample, id: &str) {
        let Some(ci) = s.cores.iter().position(|c| c.id == id) else {
            return;
        };
        let c = &s.cores[ci];
        let Some(cl) = s.clusters.get(c.cluster) else {
            return;
        };
        let (sw, sh) = (x.area.width as usize, x.area.height as usize);
        let w = 76.min(sw.saturating_sub(4));
        let h = 22.min(sh.saturating_sub(4));
        if w < 30 || h < 10 {
            return;
        }
        let (bx, by) = ((sw - w) / 2, 4.min(sh - h));
        let level = cl.name.split(' ').next().unwrap_or("");
        x.clear(bx, by, w, h);
        x.boxed(
            bx,
            by,
            w,
            h,
            &format!(" core {} · {} · cluster {} ", c.id, level, cl.id),
            Cls::W,
            Cls::B,
            "",
        );
        let sect = |x: &mut Scr,
                    y: usize,
                    lab: &str,
                    vals: Vec<f64>,
                    max: f64,
                    min: f64,
                    fmt: &dyn Fn(f64) -> String,
                    hot: &dyn Fn(f64) -> bool| {
            if vals.is_empty() || y + 5 > by + h - 1 {
                return;
            }
            let now = *vals.last().unwrap_or(&0.0);
            let mn = vals.iter().copied().fold(f64::MAX, f64::min);
            let mx = vals.iter().copied().fold(f64::MIN, f64::max);
            x.put(bx + 2, y, lab, Cls::B);
            x.put(bx + 14, y, &format!("now {}", fmt(now)), hc(hot(now)));
            x.put(
                bx + 32,
                y,
                &format!("min {}  max {}", fmt(mn), fmt(mx)),
                Cls::Mid,
            );
            for (k, r) in braille(&vals, w - 4, 4, max, min).iter().enumerate() {
                x.put(bx + 2, y + 1 + k, r, Cls::W);
            }
        };
        let core = |f: fn(&tourbillon::perf::Core) -> Option<f64>| {
            self.series(|s| s.cores.get(ci).and_then(f))
        };
        sect(
            x,
            by + 1,
            "usage",
            core(|c| Some(c.usage)),
            1.0,
            0.0,
            &|v| format!("{:>5.1} %", v * 100.0),
            &hot_l,
        );
        let fmax = cl.ghz_max.unwrap_or(5.0);
        let fmin = (cl.ghz_min.unwrap_or(0.0) - 0.2).max(0.0);
        sect(
            x,
            by + 7,
            "frequency",
            core(|c| c.ghz),
            fmax,
            fmin,
            &|v| format!("{v:.2} GHz"),
            &|_| false,
        );
        sect(
            x,
            by + 13,
            "temperature",
            core(|c| c.temp),
            100.0,
            30.0,
            &|v| format!("{v:.1} °C"),
            &hot_t,
        );
        let shown = self.hist.len().min((w - 4) * 2) as u64 * INTERVALS[self.iv] / 1000;
        let clock = cl.ghz.map_or("—".into(), |g| format!("{g:.2} GHz"));
        x.put(
            bx + 2,
            by + h - 2,
            &format!(
                "cluster clock is shared: {} {clock} · {shown} s shown",
                cl.name
            ),
            Cls::Dim,
        );
    }

    fn draw_help(&self, x: &mut Scr) {
        let (sw, sh) = (x.area.width as usize, x.area.height as usize);
        let (w, h) = (50.min(sw), 19.min(sh));
        let (bx, by) = (sw.saturating_sub(w) / 2, sh.saturating_sub(h) / 2);
        x.clear(bx, by, w, h);
        x.boxed(bx, by, w, h, " help ", Cls::W, Cls::B, "");
        let rows = [
            ("1 … 5", "toggle cpu / mem / gpu / pwr / extra"),
            ("+ -", "update interval 250 ms … 4 s"),
            ("↑ ↓", "select core in the cores list"),
            ("enter", "open detail for the selected core"),
            ("s", "sort cores: id → usage → temp"),
            ("a", "accent colour for hot / high load"),
            ("p", "pause / resume sampling"),
            ("?", "this help"),
            ("esc", "close overlay"),
            ("ctrl-c", "quit"),
        ];
        for (i, (k, d)) in rows.iter().enumerate() {
            x.put(bx + 3, by + 2 + i, &format!("{k:<10}"), Cls::B);
            x.put(bx + 14, by + 2 + i, d, Cls::W);
        }
        x.put(
            bx + 3,
            by + 14,
            "Reads IOReport + SMC + host_processor_info;",
            Cls::Dim,
        );
        x.put(bx + 3, by + 15, "no sudo needed.", Cls::Dim);
        x.put(bx + 3, by + 17, "press any key", Cls::Mid);
    }
}

// ---------------------------------------------------------------- run

/// Set by SIGTERM / SIGHUP / an external SIGINT so the loop can restore the
/// terminal before exiting (raw mode turns the Ctrl-C key itself into input).
/// The signal number, 0 = none.
static SIGNALLED: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(sig: libc::c_int) {
    SIGNALLED.store(sig, Ordering::SeqCst);
}

/// The signal that ended the loop, if any (the caller exits 128 + it).
pub fn signalled() -> Option<i32> {
    match SIGNALLED.load(Ordering::SeqCst) {
        0 => None,
        s => Some(s),
    }
}

fn install_signal_handlers() {
    for sig in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        // SAFETY: the handler only stores to an atomic (async-signal-safe).
        unsafe { libc::signal(sig, on_signal as *const () as libc::sighandler_t) };
    }
}

pub fn run() -> std::io::Result<()> {
    install_signal_handlers();
    let mut terminal = ratatui::try_init()?;
    let r = run_loop(&mut terminal);
    ratatui::restore();
    r
}

fn needs(app: &App) -> Needs {
    Needs {
        temps: true,
        extras: app.boxes.extra,
        procs: app.boxes.extra,
        detail: true,
    }
}

/// The next input event within 50 ms, if any.
fn next_event() -> std::io::Result<Option<Event>> {
    if event::poll(Duration::from_millis(50))? {
        event::read().map(Some)
    } else {
        Ok(None)
    }
}

fn run_loop(terminal: &mut ratatui::DefaultTerminal) -> std::io::Result<()> {
    let mut app = App::new();
    let mut mon = Monitor::new(2);
    let mut want = (app.interval(), needs(&app));
    mon.set_needs(want.1);
    mon.start(want.0);
    let mut seen = 0;
    let mut dirty = true;
    while !app.quit && signalled().is_none() {
        let now = (app.interval(), needs(&app));
        if now != want {
            want = now;
            mon.set_needs(now.1);
            if !app.paused {
                mon.start(now.0);
            }
        }
        // Pausing stops the sampler; both calls return immediately.
        if app.paused == mon.running() {
            if app.paused {
                mon.stop()
            } else {
                mon.start(app.interval())
            }
        }
        if !app.paused
            && mon.seq() != 0
            && mon.seq() != seen
            && let Some(s) = mon.latest()
        {
            seen = s.seq;
            app.hist.push(s);
            dirty = true;
        }
        if dirty {
            terminal.draw(|f| {
                let a = f.area();
                app.draw(f.buffer_mut(), a);
            })?;
            dirty = false;
        }
        match next_event() {
            Ok(Some(Event::Key(k))) => {
                app.key(k);
                dirty = true;
            }
            Ok(Some(Event::Resize(..))) => dirty = true,
            Ok(_) => {}
            // A signal interrupting the wait is not an error: loop and check.
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    mon.stop();
    Ok(())
}

/// Render one frame as plain text after a few live samples (`tourbillon
/// watch --dump [keys]`), for checking the layout without a terminal.
pub fn dump(keys: &str) -> String {
    let mut app = App::new();
    let mut s = tourbillon::perf::Sampler::new();
    s.needs = Needs::ALL;
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(400));
        app.hist.push(s.sample());
    }
    for c in keys.chars() {
        let code = match c {
            'v' => KeyCode::Down,
            '^' => KeyCode::Up,
            '\n' | 'E' => KeyCode::Enter,
            c => KeyCode::Char(c),
        };
        app.key(KeyEvent::new(code, KeyModifiers::NONE));
    }
    let area = Rect::new(0, 0, 100, 30);
    let mut buf = Buffer::empty(area);
    app.draw(&mut buf, area);
    (0..30)
        .map(|y| {
            (0..100)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
                + "\n"
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tourbillon::perf::{Cluster, Core};

    #[test]
    fn braille_levels() {
        // Full value fills every dot of the column pair.
        assert_eq!(braille(&[1.0, 1.0], 1, 1, 1.0, 0.0), vec!["⣿"]);
        // Missing history is blank; zero still shows one dot.
        assert_eq!(braille(&[0.0], 2, 1, 1.0, 0.0), vec!["⠀⢀"]);
        let g = braille(&[0.5; 8], 4, 2, 1.0, 0.0);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0], "⠀⠀⠀⠀");
        assert_eq!(g[1], "⣿⣿⣿⣿");
    }

    #[test]
    fn bars() {
        assert_eq!(tbar(0.5, 4), "■■··");
        assert_eq!(tbar(2.0, 3), "■■■");
        assert_eq!(tbar(-1.0, 2), "··");
    }

    fn sample() -> Sample {
        let core = |id: &str, cl, u, t| Core {
            id: id.into(),
            cluster: cl,
            usage: u,
            ghz: Some(3.0),
            temp: Some(t),
            watts: None,
        };
        Sample {
            seq: 1,
            cores: vec![
                core("S0", 0, 0.1, 50.0),
                core("S1", 0, 0.9, 40.0),
                core("P0", 1, 0.5, 60.0),
            ],
            clusters: vec![
                Cluster {
                    id: "S".into(),
                    name: "Super".into(),
                    ..Default::default()
                },
                Cluster {
                    id: "P0".into(),
                    name: "Performance 0".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn keys_and_sorting() {
        let mut a = App::new();
        a.hist.push(sample());
        assert_eq!(a.sorted(a.latest().unwrap()), vec![0, 1, 2]);
        a.key(key(KeyCode::Char('s')));
        assert_eq!(a.sort, Sort::Usage);
        assert_eq!(a.sorted(a.latest().unwrap()), vec![1, 2, 0]);
        a.key(key(KeyCode::Char('s')));
        assert_eq!(a.sorted(a.latest().unwrap()), vec![2, 0, 1]);
        a.key(key(KeyCode::Down));
        a.key(key(KeyCode::Enter));
        assert_eq!(a.detail.as_deref(), Some("S0"));
        a.key(key(KeyCode::Esc));
        assert_eq!(a.detail, None);
        // + is faster, - slower, both clamped.
        a.key(key(KeyCode::Char('+')));
        a.key(key(KeyCode::Char('+')));
        a.key(key(KeyCode::Char('+')));
        assert_eq!(a.interval(), Duration::from_millis(250));
        a.key(key(KeyCode::Char('5')));
        assert!(a.boxes.extra);
        a.key(key(KeyCode::Char('?')));
        assert!(a.help);
        a.key(key(KeyCode::Char('x')));
        assert!(!a.help);
        // q no longer quits; Ctrl-C does.
        a.key(key(KeyCode::Char('q')));
        assert!(!a.quit);
        a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(a.quit);
    }

    #[test]
    fn draws_without_footer() {
        let mut a = App::new();
        a.hist.push(sample());
        let area = Rect::new(0, 0, 100, 30);
        let mut buf = Buffer::empty(area);
        a.draw(&mut buf, area);
        let row =
            |y: u16| -> String { (0..100).map(|x| buf[(x, y)].symbol().to_string()).collect() };
        assert!(row(0).contains("cpu"));
        assert!(row(0).contains("cores"));
        assert_eq!(row(29).trim(), "", "bottom row must stay empty");
        assert!(row(28).starts_with('╰'));
        // Overlays render too.
        a.key(key(KeyCode::Enter));
        a.key(key(KeyCode::Char('?')));
        let mut buf = Buffer::empty(area);
        a.draw(&mut buf, area);
        // Tiny terminals don't panic.
        let small = Rect::new(0, 0, 20, 5);
        let mut buf = Buffer::empty(small);
        a.draw(&mut buf, small);
    }
}
