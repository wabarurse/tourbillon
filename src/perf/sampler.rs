//! One sampler: owns the IOReport subscription, the SMC connection and the
//! previous counters, and turns them into a [`Sample`] per call.
//!
//! Cost control: IOReport channels are filtered before their values are
//! copied; SMC temperatures are read only when [`Needs::temps`] is set and at
//! most every [`TEMP_EVERY`]; the IOHID fallback at most every
//! [`HID_EVERY`]; fans, thermal level and load only with [`Needs::extras`].
//! The SMC temperature key list is discovered once per machine and cached.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::ioreport::{self, Channel, Value};
use super::{
    Cluster, ClusterDef, Core, Gpu, Memory, Power, Sample, agg, hid, ioreg, mach, procs, smc,
    thermal_level, topology,
};

/// IOReport groups the sampler subscribes to: energy always, the rest
/// ([`DETAIL_GROUPS`]) only when [`Needs::detail`] is set.
pub const IOREPORT_GROUPS: &[(&str, Option<&str>)] = &[
    ("Energy Model", None),
    ("CPU Stats", Some("CPU Core Performance States")),
    ("CPU Stats", Some("CPU Complex Performance States")),
    ("GPU Stats", Some("GPU Performance States")),
    ("PMP0", Some("DCS BW")),
    ("PMP", Some("DCS BW")),
];

/// Clocks (CPU / GPU DVFS residency) and memory bandwidth: ~4 + ~8 ms of
/// kernel time per sample on an M5 Pro, so only when something shows them.
const DETAIL_GROUPS: &[(&str, Option<&str>)] = &[
    ("CPU Stats", Some("CPU Core Performance States")),
    ("CPU Stats", Some("CPU Complex Performance States")),
    ("GPU Stats", Some("GPU Performance States")),
    ("PMP0", Some("DCS BW")),
    ("PMP", Some("DCS BW")),
];

/// SMC temperatures are re-read at most this often.
pub const TEMP_EVERY: Duration = Duration::from_secs(3);
/// The (slow, ~80 ms) IOHID sensor fallback at most this often.
pub const HID_EVERY: Duration = Duration::from_secs(10);

/// What a consumer shows; everything else is skipped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Needs {
    /// Temperatures (panel, `watch`, a "max °C" chip).
    pub temps: bool,
    /// Thermal level, fans, load average.
    pub extras: bool,
    /// Top processes (libproc pass over every pid).
    pub procs: bool,
    /// CPU / GPU clocks and memory bandwidth (panel, `watch`).
    pub detail: bool,
}

impl Needs {
    pub const ALL: Needs = Needs {
        temps: true,
        extras: true,
        procs: true,
        detail: true,
    };

    /// From the FFI bit set: 1 temps, 2 extras, 4 procs, 8 detail.
    pub fn from_bits(b: u32) -> Needs {
        Needs {
            temps: b & 1 != 0,
            extras: b & 2 != 0,
            procs: b & 4 != 0,
            detail: b & 8 != 0,
        }
    }
}

/// Keep only the IOReport channels the sampler reads.
fn keep_channel(group: &str, subgroup: &str, name: &str) -> bool {
    match group {
        "Energy Model" => !name.contains("DTL") && !name.ends_with("SRAM"),
        "CPU Stats" | "GPU Stats" => true,
        _ => subgroup == "DCS BW" && name == "AMCC RD+WR",
    }
}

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

/// One IOReport delta plus the temperatures, shared by the fill helpers.
struct Frame<'a> {
    chans: &'a [Channel],
    dt: f64,
    temps: &'a HashMap<char, Vec<f64>>,
}

impl Frame<'_> {
    fn states(&self, sub: &str, name: &str) -> Option<&StateList> {
        self.chans
            .iter()
            .find(|c| c.subgroup == sub && c.name == name)
            .and_then(states_of)
    }
    fn watts(&self, name: &str) -> Option<f64> {
        agg::watts(self.chans, name, self.dt)
    }
}

// ---------------------------------------------------------------- SMC key cache

static TEMP_KEYS: Mutex<Option<HashMap<char, Vec<String>>>> = Mutex::new(None);

const CACHE_MAGIC: &str = "tourbillon-smc-temp-keys v2";

/// What the cache was written for: the header must match exactly.
#[derive(Debug, Clone, PartialEq)]
pub struct CacheId {
    pub model: String,
    pub os: String,
}

impl CacheId {
    fn current() -> CacheId {
        CacheId {
            model: mach::sysctl_string("hw.model").unwrap_or_else(|| "mac".into()),
            os: mach::sysctl_string("kern.osversion").unwrap_or_default(),
        }
    }
}

fn key_cache_path(id: &CacheId) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library/Caches/com.wabarurse.tourbillon")
            .join(format!("smc-temp-keys-{}.txt", id.model)),
    )
}

/// The cache file: a header line with the model, OS build and key count,
/// then one "<kind> <key>" per line.
pub fn format_key_cache(map: &HashMap<char, Vec<String>>, id: &CacheId) -> String {
    let mut kinds: Vec<_> = map.keys().copied().collect();
    kinds.sort_unstable();
    let n: usize = map.values().map(Vec::len).sum();
    let mut out = format!("{CACHE_MAGIC} model={} os={} count={n}\n", id.model, id.os);
    for k in kinds {
        for key in &map[&k] {
            out.push_str(&format!("{k} {key}\n"));
        }
    }
    out
}

/// Parse a cache file; `None` (so the caller rescans) unless the header
/// matches `id`, every line is well formed, and the key count matches (a
/// truncated or half-written file fails here).
pub fn parse_key_cache(text: &str, id: &CacheId) -> Option<HashMap<char, Vec<String>>> {
    let mut lines = text.lines();
    let header = lines.next()?;
    let want = format!("{CACHE_MAGIC} model={} os={} count=", id.model, id.os);
    let count: usize = header.strip_prefix(&want)?.parse().ok()?;
    let mut map: HashMap<char, Vec<String>> = HashMap::new();
    let mut n = 0;
    for line in lines {
        let mut it = line.split(' ');
        let (Some(k), Some(key), None) = (it.next(), it.next(), it.next()) else {
            return None;
        };
        let mut kc = k.chars();
        let (Some(c), None) = (kc.next(), kc.next()) else {
            return None;
        };
        if !matches!(c, 'p' | 'm' | 'e' | 'g') || key.len() != 4 || !key.starts_with('T') {
            return None;
        }
        map.entry(c).or_default().push(key.to_string());
        n += 1;
    }
    (n == count && n > 0).then_some(map)
}

/// The cached key list if it parses and every listed key still answers.
fn load_key_cache(
    text: &str,
    id: &CacheId,
    mut exists: impl FnMut(&str) -> bool,
) -> Option<HashMap<char, Vec<String>>> {
    let map = parse_key_cache(text, id)?;
    map.values().flatten().all(|k| exists(k)).then_some(map)
}

/// Replace `path` atomically (write a temp file next to it, then rename), so
/// a crash or a concurrent app / `watch` never leaves a partial file.
fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// SMC temperature keys by kind letter ('p', 'm', 'e', 'g'): from memory,
/// else the validated on-disk cache, else a full key scan (once per machine
/// and OS build).
fn temp_keys(s: &mut smc::Smc) -> HashMap<char, Vec<String>> {
    if let Ok(g) = TEMP_KEYS.lock()
        && let Some(m) = g.as_ref()
    {
        return m.clone();
    }
    let id = CacheId::current();
    let path = key_cache_path(&id);
    let cached = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| load_key_cache(&t, &id, |k| s.read(k).is_some()));
    let map = cached.unwrap_or_else(|| {
        let m = scan_temp_keys(s);
        if let Some(p) = &path
            && !m.is_empty()
        {
            let _ = write_atomic(p, &format_key_cache(&m, &id));
        }
        m
    });
    if let Ok(mut g) = TEMP_KEYS.lock() {
        *g = Some(map.clone());
    }
    map
}

/// Every Tp/Tm/Te/Tg key that reads as a number. Values are not judged here
/// (a sensor idling at an odd value now is still a sensor); `refresh_temps`
/// filters implausible readings each time.
fn scan_temp_keys(s: &mut smc::Smc) -> HashMap<char, Vec<String>> {
    let mut map: HashMap<char, Vec<String>> = HashMap::new();
    for i in 0..s.key_count() {
        let Some(k) = s.key_at(i) else { continue };
        let b = k.as_bytes();
        if b.len() == 4
            && b[0] == b'T'
            && matches!(b[1], b'p' | b'm' | b'e' | b'g')
            && s.read(&k).is_some_and(f64::is_finite)
        {
            map.entry(b[1] as char).or_default().push(k);
        }
    }
    for v in map.values_mut() {
        v.sort();
    }
    map
}

// ---------------------------------------------------------------- sampler

pub struct Sampler {
    defs: Vec<ClusterDef>,
    core_ids: Vec<String>,
    ticks: Vec<(u64, u64)>,
    /// "Energy Model" (always).
    sub: Option<ioreport::Subscription>,
    /// [`DETAIL_GROUPS`], created on first need; `detail_primed` says whether
    /// its baseline is from the previous sample.
    detail: Option<ioreport::Subscription>,
    detail_primed: bool,
    tables: Vec<(String, Vec<u32>)>,
    chans: Option<Vec<ClusterChans>>,
    gpu_table: Vec<u32>,
    smc: Option<smc::Smc>,
    fan_count: usize,
    hid: Option<hid::Hid>,
    gpu: Option<ioreg::GpuReader>,
    procs: procs::Procs,
    pub needs: Needs,
    temps: HashMap<char, Vec<f64>>,
    temps_at: Option<Instant>,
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
        let mut sub = ioreport::Subscription::with_filter(&IOREPORT_GROUPS[..1], &keep_channel);
        if let Some(s) = sub.as_mut() {
            s.sample_filtered(&|_, _, _| false);
        }
        Sampler {
            defs,
            core_ids,
            ticks,
            sub,
            detail: None,
            detail_primed: false,
            tables: ioreg::dvfs_tables(),
            chans: None,
            gpu_table: Vec::new(),
            smc,
            fan_count: fan_count.min(4),
            hid: None,
            gpu: ioreg::GpuReader::open(),
            procs: procs::Procs::default(),
            needs: Needs::default(),
            temps: HashMap::new(),
            temps_at: None,
            seq: 0,
            last: Instant::now(),
        }
    }

    /// Start a fresh interval (after a pause): the next sample covers only
    /// the time from now.
    pub fn prime(&mut self) {
        self.ticks = mach::cpu_ticks();
        if let Some(s) = self.sub.as_mut() {
            s.reset();
            s.sample_filtered(&|_, _, _| false);
        }
        self.detail_primed = false;
        if let Some(d) = self.detail.as_mut() {
            d.reset();
        }
        self.last = Instant::now();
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
        let out = self
            .defs
            .iter()
            .map(|d| self.resolve_cluster(d, chans, &complexes))
            .collect();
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

    fn resolve_cluster(
        &self,
        d: &ClusterDef,
        chans: &[Channel],
        complexes: &[String],
    ) -> ClusterChans {
        let prefix = format!("{}CPU", d.kind);
        let mut mine: Vec<&String> = complexes
            .iter()
            .filter(|c| c.starts_with(&prefix))
            .collect();
        mine.sort();
        let Some(cx) = mine.get(d.kind_index).map(|s| s.to_string()) else {
            return ClusterChans {
                cores: vec![None; d.cpus.len()],
                ..Default::default()
            };
        };
        let mut cores = vec![None; d.cpus.len()];
        for c in chans
            .iter()
            .filter(|c| c.subgroup == "CPU Core Performance States")
        {
            if let Some((owner, i)) = agg::split_core_channel(&c.name, complexes)
                && owner == cx
                && i < cores.len()
            {
                cores[i] = Some(c.name.clone());
            }
        }
        let n = chans
            .iter()
            .find(|c| c.name == cx && c.subgroup == "CPU Complex Performance States")
            .and_then(states_of)
            .map(|s| agg::active_count(s))
            .unwrap_or(0);
        let table = agg::pick_table(&self.tables, n, d.kind_index)
            .cloned()
            .unwrap_or_default();
        ClusterChans {
            complex: Some(cx),
            cores,
            table,
        }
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

        let (mut chans, dt) = self
            .sub
            .as_mut()
            .and_then(|x| x.sample_filtered(&keep_channel))
            .unwrap_or_default();
        if dt > 0.0 {
            s.dt = dt;
        }
        chans.extend(self.sample_detail());
        if chans.iter().any(|c| c.group == "CPU Stats") {
            self.resolve(&chans);
        }
        self.refresh_temps();
        let temps = std::mem::take(&mut self.temps);
        let f = Frame {
            chans: &chans,
            dt,
            temps: &temps,
        };
        self.fill_cpu(&mut s, &usage, &f);
        self.fill_gpu_mem(&mut s, &f);
        self.fill_power_extra(&mut s, &f);
        self.temps = temps;
        s.sanitize();
        s
    }

    /// Detail channels (clocks, bandwidth) when needed; the first sample
    /// after they become needed only sets the baseline.
    fn sample_detail(&mut self) -> Vec<Channel> {
        if !self.needs.detail {
            self.detail_primed = false;
            return Vec::new();
        }
        if self.detail.is_none() {
            self.detail = ioreport::Subscription::with_filter(DETAIL_GROUPS, &keep_channel);
        }
        let Some(d) = self.detail.as_mut() else {
            return Vec::new();
        };
        if !self.detail_primed {
            d.reset();
            d.sample_filtered(&|_, _, _| false);
            self.detail_primed = true;
            return Vec::new();
        }
        d.sample_filtered(&keep_channel)
            .map(|(c, _)| c)
            .unwrap_or_default()
    }

    fn fill_cpu(&self, s: &mut Sample, usage: &[f64], f: &Frame) {
        let rcs = self.chans.clone().unwrap_or_default();
        for (ci, d) in self.defs.iter().enumerate() {
            let rc = rcs.get(ci).cloned().unwrap_or_default();
            let first = s.cores.len();
            let (cl, cores) = self.cluster(ci, d, &rc, f, usage, first);
            s.cores.extend(cores);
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

    /// Sensors of the cluster's kind, split across the clusters of that kind
    /// (Apple doesn't say which sensor belongs to which cluster).
    fn cluster_temps(&self, d: &ClusterDef, temps: &HashMap<char, Vec<f64>>) -> Vec<f64> {
        let kind = temps
            .get(&d.kind.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        let same_kind = self.defs.iter().filter(|x| x.kind == d.kind).count();
        agg::chunks(&kind, same_kind.max(1))
            .get(d.kind_index)
            .cloned()
            .unwrap_or_default()
    }

    fn cluster(
        &self,
        ci: usize,
        d: &ClusterDef,
        rc: &ClusterChans,
        f: &Frame,
        usage: &[f64],
        first: usize,
    ) -> (Cluster, Vec<Core>) {
        // Clocks only when this sample carries DVFS residency (Needs::detail).
        let has_table = !rc.table.is_empty() && f.chans.iter().any(|c| c.group == "CPU Stats");
        let mhz = |st: Option<&StateList>| st.and_then(|st| agg::avg_mhz(st, &rc.table));
        let fmin = rc.table.first().map(|&m| m as f64 / 1000.0);
        let cl_mhz = rc
            .complex
            .as_deref()
            .and_then(|c| mhz(f.states("CPU Complex Performance States", c)));
        let my_temps = self.cluster_temps(d, f.temps);
        let core_temps = agg::chunks(&my_temps, d.cpus.len());
        let fallback_t = f
            .temps
            .get(&'*')
            .and_then(|v| agg::max_f(v.iter().copied()));
        let cl_temp = agg::max_f(my_temps.iter().copied()).or(fallback_t);
        let cores: Vec<Core> = d
            .cpus
            .iter()
            .enumerate()
            .map(|(k, &cpu)| {
                let ghz = rc
                    .cores
                    .get(k)
                    .cloned()
                    .flatten()
                    .and_then(|c| mhz(f.states("CPU Core Performance States", &c)))
                    .map(|m| m / 1000.0)
                    .or(fmin);
                let watts = rc.complex.as_deref().and_then(|cx| {
                    f.watts(&format!("{cx}_{k}"))
                        .or_else(|| f.watts(&format!("{}_{k}", cx.replacen("CPU", "ACC", 1))))
                });
                Core {
                    id: self.core_ids.get(first + k).cloned().unwrap_or_default(),
                    cluster: ci,
                    usage: usage.get(cpu).copied().unwrap_or(0.0),
                    ghz: ghz.filter(|_| has_table),
                    temp: core_temps
                        .get(k)
                        .and_then(|v| agg::max_f(v.iter().copied()))
                        .or(cl_temp),
                    watts,
                }
            })
            .collect();
        let us: Vec<f64> = cores.iter().map(|c| c.usage).collect();
        let cl = Cluster {
            id: d.id.clone(),
            name: d.name.clone(),
            label: d.label.clone(),
            usage: agg::mean(&us).unwrap_or(0.0),
            ghz: cl_mhz.map(|m| m / 1000.0).or(fmin).filter(|_| has_table),
            ghz_min: fmin,
            ghz_max: rc.table.last().map(|&m| m as f64 / 1000.0),
            temp: cl_temp,
            watts: rc.complex.as_deref().and_then(|c| f.watts(c)),
            cores: (first..first + cores.len()).collect(),
        };
        (cl, cores)
    }

    fn fill_gpu_mem(&self, s: &mut Sample, f: &Frame) {
        let gph = f.states("GPU Performance States", "GPUPH");
        let gt = &self.gpu_table;
        s.gpu = Gpu {
            usage: self
                .gpu
                .as_ref()
                .and_then(|g| g.utilization())
                .map(|u| (u / 100.0).clamp(0.0, 1.0))
                .or_else(|| gph.and_then(|st| agg::active_fraction(st))),
            ghz: gph
                .map(|st| agg::avg_mhz(st, gt).or(gt.first().map(|&m| m as f64)))
                .and_then(|m| m.map(|m| m / 1000.0)),
            ghz_max: gt.last().map(|&m| m as f64 / 1000.0),
            watts: f.watts("GPU Energy").or_else(|| f.watts("GPU")),
            cores: self.gpu.as_ref().and_then(|g| g.cores),
            temp: f
                .temps
                .get(&'g')
                .and_then(|v| agg::max_f(v.iter().copied())),
        };
        if let Some(v) = mach::vm() {
            s.mem = Memory {
                total: v.total,
                used: v.used,
                compressed: v.compressed,
                swap: v.swap_used,
                bandwidth: f
                    .states("DCS BW", "AMCC RD+WR")
                    .and_then(|st| agg::histogram_mean_gbs(st)),
            };
        }
    }

    fn fill_power_extra(&mut self, s: &mut Sample, f: &Frame) {
        let rails = [
            f.watts("CPU Energy"),
            s.gpu.watts,
            f.watts("ANE"),
            f.watts("DRAM"),
        ];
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
        if self.needs.extras {
            s.extra.thermal = thermal_level();
            s.extra.load = mach::loadavg();
            if let Some(smc) = self.smc.as_mut() {
                s.extra.fans = (0..self.fan_count)
                    .filter_map(|i| smc.read(&format!("F{i}Ac")))
                    .collect();
            }
        }
        if self.needs.procs {
            s.extra.procs = self.procs.top(8);
        }
    }

    /// Re-read temperatures when needed and due: SMC per kind letter ('p',
    /// 'm', 'e', 'g'), else '*' for the IOHID die sensors.
    fn refresh_temps(&mut self) {
        if !self.needs.temps {
            self.temps.clear();
            self.temps_at = None;
            return;
        }
        let has_smc_cpu = |t: &HashMap<char, Vec<f64>>| t.keys().any(|k| *k != 'g' && *k != '*');
        let every = if self.temps.is_empty() || has_smc_cpu(&self.temps) {
            TEMP_EVERY
        } else {
            HID_EVERY
        };
        if self.temps_at.is_some_and(|t| t.elapsed() < every) {
            return;
        }
        self.temps_at = Some(Instant::now());
        let mut out: HashMap<char, Vec<f64>> = HashMap::new();
        if let Some(smc) = self.smc.as_mut() {
            for (k, list) in temp_keys(smc) {
                let v: Vec<f64> = list
                    .iter()
                    .filter_map(|key| smc.read(key))
                    .filter(|v| *v > 5.0 && *v < 130.0)
                    .collect();
                if !v.is_empty() {
                    out.insert(k, v);
                }
            }
        }
        if !has_smc_cpu(&out) {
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
        self.temps = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_bits() {
        assert_eq!(Needs::from_bits(0), Needs::default());
        assert_eq!(Needs::from_bits(15), Needs::ALL);
        assert!(Needs::from_bits(1).temps && !Needs::from_bits(1).procs);
    }

    #[test]
    fn channel_filter() {
        assert!(keep_channel("Energy Model", "", "CPU Energy"));
        assert!(keep_channel("Energy Model", "", "PACC_0"));
        assert!(!keep_channel("Energy Model", "", "MCPU0DTL0e"));
        assert!(!keep_channel("Energy Model", "", "PCPU0_SRAM"));
        assert!(keep_channel("PMP0", "DCS BW", "AMCC RD+WR"));
        assert!(!keep_channel("PMP0", "DCS BW", "PACC RD"));
        assert!(keep_channel(
            "CPU Stats",
            "CPU Core Performance States",
            "PCPU0"
        ));
    }

    fn id() -> CacheId {
        CacheId {
            model: "Mac17,9".into(),
            os: "25G100".into(),
        }
    }

    fn sample_map() -> HashMap<char, Vec<String>> {
        let mut m = HashMap::new();
        m.insert('p', vec!["Tp00".to_string(), "Tp04".into()]);
        m.insert('g', vec!["Tg08".to_string()]);
        m
    }

    #[test]
    fn key_cache_roundtrip() {
        let t = format_key_cache(&sample_map(), &id());
        assert_eq!(
            t,
            "tourbillon-smc-temp-keys v2 model=Mac17,9 os=25G100 count=3\ng Tg08\np Tp00\np Tp04\n"
        );
        assert_eq!(parse_key_cache(&t, &id()), Some(sample_map()));
        assert_eq!(load_key_cache(&t, &id(), |_| true), Some(sample_map()));
    }

    #[test]
    fn bad_key_caches_force_a_rescan() {
        let good = format_key_cache(&sample_map(), &id());
        // Truncated after a crash: fewer keys than the header says.
        let truncated: String = good.lines().take(2).map(|l| format!("{l}\n")).collect();
        assert_eq!(parse_key_cache(&truncated, &id()), None);
        // Old v1 format / garbage / empty.
        assert_eq!(parse_key_cache("p Tp00\n", &id()), None);
        assert_eq!(parse_key_cache("\u{0}\u{1}garbage", &id()), None);
        assert_eq!(parse_key_cache("", &id()), None);
        let junk_line = good.replace("p Tp04", "p Tp04 extra");
        assert_eq!(parse_key_cache(&junk_line, &id()), None);
        // Another model or OS build.
        let other = CacheId {
            os: "25H1".into(),
            ..id()
        };
        assert_eq!(parse_key_cache(&good, &other), None);
        // A listed key no longer answers.
        assert_eq!(load_key_cache(&good, &id(), |k| k != "Tp04"), None);
    }

    #[test]
    fn atomic_write_replaces() {
        let dir = std::env::temp_dir().join(format!("tb-cache-test-{}", std::process::id()));
        let p = dir.join("keys.txt");
        write_atomic(&p, "one").unwrap();
        write_atomic(&p, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        let leftovers = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(leftovers, 1, "no temp files left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Live read on this Mac; prints the sample for eyeballing
    /// (`cargo test live_sample -- --nocapture`).
    #[test]
    fn live_sample() {
        let mut s = Sampler::new();
        s.needs = Needs::ALL;
        std::thread::sleep(Duration::from_millis(300));
        let x = s.sample();
        assert!(!x.cores.is_empty());
        assert!((0.0..=1.0).contains(&x.cpu));
        assert!(x.mem.total > 0);
        // Without the temps need nothing is read.
        s.needs = Needs::default();
        let y = s.sample();
        assert!(y.temp_max.is_none());
        eprintln!("{}", serde_json::to_string(&x).unwrap());
    }
}
