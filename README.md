# Tourbillon is a rust based engine that launchers need.

Q: Why do we need a singular engine?
A: Faster to build launchers with comparable feature parity, and also a unified platform to add the security that launchers need, allowing multiple launchers to be safer, and also more featureful than everyone having their own implementation.

Q: Why Rust?
A: Rust is fast, supports the needed macOS APIs through the objc2 crates, and also offers the ability to use amazing GUI crates like GPUI if SwiftUI is undesired.

Q: What inspired you to make this?
A: There are so many different launchers, and all of them have their own disadvantages. For example, Rustcast just straight up looked like trash, and was missing so many features like extensions.

---

## Features

As of now, this engine supports:
- A few system actions
- searching installed apps (indexed via the LaunchServices Private API)
- Searching through the apps / actions.
- Perform maths and unit conversion (using the engine behind [fend](https://github.com/printfn/fend))
- Automatically add clipboard history items (files, images, urls, text and color)
- Automated ranking when using the `.open_action` method on the engine.
- Support for aliases and subaliases in the index.

This handles most of the "low level" macOS APIs without putting too much stress on the user.



## AI Usage:
- No AI used in writing this code,to achieve a neutral stance to let both Vibe coders and Anti AI coders use it.
- I expect all contributions to be the same.
- If it's your own fork, do as you wish. It's the point of a fork. But don't expect AI contributions to be merged, or even manually coded shit code.

---

## Keyboard daemon (`tourbillon-keys`) — app hotkeys, window snapping, hyper key

This fork adds the keyboard features of Gecko (`/Applications/gecko.app`, `app.gecko.Gecko`) as library
modules plus a small daemon, so Gecko can be replaced:

| Module | What it does |
|---|---|
| `shortcuts` | `Shortcut` / `Modifiers` types, key names, `"hyper+g"` string syntax |
| `config` | `~/.config/tourbillon/shortcuts.toml` (load/save, bindings, conflicts) |
| `gecko` | Importer for Gecko's `~/Library/Application Support/Gecko/config.json` (read-only) |
| `snap` | Snap actions and the pure rectangle math (visible frames, multi-display) |
| `window` | Accessibility (AXUIElement) access to the focused window, `NSScreen` geometry |
| `spaces` | Switching Spaces, carrying the focused window to the next Space |
| `hyper` | Caps Lock → hyper (hidutil remap + state machine), fn+caps toggles caps lock |
| `hotkeys` | The `CGEventTap`, key decision logic, app launching |

### Usage

```sh
cargo build --release
B=target/release/tourbillon-keys

$B import-gecko          # Gecko config.json -> ~/.config/tourbillon/shortcuts.toml (--force to overwrite)
$B check                 # permissions, bindings, conflicts, displays, where each snap would go (changes nothing)
$B snap left_half        # run one action on the focused window (add --dry-run to only print it)
$B run --dry-run         # start the daemon but only log what each hotkey would do; caps lock untouched
$B run                   # start the daemon for real (Ctrl-C to stop; caps lock mapping is restored)
$B restore-caps          # undo the caps lock remap if the daemon was killed with SIGKILL / crashed
```

On first `run` without a config file, the Gecko config is imported automatically (or defaults are written).
Run `$B help` for all commands.

### Config (`~/.config/tourbillon/shortcuts.toml`)

```toml
enabled = true
hyper_key = true            # caps lock = ctrl+opt+shift+cmd while held
hyper_tap_escape = false    # tapping caps alone sends Escape (Gecko: does nothing)
hide_if_frontmost = false   # app hotkey on the frontmost app hides it (Gecko: just activates)

[snap]
left_half = "opt+a"
desktop_right = "ctrl+opt+shift+right"

[[apps]]
name = "Claude"
bundle_id = "com.anthropic.claudefordesktop"
path = "/Applications/Claude.app"   # fallback if the bundle id can't be resolved
shortcut = "hyper+c"

[[aliases]]                 # Gecko's per-app aliases: in Slack, cmd+i acts as cmd+k
bundle_id = "com.tinyspeck.slackmacgap"
from = "cmd+i"
to = "cmd+k"
```

Shortcut syntax: modifiers `ctrl`, `opt`, `shift`, `cmd`, `hyper` (= all four) joined with `+`, then a
key name (`a`–`z`, `0`–`9`, `left`/`right`/`up`/`down`, `return`, `space`, `tab`, `escape`, `f1`–`f20`, `-`,
`=`, `[`, … or `key<N>` for a raw virtual key code). Global shortcuts need a modifier unless the key is an
F-key. If two bindings share a shortcut, snap actions win over apps (as in Gecko); `check` lists conflicts.

Snap actions: `maximize`, `almost_maximize` (90%, centred), `left_half`, `right_half`, `top_half`,
`bottom_half`, `left_third`, `center_third`, `right_third`, `left_two_thirds`, `right_two_thirds`,
`desktop_left`/`desktop_right` (switch Space, like ctrl+←/→), `slide_left`/`slide_right` (take the focused
window along to the next Space), and tourbillon extras `display_left`/`display_right` (move the window to
the neighbouring display, keeping its relative position/size). All placements use the `visibleFrame` of
the display the window is mostly on, so the menu bar and Dock are respected.

### Gecko's config format

`modifiers` is a bitmask taken from `GeckoCore.Modifiers` in the Gecko binary:
`1 = control, 2 = option, 4 = shift, 8 = command` — so `15` is hyper, `2` option, `3` ctrl+opt,
`7` ctrl+opt+shift, `11` ctrl+opt+cmd. `keyCode` is a macOS virtual key code (`0` = A, `123` = ←).
Gecko's `snapShortcuts` keys (`leftHalf`, `slideRight`, …) map to the snake_case names above.

### How the hyper key works

Same approach as Gecko: on start, `hidutil property --set` remaps Caps Lock (HID `0x700000039`) to F18
(`0x70000006D`), keeping any other `UserKeyMapping` entries. The event tap swallows F18 and, while it is
held, adds ctrl+opt+shift+cmd to every key event — so `caps+g` is exactly `hyper+g`, and unbound
caps+key combos reach apps as hyper chords. Holding **fn** and pressing caps toggles the real Caps Lock
(via `IOHIDSetModifierLockState`). The mapping is removed on SIGINT/SIGTERM/SIGHUP; it also disappears on
logout/reboot. Use `restore-caps` after a crash.

### Permissions

* **Accessibility** (System Settings → Privacy & Security → Accessibility): required for the
  keyboard event tap (it modifies/swallows events) and for moving windows. Grant it to the
  `tourbillon-keys` binary, or to your terminal if you run it from there. `run` triggers the prompt.
* **Input Monitoring** (same pane): macOS may also ask for it for the keyboard tap.
* `desktop_*` / `slide_*` use the system shortcuts "Move left/right a space" (Keyboard → Keyboard
  Shortcuts → Mission Control); they must be enabled.

Permissions are tied to the binary's path/signature: rebuilding may require re-granting.

### Quit Gecko first

Gecko and `tourbillon-keys` grab the same shortcuts and both remap Caps Lock. Running both means
double handling (e.g. a window snapped twice, an app toggled twice). Quit Gecko from its menu bar icon
(and remove it from Login Items) before running the daemon; `run` and `check` warn when Gecko is running.

---

## Tourbillon.app — the launcher (replaces Gecko)

A notch launcher ("Island") plus everything `tourbillon-keys` does (hyper key, ✦ app shortcuts,
window snapping), in one menu-bar-less app. Swift/AppKit UI (`macos/`) over the Rust core through a
small C ABI (`src/ffi.rs`, header `macos/tourbillon.h`).

```sh
scripts/build-app.sh                 # -> build/Tourbillon.app (ad-hoc signed, LSUIElement)
open build/Tourbillon.app
```

Optional: `SIGN_IDENTITY="Apple Development: …" scripts/build-app.sh` signs with a real identity so the
Accessibility permission survives rebuilds (ad-hoc signatures change on every build).

**Panel.** ⌥Space (configurable) toggles it; it grows out of the notch (or a fake notch-shaped tab on
displays without one). Esc clears the text, then closes. One ranked list:

| Input | Rows |
|---|---|
| `github.com`, `https://…`, `localhost:3000` | **Open …** in the browser |
| `2*21`, `5 km to mi`, `sqrt(2)` | calculator result (fend); ↩ copies it |
| anything else | apps, system commands (Sleep, Empty Trash…, ↩ twice for the risky ones) and window commands, ranked by the engine + match quality + usage |
| always last (first if nothing matched) | **Search the web for “…”** |
| `?term` | exactly one row: Search the web for “term” |
| `/` | Clipboard, Snapping, Settings…, Performance |

⌘↩ searches the web for the text, Tab completes the top app name, ↑↓ select, ⌘, opens Settings,
⌘⇧V (configurable) opens clipboard history (↩ pastes into the app you were in, ⌘⌫ deletes).
Snapping commands act on the window that was frontmost before the panel opened.

**Settings** (⚙ in the notch band, ⌘, or `/settings`; double-clicking the app also opens it): General
(browser, launcher/clipboard hotkeys, Caps Lock as ✦, launch at login), App Shortcuts,
Snapping, Clipboard (history size, skip concealed/password items, ignored apps, clear), Mouse (wheel
direction, linear scrolling, button bindings), Performance (accent, extras, command-line tool). Everything is
stored in `~/.config/tourbillon/shortcuts.toml` — the same file `tourbillon-keys` reads — in extra
sections the daemon ignores:

```toml
[launcher]
hotkey = "opt+space"
clipboard_hotkey = "shift+cmd+v"
browser = ""                # bundle id; empty = system default
search_url = "https://www.google.com/search?q=%s"
launch_at_login = false

[clipboard]
history = 500               # 0 = unlimited
skip_concealed = true       # org.nspasteboard.ConcealedType/TransientType
ignore = ["com.1password.1password", "com.bitwarden.desktop"]

[perf]
accent = false              # one accent colour for ≥ 80 °C / ≥ 90 % load
extras = []                 # thermal, fan, load, procs
```

**Mouse** (the Mac Mouse Fix features, app only):

```toml
[mouse]
reverse_wheel = false       # flip mouse wheels only; trackpads and Magic Mouse are untouched
linear_wheel = false        # every notch scrolls exactly wheel_lines: no acceleration, no inertia
wheel_lines = 3             # 3 lines = 30 px per notch
hold_ms = 250               # for older double_click / hold bindings
double_click_ms = 260

[[mouse.buttons]]
button = 3                  # 3 = middle, 4, 5, … up to 32 (left/right can't be bound)
trigger = "drag"            # click | drag | scroll  (double_click / hold from older configs still work)
action = "drag_spaces"
```

Actions per trigger:

| Trigger | Actions |
|---|---|
| `click` | `look_up` (Look Up; Quick Look in Finder), `smart_zoom`, `middle_click`, `back`, `forward`, `mission_control`, `app_expose` (Application Windows), `show_desktop`, `launchpad` (Apps on macOS 26), `move_left_space`, `move_right_space`, `key:<shortcut>` |
| `drag` | `drag_spaces` (up = Mission Control, down = Application Windows, left/right = switch Space), `drag_navigate` (drag pans the content) |
| `scroll` | `scroll_desktop_launchpad`, `scroll_spaces`, `scroll_zoom` (pinch zoom), `scroll_horizontal`, `scroll_rotate`, `scroll_swift` (12 lines a notch), `scroll_precise` (4 px a notch) |

These are Mac Mouse Fix 3.1.0's menus. Older configs may also use `snap:<action>`, `app:<bundle id>`,
`launcher`, `clipboard`, `default_click` and `scroll_volume`: they still load and work, but Settings no
longer offers them.

In Settings › Mouse, hover the "+" area and click, drag or scroll with a button to add a binding.
Mission Control, Application Windows, Show Desktop, Look Up and switching Spaces press the keyboard shortcut macOS
has for them (if one is off or unbound, it is turned on with an out-of-reach key first, like Mac Mouse
Fix). Smart Zoom, zoom and rotate are synthetic gesture events.

A wheel tick is an event with `IsContinuous == 0`, no scroll phase and no momentum phase; it is edited in
place by an HID-level event tap (its own thread, separate from the keyboard tap). Buttons without a
binding pass untouched. A bound button's press waits to see what you do: moving it 7 px starts its drag
action (the pointer stays put) or, without one, a normal drag; turning the wheel runs its scroll action;
releasing runs its click action, or replays the click where and with the modifiers it was pressed. A
button with only a click binding fires on press. A mistake in `[mouse]` (including an unknown key) only resets the
mouse settings: the error shows in Settings, the Mouse controls are locked until it's fixed, and the
section's keys and values are written back unchanged (comments inside it are not kept).

Settings saves are patches: only the values you changed are written, onto the file as it is on disk at that
moment, so values you edited by hand while the app runs are kept. If something you change was also
changed in the file meanwhile (say an app added by hand), nothing is written and Settings reloads from the
file so you can redo it. Every save rewrites the whole file, though: comments and keys Tourbillon doesn't
know are dropped (except inside an invalid `[mouse]`, see above). Saves are atomic (a temporary file, synced,
renamed over the old one), keep the file's permissions, and write through a symlinked `shortcuts.toml` to
its target; a symlink to a missing file is refused. A file that doesn't parse is never written (Retry
re-reads it; until then the app keeps its current settings). The mouse tap doesn't look for other apps;
it needs only Accessibility. If another mouse tool (e.g. Mac Mouse Fix) also remaps the same buttons or
the wheel, turn one of them off. Keys pressed by a button are not seen by Tourbillon's own shortcuts.

Clipboard history and usage counts live in `~/Library/Application Support/Tourbillon/` (images are kept
in memory only).

**Keyboard features.** The app starts the same event tap as `tourbillon-keys run`, and also handles the
launcher hotkeys in it (so `hyper+space` works too). It stays paused while Gecko is running (and resumes
when Gecko quits), and until Accessibility is granted to Tourbillon.app. Don't run `tourbillon-keys run`
at the same time. Caps Lock's remap is undone when the app quits. The app never sends Escape for a lone Caps tap
(`hyper_tap_escape` only affects `tourbillon-keys`). The menu bar icon offers Settings… and Quit Tourbillon
(the launcher and clipboard keep their hotkeys).

Testing knobs: `--no-keys` (no tap, no caps remap), `--show[=query]`, `--settings[=tab]`,
`TOURBILLON_CONFIG=/path/shortcuts.toml`, `TOURBILLON_DATA_DIR=…`, `TOURBILLON_SLOW=8` (slow-motion
animation), `TOURBILLON_FAKE_NOTCH=1`, `TOURBILLON_REDUCE_MOTION=1`. A running instance also obeys the
distributed notification `com.wabarurse.tourbillon.command` (`show:<query>`, `clip`, `snap`, `perf`, `hide`,
`settings:<tab>`, `reindex`).

## Performance monitor

Per-core CPU usage and clock, temperatures, memory (used, compressed, swap, bandwidth), power rails
(CPU / GPU / ANE / DRAM, package, system) and GPU usage/clock on Apple Silicon — **no sudo**. Sources:
`host_processor_info` (usage), IOReport “CPU Stats” DVFS residency × the pmgr `voltage-states*` tables
(clock: shared per cluster, per-core value weighted by that core's own residency), IOReport
“Energy Model” (watts, per rail and per core), SMC (`Tp*`/`Tm*`/`Tg*` temperatures, `PSTR` system power,
fans), `host_statistics64` + `vm.swapusage`, IOReport PMP “DCS BW” histograms (bandwidth, ±8 GB/s),
IOAccelerator “Device Utilization %” and `gpu-core-count`. Anything a machine doesn't expose shows “—”.
Temperatures are per sensor group: Apple doesn't map die sensors to cores, so per-core °C is an
approximation and the cluster / overall max are the honest numbers.

**In the app.** Type `/perf` in the launcher (or send the `perf` command) for the Performance panel: tabs CPU · GPU · Memory · Power with live numbers, a big number, the
page's items and an always-on 60 s graph. ←→ page, ↑↓ item, ⏎/⇥ graph metric, hover for exact values,
⌥P pause, Esc back to “/” (or close), a click outside closes. Settings › Performance enables the accent
colour and the extra rows. Sampling runs once a second and only while the panel is open; the open panel
(clocks, bandwidth, temperatures) costs ≈ 1.5 % of one core. `tourbillon probe --cost [secs] [needs]` measures it.

**In a terminal.** `tourbillon watch` opens a btop-style TUI (cpu graph + cores list, mem, gpu, power,
optional extra box). Ctrl-C quits; the bottom row is left empty. Unlisted keys: `1`–`5` toggle the boxes,
↑↓ + ⏎ core detail, `s` sort, `+`/`-` interval (250 ms … 4 s), `a` accent, `p` pause, `?` help.

Tourbillon.app bundles the tool (`Contents/Helpers/tourbillon`); Settings › Performance › *Install
command-line tool* links it into `~/.local/bin` (no admin rights). Or build it yourself:

```sh
cargo install --path . --bin tourbillon   # -> ~/.cargo/bin/tourbillon
tourbillon watch
tourbillon probe                          # dump this Mac's IOReport channels, DVFS tables, sensors
```

The command is the `watch` subcommand of `tourbillon` on purpose: a bare `watch` binary would shadow the
Unix `watch` tool. (`alias tw='tourbillon watch'` if you want it shorter.)
