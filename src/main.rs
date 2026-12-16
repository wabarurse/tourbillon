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
