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

fn vm_stats() -> Option<libc::vm_statistics64> {
    // SAFETY: host_statistics64 fills a vm_statistics64 of HOST_VM_INFO64_COUNT ints.
    unsafe {
        let mut st: libc::vm_statistics64 = std::mem::zeroed();
        let mut cnt = (std::mem::size_of::<libc::vm_statistics64>()
            / std::mem::size_of::<libc::integer_t>())
            as libc::mach_msg_type_number_t;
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
    fn live_reads_work() {
        assert!(sysctl_u64("hw.memsize").unwrap() > 0);
        assert!(!cpu_ticks().is_empty());
        assert!(vm().is_some());
    }
}
