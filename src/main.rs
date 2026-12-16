//! `tourbillon` CLI: `tourbillon watch` opens the performance TUI.
use tourbillon::perf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("probe") if args.len() > 1 => {
            print!("{}", perf::probe::group(&args[1], args.get(2).map(String::as_str)))
        }
        Some("probe") => print!("{}", perf::probe::run()),
        _ => {
            eprintln!("usage: tourbillon watch");
            std::process::exit(2);
        }
    }
}
