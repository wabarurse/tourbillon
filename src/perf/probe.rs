//! `tourbillon probe`: dump what this Mac exposes (IOReport channels, DVFS
//! tables, HID / SMC sensors) so the sampler's parsing can be checked.

use std::collections::BTreeMap;
use std::fmt::Write;

use super::ioreport::{self, Value};
use super::{hid, ioreg, mach, smc};

/// 1 s delta of one group (`tourbillon probe <group> [subgroup]`).
pub fn group(g: &str, sg: Option<&str>) -> String {
    let mut o = String::new();
    let Some(mut sub) = ioreport::Subscription::new(&[(g, sg)]) else {
        return format!("no channels for {g} / {sg:?}\n");
    };
    sub.sample();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    if let Some((chans, dt)) = sub.sample() {
        let _ = writeln!(o, "dt = {dt:.3} s, {} channels", chans.len());
        for c in chans {
            let _ = writeln!(
                o,
                "{} / {} / {} = {:?} {}",
                c.group, c.subgroup, c.name, c.value, c.unit
            );
        }
    }
    o
}

pub fn run() -> String {
    let mut o = String::new();
    let _ = writeln!(o, "# tourbillon probe");
    for k in [
        "machdep.cpu.brand_string",
        "hw.model",
        "hw.ncpu",
        "hw.nperflevels",
        "hw.perflevel0.name",
        "hw.perflevel0.logicalcpu",
        "hw.perflevel0.cpusperl2",
        "hw.perflevel1.name",
        "hw.perflevel1.logicalcpu",
        "hw.perflevel1.cpusperl2",
        "hw.memsize",
    ] {
        let _ = writeln!(
            o,
            "{k} = {}",
            mach::sysctl_string(k).unwrap_or_else(|| "?".into())
        );
    }

    let _ = writeln!(
        o,
        "\n## IOReport channels (group / subgroup: count, units, formats, names)"
    );
    let mut groups: BTreeMap<(String, String), Vec<ioreport::Channel>> = BTreeMap::new();
    for c in ioreport::all_channels() {
        groups
            .entry((c.group.clone(), c.subgroup.clone()))
            .or_default()
            .push(c);
    }
    for ((g, sg), chans) in &groups {
        let mut names: Vec<&str> = chans.iter().map(|c| c.name.as_str()).collect();
        names.dedup();
        let mut units: Vec<&str> = chans.iter().map(|c| c.unit.as_str()).collect();
        units.sort();
        units.dedup();
        let shown = if names.len() > 40 {
            format!("{} … ({} more)", names[..40].join(", "), names.len() - 40)
        } else {
            names.join(", ")
        };
        let _ = writeln!(
            o,
            "{g} / {sg}: {} [{}] {shown}",
            chans.len(),
            units.join(",")
        );
    }

    let _ = writeln!(o, "\n## 1 s delta of the groups the sampler uses");
    let wanted = super::IOREPORT_GROUPS;
    if let Some(mut sub) = ioreport::Subscription::new(wanted) {
        sub.sample();
        std::thread::sleep(std::time::Duration::from_millis(1000));
        if let Some((chans, dt)) = sub.sample() {
            let _ = writeln!(o, "dt = {dt:.3} s, {} channels", chans.len());
            for c in chans {
                match &c.value {
                    Value::Simple(v) => {
                        let _ = writeln!(
                            o,
                            "{} / {} / {} = {v} {}",
                            c.group, c.subgroup, c.name, c.unit
                        );
                    }
                    Value::States(s) => {
                        let nz: Vec<String> = s
                            .iter()
                            .filter(|(_, r)| *r > 0)
                            .map(|(n, r)| format!("{n}:{r}"))
                            .collect();
                        let names: Vec<&str> = s.iter().map(|(n, _)| n.as_str()).collect();
                        let _ = writeln!(
                            o,
                            "{} / {} / {} states[{}] = {} | nonzero {}",
                            c.group,
                            c.subgroup,
                            c.name,
                            s.len(),
                            names.join(","),
                            nz.join(" ")
                        );
                    }
                    Value::Other(f) => {
                        let _ = writeln!(o, "{} / {} / {} format {f}", c.group, c.subgroup, c.name);
                    }
                }
            }
        }
    } else {
        let _ = writeln!(o, "no subscription");
    }

    let _ = writeln!(o, "\n## IORegistry pmgr DVFS tables (MHz)");
    for (k, v) in ioreg::dvfs_tables() {
        let _ = writeln!(o, "{k}: {:?}", v);
    }
    let _ = writeln!(o, "\n## GPU");
    let g = ioreg::gpu_info();
    let _ = writeln!(
        o,
        "cores = {:?}, utilization = {:?}",
        g.cores, g.utilization
    );
    let _ = writeln!(
        o,
        "PerformanceStatistics keys: {}",
        ioreg::gpu_stat_keys().join(", ")
    );

    let _ = writeln!(o, "\n## HID temperature sensors");
    match hid::Hid::open() {
        Some(h) => {
            let r = h.read();
            let _ = writeln!(o, "{} sensors", r.len());
            for (n, v) in r {
                let _ = writeln!(o, "{n} = {v:.1}");
            }
        }
        None => {
            let _ = writeln!(o, "unavailable");
        }
    }

    let _ = writeln!(o, "\n## SMC");
    match smc::Smc::open() {
        Some(mut s) => {
            let n = s.key_count();
            let _ = writeln!(o, "{n} keys");
            let mut t = Vec::new();
            let mut other = Vec::new();
            for i in 0..n {
                let Some(k) = s.key_at(i) else { continue };
                let interesting = k.starts_with('T')
                    || k.starts_with('P')
                    || k.starts_with('F')
                    || k.starts_with('V')
                    || k.starts_with('I');
                if !interesting {
                    continue;
                }
                if let Some((ty, b)) = s.read_raw(&k) {
                    let v = smc::decode(&ty, &b);
                    let line = format!(
                        "{k} [{ty}] = {}",
                        v.map_or("?".into(), |v| format!("{v:.2}"))
                    );
                    if k.starts_with('T') {
                        t.push(line);
                    } else {
                        other.push(line);
                    }
                }
            }
            let _ = writeln!(o, "temperature keys ({}):", t.len());
            for l in t {
                let _ = writeln!(o, "  {l}");
            }
            let _ = writeln!(o, "power / fan / voltage / current keys ({}):", other.len());
            for l in other {
                let _ = writeln!(o, "  {l}");
            }
        }
        None => {
            let _ = writeln!(o, "unavailable");
        }
    }
    o
}
