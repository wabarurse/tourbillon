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
pub mod probe;
pub mod procs;
pub mod smc;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use ioreport::{Channel, Value};

/// IOReport groups the sampler subscribes to.
pub const IOREPORT_GROUPS: &[(&str, Option<&str>)] = &[
    ("Energy Model", None),
    ("CPU Stats", Some("CPU Core Performance States")),
    ("CPU Stats", Some("CPU Complex Performance States")),
    ("GPU Stats", Some("GPU Performance States")),
    ("PMP0", Some("DCS BW")),
    ("PMP", Some("DCS BW")),
];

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

// ---------------------------------------------------------------- topology

#[derive(Debug, Clone)]
struct ClusterDef {
    id: String,
    name: String,
    label: String,
    /// Cluster-type letter from the device tree: 'P', 'M', 'E'.
    kind: char,
    /// Index among clusters of the same kind.
    kind_index: usize,
    /// Logical CPU ids, ascending.
    cpus: Vec<usize>,
}

/// Cluster layout from the IOPlatformDevice cpu nodes (or a single cluster
/// fallback), fastest kind first.
fn topology(ncpu: usize) -> Vec<ClusterDef> {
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

// ---------------------------------------------------------------- sampler

/// IOReport names resolved for one cluster on the first sample.
#[derive(Debug, Clone, Default)]
struct ClusterChans {
    complex: Option<String>,
    /// Per core (cluster order): IOReport core channel name.
    cores: Vec<Option<String>>,
    table: Vec<u32>,
}

type StateList = Vec<(String, i64)>;

fn states_of(c: &Channel) -> Option<&StateList> {
    match &c.value {
        Value::States(s) => Some(s),
        _ => None,
    }
}

pub struct Sampler {
    defs: Vec<ClusterDef>,
    core_ids: Vec<String>,
    ticks: Vec<(u64, u64)>,
    sub: Option<ioreport::Subscription>,
    tables: Vec<(String, Vec<u32>)>,
    chans: Option<Vec<ClusterChans>>,
    gpu_table: Vec<u32>,
    smc: Option<smc::Smc>,
    smc_temps: Option<HashMap<char, Vec<String>>>,
    fan_count: usize,
    hid: Option<hid::Hid>,
    gpu_cores: Option<u32>,
    procs: procs::Procs,
    pub want_procs: bool,
    seq: u64,
    last: Instant,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Sampler {
        let ticks = mach::cpu_ticks();
        let defs = topology(ticks.len());
        let mut core_ids = Vec::new();
        let mut per_letter: HashMap<String, usize> = HashMap::new();
        for d in &defs {
            let letter: String = d.id.chars().take(1).collect();
            for _ in &d.cpus {
                let n = per_letter.entry(letter.clone()).or_default();
                core_ids.push(format!("{letter}{n}"));
                *n += 1;
            }
        }
        let mut smc = smc::Smc::open();
        let fan_count = smc.as_mut().and_then(|s| s.read("FNum")).unwrap_or(0.0) as usize;
        let mut sub = ioreport::Subscription::new(IOREPORT_GROUPS);
        if let Some(s) = sub.as_mut() {
            s.sample();
        }
        Sampler {
            defs,
            core_ids,
            ticks,
            sub,
            tables: ioreg::dvfs_tables(),
            chans: None,
            gpu_table: Vec::new(),
            smc,
            smc_temps: None,
            fan_count: fan_count.min(4),
            hid: None,
            gpu_cores: ioreg::gpu_info().cores,
            procs: procs::Procs::default(),
            want_procs: false,
            seq: 0,
            last: Instant::now(),
        }
    }

    fn resolve(&mut self, chans: &[Channel]) {
        if self.chans.is_some() {
            return;
        }
        let complexes: Vec<String> = chans
            .iter()
            .filter(|c| c.subgroup == "CPU Complex Performance States")
            .map(|c| c.name.clone())
            .filter(|n| n.contains("CPU") && !n.contains("CPM"))
            .collect();
        let core_chans: Vec<&Channel> = chans
            .iter()
            .filter(|c| c.subgroup == "CPU Core Performance States")
            .collect();
        let mut out = Vec::new();
        for d in &self.defs {
            let prefix = format!("{}CPU", d.kind);
            let mut mine: Vec<&String> = complexes
                .iter()
                .filter(|c| c.starts_with(&prefix))
                .collect();
            mine.sort();
            let complex = mine.get(d.kind_index).map(|s| s.to_string());
            let mut cores = vec![None; d.cpus.len()];
            let mut table = Vec::new();
            if let Some(cx) = &complex {
                for c in &core_chans {
                    if let Some((owner, i)) = agg::split_core_channel(&c.name, &complexes)
                        && owner == cx
                        && i < cores.len()
                    {
                        cores[i] = Some(c.name.clone());
                    }
                }
                let n = chans
                    .iter()
                    .find(|c| &c.name == cx && c.subgroup == "CPU Complex Performance States")
                    .and_then(states_of)
                    .map(|s| agg::active_count(s))
                    .unwrap_or(0);
                if let Some(t) = agg::pick_table(&self.tables, n, d.kind_index) {
                    table = t.clone();
                }
            }
            out.push(ClusterChans {
                complex,
                cores,
                table,
            });
        }
        let gpu_n = chans
            .iter()
            .find(|c| c.name == "GPUPH")
            .and_then(states_of)
            .map(|s| agg::active_count(s))
            .unwrap_or(0);
        self.gpu_table = agg::gpu_table(&self.tables, gpu_n)
            .cloned()
            .unwrap_or_default();
        self.chans = Some(out);
    }

    /// SMC temperature keys by kind letter ('p','m','e','g'), sorted.
    fn smc_temp_keys(&mut self) -> HashMap<char, Vec<String>> {
        if let Some(k) = &self.smc_temps {
            return k.clone();
        }
        let mut map: HashMap<char, Vec<String>> = HashMap::new();
        if let Some(s) = self.smc.as_mut() {
            for i in 0..s.key_count() {
                let Some(k) = s.key_at(i) else { continue };
                let b = k.as_bytes();
                if b.len() == 4
                    && b[0] == b'T'
                    && matches!(b[1], b'p' | b'm' | b'e' | b'g')
                    && s.read(&k).is_some_and(|v| v > 5.0 && v < 130.0)
                {
                    map.entry(b[1] as char).or_default().push(k);
                }
            }
        }
        for v in map.values_mut() {
            v.sort();
        }
        self.smc_temps = Some(map.clone());
        map
    }

    /// Take one sample (the interval is the time since the previous call).
    pub fn sample(&mut self) -> Sample {
        let now = Instant::now();
        let wall_dt = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        self.seq += 1;
        let mut s = Sample {
            seq: self.seq,
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0),
            dt: wall_dt,
            ..Default::default()
        };

        let ticks = mach::cpu_ticks();
        let usage = mach::usage(&self.ticks, &ticks);
        self.ticks = ticks;

        let (chans, dt) = self
            .sub
            .as_mut()
            .and_then(|x| x.sample())
            .unwrap_or_default();
        if dt > 0.0 {
            s.dt = dt;
            self.resolve(&chans);
        }
        let temps = self.read_temps();
        self.fill_cpu(&mut s, &usage, &chans, dt, &temps);
        self.fill_rest(&mut s, &chans, dt, &temps);
        s
    }

    fn fill_cpu(
        &self,
        s: &mut Sample,
        usage: &[f64],
        chans: &[Channel],
        dt: f64,
        temps: &HashMap<char, Vec<f64>>,
    ) {
        let states = |sub: &str, name: &str| -> Option<&StateList> {
            chans
                .iter()
                .find(|c| c.subgroup == sub && c.name == name)
                .and_then(states_of)
        };
        let w = |name: &str| agg::watts(chans, name, dt);
        let rcs = self.chans.clone().unwrap_or_default();
        let fallback_t = temps.get(&'*').and_then(|v| agg::max_f(v.iter().copied()));
        let mut di = 0;
        for (ci, d) in self.defs.iter().enumerate() {
            let rc = rcs.get(ci).cloned().unwrap_or_default();
            let has_table = !rc.table.is_empty();
            let mhz = |st: Option<&StateList>| st.and_then(|st| agg::avg_mhz(st, &rc.table));
            let fmin = rc.table.first().map(|&m| m as f64 / 1000.0);
            let cl_mhz = rc
                .complex
                .as_deref()
                .and_then(|c| mhz(states("CPU Complex Performance States", c)));
            // Sensors of this kind, split across the clusters of the kind,
            // then across the cluster's cores (an approximation).
            let kind_temps = temps
                .get(&d.kind.to_ascii_lowercase())
                .cloned()
                .unwrap_or_default();
            let same_kind = self.defs.iter().filter(|x| x.kind == d.kind).count();
            let my_temps = agg::chunks(&kind_temps, same_kind.max(1))
                .get(d.kind_index)
                .cloned()
                .unwrap_or_default();
            let core_temps = agg::chunks(&my_temps, d.cpus.len());
            let mut cl = Cluster {
                id: d.id.clone(),
                name: d.name.clone(),
                label: d.label.clone(),
                ghz: if has_table {
                    cl_mhz.map(|m| m / 1000.0).or(fmin)
                } else {
                    None
                },
                ghz_min: fmin,
                ghz_max: rc.table.last().map(|&m| m as f64 / 1000.0),
                temp: agg::max_f(my_temps.iter().copied()).or(fallback_t),
                watts: rc.complex.as_deref().and_then(w),
                ..Default::default()
            };
            let mut us = Vec::new();
            for (k, &cpu) in d.cpus.iter().enumerate() {
                let u = usage.get(cpu).copied().unwrap_or(0.0);
                us.push(u);
                let ghz = rc
                    .cores
                    .get(k)
                    .cloned()
                    .flatten()
                    .and_then(|c| mhz(states("CPU Core Performance States", &c)))
                    .map(|m| m / 1000.0)
                    .or(fmin);
                let watts = rc.complex.as_deref().and_then(|cx| {
                    w(&format!("{cx}_{k}"))
                        .or_else(|| w(&format!("{}_{k}", cx.replacen("CPU", "ACC", 1))))
                });
                let t = core_temps
                    .get(k)
                    .and_then(|v| agg::max_f(v.iter().copied()))
                    .or(cl.temp);
                s.cores.push(Core {
                    id: self.core_ids.get(di).cloned().unwrap_or_default(),
                    cluster: ci,
                    usage: u,
                    ghz: if has_table { ghz } else { None },
                    temp: t,
                    watts,
                });
                cl.cores.push(di);
                di += 1;
            }
            cl.usage = agg::mean(&us).unwrap_or(0.0);
            s.clusters.push(cl);
        }
        let us: Vec<f64> = s.cores.iter().map(|c| c.usage).collect();
        s.cpu = agg::mean(&us).unwrap_or(0.0);
        let ct: Vec<(&str, f64)> = s
            .cores
            .iter()
            .filter_map(|c| c.temp.map(|t| (c.id.as_str(), t)))
            .collect();
        s.temp_max = agg::max_f(ct.iter().map(|x| x.1));
        s.temp_avg = agg::mean(&ct.iter().map(|x| x.1).collect::<Vec<_>>());
        s.hottest = ct
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|x| x.0.to_string());
    }

    fn fill_rest(
        &mut self,
        s: &mut Sample,
        chans: &[Channel],
        dt: f64,
        temps: &HashMap<char, Vec<f64>>,
    ) {
        let states = |sub: &str, name: &str| -> Option<&StateList> {
            chans
                .iter()
                .find(|c| c.subgroup == sub && c.name == name)
                .and_then(states_of)
        };
        let w = |name: &str| agg::watts(chans, name, dt);

        let g = ioreg::gpu_info();
        let gph = states("GPU Performance States", "GPUPH");
        let gt = &self.gpu_table;
        s.gpu = Gpu {
            usage: g
                .utilization
                .map(|u| (u / 100.0).clamp(0.0, 1.0))
                .or_else(|| gph.and_then(|st| agg::active_fraction(st))),
            ghz: gph
                .and_then(|st| agg::avg_mhz(st, gt))
                .or(gt.first().map(|&m| m as f64))
                .map(|m| m / 1000.0),
            ghz_max: gt.last().map(|&m| m as f64 / 1000.0),
            watts: w("GPU Energy").or_else(|| w("GPU")),
            cores: self.gpu_cores.or(g.cores),
            temp: temps.get(&'g').and_then(|v| agg::max_f(v.iter().copied())),
        };

        if let Some(v) = mach::vm() {
            s.mem = Memory {
                total: v.total,
                used: v.used,
                compressed: v.compressed,
                swap: v.swap_used,
                bandwidth: states("DCS BW", "AMCC RD+WR")
                    .and_then(|st| agg::histogram_mean_gbs(st)),
            };
        }

        let rails = [w("CPU Energy"), s.gpu.watts, w("ANE"), w("DRAM")];
        s.power = Power {
            cpu: rails[0],
            gpu: rails[1],
            ane: rails[2],
            dram: rails[3],
            package: rails
                .iter()
                .any(Option::is_some)
                .then(|| rails.iter().flatten().sum()),
            system: self
                .smc
                .as_mut()
                .and_then(|x| x.read("PSTR"))
                .filter(|v| *v >= 0.0),
        };

        s.extra.thermal = thermal_level();
        s.extra.load = mach::loadavg();
        if let Some(smc) = self.smc.as_mut() {
            s.extra.fans = (0..self.fan_count)
                .filter_map(|i| smc.read(&format!("F{i}Ac")))
                .collect();
        }
        if self.want_procs {
            s.extra.procs = self.procs.top(8);
        }
    }

    /// Temperature readings: SMC per kind letter ('p','m','e','g'), plus
    /// '*' for the IOHID die sensors when SMC has none for the CPU.
    fn read_temps(&mut self) -> HashMap<char, Vec<f64>> {
        let keys = self.smc_temp_keys();
        let mut out: HashMap<char, Vec<f64>> = HashMap::new();
        if let Some(smc) = self.smc.as_mut() {
            for (k, list) in &keys {
                let v: Vec<f64> = list
                    .iter()
                    .filter_map(|key| smc.read(key))
                    .filter(|v| *v > 5.0 && *v < 130.0)
                    .collect();
                if !v.is_empty() {
                    out.insert(*k, v);
                }
            }
        }
        let has_cpu = self
            .defs
            .iter()
            .any(|d| out.contains_key(&d.kind.to_ascii_lowercase()));
        if !has_cpu {
            if self.hid.is_none() {
                self.hid = hid::Hid::open();
            }
            if let Some(h) = &self.hid {
                let v: Vec<f64> = h
                    .read()
                    .into_iter()
                    .filter(|(n, _)| n.contains("tdie"))
                    .map(|x| x.1)
                    .collect();
                if !v.is_empty() {
                    out.insert('*', v);
                }
            }
        }
        out
    }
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

// ---------------------------------------------------------------- background

/// A sampler thread that fills a shared history while running.
pub struct Monitor {
    shared: Arc<Mutex<Shared>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Shared {
    history: History,
    running: bool,
    interval: Duration,
    want_procs: bool,
}

impl Monitor {
    pub fn new(cap: usize) -> Monitor {
        Monitor {
            shared: Arc::new(Mutex::new(Shared {
                history: History::new(cap),
                running: false,
                interval: Duration::from_secs(1),
                want_procs: false,
            })),
            thread: None,
        }
    }

    pub fn set_want_procs(&self, on: bool) {
        if let Ok(mut s) = self.shared.lock() {
            s.want_procs = on;
        }
    }

    /// Start sampling every `interval` (just updates the interval if running).
    pub fn start(&mut self, interval: Duration) {
        {
            let Ok(mut s) = self.shared.lock() else {
                return;
            };
            s.interval = interval;
            if s.running {
                return;
            }
            s.running = true;
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let shared = self.shared.clone();
        self.thread = std::thread::Builder::new()
            .name("tourbillon-perf".into())
            .spawn(move || run_monitor(shared))
            .ok();
    }

    pub fn stop(&mut self) {
        if let Ok(mut s) = self.shared.lock() {
            s.running = false;
        }
    }

    pub fn running(&self) -> bool {
        self.shared.lock().map(|s| s.running).unwrap_or(false)
    }

    pub fn latest(&self) -> Option<Sample> {
        self.shared.lock().ok()?.history.latest().cloned()
    }

    pub fn history(&self) -> Vec<Sample> {
        self.shared
            .lock()
            .map(|s| s.history.iter().cloned().collect())
            .unwrap_or_default()
    }
}

fn run_monitor(shared: Arc<Mutex<Shared>>) {
    let mut sampler = Sampler::new();
    let running = |sh: &Arc<Mutex<Shared>>| sh.lock().map(|s| s.running).unwrap_or(false);
    loop {
        let (interval, procs) = match shared.lock() {
            Ok(s) if s.running => (s.interval, s.want_procs),
            _ => return,
        };
        let t0 = Instant::now();
        // Sleep in short steps so stop() takes effect quickly.
        while t0.elapsed() < interval {
            std::thread::sleep(Duration::from_millis(50).min(interval));
            if !running(&shared) {
                return;
            }
        }
        sampler.want_procs = procs;
        let s = sampler.sample();
        if let Ok(mut sh) = shared.lock() {
            sh.history.push(s);
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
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

    /// Live read on this Mac; prints the sample for eyeballing
    /// (`cargo test live_sample -- --nocapture`).
    #[test]
    fn live_sample() {
        let mut s = Sampler::new();
        std::thread::sleep(Duration::from_millis(300));
        let x = s.sample();
        assert!(!x.cores.is_empty());
        assert!((0.0..=1.0).contains(&x.cpu));
        assert!(x.mem.total > 0);
        eprintln!("{}", serde_json::to_string(&x).unwrap());
    }
}
