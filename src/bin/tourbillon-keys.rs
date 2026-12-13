//! `tourbillon-keys`: app hotkeys, window snapping and a Caps Lock hyper key.
//!
//! Run `tourbillon-keys help` for usage.
use std::path::PathBuf;
use std::process::ExitCode;

use log::{error, info, warn};
use objc2::MainThreadMarker;
use tourbillon::config::KeysConfig;
use tourbillon::gecko::{self, GeckoConfig};
use tourbillon::snap::{SnapAction, target_frame};
use tourbillon::{hotkeys, hyper, spaces, window};

const USAGE: &str = "\
tourbillon-keys — global app hotkeys, window snapping and a Caps Lock hyper key

USAGE:
    tourbillon-keys [run] [--config PATH] [--dry-run]
    tourbillon-keys import-gecko [--from PATH] [--to PATH] [--force]
    tourbillon-keys check [--config PATH]
    tourbillon-keys snap <action> [--dry-run]
    tourbillon-keys open <app name or bundle id> [--config PATH]
    tourbillon-keys restore-caps
    tourbillon-keys print-config [--config PATH]

COMMANDS:
    run           Start the daemon (default). Quit Gecko first!
                  --dry-run logs what each hotkey would do instead of doing it
                  and leaves Caps Lock alone.
    import-gecko  Convert ~/Library/Application Support/Gecko/config.json into
                  ~/.config/tourbillon/shortcuts.toml (Gecko's file is only read).
    check         Show permissions, bindings, conflicts, displays and where every
                  snap action would put the focused window. Changes nothing.
    snap          Run one snap action on the focused window once
                  (e.g. `snap left_half`, `snap maximize --dry-run`).
    open          Bring an app from the config to the front.
    restore-caps  Remove the Caps Lock -> F18 remapping (if the daemon crashed).
    print-config  Print the effective config as TOML.

Snap actions: maximize almost_maximize left_half right_half top_half bottom_half
    left_third center_third right_third left_two_thirds right_two_thirds
    slide_left slide_right desktop_left desktop_right display_left display_right
";

struct Args {
    command: String,
    positional: Vec<String>,
    config: Option<PathBuf>,
    from: Option<PathBuf>,
    to: Option<PathBuf>,
    force: bool,
    dry_run: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        command: String::new(),
        positional: Vec::new(),
        config: None,
        from: None,
        to: None,
        force: false,
        dry_run: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut path = |flag: &str| {
            it.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{flag} needs a path"))
        };
        match a.as_str() {
            "--config" | "-c" => args.config = Some(path("--config")?),
            "--from" => args.from = Some(path("--from")?),
            "--to" => args.to = Some(path("--to")?),
            "--force" | "-f" => args.force = true,
            "--dry-run" | "-n" => args.dry_run = true,
            "--help" | "-h" => args.command = "help".into(),
            s if s.starts_with('-') => return Err(format!("unknown flag {s}")),
            _ if args.command.is_empty() => args.command = a,
            _ => args.positional.push(a),
        }
    }
    if args.command.is_empty() {
        args.command = "run".into();
    }
    Ok(args)
}

/// Load the config, creating it on first run (from Gecko if available).
fn load_config(path: Option<PathBuf>) -> Result<KeysConfig, String> {
    let explicit = path.is_some();
    let path = path.unwrap_or_else(KeysConfig::default_path);
    if path.exists() || explicit {
        return KeysConfig::load(&path).map_err(|e| e.to_string());
    }
    let gecko_path = GeckoConfig::default_path();
    let cfg = if gecko_path.exists() {
        info!("first run: importing {}", gecko_path.display());
        GeckoConfig::load(&gecko_path)
            .map_err(|e| e.to_string())?
            .to_keys_config()
    } else {
        info!("first run: writing default config");
        KeysConfig::default()
    };
    cfg.save(&path).map_err(|e| e.to_string())?;
    info!("wrote {}", path.display());
    Ok(cfg)
}

fn gecko_running() -> bool {
    !objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &objc2_foundation::NSString::from_str("app.gecko.Gecko"),
    )
    .is_empty()
}

/// Block SIGINT/SIGTERM/SIGHUP in every thread and handle them on a
/// dedicated one, so the caps lock mapping is always undone on exit.
fn install_signal_handler(restore_caps: bool) {
    // SAFETY: plain libc signal-mask calls, made before the tap thread exists.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        std::thread::spawn(move || {
            let mut sig = 0;
            libc::sigwait(&set, &mut sig);
            info!("signal {sig}, exiting");
            if restore_caps && let Err(e) = hyper::set_caps_remap(false) {
                error!("couldn't restore caps lock: {e}");
            }
            std::process::exit(0);
        });
    }
}

fn cmd_run(args: Args) -> Result<(), String> {
    let cfg = load_config(args.config)?;
    if !cfg.enabled {
        return Err("`enabled = false` in the config; nothing to do".into());
    }
    if gecko_running() {
        warn!(
            "Gecko is running: both apps will handle the same shortcuts. Quit Gecko \
             (menu bar icon → quit) before relying on tourbillon-keys."
        );
    }
    if !window::is_trusted() {
        window::request_trust();
        return Err(
            "Accessibility permission is missing. macOS should have shown a prompt; \
             enable this binary (or your terminal) under System Settings → Privacy & Security → \
             Accessibility, then run again."
                .into(),
        );
    }
    let remap = cfg.hyper_key && !args.dry_run;
    install_signal_handler(remap);
    if remap {
        hyper::set_caps_remap(true).map_err(|e| format!("hidutil failed: {e}"))?;
        info!("caps lock remapped to F18 (hyper)");
    }
    let result = hotkeys::run(cfg, args.dry_run).map_err(|e| e.to_string());
    if remap {
        let _ = hyper::set_caps_remap(false);
    }
    result
}

fn cmd_import(args: Args) -> Result<(), String> {
    let from = args.from.unwrap_or_else(GeckoConfig::default_path);
    let to = args.to.unwrap_or_else(KeysConfig::default_path);
    let cfg = gecko::import(&from, &to, args.force).map_err(|e| e.to_string())?;
    println!(
        "imported {} app hotkeys, {} snap shortcuts, {} aliases\n  from {}\n  to   {}",
        cfg.apps.len(),
        cfg.snap.len(),
        cfg.aliases.len(),
        from.display(),
        to.display()
    );
    Ok(())
}

fn cmd_check(args: Args, mtm: MainThreadMarker) -> Result<(), String> {
    let path = args.config.clone().unwrap_or_else(KeysConfig::default_path);
    let cfg = if path.exists() {
        KeysConfig::load(&path).map_err(|e| e.to_string())?
    } else if GeckoConfig::default_path().exists() {
        println!("(no {} yet; showing Gecko's config)", path.display());
        GeckoConfig::load(&GeckoConfig::default_path())
            .map_err(|e| e.to_string())?
            .to_keys_config()
    } else {
        KeysConfig::default()
    };
    let yes = |b: bool| if b { "yes" } else { "NO" };
    println!("config:                 {}", path.display());
    println!("accessibility granted:  {}", yes(window::is_trusted()));
    println!(
        "input monitoring:       {}",
        yes(objc2_core_graphics::CGPreflightListenEventAccess())
    );
    println!(
        "gecko running:          {}",
        if gecko_running() {
            "YES (quit it before running the daemon)"
        } else {
            "no"
        }
    );
    println!(
        "caps lock -> F18 now:   {}",
        yes(hyper::caps_remap_active())
    );
    println!("hyper key:              {}", yes(cfg.hyper_key));
    println!("\napp hotkeys:");
    for app in &cfg.apps {
        let sc = app.shortcut.map(|s| s.to_string()).unwrap_or("-".into());
        println!("  {sc:<22} {} ({})", app.name, app.bundle_id);
    }
    println!("\nsnap shortcuts:");
    for (action, sc) in &cfg.snap {
        println!("  {:<22} {action}", sc.to_string());
    }
    for c in cfg.conflicts() {
        println!("conflict: {} -> {}", c.shortcut, c.owners.join(", "));
    }
    let screens = window::screens(mtm);
    println!("\ndisplays (top-left coordinates):");
    for (i, s) in screens.iter().enumerate() {
        println!("  {i}: frame {}  visible {}", s.frame, s.visible);
    }
    match window::focused_window() {
        Some((_, win)) => {
            let title = win.string("AXTitle").unwrap_or_default();
            match win.frame() {
                Some(f) => {
                    println!("\nfocused window: {title:?} at {f}");
                    for action in SnapAction::ALL {
                        let to = target_frame(action, f, &screens)
                            .map(|r| r.to_string())
                            .unwrap_or_else(|| match action.desktop_step() {
                                Some(_) => "(switches Space)".into(),
                                None => "(no adjacent display)".into(),
                            });
                        println!("  {:<18} -> {to}", action.to_string());
                    }
                }
                None => println!("\nfocused window: {title:?} (frame unreadable)"),
            }
        }
        None => println!("\nfocused window: unavailable (needs Accessibility)"),
    }
    Ok(())
}

fn cmd_snap(args: Args, mtm: MainThreadMarker) -> Result<(), String> {
    let name = args.positional.first().ok_or("snap needs an action name")?;
    let action: SnapAction = name.parse()?;
    if !window::is_trusted() {
        return Err("Accessibility permission is missing".into());
    }
    if let Some(step) = action.desktop_step() {
        if args.dry_run {
            println!("[dry-run] would {action}");
        } else if step.carries_window {
            if !spaces::slide_window(step.right) {
                return Err("no focused window".into());
            }
        } else {
            spaces::switch_desktop(step.right);
        }
        return Ok(());
    }
    let plan = if args.dry_run {
        window::plan_snap(action, mtm)?
    } else {
        window::snap_focused(action, mtm)?
    };
    println!(
        "{}{action}: {} -> {}",
        if args.dry_run { "[dry-run] " } else { "" },
        plan.from,
        plan.to
    );
    Ok(())
}

fn cmd_open(args: Args) -> Result<(), String> {
    let cfg = load_config(args.config)?;
    let q = args.positional.join(" ");
    let app = cfg
        .apps
        .iter()
        .find(|a| a.bundle_id == q || a.name.eq_ignore_ascii_case(&q))
        .ok_or_else(|| format!("no app `{q}` in the config"))?;
    hotkeys::open_app(app, false);
    Ok(())
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("must run on the main thread");
        return ExitCode::FAILURE;
    };
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let result = match args.command.as_str() {
        "run" => cmd_run(args),
        "import-gecko" | "import" => cmd_import(args),
        "check" => cmd_check(args, mtm),
        "snap" => cmd_snap(args, mtm),
        "open" => cmd_open(args),
        "restore-caps" => hyper::set_caps_remap(false)
            .map(|_| println!("caps lock mapping removed"))
            .map_err(|e| e.to_string()),
        "print-config" => load_config(args.config)
            .and_then(|c| c.to_toml().map_err(|e| e.to_string()))
            .map(|t| print!("{t}")),
        "help" => {
            print!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command `{other}`\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
