// The Settings window: a sidebar with General, App Shortcuts, Snapping, Clipboard, Mouse, Performance.
// Edits ~/.config/tourbillon/shortcuts.toml through the Rust core.
import AppKit
import ServiceManagement
import SwiftUI
import UniformTypeIdentifiers

final class SettingsModel: ObservableObject {
    @Published var config: KeysConfig
    @Published var status: KeysStatus?
    @Published var recording: String?
    @Published var error: String?
    @Published var historyCount = 0
    /// A row the capture field added that has no action yet (Mouse tab).
    /// Every capture waiting for its action, so capturing another trigger
    /// never hides one that is still open.
    @Published var pending: [PendingBinding] = []
    var onApplied: ((KeysConfig) -> Void)?
    private var monitor: Any?
    /// The core's config generation `config` was loaded at; sent with every
    /// save so a save based on an outdated snapshot is refused.
    private var generation: UInt64 = 0

    init() {
        config = Core.config() ?? KeysConfig(enabled: true, hyper_key: true, hyper_tap_escape: false, hide_if_frontmost: false,
                                             snap: [:], apps: [], aliases: [],
                                             launcher: LauncherConfig(hotkey: "opt+space", clipboard_hotkey: "shift+cmd+v", browser: "", search_url: "https://www.google.com/search?q=%s", launch_at_login: false),
                                             clipboard: ClipboardConfig(history: 500, skip_concealed: true, ignore: []),
                                             perf: .defaults, mouse: .defaults)
        generation = Core.configGeneration()
        refreshStatus()
    }

    func reload() {
        loadConfig()
        refreshStatus()
    }

    /// Take the core's config as it is now; an old "Not saved" no longer applies.
    private func loadConfig() {
        if let c = Core.config() { config = c }
        generation = Core.configGeneration()
        error = nil
    }

    /// Whether the core's config changed since it was loaded here (a re-read
    /// on Retry, the 3 s timer or Gecko quitting).
    var isStale: Bool { Core.configGeneration() != generation }

    func refreshStatus() {
        status = Core.keysStatus()
        historyCount = status?.history_count ?? 0
        if isStale && recording == nil {
            loadConfig()
            onApplied?(config)
        }
    }

    func update(_ f: (inout KeysConfig) -> Void) {
        var c = config
        f(&c)
        guard c != config else { return }
        let r = Core.setConfig(c, generation: generation)
        if r.ok {
            // Only this change was applied, to the file as it is on disk:
            // show what was actually saved.
            loadConfig()
            onApplied?(config)
        } else {
            // A conflict switched the core to the file: show and apply it
            // (Carbon hotkeys, perf) like any reload.
            if isStale {
                loadConfig()
                onApplied?(config)
            }
            error = r.message
            NSLog("tourbillon: settings not saved: \(r.message ?? "?")")
        }
        refreshStatus()
    }

    // MARK: shortcut recording

    func binding(_ target: String) -> String? {
        if target == "launcher" { return config.launcher.hotkey }
        if target == "clipboard" { return config.launcher.clipboard_hotkey }
        if target.hasPrefix("app:") { return config.apps.first { $0.bundle_id == String(target.dropFirst(4)) }?.shortcut }
        if target.hasPrefix("snap:") { return config.snap[String(target.dropFirst(5))] }
        if let k = mouseKey(target), let a = mouseAction(k.0, k.1), a.hasPrefix("key:") {
            return String(a.dropFirst(4))
        }
        return nil
    }

    /// Mouse bindings are identified by button + trigger (unique), never by
    /// row index: rows can go away while a recorder or an open panel waits.
    static func mouseTarget(_ button: Int, _ trigger: String) -> String { "mouse:\(button):\(trigger)" }

    /// "mouse:<button>:<trigger>" → (button, trigger).
    func mouseKey(_ target: String) -> (Int, String)? {
        let p = target.split(separator: ":")
        guard p.count == 3, p[0] == "mouse", let b = Int(p[1]) else { return nil }
        return (b, String(p[2]))
    }

    func mouseAction(_ button: Int, _ trigger: String) -> String? {
        config.mouse.buttons.first { $0.button == button && $0.trigger == trigger }?.action
    }

    /// Bind `action` to button + trigger, replacing any binding they already
    /// have (in place); nil removes it.
    func setMouse(_ button: Int, _ trigger: String, _ action: String?) {
        if action != nil { pending.removeAll { $0 == PendingBinding(button: button, trigger: trigger) } }
        update { c in
            let same = { (m: MouseBinding) in m.button == button && m.trigger == trigger }
            let at = c.mouse.buttons.firstIndex(where: same)
            c.mouse.buttons.removeAll(where: same)
            guard let action else { return }
            let b = MouseBinding(button: button, trigger: trigger, action: action)
            if let at, at <= c.mouse.buttons.count { c.mouse.buttons.insert(b, at: at) } else { c.mouse.buttons.append(b) }
        }
    }

    func setBinding(_ target: String, _ s: String?) {
        update { c in
            if target == "launcher", let s { c.launcher.hotkey = s }
            else if target == "clipboard", let s { c.launcher.clipboard_hotkey = s }
            else if target.hasPrefix("app:") {
                let id = String(target.dropFirst(4))
                if let i = c.apps.firstIndex(where: { $0.bundle_id == id }) { c.apps[i].shortcut = s }
            } else if target.hasPrefix("snap:") {
                c.snap[String(target.dropFirst(5))] = s
            }
        }
        if let k = mouseKey(target), let s { setMouse(k.0, k.1, "key:" + s) }
    }

    /// Other bindings already using `s`.
    func conflicts(_ s: String, except target: String) -> [String] {
        // Keys pressed by mouse buttons don't compete with global shortcuts.
        if target.hasPrefix("mouse:") { return [] }
        var out: [String] = []
        if target != "launcher" && config.launcher.hotkey == s { out.append("Open launcher") }
        if target != "clipboard" && config.launcher.clipboard_hotkey == s { out.append("Clipboard history") }
        for a in config.apps where "app:" + a.bundle_id != target && a.shortcut == s { out.append(a.name) }
        for (k, v) in config.snap where "snap:" + k != target && v == s { out.append(k.replacingOccurrences(of: "_", with: " ")) }
        return out
    }

    func startRecording(_ target: String) {
        stopRecording()
        recording = target
        Core.setRecording(true)
        HotKeys.shared.unregisterAll()
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown]) { [weak self] e in
            guard let self, let t = self.recording else { return e }
            if e.keyCode == 53 { self.stopRecording(); return nil }                // Esc: cancel
            if e.keyCode == 51 || e.keyCode == 117 {                             // ⌫: clear
                // (For mouse bindings ⌫ only cancels.)
                if t.hasPrefix("app:") || t.hasPrefix("snap:") { self.setBinding(t, nil) }
                self.stopRecording(); return nil
            }
            let mods = geckoMods(e.modifierFlags)
            let made = t.hasPrefix("mouse:") ? Core.makeKey(keyCode: e.keyCode, mods: mods)
                                             : Core.makeShortcut(keyCode: e.keyCode, mods: mods)
            guard let s = made else { NSSound.beep(); return nil }
            self.setBinding(t, s)
            self.stopRecording()
            return nil
        }
    }

    func stopRecording() {
        if let m = monitor { NSEvent.removeMonitor(m) }
        monitor = nil
        if recording != nil {
            recording = nil
            Core.setRecording(false)
            onApplied?(config)
        }
    }
}

// MARK: - small views

/// Every trailing control (pickers, shortcut boxes) shares this size, so
/// their right edges and heights line up in every tab.
enum Trailing {
    static let width: CGFloat = 160
    static let height: CGFloat = 24
}

struct Keycaps: View {
    var keys: [String]
    var body: some View {
        HStack(spacing: 3) {
            ForEach(Array(keys.enumerated()), id: \.offset) { _, k in
                Text(k)
                    .font(.system(size: 10.5, weight: .medium))
                    .frame(minWidth: 18, minHeight: 18)
                    .padding(.horizontal, k.count > 1 ? 4 : 0)
                    .background(RoundedRectangle(cornerRadius: 4).fill(Color.primary.opacity(0.09)))
            }
        }
    }
}

/// A picker drawn in the same box as [`Recorder`], so both share one right edge.
struct TrailingPicker<T: Hashable>: View {
    var options: [(T, String)]
    @Binding var selection: T
    var body: some View {
        let current = options.first { $0.0 == selection }?.1 ?? "\(selection)"
        Menu {
            ForEach(Array(options.enumerated()), id: \.offset) { _, o in
                Button { selection = o.0 } label: {
                    if o.0 == selection { Label(o.1, systemImage: "checkmark") } else { Text(o.1) }
                }
            }
        } label: {
            HStack(spacing: 4) {
                Text(current).font(.system(size: 12)).lineLimit(1)
                Spacer(minLength: 2)
                Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(.secondary)
            }
            .padding(.horizontal, 8)
            .frame(width: Trailing.width, height: Trailing.height)
            .background(RoundedRectangle(cornerRadius: 6).fill(Color.primary.opacity(0.04)))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color.primary.opacity(0.12)))
            .contentShape(Rectangle())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
    }
}

struct Recorder: View {
    @ObservedObject var model: SettingsModel
    var target: String
    var body: some View {
        let rec = model.recording == target
        let value = model.binding(target)
        Button {
            if rec { model.stopRecording() } else { model.startRecording(target) }
        } label: {
            HStack(spacing: 6) {
                if rec {
                    Text("Type shortcut…").font(.system(size: 11)).foregroundStyle(.secondary)
                } else if let v = value, !v.isEmpty {
                    Keycaps(keys: Core.glyphs(v))
                } else {
                    Text("Record").font(.system(size: 11)).foregroundStyle(.secondary)
                }
            }
            .frame(width: Trailing.width, height: Trailing.height)
            .background(RoundedRectangle(cornerRadius: 6).fill(Color.primary.opacity(0.04)))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(rec ? Color.primary.opacity(0.6) : Color.primary.opacity(0.12)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(rec ? "Press a shortcut · Esc cancels · ⌫ clears" : "Click to record a shortcut")
        // The conflict marker sits outside the box so it never shifts the right edge.
        .overlay(alignment: .leading) {
            if let v = value, !rec {
                let c = model.conflicts(v, except: target)
                if !c.isEmpty {
                    Image(systemName: "exclamationmark.triangle").foregroundStyle(.secondary)
                        .help("Also used by: " + c.joined(separator: ", "))
                        .offset(x: -22)
                }
            }
        }
    }
}

struct MonoIcon: View {
    var symbol: String? = nil
    var text: String? = nil
    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 4).fill(Color.primary.opacity(0.08))
            if let symbol { Image(systemName: symbol).font(.system(size: 9.5, weight: .medium)) }
            if let text { Text(text).font(.system(size: 10, weight: .semibold)) }
        }
        .frame(width: 18, height: 18)
        .foregroundStyle(.primary)
    }
}

struct AppIcon: View {
    var path: String?
    var body: some View {
        if let p = path {
            Image(nsImage: IconCache.shared.app(p)).resizable().frame(width: 18, height: 18)
        } else {
            MonoIcon(symbol: "app")
        }
    }
}

final class SnapGlyphNSView: NSView {
    var id = ""
    override var isFlipped: Bool { true }
    override func draw(_ dirtyRect: NSRect) {
        Draw.snapGlyph(id, in: bounds.insetBy(dx: 0.5, dy: 0.5), color: .labelColor)
    }
}

struct SnapGlyph: NSViewRepresentable {
    var id: String
    func makeNSView(context: Context) -> SnapGlyphNSView { let v = SnapGlyphNSView(); v.id = id; return v }
    func updateNSView(_ v: SnapGlyphNSView, context: Context) { v.id = id; v.needsDisplay = true }
}

func appPath(bundleID: String) -> String? {
    NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundleID)?.path
}

let knownApps = ["com.agilebits.onepassword7": "1Password 7", "com.1password.1password": "1Password",
                 "com.bitwarden.desktop": "Bitwarden", "com.apple.keychainaccess": "Keychain Access"]

func appName(bundleID: String) -> String {
    if let p = appPath(bundleID: bundleID) { return FileManager.default.displayName(atPath: p).replacingOccurrences(of: ".app", with: "") }
    return knownApps[bundleID] ?? bundleID
}

func chooseApp(_ done: @escaping (_ name: String, _ bundleID: String, _ path: String) -> Void) {
    let p = NSOpenPanel()
    p.directoryURL = URL(fileURLWithPath: "/Applications")
    p.allowedContentTypes = [.application]
    p.canChooseDirectories = false
    p.allowsMultipleSelection = false
    p.prompt = "Add"
    p.begin { r in
        guard r == .OK, let url = p.url, let b = Bundle(url: url), let id = b.bundleIdentifier else { return }
        let name = FileManager.default.displayName(atPath: url.path).replacingOccurrences(of: ".app", with: "")
        done(name, id, url.path)
    }
}

// MARK: - tabs

struct GeneralTab: View {
    @ObservedObject var model: SettingsModel
    var browsers: [(String, String, String)] {   // (bundle id, name, path)
        guard let probe = URL(string: "https://example.com") else { return [] }
        var seen = Set<String>()
        return NSWorkspace.shared.urlsForApplications(toOpen: probe).compactMap { url in
            guard let id = Bundle(url: url)?.bundleIdentifier, !seen.contains(id) else { return nil }
            seen.insert(id)
            return (id, FileManager.default.displayName(atPath: url.path).replacingOccurrences(of: ".app", with: ""), url.path)
        }
    }

    var body: some View {
        Form {
            Section {
                LabeledContent {
                    TrailingPicker(options: [("", "System default")] + browsers.map { ($0.0, $0.1) },
                                   selection: Binding(get: { model.config.launcher.browser }, set: { v in model.update { $0.launcher.browser = v } }))
                } label: {
                    HStack { browserIcon; Text("Default browser") }
                }
                LabeledContent { Recorder(model: model, target: "launcher") } label: {
                    HStack { MonoIcon(symbol: "magnifyingglass"); Text("Open launcher") }
                }
                LabeledContent { Recorder(model: model, target: "clipboard") } label: {
                    HStack { MonoIcon(symbol: "doc.on.clipboard"); Text("Clipboard history") }
                }
            }
            Section {
                Toggle(isOn: Binding(get: { model.config.hyper_key }, set: { v in model.update { $0.hyper_key = v } })) {
                    HStack { MonoIcon(text: "✦"); Text("Caps Lock acts as Hyper (⌃⌥⇧⌘)") }
                }
                Toggle(isOn: Binding(get: { model.config.launcher.launch_at_login }, set: { v in setLogin(v) })) {
                    HStack { MonoIcon(symbol: "power"); Text("Launch at login") }
                }
            }
            if model.status?.note != nil || model.status?.config_error != nil {
                Section { keyboardStatus } header: { Text("Keyboard") }
            }
            if let e = model.error { Text(e).foregroundStyle(.red).font(.callout) }
            HStack {
                Text(model.status?.config_path ?? "").font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
                Spacer()
                Button("Quit Tourbillon") { NSApp.terminate(nil) }
            }
        }
        .formStyle(.grouped)
    }

    @ViewBuilder var browserIcon: some View {
        if let i = IconCache.shared.browser(bundleID: model.config.launcher.browser) {
            Image(nsImage: i).resizable().frame(width: 18, height: 18)
        } else { MonoIcon(symbol: "globe") }
    }

    @ViewBuilder var keyboardStatus: some View {
        let s = model.status
        HStack(alignment: .top) {
            MonoIcon(symbol: "exclamationmark")
            VStack(alignment: .leading, spacing: 4) {
                if let n = s?.note { Text(n).font(.callout).fixedSize(horizontal: false, vertical: true) }
                if let e = s?.config_error { Text(e).font(.callout).foregroundStyle(.red) }
            }
            Spacer()
            VStack(alignment: .trailing, spacing: 6) {
                if s?.trusted == false {
                    Button("Open Accessibility…") {
                        Core.requestAccessibility()
                        if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") { NSWorkspace.shared.open(u) }
                    }
                }
                // Always there for a file error (it's what "Not saved… click Retry" points to).
                if s?.trusted != false || s?.config_error != nil {
                    RetryButton(model: model)
                }
            }
        }
    }

    func setLogin(_ on: Bool) {
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            model.update { $0.launcher.launch_at_login = on }
        } catch {
            model.error = "Launch at login: \(error.localizedDescription)"
        }
    }
}

struct AppsTab: View {
    @ObservedObject var model: SettingsModel
    var body: some View {
        Form {
            Section {
                ForEach(model.config.apps) { a in
                    LabeledContent {
                        HStack(spacing: 30) {
                            // Remove sits left of the box so shortcut boxes keep the shared right edge.
                            Button { model.update { c in c.apps.removeAll { $0.bundle_id == a.bundle_id } } } label: {
                                Image(systemName: "xmark").font(.system(size: 10, weight: .semibold))
                            }.buttonStyle(.borderless).help("Remove")
                            Recorder(model: model, target: "app:" + a.bundle_id)
                        }
                    } label: {
                        HStack { AppIcon(path: appPath(bundleID: a.bundle_id) ?? a.path); Text(a.name) }
                    }
                }
                if model.config.apps.isEmpty { Text("No app shortcuts yet").foregroundStyle(.secondary) }
            } header: {
                Text("✦ Hyper + key opens or focuses the app")
            }
            HStack {
                Button("＋ Add app") {
                    chooseApp { name, id, path in
                        if !model.config.apps.contains(where: { $0.bundle_id == id }) {
                            model.update { $0.apps.append(AppHotkey(name: name, bundle_id: id, path: path, shortcut: nil)) }
                        }
                        model.startRecording("app:" + id)
                    }
                }
                Spacer()
                Toggle("Hide app if it's already in front", isOn: Binding(get: { model.config.hide_if_frontmost }, set: { v in model.update { $0.hide_if_frontmost = v } }))
                    .toggleStyle(.checkbox).font(.callout)
            }
        }
        .formStyle(.grouped)
    }
}

struct SnapTab: View {
    @ObservedObject var model: SettingsModel
    let rows = Core.snaps()
    var groups: [String] { var seen: [String] = []; for r in rows where !seen.contains(r.group) { seen.append(r.group) }; return seen }
    var body: some View {
        Form {
            ForEach(groups, id: \.self) { g in
                Section(g) {
                    ForEach(rows.filter { $0.group == g }, id: \.id) { r in
                        LabeledContent {
                            Recorder(model: model, target: r.id)
                        } label: {
                            HStack { SnapGlyph(id: r.id).frame(width: 20, height: 14); Text(r.title) }
                        }
                    }
                }
            }
            Text("Window commands act on the focused window. Switching Spaces uses the “Move left/right a space” system shortcuts.")
                .font(.caption).foregroundStyle(.secondary)
        }
        .formStyle(.grouped)
    }
}

struct ClipboardTab: View {
    @ObservedObject var model: SettingsModel
    var historyOptions: [(Int, String)] {
        var o: [(Int, String)] = [(100, "100"), (500, "500"), (1000, "1000"), (0, "Unlimited")]
        let h = model.config.clipboard.history
        if !o.contains(where: { $0.0 == h }) { o.append((h, "\(h)")) }
        return o
    }
    @State private var confirmClear = false
    var body: some View {
        Form {
            Section {
                LabeledContent {
                    TrailingPicker(options: historyOptions,
                                   selection: Binding(get: { model.config.clipboard.history }, set: { v in model.update { $0.clipboard.history = v } }))
                } label: { HStack { MonoIcon(symbol: "doc.on.clipboard"); Text("Keep history") } }
                Toggle(isOn: Binding(get: { model.config.clipboard.skip_concealed }, set: { v in model.update { $0.clipboard.skip_concealed = v } })) {
                    HStack { MonoIcon(text: "•"); Text("Skip concealed items (passwords)") }
                }
            }
            Section("Ignore copies from") {
                ForEach(model.config.clipboard.ignore, id: \.self) { id in
                    LabeledContent {
                        Button { model.update { $0.clipboard.ignore.removeAll { $0 == id } } } label: {
                            Image(systemName: "xmark").font(.system(size: 10, weight: .semibold))
                        }.buttonStyle(.borderless)
                    } label: {
                        HStack {
                            if let p = appPath(bundleID: id) { AppIcon(path: p) } else { MonoIcon(text: String(appName(bundleID: id).prefix(1)).uppercased()) }
                            Text(appName(bundleID: id))
                        }
                    }
                }
                if model.config.clipboard.ignore.isEmpty { Text("None").foregroundStyle(.secondary) }
            }
            HStack {
                Button("＋ Add app") {
                    chooseApp { _, id, _ in
                        if !model.config.clipboard.ignore.contains(id) { model.update { $0.clipboard.ignore.append(id) } }
                    }
                }
                Button("Clear history…") { confirmClear = true }
                Spacer()
                Text("\(model.historyCount) items").font(.callout).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
        .alert("Clear clipboard history?", isPresented: $confirmClear) {
            Button("Clear", role: .destructive) { Core.clipClear(); model.refreshStatus() }
            Button("Cancel", role: .cancel) {}
        } message: { Text("This removes every item from Tourbillon's clipboard history.") }
    }
}

struct PerfTab: View {
    @ObservedObject var model: SettingsModel
    let extras: [(String, String, String, String)] = [
        ("thermal", "Thermal pressure", "thermometer.medium", "System thermal pressure level (notify thermalpressurelevel)"),
        ("fan", "Fan RPM", "fan", "AppleSMC keys F0Ac/F1Ac (read-only, no root)"),
        ("load", "Load average", "chart.bar", "getloadavg(): 1 / 5 / 15 min"),
        ("procs", "Top processes (CPU)", "list.number", "libproc task times; root-owned processes are skipped without sudo"),
    ]

    // Only the extras and the terminal tool; `perf.accent` still loads and
    // keeps its value, it just isn't offered here.
    var body: some View {
        Form {
            Section {
                ForEach(extras, id: \.0) { e in
                    Toggle(isOn: Binding(get: { model.config.perf.extras.contains(e.0) }, set: { v in
                        model.update { c in
                            c.perf.extras.removeAll { $0 == e.0 }
                            if v { c.perf.extras.append(e.0) }
                        }
                    })) { HStack { MonoIcon(symbol: e.2); Text(e.1) } }
                    .help(e.3)
                }
            } header: { Text("Extras (shown under the panel's page)") }
            Section {
                LabeledContent {
                    Button("Install command-line tool") {
                        cliMessage = "Installing…"
                        // The PATH check runs a login shell: keep it off the main thread.
                        DispatchQueue.global(qos: .userInitiated).async {
                            let m = CLITool.install()
                            DispatchQueue.main.async { cliMessage = m }
                        }
                    }
                    .disabled(cliMessage == "Installing…")
                } label: {
                    HStack { MonoIcon(symbol: "terminal"); Text("tourbillon watch in a terminal") }
                }
                if let m = cliMessage {
                    Text(m).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
                }
            } header: { Text("Terminal") }
        }
        .formStyle(.grouped)
    }
    @State private var cliMessage: String?
}

/// Installs the bundled `tourbillon` CLI as a symlink in ~/.local/bin.
enum CLITool {
    static var bundled: URL { Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/tourbillon") }

    /// Returns a message for the user.
    static func install() -> String {
        let fm = FileManager.default
        let src = bundled
        guard fm.isExecutableFile(atPath: src.path) else {
            return "This build has no bundled tool (build with scripts/build-app.sh), or use: cargo install --path . --bin tourbillon"
        }
        // A translocated (quarantined, run-in-place) app lives at a random
        // read-only path that disappears: a link to it would break.
        if src.path.contains("/AppTranslocation/") {
            return "Tourbillon is running from a temporary (translocated) location. Move Tourbillon.app to /Applications, open it from there, and try again."
        }
        let dir = fm.homeDirectoryForCurrentUser.appendingPathComponent(".local/bin")
        let dst = dir.appendingPathComponent("tourbillon")
        do {
            try fm.createDirectory(at: dir, withIntermediateDirectories: true)
            if let attrs = try? fm.attributesOfItem(atPath: dst.path) {
                guard attrs[.type] as? FileAttributeType == .typeSymbolicLink else {
                    return "~/.local/bin/tourbillon already exists and is not a link; remove it first."
                }
                // Only replace our own link (one into a Tourbillon.app).
                let old = (try? fm.destinationOfSymbolicLink(atPath: dst.path)) ?? ""
                guard old.hasSuffix("Tourbillon.app/Contents/Helpers/tourbillon") else {
                    return "~/.local/bin/tourbillon already links to \(old.isEmpty ? "something else" : old); remove it first."
                }
                try fm.removeItem(at: dst)
            }
            try fm.createSymbolicLink(at: dst, withDestinationURL: src)
        } catch {
            return "Couldn't install: \(error.localizedDescription)"
        }
        var msg = "Installed ~/.local/bin/tourbillon → \(src.path). Run: tourbillon watch"
        if !src.path.hasPrefix("/Applications/") {
            msg += "\nTourbillon.app isn't in /Applications: if you move or delete it, the link breaks; install again from the new place."
        }
        if !onPath(dir.path) {
            msg += "\n~/.local/bin is not on your PATH. Add this to ~/.zshrc: export PATH=\"$HOME/.local/bin:$PATH\""
        }
        return msg
    }

    /// Whether `dir` is on the PATH of the user's interactive login shell.
    static func onPath(_ dir: String) -> Bool {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: ProcessInfo.processInfo.environment["SHELL"] ?? "/bin/zsh")
        p.arguments = ["-ilc", "printf '\\n%s' \"$PATH\""]
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        p.standardInput = FileHandle.nullDevice
        guard (try? p.run()) != nil else { return true }
        let deadline = Date().addingTimeInterval(3)
        while p.isRunning && Date() < deadline { usleep(20_000) }
        if p.isRunning { p.terminate(); return true }   // unknown: don't nag
        let text = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
        let path = text.split(separator: "\n").last.map(String.init) ?? ""
        return path.split(separator: ":").contains { $0 == dir || $0 == "~/.local/bin" }
    }
}

/// Re-checks the taps and re-reads shortcuts.toml if it had errors.
struct RetryButton: View {
    @ObservedObject var model: SettingsModel
    var body: some View {
        Button("Retry") { Core.keysRefresh(); model.reload(); model.onApplied?(model.config) }
    }
}

// MARK: - Mouse

/// A row the capture field added before its action is chosen.
struct PendingBinding: Equatable {
    var button: Int
    var trigger: String
}

/// One entry of a mouse action menu (the row dropdowns and the popup
/// after a capture share it).
enum ActionEntry {
    case action(String, String)          // action string, title
    case divider
    case recordKey                       // "key:" → record a shortcut
}

/// Labels, as in Mac Mouse Fix 3.1.0's English strings. The last line holds
/// actions older configs may still use (shown on their rows, not offered).
let namedMouseActions: [String: String] = [
    "look_up": "Look Up & Quick Look", "smart_zoom": "Smart Zoom", "middle_click": "Middle Click",
    "back": "Back", "forward": "Forward",
    "mission_control": "Mission Control", "app_expose": "Application Windows", "show_desktop": "Show Desktop",
    "launchpad": "Launchpad",
    "move_left_space": "Move Left a Space", "move_right_space": "Move Right a Space",
    "drag_spaces": "Spaces & Mission Control", "drag_navigate": "Scroll & Navigate",
    "scroll_desktop_launchpad": "Desktop & Launchpad", "scroll_spaces": "Move Between Spaces",
    "scroll_zoom": "Zoom In or Out", "scroll_horizontal": "Horizontal Scroll", "scroll_rotate": "Rotate",
    "scroll_swift": "Swift Scroll", "scroll_precise": "Precise Scroll",
    "default_click": "Default Click", "launcher": "Open Launcher", "clipboard": "Clipboard History", "scroll_volume": "Volume",
]

/// Mac Mouse Fix 3.1.0's menus (RemapTableTranslator.m: the one-shot, drag
/// and scroll effects tables), in its order with its separators.
func mouseActionCatalog(trigger: String) -> [ActionEntry] {
    let n = { (id: String) in ActionEntry.action(id, namedMouseActions[id] ?? id) }
    switch trigger {
    case "drag":
        return [n("drag_spaces"), n("drag_navigate")]
    case "scroll":
        return [n("scroll_desktop_launchpad"), n("scroll_spaces"), .divider,
                n("scroll_zoom"), n("scroll_horizontal"), n("scroll_rotate"), .divider,
                n("scroll_swift"), n("scroll_precise")]
    default:
        return [n("look_up"), n("smart_zoom"), n("middle_click"), .divider,
                n("back"), n("forward"), .divider,
                n("mission_control"), n("app_expose"), n("show_desktop"), .divider,
                n("launchpad"), .divider,
                n("move_left_space"), n("move_right_space"), .divider,
                .recordKey]
    }
}

func mouseActionTitle(_ a: String, snaps: [SnapRow]) -> String {
    if let t = namedMouseActions[a] { return t }
    if a.hasPrefix("snap:") { return snaps.first { $0.id == a }?.title ?? String(a.dropFirst(5)) }
    if a.hasPrefix("app:") { return appName(bundleID: String(a.dropFirst(4))) }
    if a.hasPrefix("key:") { return Core.glyphs(String(a.dropFirst(4))).joined() }
    return a
}

func mouseButtonName(_ b: Int) -> String { b == 3 ? "Middle Button" : "Button \(b)" }

let mouseTriggerOrder = ["click", "drag", "scroll", "double_click", "hold"]

func mouseTriggerName(_ t: String) -> String {
    switch t {
    case "click": return "Click"
    case "drag": return "Click and Drag"
    case "scroll": return "Click and Scroll"
    case "double_click": return "Double Click"
    case "hold": return "Hold"
    default: return t
    }
}

/// A row's action dropdown in the trailing box style.
struct ActionMenu: View {
    @ObservedObject var model: SettingsModel
    var button: Int
    var trigger: String
    var current: String?
    var pick: (String) -> Void
    let snaps = Core.snaps()
    var body: some View {
        Menu {
            entries(mouseActionCatalog(trigger: trigger))
        } label: {
            HStack(spacing: 4) {
                Text(current.map { mouseActionTitle($0, snaps: snaps) } ?? "Choose…")
                    .font(.system(size: 12)).lineLimit(1)
                    .foregroundStyle(current == nil ? .secondary : .primary)
                Spacer(minLength: 2)
                Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(.secondary)
            }
            .padding(.horizontal, 8)
            .frame(width: Trailing.width + 30, height: Trailing.height)
            .background(RoundedRectangle(cornerRadius: 6).fill(Color.primary.opacity(0.04)))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color.primary.opacity(0.12)))
            .contentShape(Rectangle())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
    }

    func entries(_ list: [ActionEntry]) -> AnyView {
        AnyView(ForEach(Array(list.enumerated()), id: \.offset) { _, e in
            switch e {
            case let .action(id, title):
                Button { pick(id) } label: {
                    if id == current { Label(title, systemImage: "checkmark") } else { Text(title) }
                }
            case .divider:
                Divider()
            case .recordKey:
                Button { pick("key:") } label: {
                    if current?.hasPrefix("key:") == true { Label("Keyboard Shortcut…", systemImage: "checkmark") } else { Text("Keyboard Shortcut…") }
                }
            }
        })
    }
}

/// The same menu as an NSMenu at the pointer: opened right after a capture.
final class ActionMenuPopup: NSObject {
    private let pick: (String) -> Void
    /// The row's action, shown with a checkmark like Mac Mouse Fix.
    private var current: String?
    private init(_ pick: @escaping (String) -> Void) { self.pick = pick }

    /// The open (or last) popup. Menu items only hold their target weakly
    /// and AppKit may send the chosen item's action after `popUp` returned,
    /// so the handler must outlive the call, or the choice is lost.
    private static var live: ActionMenuPopup?

    static func show(_ entries: [ActionEntry], current: String?, pick: @escaping (String) -> Void) {
        let handler = ActionMenuPopup(pick)
        handler.current = current
        live = handler
        let menu = handler.build(entries)
        menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
    }

    private func build(_ entries: [ActionEntry]) -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false
        for e in entries {
            switch e {
            case let .action(id, title): menu.addItem(item(title, id))
            case .divider: menu.addItem(.separator())
            case .recordKey: menu.addItem(item("Keyboard Shortcut…", "key:"))
            }
        }
        return menu
    }

    private func item(_ title: String, _ id: String) -> NSMenuItem {
        let i = NSMenuItem(title: title, action: #selector(fire(_:)), keyEquivalent: "")
        i.target = self
        i.representedObject = id
        let on = id == current || (id == "key:" && current?.hasPrefix("key:") == true)
        i.state = on ? .on : .off
        return i
    }

    @objc private func fire(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String else { return }
        NSLog("tourbillon: mouse action chosen: \(id)")
        pick(id)
    }
}

struct MouseTab: View {
    @ObservedObject var model: SettingsModel
    let snaps = Core.snaps()

    private func binding(_ k: WritableKeyPath<MouseConfig, Bool>) -> Binding<Bool> {
        Binding(get: { model.config.mouse[keyPath: k] }, set: { v in model.update { $0.mouse[keyPath: k] = v } })
    }

    /// The file's [mouse] is invalid: editing here would replace it.
    var locked: Bool { model.status?.mouse_config_error != nil }

    /// What an action pick does for button + trigger (replaces what it had).
    func pick(_ a: String, button: Int, trigger: String) {
        if a == "key:" { model.startRecording(SettingsModel.mouseTarget(button, trigger)); return }
        model.setMouse(button, trigger, a)
    }

    /// A gesture was captured: add its row (unless it exists) and open its menu.
    func captured(button: Int, trigger: String) {
        guard !locked else { return }
        model.stopRecording()
        let current = model.mouseAction(button, trigger)
        let p = PendingBinding(button: button, trigger: trigger)
        if current == nil && !model.pending.contains(p) { model.pending.append(p) }
        NSLog("tourbillon: mouse capture: button \(button) \(trigger) (current: \(current ?? "none"))")
        ActionMenuPopup.show(mouseActionCatalog(trigger: trigger), current: current) { pick($0, button: button, trigger: trigger) }
    }

    /// Rows per button: the bindings plus a pending capture.
    var groups: [(Int, [(String, String?)])] {
        var by: [Int: [(String, String?)]] = [:]
        for b in model.config.mouse.buttons where !(by[b.button]?.contains { $0.0 == b.trigger } ?? false) {
            by[b.button, default: []].append((b.trigger, b.action))
        }
        for p in model.pending where !(by[p.button]?.contains { $0.0 == p.trigger } ?? false) {
            by[p.button, default: []].append((p.trigger, nil))
        }
        let rank = { (t: String) in mouseTriggerOrder.firstIndex(of: t) ?? 99 }
        return by.keys.sorted().map { b in (b, by[b]!.sorted { rank($0.0) < rank($1.0) }) }
    }

    /// Shown only when something is wrong.
    @ViewBuilder var problems: some View {
        let s = model.status
        if s?.mouse_wanted == true && s?.mouse_running != true, let note = s?.mouse_note {
            Section {
                HStack(alignment: .top, spacing: 10) {
                    MonoIcon(symbol: "pause.fill")
                    Text(note).font(.callout).fixedSize(horizontal: false, vertical: true)
                    Spacer()
                    if s?.trusted != false { RetryButton(model: model) }
                }
            }
        }
        if s?.trusted == false {
            Section {
                HStack(spacing: 10) {
                    MonoIcon(symbol: "lock")
                    Text("Needs Accessibility permission.").font(.callout)
                    Spacer()
                    Button("Open Accessibility…") { openAccessibility() }
                }
            }
        }
        if let e = s?.mouse_config_error {
            Section {
                HStack(alignment: .top, spacing: 10) {
                    MonoIcon(symbol: "exclamationmark")
                    Text(e).font(.callout).foregroundStyle(.red).fixedSize(horizontal: false, vertical: true)
                    Spacer()
                    RetryButton(model: model)
                }
            }
        }
        if let e = model.error {
            Section { Text(e).foregroundStyle(.red).font(.callout) }
        }
    }

    var body: some View {
        Form {
            problems
            Section {
                Toggle(isOn: binding(\.reverse_wheel)) {
                    HStack { MonoIcon(symbol: "arrow.up.arrow.down"); Text("Reverse scroll direction") }
                }
                Toggle(isOn: binding(\.linear_wheel)) {
                    HStack { MonoIcon(symbol: "line.3.horizontal"); Text("Linear scrolling") }
                }
            }
            .disabled(locked)
            Section {
                ButtonCaptureArea { b, t in captured(button: b, trigger: t) }
            }
            .disabled(locked)
            ForEach(groups, id: \.0) { button, rows in
                Section(mouseButtonName(button)) {
                    ForEach(rows, id: \.0) { trigger, action in
                        let target = SettingsModel.mouseTarget(button, trigger)
                        LabeledContent {
                            if model.recording == target {
                                Recorder(model: model, target: target)
                            } else {
                                ActionMenu(model: model, button: button, trigger: trigger, current: action) {
                                    pick($0, button: button, trigger: trigger)
                                }
                            }
                        } label: {
                            HStack(spacing: 10) {
                                Button {
                                    if model.recording == target { model.stopRecording() }
                                    if action == nil {
                                        model.pending.removeAll { $0 == PendingBinding(button: button, trigger: trigger) }
                                    } else { model.setMouse(button, trigger, nil) }
                                } label: {
                                    Image(systemName: "minus").font(.system(size: 10, weight: .bold))
                                        .frame(width: 18, height: 18)
                                        .background(Circle().fill(Color.primary.opacity(0.08)))
                                }.buttonStyle(.plain).help("Remove")
                                Text(mouseTriggerName(trigger))
                            }
                        }
                    }
                }
                .disabled(locked)
            }
        }
        .formStyle(.grouped)
    }
}

func openAccessibility() {
    Core.requestAccessibility()
    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") { NSWorkspace.shared.open(u) }
}

/// Mac Mouse Fix's "+" field: hover, then click, drag or scroll with a
/// mouse button. It runs on the window's own events (an NSView's
/// otherMouse*/scrollWheel), so it works with the mouse tap paused or
/// without Accessibility. While the pointer is over it the tap lets button
/// presses through untouched (`tb_mouse_set_capturing`), so existing
/// bindings don't fire. Only extra buttons (3+) count: left and right
/// clicks stay normal clicks and can't be bound.
struct ButtonCaptureArea: View {
    var onCapture: (Int, String) -> Void
    @State private var hovering = false
    var body: some View {
        VStack(spacing: 6) {
            Image(systemName: "plus").font(.system(size: 26, weight: .light))
            Text("Click, drag or scroll here with a mouse button").font(.system(size: 12))
                .foregroundStyle(hovering ? .primary : .secondary)
        }
        .frame(maxWidth: .infinity, minHeight: 150)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.primary.opacity(hovering ? 0.07 : 0.03)))
        .overlay(RoundedRectangle(cornerRadius: 10)
            .strokeBorder(Color.primary.opacity(hovering ? 0.5 : 0.18), style: StrokeStyle(lineWidth: 1, dash: [5, 4])))
        .overlay(ButtonCaptureField(onCapture: onCapture, onHover: { hovering = $0 }))
        .padding(.vertical, 4)
    }
}

struct ButtonCaptureField: NSViewRepresentable {
    var onCapture: (Int, String) -> Void
    var onHover: (Bool) -> Void
    func makeNSView(context: Context) -> ButtonCaptureNSView {
        let v = ButtonCaptureNSView()
        updateNSView(v, context: context)
        return v
    }
    func updateNSView(_ v: ButtonCaptureNSView, context: Context) {
        v.onCapture = onCapture
        v.onHover = onHover
    }
    static func dismantleNSView(_ v: ButtonCaptureNSView, coordinator: ()) { v.stop() }
}

/// Transparent view over the capture field. The trigger logic is the
/// core's (`CaptureDetector`, unit tested); this forwards the events and
/// reports a capture once the button is released (so the menu that opens
/// then isn't fighting a held button).
final class ButtonCaptureNSView: NSView {
    var onCapture: ((Int, String) -> Void)?
    var onHover: ((Bool) -> Void)?
    private var capturing = false
    private var inside = false
    private var pressed: Int?
    private var result: (Int, String)?
    private var tracking: NSTrackingArea?

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let t = tracking { removeTrackingArea(t) }
        let t = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self, userInfo: nil)
        addTrackingArea(t)
        tracking = t
    }

    override func mouseEntered(with event: NSEvent) {
        inside = true
        setCapturing(true)
    }
    override func mouseExited(with event: NSEvent) {
        inside = false
        if pressed == nil { setCapturing(false) }   // keep it through a drag that leaves
    }
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil { stop() }
    }

    func stop() {
        pressed = nil
        result = nil
        setCapturing(false)
    }

    private func setCapturing(_ on: Bool) {
        guard on != capturing else { return }
        capturing = on
        Core.mouseSetCapturing(on)   // also starts a fresh gesture
        onHover?(on)
    }

    private func feed(_ kind: UInt8, button: Int, _ event: NSEvent) {
        let p = event.locationInWindow
        if let r = Core.mouseCapture(kind: kind, button: UInt8(clamping: button), x: p.x, y: p.y),
           let b = r.button, let t = r.trigger {
            result = (b, t)
        }
    }

    override func otherMouseDown(with event: NSEvent) {
        if !capturing { setCapturing(true) }   // shown under a resting pointer
        guard pressed == nil else { return }
        pressed = event.buttonNumber + 1
        result = nil
        feed(0, button: event.buttonNumber + 1, event)
    }

    override func otherMouseDragged(with event: NSEvent) {
        guard pressed != nil, result == nil else { return }
        feed(2, button: 0, event)
    }

    override func scrollWheel(with event: NSEvent) {
        // Without a held button the Settings list scrolls as usual.
        guard pressed != nil else { return super.scrollWheel(with: event) }
        if result == nil { feed(3, button: 0, event) }
    }

    override func otherMouseUp(with event: NSEvent) {
        guard let b = pressed, b == event.buttonNumber + 1 else { return }
        feed(1, button: b, event)
        pressed = nil
        let done = result
        result = nil
        if !inside { setCapturing(false) }
        if let (button, trigger) = done {
            // After this event is handled, so the menu tracks cleanly.
            DispatchQueue.main.async { [weak self] in self?.onCapture?(button, trigger) }
        }
    }
}

/// The Settings pages: id, title, SF Symbol.
let settingsPages: [(String, String, String)] = [
    ("general", "General", "gearshape"),
    ("apps", "App Shortcuts", "square.grid.2x2"),
    ("snap", "Snapping", "rectangle.split.2x1"),
    ("clip", "Clipboard", "doc.on.clipboard"),
    ("mouse", "Mouse", "computermouse"),
    ("perf", "Performance", "gauge.with.dots.needle.33percent"),
]

/// Left sidebar, System Settings style but monochrome: the selected page
/// is an inverted (primary-filled) row, never the blue accent.
struct SettingsSidebar: View {
    @Binding var tab: String
    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(settingsPages, id: \.0) { p in
                let on = tab == p.0
                Button { tab = p.0 } label: {
                    HStack(spacing: 8) {
                        Image(systemName: p.2)
                            .font(.system(size: 12, weight: .medium))
                            .frame(width: 18)
                        Text(p.1).font(.system(size: 13, weight: on ? .medium : .regular))
                        Spacer(minLength: 0)
                    }
                    .foregroundStyle(on ? Color(nsColor: .windowBackgroundColor) : Color.primary)
                    .padding(.horizontal, 8)
                    .frame(height: 28)
                    .background(RoundedRectangle(cornerRadius: 6).fill(on ? Color.primary : Color.clear))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            Spacer()
        }
        .padding(.horizontal, 10)
        .padding(.top, 12)
        .frame(width: 190)
        .frame(maxHeight: .infinity)
        .background(Color.primary.opacity(0.04))
    }
}

struct SettingsView: View {
    @ObservedObject var model: SettingsModel
    @Binding var tab: String
    var title: String { settingsPages.first { $0.0 == tab }?.1 ?? "General" }
    var body: some View {
        HStack(spacing: 0) {
            SettingsSidebar(tab: $tab)
            Divider()
            VStack(alignment: .leading, spacing: 0) {
                Text(title)
                    .font(.system(size: 20, weight: .semibold))
                    .padding(.horizontal, 20)
                    .padding(.top, 14)
                    .padding(.bottom, 2)
                Group {
                    switch tab {
                    case "apps": AppsTab(model: model)
                    case "snap": SnapTab(model: model)
                    case "clip": ClipboardTab(model: model)
                    case "mouse": MouseTab(model: model)
                    case "perf": PerfTab(model: model)
                    default: GeneralTab(model: model)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(minWidth: 680, idealWidth: 760, maxWidth: 1200, minHeight: 460, idealHeight: 580, maxHeight: 1100)
        .tint(Color(white: 0.55))
        .onChange(of: tab) { model.stopRecording() }
    }
}

/// The selected page, kept across opens and launches.
final class TabState: ObservableObject {
    @Published var tab: String {
        didSet { UserDefaults.standard.set(tab, forKey: "settingsTab") }
    }
    init() {
        let saved = UserDefaults.standard.string(forKey: "settingsTab") ?? "general"
        tab = settingsPages.contains { $0.0 == saved } ? saved : "general"
    }
}

struct SettingsRoot: View {
    @ObservedObject var model: SettingsModel
    @ObservedObject var state: TabState
    var body: some View { SettingsView(model: model, tab: $state.tab) }
}

final class SettingsWindowController: NSObject, NSWindowDelegate {
    let model = SettingsModel()
    let tabs = TabState()
    lazy var window: NSWindow = {
        let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 760, height: 580),
                         styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        w.title = "Tourbillon Settings"
        w.isReleasedWhenClosed = false
        w.contentViewController = NSHostingController(rootView: SettingsRoot(model: model, state: tabs))
        w.setContentSize(NSSize(width: 760, height: 580))
        w.contentMinSize = NSSize(width: 680, height: 460)
        w.contentMaxSize = NSSize(width: 1200, height: 1100)
        w.center()
        w.delegate = self
        w.setFrameAutosaveName("TourbillonSettingsSidebar")   // new name: the old frame was the narrow tab-bar size
        return w
    }()

    func show(tab: String?) {
        model.reload()
        if let tab { tabs.tab = tab }
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
    }

    func windowWillClose(_ notification: Notification) { model.stopRecording() }
}
