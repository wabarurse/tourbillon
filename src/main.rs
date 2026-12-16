//! `tourbillon` CLI.
//!
//! - `tourbillon watch`: live performance TUI (Ctrl-C quits).
//! - `tourbillon probe [group [subgroup]]`: dump the sensors this Mac exposes.
use tourbillon::perf;

mod watch;

const USAGE: &str = "usage: tourbillon watch
       tourbillon probe [ioreport-group [subgroup]]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("watch") if args.get(1).map(String::as_str) == Some("--dump") => {
            print!("{}", watch::dump(args.get(2).map_or("", String::as_str)))
        }
        Some("watch") => {
            if let Err(e) = watch::run() {
                eprintln!("tourbillon watch: {e}");
                std::process::exit(1);
            }
            // Terminal already restored; report the signal like a shell would.
            if let Some(sig) = watch::signalled() {
                std::process::exit(128 + sig);
            }
        }
        Some("probe") if args.get(1).map(String::as_str) == Some("--cost") => {
            let secs = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(30);
            let needs = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
            print!("{}", cost(secs, needs))
        }
        Some("probe") if args.len() > 1 => {
            print!(
                "{}",
                perf::probe::group(&args[1], args.get(2).map(String::as_str))
            )
        }
        Some("probe") => print!("{}", perf::probe::run()),
        Some("-h" | "--help" | "help") => println!("{USAGE}"),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

/// CPU used by sampling: `tourbillon probe --cost [secs] [needs]`, needs as
/// in `tb_perf_start` (0 = the default chips, 15 = everything).
fn cost(secs: u64, needs: u32) -> String {
    let cpu = || {
        // SAFETY: plain getrusage into a zeroed struct.
        let mut r: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut r) };
        let t = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
        t(r.ru_utime) + t(r.ru_stime)
    };
    let c0 = cpu();
    let mut s = perf::Sampler::new();
    s.needs = perf::Needs::from_bits(needs);
    std::thread::sleep(std::time::Duration::from_millis(200));
    s.sample();
    let c1 = cpu();
    drop(s);
    let mut m = perf::Monitor::new(perf::HISTORY);
    m.set_needs(perf::Needs::from_bits(needs));
    m.start(std::time::Duration::from_secs(1));
    // Let the monitor create its sampler before measuring the steady state.
    std::thread::sleep(std::time::Duration::from_secs(2));
    let c2 = cpu();
    let t2 = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_secs(secs));
    let c3 = cpu();
    let wall = t2.elapsed().as_secs_f64();
    let n = m.history().len();
    m.stop();
    format!(
        "needs {needs}: startup (Sampler::new + first sample) {:.0} ms cpu; steady {:.2} % of one core over {wall:.0} s ({n} samples kept)\n",
        (c1 - c0) * 1000.0,
        (c3 - c2) / wall * 100.0,
    )
}
