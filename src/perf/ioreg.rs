//! IORegistry reads: DVFS frequency tables (pmgr), GPU core count and the
//! IOAccelerator utilisation counter.

use super::cf;

/// Decode a pmgr `voltage-states*` blob: pairs of little-endian u32
/// (frequency, voltage). Frequencies are Hz on M1–M3 and kHz on M4+; both are
/// normalised to MHz. Zero-frequency entries are dropped.
pub fn decode_dvfs(b: &[u8]) -> Vec<u32> {
    let raw: Vec<u32> = b
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .filter(|&f| f > 0)
        .collect();
    let max = raw.iter().copied().max().unwrap_or(0);
    // > 100 MHz expressed in Hz means Hz; otherwise kHz.
    let div = if max > 100_000_000 { 1_000_000 } else { 1_000 };
    raw.into_iter().map(|f| f / div).collect()
}

/// Every `voltage-states*` table of the pmgr node (key, MHz per state).
pub fn dvfs_tables() -> Vec<(String, Vec<u32>)> {
    let svcs = cf::services("AppleARMIODevice");
    let mut out = Vec::new();
    for &s in &svcs {
        if cf::entry_name(s) != "pmgr" {
            continue;
        }
        let Some(props) = all_properties(s) else {
            continue;
        };
        // SAFETY: props is a valid dictionary we own.
        for (k, v) in unsafe { cf::dict_entries(props.get()) } {
            // SAFETY: keys/values borrowed from props.
            let Some(name) = (unsafe { cf::string(k) }) else {
                continue;
            };
            if !name.starts_with("voltage-states") {
                continue;
            }
            if let Some(b) = unsafe { cf::data(v) } {
                out.push((name, decode_dvfs(&b)));
            }
        }
    }
    cf::release_all(&svcs);
    out.sort_by_key(|a| natural(&a.0));
    out
}

fn natural(s: &str) -> (u32, String) {
    let n: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    (n.parse().unwrap_or(0), s.to_string())
}

fn all_properties(e: cf::IoObject) -> Option<cf::Owned> {
    unsafe extern "C" {
        fn IORegistryEntryCreateCFProperties(
            e: u32,
            props: *mut cf::CFTypeRef,
            alloc: cf::CFTypeRef,
            opts: u32,
        ) -> i32;
    }
    let mut p: cf::CFTypeRef = std::ptr::null();
    // SAFETY: valid entry; result is +1.
    if unsafe { IORegistryEntryCreateCFProperties(e, &mut p, std::ptr::null(), 0) } != 0 {
        return None;
    }
    cf::Owned::new(p)
}

#[derive(Debug, Default, Clone)]
pub struct GpuInfo {
    pub cores: Option<u32>,
    /// "Device Utilization %" 0–100.
    pub utilization: Option<f64>,
}

/// GPU core count and the current utilisation counter.
pub fn gpu_info() -> GpuInfo {
    let svcs = cf::services("IOAccelerator");
    let mut g = GpuInfo::default();
    for &s in &svcs {
        if g.cores.is_none()
            && let Some(p) = cf::property(s, "gpu-core-count")
        {
            // SAFETY: owned property.
            g.cores = unsafe { cf::number_i64(p.get()) }.map(|v| v as u32);
        }
        if g.utilization.is_none()
            && let Some(p) = cf::property(s, "PerformanceStatistics")
        {
            // SAFETY: owned dictionary property.
            let v = unsafe { cf::dict_get(p.get(), "Device Utilization %") };
            g.utilization = unsafe { cf::number_i64(v) }.map(|v| v as f64);
        }
    }
    cf::release_all(&svcs);
    g
}

/// The GPU's IOAccelerator service, looked up once and read each sample.
pub struct GpuReader {
    svc: cf::IoObject,
    pub cores: Option<u32>,
}

// SAFETY: an io_object_t is a Mach port name, usable from any thread.
unsafe impl Send for GpuReader {}

impl GpuReader {
    pub fn open() -> Option<GpuReader> {
        let svcs = cf::services("IOAccelerator");
        let pick = svcs
            .iter()
            .copied()
            .find(|&s| cf::property(s, "PerformanceStatistics").is_some());
        let others: Vec<_> = svcs.iter().copied().filter(|&s| Some(s) != pick).collect();
        cf::release_all(&others);
        let svc = pick?;
        // SAFETY: owned property.
        let cores = cf::property(svc, "gpu-core-count")
            .and_then(|p| unsafe { cf::number_i64(p.get()) })
            .map(|v| v as u32);
        Some(GpuReader { svc, cores })
    }

    /// "Device Utilization %" (0–100).
    pub fn utilization(&self) -> Option<f64> {
        let p = cf::property(self.svc, "PerformanceStatistics")?;
        // SAFETY: owned dictionary property.
        unsafe { cf::number_i64(cf::dict_get(p.get(), "Device Utilization %")) }.map(|v| v as f64)
    }
}

impl Drop for GpuReader {
    fn drop(&mut self) {
        cf::release_all(&[self.svc]);
    }
}

/// Key names of PerformanceStatistics (probe only).
pub fn gpu_stat_keys() -> Vec<String> {
    let svcs = cf::services("IOAccelerator");
    let mut out = Vec::new();
    for &s in &svcs {
        if let Some(p) = cf::property(s, "PerformanceStatistics") {
            // SAFETY: owned dictionary.
            for (k, v) in unsafe { cf::dict_entries(p.get()) } {
                let name = unsafe { cf::string(k) }.unwrap_or_default();
                let val = unsafe { cf::number_i64(v) };
                out.push(format!(
                    "{name}={}",
                    val.map_or("?".into(), |v| v.to_string())
                ));
            }
        }
    }
    cf::release_all(&svcs);
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(pairs: &[(u32, u32)]) -> Vec<u8> {
        pairs
            .iter()
            .flat_map(|(f, v)| f.to_le_bytes().into_iter().chain(v.to_le_bytes()))
            .collect()
    }

    #[test]
    fn dvfs_hz_and_khz() {
        let hz = blob(&[
            (600_000_000, 1),
            (1_000_000_000, 2),
            (0, 0),
            (3_228_000_000, 3),
        ]);
        assert_eq!(decode_dvfs(&hz), vec![600, 1000, 3228]);
        let khz = blob(&[(1_020_000, 1), (4_512_000, 2)]);
        assert_eq!(decode_dvfs(&khz), vec![1020, 4512]);
        assert!(decode_dvfs(&[]).is_empty());
    }
}
