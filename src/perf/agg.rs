//! Pure parsing / aggregation of raw counters, unit-tested with values
//! recorded on an M5 Pro (`tourbillon probe`).

use super::ioreport::{Channel, Value};

/// Energy in joules from an IOReport energy counter and its unit label.
pub fn joules(v: i64, unit: &str) -> Option<f64> {
    let scale = match unit.trim() {
        "mJ" => 1e-3,
        "uJ" | "µJ" => 1e-6,
        "nJ" => 1e-9,
        "J" => 1.0,
        _ => return None,
    };
    Some(v as f64 * scale)
}

/// Watts of the "Energy Model" channel `name` over `dt` seconds.
pub fn watts(chans: &[Channel], name: &str, dt: f64) -> Option<f64> {
    if dt <= 0.0 {
        return None;
    }
    chans
        .iter()
        .find_map(|c| match (&c.value, c.group.as_str()) {
            (Value::Simple(v), "Energy Model") if c.name == name => {
                joules(*v, &c.unit).map(|j| j / dt)
            }
            _ => None,
        })
}

fn is_inactive(state: &str) -> bool {
    matches!(state, "IDLE" | "DOWN" | "OFF")
}

/// Active (non-idle) states with their residency, in table order.
fn active_states(states: &[(String, i64)]) -> Vec<i64> {
    states
        .iter()
        .filter(|(n, _)| !is_inactive(n))
        .map(|(_, r)| (*r).max(0))
        .collect()
}

/// Residency-weighted average frequency (MHz) of a DVFS state channel.
/// State `i` maps to `table[i]`; when the channel has more active states than
/// the table, the extra top states use the highest table entry. `None` when
/// the channel was idle for the whole interval or there is no table.
pub fn avg_mhz(states: &[(String, i64)], table: &[u32]) -> Option<f64> {
    if table.is_empty() {
        return None;
    }
    let act = active_states(states);
    let total: i64 = act.iter().sum();
    if total <= 0 {
        return None;
    }
    let s: f64 = act
        .iter()
        .enumerate()
        .map(|(i, &r)| r as f64 * table[i.min(table.len() - 1)] as f64)
        .sum();
    Some(s / total as f64)
}

/// Fraction of the interval spent in an active state (0–1).
pub fn active_fraction(states: &[(String, i64)]) -> Option<f64> {
    let total: i64 = states.iter().map(|(_, r)| (*r).max(0)).sum();
    if total <= 0 {
        return None;
    }
    let act: i64 = active_states(states).iter().sum();
    Some(act as f64 / total as f64)
}

/// Number of active (non idle/off) states of a channel.
pub fn active_count(states: &[(String, i64)]) -> usize {
    states.iter().filter(|(n, _)| !is_inactive(n)).count()
}

/// Mean of a bandwidth histogram whose state names are bucket upper bounds
/// such as `"  16GB/s"`; each bucket counts at its midpoint. GB/s.
pub fn histogram_mean_gbs(states: &[(String, i64)]) -> Option<f64> {
    let bounds: Vec<f64> = states
        .iter()
        .map(|(n, _)| n.trim().trim_end_matches("GB/s").trim().parse::<f64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let mut prev = 0.0;
    let mut sum = 0.0;
    let mut n = 0.0;
    for ((_, c), b) in states.iter().zip(&bounds) {
        let mid = (prev + b) / 2.0;
        prev = *b;
        sum += *c as f64 * mid;
        n += *c as f64;
    }
    (n > 0.0).then(|| sum / n)
}

/// Pick the DVFS table for a channel with `n` active states: an increasing
/// table with exactly `n` entries, preferring `-sram` keys, in key order; the
/// `k`-th cluster of a kind takes the `k`-th match (or the last one).
pub fn pick_table(tables: &[(String, Vec<u32>)], n: usize, k: usize) -> Option<&Vec<u32>> {
    let plausible = |t: &Vec<u32>| {
        t.len() >= 2 && t.windows(2).all(|w| w[0] <= w[1]) && t.last().is_some_and(|&m| m >= 500)
    };
    let exact: Vec<&(String, Vec<u32>)> = tables
        .iter()
        .filter(|(_, t)| t.len() == n && plausible(t))
        .collect();
    let sram: Vec<&(String, Vec<u32>)> = exact
        .iter()
        .copied()
        .filter(|(name, _)| name.ends_with("-sram"))
        .collect();
    let pool = if sram.is_empty() { exact } else { sram };
    pool.get(k.min(pool.len().saturating_sub(1)))
        .map(|(_, t)| t)
}

/// The GPU DVFS table: `voltage-states9-sram` / `voltage-states9` (the
/// convention since the M1), else an exact-length match.
pub fn gpu_table(tables: &[(String, Vec<u32>)], n: usize) -> Option<&Vec<u32>> {
    for key in ["voltage-states9-sram", "voltage-states9"] {
        if let Some((_, t)) = tables.iter().find(|(k, t)| k == key && !t.is_empty()) {
            return Some(t);
        }
    }
    pick_table(tables, n, 0)
}

/// Split a core channel name into (complex, core index) given the known
/// complex names: the longest complex that prefixes `name` leaving a
/// non-empty run of digits.
pub fn split_core_channel<'a>(name: &str, complexes: &'a [String]) -> Option<(&'a str, usize)> {
    complexes
        .iter()
        .filter(|c| {
            name.len() > c.len()
                && name.starts_with(c.as_str())
                && name[c.len()..].chars().all(|ch| ch.is_ascii_digit())
        })
        .max_by_key(|c| c.len())
        .and_then(|c| name[c.len()..].parse().ok().map(|i| (c.as_str(), i)))
}

/// Split `items` into `parts` contiguous chunks of near-equal size.
pub fn chunks<T: Clone>(items: &[T], parts: usize) -> Vec<Vec<T>> {
    if parts == 0 {
        return Vec::new();
    }
    let n = items.len();
    (0..parts)
        .map(|i| items[i * n / parts..(i + 1) * n / parts].to_vec())
        .collect()
}

pub fn max_f(v: impl IntoIterator<Item = f64>) -> Option<f64> {
    v.into_iter()
        .fold(None, |a, x| Some(a.map_or(x, |a: f64| a.max(x))))
}

pub fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(pairs: &[(&str, i64)]) -> Vec<(String, i64)> {
        pairs.iter().map(|(n, r)| (n.to_string(), *r)).collect()
    }

    fn ch(group: &str, name: &str, v: i64, unit: &str) -> Channel {
        Channel {
            group: group.into(),
            subgroup: String::new(),
            name: name.into(),
            unit: unit.into(),
            value: Value::Simple(v),
        }
    }

    // Recorded on the M5 Pro: 1.009 s delta.
    fn energy() -> Vec<Channel> {
        vec![
            ch("Energy Model", "CPU Energy", 3461, "mJ"),
            ch("Energy Model", "GPU", 31, "mJ"),
            ch("Energy Model", "GPU Energy", 33_637_074, "nJ"),
            ch("Energy Model", "ANE", 0, "mJ"),
            ch("Energy Model", "DRAM", 523, "mJ"),
            ch("Energy Model", "PCPU", 2696, "mJ"),
        ]
    }

    #[test]
    fn energy_to_watts() {
        let e = energy();
        let dt = 1.009;
        assert!((watts(&e, "CPU Energy", dt).unwrap() - 3.430).abs() < 0.001);
        assert!((watts(&e, "GPU Energy", dt).unwrap() - 0.0333).abs() < 0.0001);
        assert_eq!(watts(&e, "ANE", dt), Some(0.0));
        assert_eq!(watts(&e, "nope", dt), None);
        assert_eq!(watts(&e, "DRAM", 0.0), None);
        assert_eq!(joules(5, "kWh"), None);
    }

    // PCPU0 (Super core 0) residency over 1 s, table voltage-states5-sram.
    const SUPER_TABLE: [u32; 20] = [
        1308, 1620, 1980, 2292, 2580, 2880, 3180, 3432, 3648, 3828, 3984, 4104, 4188, 4236, 4284,
        4308, 4332, 4428, 4512, 4608,
    ];

    fn pcpu0() -> Vec<(String, i64)> {
        let names = [
            "DOWN", "IDLE", "V0P19", "V1P18", "V2P17", "V3P16", "V4P15", "V5P14", "V6P13", "V7P12",
            "V8P11", "V9P10", "V10P9", "V11P8", "V12P7", "V13P6", "V14P5", "V15P4", "V16P3",
            "V17P2", "V18P1", "V19P0",
        ];
        let res = [
            2977452, 15329608, 223112, 0, 910751, 978061, 553806, 261357, 375837, 200967, 208169,
            109080, 90998, 286480, 0, 0, 0, 0, 0, 185018, 0, 1538325,
        ];
        names
            .iter()
            .zip(res)
            .map(|(n, r)| (n.to_string(), r))
            .collect()
    }

    #[test]
    fn per_core_frequency_from_residency() {
        let s = pcpu0();
        assert_eq!(active_count(&s), 20);
        let f = avg_mhz(&s, &SUPER_TABLE).unwrap();
        // Hand-computed weighted mean of the recorded residencies.
        assert!((f - 3205.0).abs() < 15.0, "{f}");
        let a = active_fraction(&s).unwrap();
        assert!((a - 0.236).abs() < 0.01, "{a}");
        // Idle all interval: no frequency.
        assert_eq!(avg_mhz(&st(&[("IDLE", 10), ("V0P1", 0)]), &[1000]), None);
        assert_eq!(avg_mhz(&s, &[]), None);
    }

    #[test]
    fn extra_states_clamp_to_top_of_table() {
        // GPU: OFF + 15 states, 13-entry table.
        let mut s = vec![("OFF".to_string(), 100)];
        for i in 1..=15 {
            s.push((format!("P{i}"), if i == 15 { 10 } else { 0 }));
        }
        let table = [
            338, 486, 636, 796, 888, 988, 1084, 1182, 1278, 1374, 1470, 1578, 1620,
        ];
        assert_eq!(avg_mhz(&s, &table), Some(1620.0));
        s[1].1 = 10; // P1
        assert_eq!(avg_mhz(&s, &table), Some((338.0 + 1620.0) / 2.0));
    }

    #[test]
    fn bandwidth_histogram() {
        let s = st(&[
            ("  16GB/s", 2558),
            ("  32GB/s", 687),
            ("  48GB/s", 391),
            ("  64GB/s", 144),
            ("  80GB/s", 32),
            ("  96GB/s", 2),
            (" 112GB/s", 2),
            (" 128GB/s", 0),
        ]);
        let m = histogram_mean_gbs(&s).unwrap();
        assert!((m - 16.6).abs() < 0.1, "{m}");
        assert_eq!(histogram_mean_gbs(&st(&[("16GB/s", 0)])), None);
        assert_eq!(histogram_mean_gbs(&st(&[("x", 1)])), None);
    }

    fn tables() -> Vec<(String, Vec<u32>)> {
        let m: Vec<u32> = vec![
            1344, 1644, 1992, 2304, 2652, 2964, 3240, 3504, 3696, 3876, 4044, 4176, 4284, 4308,
            4380,
        ];
        let junk: Vec<u32> = vec![48, 39, 32, 28, 24, 22, 20, 18, 17, 16, 16, 15, 15, 15, 14];
        vec![
            ("voltage-states5".into(), vec![50, 40, 33]),
            ("voltage-states5-sram".into(), SUPER_TABLE.to_vec()),
            (
                "voltage-states9".into(),
                vec![
                    338, 486, 636, 796, 888, 988, 1084, 1182, 1278, 1374, 1470, 1578, 1620,
                ],
            ),
            ("voltage-states22".into(), junk.clone()),
            ("voltage-states22-sram".into(), m.clone()),
            ("voltage-states23".into(), junk),
            ("voltage-states23-sram".into(), m),
        ]
    }

    #[test]
    fn tables_match_m5_pro() {
        let t = tables();
        assert_eq!(pick_table(&t, 20, 0).unwrap()[19], 4608);
        assert_eq!(pick_table(&t, 15, 0).unwrap()[0], 1344);
        assert_eq!(pick_table(&t, 15, 1).unwrap()[14], 4380);
        assert_eq!(pick_table(&t, 15, 5).unwrap()[14], 4380);
        assert!(pick_table(&t, 7, 0).is_none());
        assert_eq!(gpu_table(&t, 15).unwrap().last(), Some(&1620));
    }

    #[test]
    fn core_channel_names() {
        let m5 = ["PCPU".to_string(), "MCPU0".into(), "MCPU1".into()];
        assert_eq!(split_core_channel("MCPU03", &m5), Some(("MCPU0", 3)));
        assert_eq!(split_core_channel("MCPU14", &m5), Some(("MCPU1", 4)));
        assert_eq!(split_core_channel("PCPU2", &m5), Some(("PCPU", 2)));
        assert_eq!(split_core_channel("PCPU", &m5), None);
        // M1 Pro naming: PCPU / PCPU1 complexes.
        let m1 = ["ECPU".to_string(), "PCPU".into(), "PCPU1".into()];
        assert_eq!(split_core_channel("PCPU10", &m1), Some(("PCPU1", 0)));
        assert_eq!(split_core_channel("PCPU1", &m1), Some(("PCPU", 1)));
        assert_eq!(split_core_channel("ECPU3", &m1), Some(("ECPU", 3)));
    }

    #[test]
    fn helpers() {
        assert_eq!(chunks(&[1, 2, 3, 4, 5], 2), vec![vec![1, 2], vec![3, 4, 5]]);
        assert_eq!(chunks(&[1], 2), vec![vec![], vec![1]]);
        assert_eq!(max_f([1.0, 3.0, 2.0]), Some(3.0));
        assert_eq!(max_f([]), None);
        assert_eq!(mean(&[1.0, 3.0]), Some(2.0));
    }
}
