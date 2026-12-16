//! Mach / sysctl reads: per-core CPU ticks, VM statistics, swap, load.

use std::ffi::{CString, c_void};

/// sysctl value as a string (strings verbatim, integers in decimal).
pub fn sysctl_string(name: &str) -> Option<String> {
    let c = CString::new(name).ok()?;
    let mut len: usize = 0;
    // SAFETY: size query then read into a buffer of that size.
    unsafe {
        if libc::sysctlbyname(
            c.as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
        let mut buf = vec![0u8; len];
        if libc::sysctlbyname(
            c.as_ptr(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
        buf.truncate(len);
        let text = buf.last() == Some(&0)
            && buf[..len - 1]
                .iter()
                .all(|b| b.is_ascii_graphic() || *b == b' ');
        if text {
            return Some(String::from_utf8_lossy(&buf[..len - 1]).into_owned());
        }
        match len {
            4 => Some(i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]).to_string()),
            8 => Some(i64::from_le_bytes(buf[..8].try_into().ok()?).to_string()),
            _ => Some(String::from_utf8_lossy(&buf).into_owned()),
        }
    }
}

pub fn sysctl_u64(name: &str) -> Option<u64> {
    let c = CString::new(name).ok()?;
    let mut buf = [0u8; 8];
    let mut len: usize = 8;
    // SAFETY: buffer of `len` bytes.
    let r = unsafe {
        libc::sysctlbyname(
            c.as_ptr(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 {
        return None;
    }
    Some(match len {
        4 => u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as u64,
        8 => u64::from_le_bytes(buf),
        _ => return None,
    })
}

/// (user+system+nice, idle) ticks per logical CPU.
pub fn cpu_ticks() -> Vec<(u64, u64)> {
    let mut n: libc::natural_t = 0;
    let mut info: libc::processor_info_array_t = std::ptr::null_mut();
    let mut cnt: libc::mach_msg_type_number_t = 0;
    // SAFETY: host_processor_info allocates `info` (cnt ints) which we free.
    unsafe {
        let host = host();
        if libc::host_processor_info(
            host,
            libc::PROCESSOR_CPU_LOAD_INFO,
            &mut n,
            &mut info,
            &mut cnt,
        ) != 0
        {
            return Vec::new();
        }
        let s = std::slice::from_raw_parts(info, cnt as usize);
        let out = (0..n as usize)
            .map(|i| {
                let t = &s[i * 4..i * 4 + 4];
                // CPU_STATE_USER 0, SYSTEM 1, IDLE 2, NICE 3
                let busy = t[0] as u32 as u64 + t[1] as u32 as u64 + t[3] as u32 as u64;
                (busy, t[2] as u32 as u64)
            })
            .collect();
        #[allow(deprecated)]
        libc::vm_deallocate(
            libc::mach_task_self(),
            info as libc::vm_address_t,
            (cnt as usize * std::mem::size_of::<libc::integer_t>()) as libc::vm_size_t,
        );
        out
    }
}

/// Usage 0–1 per core from two tick snapshots.
pub fn usage(prev: &[(u64, u64)], cur: &[(u64, u64)]) -> Vec<f64> {
    cur.iter()
        .zip(prev)
        .map(|(&(b1, i1), &(b0, i0))| {
            let db = b1.wrapping_sub(b0) as f64;
            let di = i1.wrapping_sub(i0) as f64;
            if db + di <= 0.0 {
                0.0
            } else {
                (db / (db + di)).clamp(0.0, 1.0)
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Vm {
    pub total: u64,
    /// Activity Monitor's "Memory Used": app (internal − purgeable) + wired + compressed.
    pub used: u64,
    pub compressed: u64,
    pub swap_used: u64,
}

/// Activity Monitor-style used memory from raw page counts.
pub fn used_bytes(internal: u64, purgeable: u64, wired: u64, compressor: u64, page: u64) -> u64 {
    (internal.saturating_sub(purgeable) + wired + compressor) * page
}

/// The host port, looked up once (each `mach_host_self` call adds a send
/// right that would otherwise need `mach_port_deallocate`).
fn host() -> libc::mach_port_t {
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // SAFETY: plain Mach call.
    #[allow(deprecated)]
    *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
}

/// `HOST_VM_INFO64_REV1_COUNT`: the `vm_statistics64` prefix up to (not
/// including) `swapped_count`, in `integer_t` units (38). It holds every field
/// we read and every kernel since macOS 10.9 accepts it.
///
/// Don't pass the full struct size: `libc::vm_statistics64` (like
/// `HOST_VM_INFO64_COUNT` in a newer SDK) follows the newest SDK layout, and an
/// older kernel logs "count is larger than expected" for every oversized call
/// (macOS 26 accepts at most 62, libc's struct is 104).
const HOST_VM_INFO64_REV1_COUNT: libc::mach_msg_type_number_t =
    (std::mem::offset_of!(libc::vm_statistics64, swapped_count)
        / std::mem::size_of::<libc::integer_t>()) as libc::mach_msg_type_number_t;

fn vm_stats() -> Option<libc::vm_statistics64> {
    // SAFETY: the buffer is a whole vm_statistics64 (≥ REV1_COUNT ints); the
    // kernel writes at most `cnt` ints and the rest stays zeroed.
    unsafe {
        let mut st: libc::vm_statistics64 = std::mem::zeroed();
        let mut cnt = HOST_VM_INFO64_REV1_COUNT;
        let r = libc::host_statistics64(
            host(),
            libc::HOST_VM_INFO64,
            &mut st as *mut _ as *mut libc::integer_t,
            &mut cnt,
        );
        (r == 0).then_some(st)
    }
}

pub fn vm() -> Option<Vm> {
    static SIZES: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();
    let (total, page) = (*SIZES.get_or_init(|| {
        Some((
            sysctl_u64("hw.memsize")?,
            sysctl_u64("hw.pagesize").unwrap_or(16384),
        ))
    }))?;
    let st = vm_stats()?;
    let used = used_bytes(
        st.internal_page_count as u64,
        st.purgeable_count as u64,
        st.wire_count as u64,
        st.compressor_page_count as u64,
        page,
    );
    Some(Vm {
        total,
        used: used.min(total),
        compressed: st.compressor_page_count as u64 * page,
        swap_used: swap_used().unwrap_or(0),
    })
}

pub fn swap_used() -> Option<u64> {
    let c = c"vm.swapusage";
    // SAFETY: xsw_usage-sized buffer.
    unsafe {
        let mut x: libc::xsw_usage = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::xsw_usage>();
        if libc::sysctlbyname(
            c.as_ptr(),
            &mut x as *mut _ as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
        Some(x.xsu_used)
    }
}

pub fn loadavg() -> Option<[f64; 3]> {
    let mut l = [0f64; 3];
    // SAFETY: three doubles.
    (unsafe { libc::getloadavg(l.as_mut_ptr(), 3) } == 3).then_some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_from_ticks() {
        let a = [(100, 900), (0, 0), (50, 50)];
        let b = [(150, 950), (0, 0), (150, 50)];
        let u = usage(&a, &b);
        assert!((u[0] - 0.5).abs() < 1e-9);
        assert_eq!(u[1], 0.0);
        assert_eq!(u[2], 1.0);
    }

    #[test]
    fn used_memory() {
        // 16 KiB pages: (1000 − 100 + 200 + 300) pages
        assert_eq!(used_bytes(1000, 100, 200, 300, 16384), 1400 * 16384);
        assert_eq!(used_bytes(10, 100, 0, 0, 1), 0);
    }

    #[test]
    fn vm_statistics64_layout_matches_sdk() {
        use std::mem::offset_of;
        // Byte offsets from <mach/vm_statistics.h> (offsetof in C, arm64/x86_64).
        assert_eq!(offset_of!(libc::vm_statistics64, wire_count), 12);
        assert_eq!(offset_of!(libc::vm_statistics64, purgeable_count), 88);
        assert_eq!(
            offset_of!(libc::vm_statistics64, compressor_page_count),
            128
        );
        assert_eq!(offset_of!(libc::vm_statistics64, internal_page_count), 140);
        assert_eq!(HOST_VM_INFO64_REV1_COUNT, 38);
        // The buffer must hold what we ask the kernel to write.
        assert!(
            std::mem::size_of::<libc::vm_statistics64>()
                >= HOST_VM_INFO64_REV1_COUNT as usize * std::mem::size_of::<libc::integer_t>()
        );
    }

    /// Our host_statistics64 read vs `vm_stat` (run with `--ignored`; the
    /// counts move between the two reads, so allow a few %).
    #[test]
    #[ignore]
    fn vm_stats_match_vm_stat() {
        let out = std::process::Command::new("vm_stat").output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let st = vm_stats().unwrap();
        let field = |label: &str| -> u64 {
            let line = text.lines().find(|l| l.starts_with(label)).unwrap();
            let n = line
                .rsplit(':')
                .next()
                .unwrap()
                .trim()
                .trim_end_matches('.');
            n.parse().unwrap()
        };
        let close = |ours: u64, theirs: u64| {
            let (a, b) = (ours as f64, theirs as f64);
            (a - b).abs() <= 0.05 * b.max(1000.0)
        };
        let pairs = [
            ("Pages wired down", st.wire_count as u64),
            (
                "Pages occupied by compressor",
                st.compressor_page_count as u64,
            ),
            ("Pages purgeable", st.purgeable_count as u64),
            ("Anonymous pages", st.internal_page_count as u64),
        ];
        for (label, ours) in pairs {
            let theirs = field(label);
            eprintln!("{label}: ours {ours}, vm_stat {theirs}");
            assert!(
                close(ours, theirs),
                "{label}: ours {ours}, vm_stat {theirs}"
            );
        }
    }

    #[test]
    fn live_reads_work() {
        assert!(sysctl_u64("hw.memsize").unwrap() > 0);
        assert!(!cpu_ticks().is_empty());
        assert!(vm().is_some());
    }
}
