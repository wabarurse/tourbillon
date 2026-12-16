//! Time the pieces of one sample: `cargo run --release --example perf_bench`.
use std::time::Instant;
use tourbillon::perf::{self, ioreg, ioreport, mach};

fn t<R>(name: &str, n: u32, mut f: impl FnMut() -> R) {
    let t0 = Instant::now();
    for _ in 0..n {
        std::hint::black_box(f());
    }
    println!(
        "{name:<28} {:>8.2} ms",
        t0.elapsed().as_secs_f64() * 1000.0 / n as f64
    );
}

fn main() {
    t("dvfs_tables", 3, ioreg::dvfs_tables);
    t("Subscription::new", 3, || {
        ioreport::Subscription::new(perf::IOREPORT_GROUPS)
    });
    t("Smc::open", 3, perf::smc::Smc::open);
    t("GpuReader::open", 3, ioreg::GpuReader::open);
    t("cpu_ticks", 3, mach::cpu_ticks);
    let mut fsub =
        ioreport::Subscription::with_filter(perf::IOREPORT_GROUPS, &|g, sg, n| match g {
            "Energy Model" => !n.contains("DTL") && !n.ends_with("SRAM"),
            "CPU Stats" | "GPU Stats" => true,
            _ => sg == "DCS BW" && n == "AMCC RD+WR",
        })
        .unwrap();
    fsub.sample();
    t("filtered ioreport sample", 20, || fsub.sample());
    for g in perf::IOREPORT_GROUPS {
        if let Some(mut x) = ioreport::Subscription::new(&[*g]) {
            x.sample();
            t(&format!("{} / {:?}", g.0, g.1), 10, || {
                x.sample_filtered(&|_, _, _| false)
            });
        }
    }
    let mut sub = ioreport::Subscription::new(perf::IOREPORT_GROUPS).unwrap();
    sub.sample();
    t("ioreport sample (no copy)", 20, || {
        sub.sample_filtered(&|_, _, _| false)
    });
    t("ioreport sample (all)", 20, || sub.sample());
    t("cpu ticks", 50, mach::cpu_ticks);
    t("vm", 50, mach::vm);
    let g = ioreg::GpuReader::open().unwrap();
    t("gpu utilization", 50, || g.utilization());
    let mut smc = perf::smc::Smc::open().unwrap();
    t("smc PSTR", 50, || smc.read("PSTR"));
    let mut s = perf::Sampler::new();
    s.sample();
    t("Sampler::sample needs 0", 20, || s.sample());
    t("Sampler::new", 3, perf::Sampler::new);
}
