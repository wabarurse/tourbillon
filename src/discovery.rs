//! macOS application discovery: the Applications folder as Finder shows it.
//!
//! Finder's "Applications" merges `/Applications` with `/System/Applications`
//! (Apple's built-in apps such as Calculator, Notes and System Settings). We
//! scan exactly those two roots, descending into plain subfolders such as
//! `Utilities` but never into an `.app` bundle.
//!
//! The Launch Services registry (`LSCopyAllApplicationURLs`) is deliberately
//! not used: it lists every bundle macOS has ever seen, including updater
//! copies in `~/Library/Application Support`, Xcode build products, stale DMG
//! mounts, `.bak` copies and `/private/tmp` copies, which showed up in the
//! launcher as duplicates. `~/Applications` is excluded too.

use std::{
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
};

use log::{error, info};
use objc2_foundation::{NSBundle, NSDictionary, NSNumber, NSString, NSURL, ns_string};

use crate::app::App;

/// The folders that make up Finder's "Applications", in priority order: when
/// two bundles share a bundle id, the one found under the earlier root wins.
const APP_ROOTS: [&str; 2] = ["/Applications", "/System/Applications"];

/// How many plain folders deep we look below a root (`/Applications/Utilities`
/// is depth 1). Bounds the walk; real installs never nest deeper.
const MAX_FOLDER_DEPTH: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AppBundleMetadata {
    bundle_identifier: Option<String>,
    bundle_display_name: Option<String>,
    bundle_name: Option<String>,
    background_only: bool,
}

/// Whether `name` is an application bundle name (`Foo.app`, not
/// `Foo.app.bak` or a hidden `.Foo.app`).
fn is_app_name(name: &str) -> bool {
    !name.starts_with('.') && name.len() > ".app".len() && name.ends_with(".app")
}

/// Whether `path` is an app that belongs in the launcher: an `*.app` directly
/// under one of `roots` or under plain (non-bundle, non-hidden) subfolders of
/// it, at most [`MAX_FOLDER_DEPTH`] folders deep.
fn is_in_applications_folder<'a>(path: &Path, roots: impl IntoIterator<Item = &'a Path>) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !is_app_name(name) || is_helper_location(path) {
        return false;
    }
    roots.into_iter().any(|root| {
        let Ok(rest) = path.strip_prefix(root) else {
            return false;
        };
        let comps: Vec<_> = rest.components().collect();
        let folders = &comps[..comps.len().saturating_sub(1)];
        folders.len() <= MAX_FOLDER_DEPTH
            && folders.iter().all(|c| match c {
                Component::Normal(n) => {
                    let n = n.to_string_lossy();
                    !n.starts_with('.') && !n.ends_with(".app")
                }
                _ => false,
            })
    })
}

/// Collects `*.app` paths under `dir` (sorted by name for a stable order),
/// descending into plain subfolders. Symlinked apps (`/Applications/Safari.app`
/// points into a cryptex) are kept; symlinked folders are not followed.
fn scan_folder(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = match fs::read_dir(dir) {
        Ok(entries) => entries.filter_map(Result::ok).collect(),
        Err(err) => {
            error!("could not read {}: {err}", dir.display());
            return;
        }
    };
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if name.ends_with(".app") {
            // fs::metadata follows symlinks, so a linked bundle counts.
            if is_app_name(&name) && fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
                out.push(path);
            }
        } else if depth < MAX_FOLDER_DEPTH && entry.file_type().is_ok_and(|t| t.is_dir()) {
            scan_folder(&path, depth + 1, out);
        }
    }
}

/// Candidate bundle paths under `roots`, in root order.
fn candidate_paths<'a>(roots: impl IntoIterator<Item = &'a Path>) -> Vec<PathBuf> {
    let roots: Vec<&Path> = roots.into_iter().collect();
    let mut out = Vec::new();
    for root in &roots {
        scan_folder(root, 0, &mut out);
    }
    out.retain(|p| is_in_applications_folder(p, roots.iter().copied()));
    out
}

/// Keeps the first bundle for each bundle id (earlier roots win). Bundles
/// without an id are all kept.
fn dedupe_by_bundle_id(apps: Vec<(Option<String>, App)>) -> Vec<App> {
    let mut seen = HashSet::new();
    apps.into_iter()
        .filter(|(id, _)| id.as_ref().is_none_or(|id| seen.insert(id.clone())))
        .map(|(_, app)| app)
        .collect()
}

fn select_app_name(path: &Path, metadata: &AppBundleMetadata) -> Option<String> {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .or_else(|| metadata.bundle_display_name.clone())
        .or_else(|| metadata.bundle_name.clone())
}

fn extract_bundle_metadata(
    info: &NSDictionary<NSString, objc2::runtime::AnyObject>,
) -> AppBundleMetadata {
    let get_string = |key: &NSString| -> Option<String> {
        info.objectForKey(key)?
            .downcast::<NSString>()
            .ok()
            .map(|s| s.to_string())
    };

    let is_truthy = |key: &NSString| -> bool {
        info.objectForKey(key)
            .map(|v| {
                v.downcast_ref::<NSNumber>().is_some_and(|n| n.boolValue())
                    || v.downcast_ref::<NSString>().is_some_and(|s| {
                        s.to_string() == "1" || s.to_string().eq_ignore_ascii_case("YES")
                    })
            })
            .unwrap_or(false)
    };

    AppBundleMetadata {
        bundle_identifier: get_string(ns_string!("CFBundleIdentifier")),
        bundle_display_name: get_string(ns_string!("CFBundleDisplayName")),
        bundle_name: get_string(ns_string!("CFBundleName")),
        background_only: is_truthy(ns_string!("LSBackgroundOnly")),
    }
}

/// Reads a bundle's `Info.plist`; `None` for invalid or background-only bundles.
fn query_app(path: PathBuf) -> Option<(Option<String>, App)> {
    let url = NSURL::from_path(&path, true, None)?;
    let bundle = NSBundle::bundleWithURL(&url)?;
    let info = bundle.infoDictionary()?;
    let metadata = extract_bundle_metadata(&info);
    if metadata.background_only {
        return None;
    }
    let name = select_app_name(&path, &metadata)?;
    Some((metadata.bundle_identifier, App { name, path }))
}

/// Returns the apps in Finder's Applications folder (`/Applications` and
/// `/System/Applications`, with their plain subfolders), one per bundle id.
pub fn get_installed_apps() -> Vec<App> {
    info!("indexing apps in {APP_ROOTS:?}");
    let apps = candidate_paths(APP_ROOTS.iter().map(Path::new))
        .into_iter()
        .filter_map(query_app)
        .collect();
    dedupe_by_bundle_id(apps)
}

fn is_helper_location(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.contains("/Contents/Library/LoginItems/")
        || s.contains("/Contents/XPCServices/")
        || s.contains("/Contents/Helpers/")
        || s.contains("/Contents/Frameworks/")
        || s.contains("/Library/PrivilegedHelperTools/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn included(p: &str) -> bool {
        is_in_applications_folder(Path::new(p), APP_ROOTS.iter().map(Path::new))
    }

    #[test]
    fn applications_and_subfolders_are_included() {
        assert!(included("/Applications/Discord.app"));
        assert!(included("/Applications/Tourbillon.app"));
        assert!(included("/Applications/Safari.app"));
        assert!(included("/Applications/Utilities/Some Tool.app"));
        assert!(included("/Applications/Games/Steam/Steam.app"));
    }

    #[test]
    fn system_applications_are_included() {
        assert!(included("/System/Applications/Calculator.app"));
        assert!(included("/System/Applications/System Settings.app"));
        assert!(included("/System/Applications/Utilities/Terminal.app"));
    }

    #[test]
    fn updater_copies_and_home_applications_are_excluded() {
        let home = "/Users/someone";
        for p in [
            format!("{home}/Library/Application Support/Discord/0.0.330/Discord.app"),
            format!("{home}/Library/Application Support/Claude/Claude.app"),
            format!("{home}/.local/share/claude/Claude.app"),
            format!("{home}/Applications/Chrome Apps.localized/YouTube.app"),
            format!("{home}/Applications/Handler.app"),
        ] {
            assert!(!included(&p), "{p}");
        }
    }

    #[test]
    fn dmg_build_tmp_and_bak_copies_are_excluded() {
        for p in [
            "/Volumes/dmg.Xa12bC/Discord.app",
            "/Volumes/Tourbillon/Tourbillon.app",
            "/Users/someone/Library/Developer/Xcode/DerivedData/ravenink-abc/Build/Products/Debug/ravenink.app",
            "/Users/someone/Documents/github/tourbillon/build/Tourbillon.app",
            "/private/tmp/Tourbillon.app",
            "/Applications/Falcon.app.bak",
            "/Applications/.Hidden.app",
            "/Applications/.app",
            "/System/Cryptexes/App/System/Applications/Safari.app",
            "/System/Library/CoreServices/Finder.app",
        ] {
            assert!(!included(p), "{p}");
        }
    }

    #[test]
    fn bundles_inside_apps_hidden_or_deep_folders_are_excluded() {
        for p in [
            "/Applications/Xcode.app/Contents/Applications/Simulator.app",
            "/Applications/Discord.app/Contents/Frameworks/Discord Helper.app",
            "/Applications/Foo.app/Contents/Library/LoginItems/FooLauncher.app",
            "/Applications/.hidden/Foo.app",
            "/Applications/a/b/c/d/Deep.app",
        ] {
            assert!(!included(p), "{p}");
        }
    }

    #[test]
    fn dedupe_keeps_first_bundle_id() {
        let app = |name: &str, path: &str| App {
            name: name.into(),
            path: PathBuf::from(path),
        };
        let apps = vec![
            (
                Some("com.hnc.Discord".into()),
                app("Discord", "/Applications/Discord.app"),
            ),
            (
                Some("com.apple.Safari".into()),
                app("Safari", "/Applications/Safari.app"),
            ),
            (
                Some("com.hnc.Discord".into()),
                app("Discord", "/Applications/Utilities/Discord.app"),
            ),
            (None, app("A", "/Applications/A.app")),
            (None, app("B", "/Applications/B.app")),
        ];
        let paths: Vec<_> = dedupe_by_bundle_id(apps)
            .into_iter()
            .map(|a| a.path)
            .collect();
        assert_eq!(
            paths,
            [
                "/Applications/Discord.app",
                "/Applications/Safari.app",
                "/Applications/A.app",
                "/Applications/B.app"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn scan_skips_bak_hidden_files_and_bundle_contents() {
        let tmp = std::env::temp_dir().join(format!("tb-discovery-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        for d in [
            "Good.app/Contents/Applications/Inner.app",
            "Falcon.app.bak",
            ".Hidden.app",
            "Utilities/Tool.app",
            "Utilities/.cache/Nope.app",
        ] {
            fs::create_dir_all(tmp.join(d)).unwrap();
        }
        fs::write(tmp.join("File.app"), b"not a dir").unwrap();
        let found = candidate_paths([tmp.as_path()]);
        fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(
            found,
            [tmp.join("Good.app"), tmp.join("Utilities/Tool.app")]
        );
    }

    /// Non-GUI check on the real machine:
    /// `cargo test --lib discovery -- --ignored --nocapture`
    #[test]
    #[ignore = "reads this Mac's Applications folder"]
    fn print_installed_apps() {
        let apps = get_installed_apps();
        for app in &apps {
            println!("{}\t{}", app.name, app.path.display());
        }
        println!("{} apps", apps.len());
        assert!(!apps.is_empty());
    }
}
