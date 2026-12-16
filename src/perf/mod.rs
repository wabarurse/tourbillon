//! Performance sampler: CPU, GPU, memory, power and temperatures on Apple
//! Silicon without root.
//!
//! Sources (see `tourbillon probe` for what this Mac exposes):
//! - per-core usage: `host_processor_info` tick deltas;
//! - per-core / per-cluster frequency: IOReport "CPU Stats" DVFS residency ×
//!   the pmgr `voltage-states*` tables (a cluster shares one clock);
//! - power: IOReport "Energy Model" counters; system total from SMC `PSTR`;
//! - temperatures: SMC `Tp*`/`Tm*`/`Te*` (per cluster kind) and `Tg*` (GPU),
//!   else IOHID "PMU tdie" sensors;
//! - memory: `host_statistics64`, `vm.swapusage`; bandwidth from the IOReport
//!   PMP "DCS BW" histograms;
//! - GPU: IOAccelerator "Device Utilization %", GPUPH residency for clock.
pub mod agg;
pub mod cf;
pub mod hid;
pub mod ioreg;
pub mod ioreport;
pub mod mach;
pub mod monitor;
pub mod probe;
pub mod procs;
pub mod sampler;
pub mod smc;

pub use monitor::Monitor;
pub use sampler::{IOREPORT_GROUPS, Needs, Sampler};

use std::collections::VecDeque;

use serde::Serialize;

/// Seconds of history kept for the app (one sample per second).
pub const HISTORY: usize = 60;

// ---------------------------------------------------------------- sample

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Core {
    /// Display id: "S0", "P3", "E1".
    pub id: String,
    /// Index into `Sample::clusters`.
    pub cluster: usize,
    /// 0–1.
    pub usage: f64,
    /// Cluster clock weighted by this core's own active residency.
    pub ghz: Option<f64>,
    /// Approximate: SMC sensors are not mapped to cores by Apple.
    pub temp: Option<f64>,
    pub watts: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Cluster {
    /// "S", "P0", "P1", "E".
    pub id: String,
    /// "Super", "Performance 0" …
    pub name: String,
    /// Short header label: the level name when it has one cluster, else the id.
    pub label: String,
    pub usage: f64,
    /// Shared cluster clock (active-residency weighted).
    pub ghz: Option<f64>,
    pub ghz_min: Option<f64>,
    pub ghz_max: Option<f64>,
    /// Hottest sensor of the cluster.
    pub temp: Option<f64>,
    pub watts: Option<f64>,
    /// Indices into `Sample::cores`.
    pub cores: Vec<usize>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Gpu {
    pub usage: Option<f64>,
    pub ghz: Option<f64>,
    pub ghz_max: Option<f64>,
    pub watts: Option<f64>,
    pub cores: Option<u32>,
    pub temp: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub compressed: u64,
    pub swap: u64,
    /// DRAM read+write GB/s.
    pub bandwidth: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Power {
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    pub ane: Option<f64>,
    pub dram: Option<f64>,
    /// Sum of the rails above.
    pub package: Option<f64>,
    /// Whole-system draw (SMC PSTR).
    pub system: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Proc {
    pub pid: i32,
    pub name: String,
    /// Percent of one core.
    pub cpu: f64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Extra {
    /// "Nominal", "Fair", "Serious", "Critical".
    pub thermal: Option<String>,
    pub fans: Vec<f64>,
    pub load: Option<[f64; 3]>,
    /// Top processes by CPU (only when asked for).
    pub procs: Vec<Proc>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Sample {
    /// Increases by one per sample.
    pub seq: u64,
    /// Unix time, seconds.
    pub time: f64,
    /// Interval this sample covers, seconds.
    pub dt: f64,
    /// Mean usage of all cores, 0–1.
    pub cpu: f64,
    pub temp_max: Option<f64>,
    pub temp_avg: Option<f64>,
    /// Core id with the highest temperature.
    pub hottest: Option<String>,
    /// Clusters in display order (fastest first).
    pub clusters: Vec<Cluster>,
    /// Cores in display order (cluster by cluster).
    pub cores: Vec<Core>,
    pub gpu: Gpu,
    pub mem: Memory,
    pub power: Power,
    pub extra: Extra,
}

fn fin(v: &mut f64) {
    if !v.is_finite() {
        *v = 0.0;
    }
}

fn fin_opt(v: &mut Option<f64>) {
    if v.is_some_and(|x| !x.is_finite()) {
        *v = None;
    }
}

impl Sample {
    /// Replace NaN / ±∞ (JSON can't carry them; serde writes `null`, which
    /// would break the Swift decoder for plain numbers) by 0 or `None`.
    pub fn sanitize(&mut self) {
        fin(&mut self.dt);
        fin(&mut self.cpu);
        for v in [&mut self.temp_max, &mut self.temp_avg] {
            fin_opt(v);
        }
        for c in &mut self.cores {
            fin(&mut c.usage);
            for v in [&mut c.ghz, &mut c.temp, &mut c.watts] {
                fin_opt(v);
            }
        }
        for c in &mut self.clusters {
            fin(&mut c.usage);
            for v in [
                &mut c.ghz,
                &mut c.ghz_min,
                &mut c.ghz_max,
                &mut c.temp,
                &mut c.watts,
            ] {
                fin_opt(v);
            }
        }
        let g = &mut self.gpu;
        for v in [
            &mut g.usage,
            &mut g.ghz,
            &mut g.ghz_max,
            &mut g.watts,
            &mut g.temp,
        ] {
            fin_opt(v);
        }
        fin_opt(&mut self.mem.bandwidth);
        let p = &mut self.power;
        for v in [
            &mut p.cpu,
            &mut p.gpu,
            &mut p.ane,
            &mut p.dram,
            &mut p.package,
            &mut p.system,
        ] {
            fin_opt(v);
        }
        self.extra.fans.retain(|f| f.is_finite());
        if self
            .extra
            .load
            .is_some_and(|l| l.iter().any(|x| !x.is_finite()))
        {
            self.extra.load = None;
        }
        for p in &mut self.extra.procs {
            fin(&mut p.cpu);
        }
    }
}

// ---------------------------------------------------------------- topology

#[derive(Debug, Clone)]
pub(crate) struct ClusterDef {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) label: String,
    /// Cluster-type letter from the device tree: 'P', 'M', 'E'.
    pub(crate) kind: char,
    /// Index among clusters of the same kind.
    pub(crate) kind_index: usize,
    /// Logical CPU ids, ascending.
    pub(crate) cpus: Vec<usize>,
}

/// Cluster layout from the IOPlatformDevice cpu nodes (or a single cluster
/// fallback), fastest kind first.
pub(crate) fn topology(ncpu: usize) -> Vec<ClusterDef> {
    let mut nodes: Vec<(usize, usize, char)> = Vec::new(); // (logical cpu, logical cluster, kind)
    let svcs = cf::services("IOPlatformDevice");
    for &s in &svcs {
        if !cf::entry_name(s).starts_with("cpu") {
            continue;
        }
        // SAFETY: owned properties.
        let num = |k: &str| cf::property(s, k).and_then(|p| unsafe { cf::number_i64(p.get()) });
        let kind = cf::property(s, "cluster-type")
            .and_then(|p| unsafe { cf::data(p.get()) })
            .and_then(|d| d.first().copied())
            .map(|b| b as char);
        if let (Some(cpu), Some(cl), Some(kind)) =
            (num("logical-cpu-id"), num("logical-cluster-id"), kind)
        {
            nodes.push((cpu as usize, cl as usize, kind));
        }
    }
    cf::release_all(&svcs);
    build_topology(&nodes, ncpu, &level_names())
}

fn level_names() -> Vec<String> {
    let n = mach::sysctl_u64("hw.nperflevels").unwrap_or(0) as usize;
    (0..n)
        .map(|i| mach::sysctl_string(&format!("hw.perflevel{i}.name")).unwrap_or_default())
        .collect()
}

fn kind_rank(k: char) -> usize {
    match k {
        'P' => 0,
        'M' => 1,
        'E' => 2,
        _ => 3,
    }
}

fn default_level_name(kind: char) -> String {
    match kind {
        'P' => "Performance",
        'M' => "Medium",
        'E' => "Efficiency",
        _ => "CPU",
    }
    .into()
}

/// Pure part of `topology`: nodes are (logical cpu, logical cluster, kind).
fn build_topology(
    nodes: &[(usize, usize, char)],
    ncpu: usize,
    levels: &[String],
) -> Vec<ClusterDef> {
    let mut by_cluster: Vec<(char, usize, Vec<usize>)> = Vec::new();
    for &(cpu, cl, kind) in nodes {
        match by_cluster
            .iter_mut()
            .find(|(k, c, _)| *k == kind && *c == cl)
        {
            Some(e) => e.2.push(cpu),
            None => by_cluster.push((kind, cl, vec![cpu])),
        }
    }
    if by_cluster.is_empty() || by_cluster.iter().map(|c| c.2.len()).sum::<usize>() != ncpu {
        return vec![ClusterDef {
            id: "C".into(),
            name: "CPU".into(),
            label: "CPU".into(),
            kind: '?',
            kind_index: 0,
            cpus: (0..ncpu).collect(),
        }];
    }
    by_cluster.sort_by_key(|(k, c, _)| (kind_rank(*k), *c));
    let mut kinds: Vec<char> = by_cluster.iter().map(|c| c.0).collect();
    kinds.dedup();
    let mut out = Vec::new();
    for (rank, kind) in kinds.iter().enumerate() {
        let level = levels
            .get(rank)
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_level_name(*kind));
        let letter = level.chars().next().unwrap_or('C').to_ascii_uppercase();
        let of_kind: Vec<_> = by_cluster.iter().filter(|c| c.0 == *kind).collect();
        let many = of_kind.len() > 1;
        for (i, (_, _, cpus)) in of_kind.into_iter().enumerate() {
            let mut cpus = cpus.clone();
            cpus.sort_unstable();
            out.push(ClusterDef {
                id: if many {
                    format!("{letter}{i}")
                } else {
                    letter.to_string()
                },
                name: if many {
                    format!("{level} {i}")
                } else {
                    level.clone()
                },
                label: if many {
                    format!("{letter}{i}")
                } else {
                    level.clone()
                },
                kind: *kind,
                kind_index: i,
                cpus,
            });
        }
    }
    out
}

/// The system thermal pressure level (notify
/// "com.apple.system.thermalpressurelevel").
pub fn thermal_level() -> Option<String> {
    unsafe extern "C" {
        fn notify_register_check(name: *const std::ffi::c_char, token: *mut i32) -> u32;
        fn notify_get_state(token: i32, state: *mut u64) -> u32;
    }
    static TOKEN: std::sync::OnceLock<Option<i32>> = std::sync::OnceLock::new();
    let t = (*TOKEN.get_or_init(|| {
        let mut t = 0;
        // SAFETY: valid C string and out pointer.
        let r = unsafe {
            notify_register_check(c"com.apple.system.thermalpressurelevel".as_ptr(), &mut t)
        };
        (r == 0).then_some(t)
    }))?;
    let mut v = 0u64;
    // SAFETY: registered token.
    if unsafe { notify_get_state(t, &mut v) } != 0 {
        return None;
    }
    Some(thermal_name(v).into())
}

pub fn thermal_name(v: u64) -> &'static str {
    match v {
        0 => "Nominal",
        1 => "Fair",
        2 => "Serious",
        _ => "Critical",
    }
}

// ---------------------------------------------------------------- history

/// Fixed-capacity ring of samples, oldest first.
#[derive(Debug, Clone)]
pub struct History {
    cap: usize,
    buf: VecDeque<Sample>,
}

impl History {
    pub fn new(cap: usize) -> History {
        History {
            cap: cap.max(1),
            buf: VecDeque::with_capacity(cap.max(1)),
        }
    }
    pub fn push(&mut self, s: Sample) {
        while self.buf.len() >= self.cap {
            self.buf.pop_front();
        }
        self.buf.push_back(s);
    }
    pub fn latest(&self) -> Option<&Sample> {
        self.buf.back()
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Sample> + ExactSizeIterator {
        self.buf.iter()
    }
    pub fn clear(&mut self) {
        self.buf.clear();
    }
    pub fn set_capacity(&mut self, cap: usize) {
        self.cap = cap.max(1);
        while self.buf.len() > self.cap {
            self.buf.pop_front();
        }
    }
    /// One value per sample (oldest first) from `f`.
    pub fn series(&self, f: impl Fn(&Sample) -> Option<f64>) -> Vec<Option<f64>> {
        self.buf.iter().map(f).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m5_nodes() -> Vec<(usize, usize, char)> {
        (0..15)
            .map(|i| match i {
                0..5 => (i, 0, 'M'),
                5..10 => (i, 1, 'M'),
                _ => (i, 2, 'P'),
            })
            .collect()
    }

    #[test]
    fn m5_pro_topology() {
        let levels = vec!["Super".to_string(), "Performance".to_string()];
        let t = build_topology(&m5_nodes(), 15, &levels);
        let ids: Vec<&str> = t.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["S", "P0", "P1"]);
        assert_eq!(t[0].label, "Super");
        assert_eq!(t[1].label, "P0");
        assert_eq!(t[1].name, "Performance 0");
        assert_eq!(t[0].cpus, vec![10, 11, 12, 13, 14]);
        assert_eq!(t[2].cpus, vec![5, 6, 7, 8, 9]);
        assert_eq!((t[2].kind, t[2].kind_index), ('M', 1));
    }

    #[test]
    fn m1_topology_and_fallback() {
        let nodes = vec![(0, 0, 'E'), (1, 0, 'E'), (2, 1, 'P'), (3, 1, 'P')];
        let levels = vec!["Performance".to_string(), "Efficiency".to_string()];
        let t = build_topology(&nodes, 4, &levels);
        let ids: Vec<&str> = t.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["P", "E"]);
        // Missing device tree info: one cluster with every core.
        let t = build_topology(&[], 8, &levels);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].cpus.len(), 8);
    }

    #[test]
    fn history_ring() {
        let mut h = History::new(3);
        for i in 0..5 {
            h.push(Sample {
                seq: i,
                ..Default::default()
            });
        }
        assert_eq!(h.len(), 3);
        assert_eq!(h.iter().map(|s| s.seq).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(h.latest().unwrap().seq, 4);
        let s = h.series(|s| Some(s.seq as f64));
        assert_eq!(s, [Some(2.0), Some(3.0), Some(4.0)]);
        h.set_capacity(1);
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn thermal_names() {
        assert_eq!(thermal_name(0), "Nominal");
        assert_eq!(thermal_name(4), "Critical");
    }

    #[test]
    fn sample_serialises_missing_as_null() {
        let j = serde_json::to_value(Sample::default()).unwrap();
        assert!(j["temp_max"].is_null());
        assert!(j["power"]["package"].is_null());
    }

    #[test]
    fn sanitize_non_finite() {
        let mut s = Sample {
            cpu: f64::NAN,
            temp_max: Some(f64::INFINITY),
            cores: vec![Core {
                usage: f64::NAN,
                ghz: Some(f64::NAN),
                temp: Some(50.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        s.power.package = Some(f64::NEG_INFINITY);
        s.extra.fans = vec![f64::NAN, 1200.0];
        s.sanitize();
        assert_eq!(s.cpu, 0.0);
        assert_eq!(s.temp_max, None);
        assert_eq!(s.cores[0].usage, 0.0);
        assert_eq!(s.cores[0].ghz, None);
        assert_eq!(s.cores[0].temp, Some(50.0));
        assert_eq!(s.power.package, None);
        assert_eq!(s.extra.fans, vec![1200.0]);
        let j = serde_json::to_string(&s).unwrap();
        assert!(!j.contains("NaN"));
    }
}
