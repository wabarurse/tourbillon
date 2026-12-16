//! Top processes by CPU from libproc task info deltas. Processes of other
//! users that deny `proc_pidinfo` (root-owned ones without sudo) are skipped,
//! so the list is partial.

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

use super::Proc;

const PROC_ALL_PIDS: u32 = 1;

#[derive(Default)]
pub struct Procs {
    prev: HashMap<i32, u64>,
    at: Option<Instant>,
    /// Nanoseconds per Mach absolute-time tick.
    scale: Option<f64>,
}

#[allow(deprecated)] // libc points at the mach2 crate; this is the same call
fn timebase() -> f64 {
    let mut tb = libc::mach_timebase_info { numer: 0, denom: 0 };
    // SAFETY: plain out-struct.
    unsafe { libc::mach_timebase_info(&mut tb) };
    if tb.denom == 0 {
        1.0
    } else {
        tb.numer as f64 / tb.denom as f64
    }
}

fn pids() -> Vec<i32> {
    // SAFETY: size query, then fill a buffer of that size.
    unsafe {
        let n = libc::proc_listpids(PROC_ALL_PIDS, 0, std::ptr::null_mut(), 0);
        if n <= 0 {
            return Vec::new();
        }
        let mut v = vec![0i32; n as usize / 4 + 64];
        let bytes = libc::proc_listpids(
            PROC_ALL_PIDS,
            0,
            v.as_mut_ptr() as *mut c_void,
            (v.len() * 4) as i32,
        );
        v.truncate(bytes.max(0) as usize / 4);
        v.retain(|&p| p > 0);
        v
    }
}

fn cpu_ticks(pid: i32) -> Option<u64> {
    // SAFETY: proc_taskinfo-sized buffer.
    unsafe {
        let mut ti: libc::proc_taskinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
        let r = libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            &mut ti as *mut _ as *mut c_void,
            size,
        );
        (r == size).then_some(ti.pti_total_user + ti.pti_total_system)
    }
}

fn name(pid: i32) -> String {
    let mut buf = [0u8; 256];
    // SAFETY: buffer and its size.
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
    String::from_utf8_lossy(&buf[..n.max(0) as usize]).into_owned()
}

impl Procs {
    /// The `n` busiest processes since the previous call (empty on the first).
    pub fn top(&mut self, n: usize) -> Vec<Proc> {
        let scale = *self.scale.get_or_insert_with(timebase);
        let now = Instant::now();
        let dt = self.at.map(|t| now.duration_since(t).as_secs_f64());
        self.at = Some(now);
        let mut cur = HashMap::new();
        let mut out = Vec::new();
        for pid in pids() {
            let Some(t) = cpu_ticks(pid) else { continue };
            cur.insert(pid, t);
            if let (Some(dt), Some(&p)) = (dt, self.prev.get(&pid))
                && dt > 0.0
            {
                let pct = t.saturating_sub(p) as f64 * scale / 1e9 / dt * 100.0;
                if pct > 0.0 {
                    out.push(Proc {
                        pid,
                        name: String::new(),
                        cpu: pct,
                    });
                }
            }
        }
        self.prev = cur;
        out.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
        out.truncate(n);
        for p in &mut out {
            p.name = name(p.pid);
        }
        out
    }
}
