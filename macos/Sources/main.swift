// Tourbillon.app entry point.
//
// Arguments (for testing): --no-keys (don't start the keyboard tap / caps
// lock remap), --show[=query] (open the panel on launch), --settings[=tab].
// TOURBILLON_CONFIG=/path/shortcuts.toml uses another config file.
// A running instance also listens for the distributed notification
// "com.wabarurse.tourbillon.command" with object "show:<query>", "clip",
// "snap", "perf", "hide", "settings:<tab>" or "reindex".
import AppKit

final class AppDelegate: NSObject, NSApplicationDelegate {
    let launcher = LauncherController()
    lazy var settings = SettingsWindowController()
    var statusItem: StatusItemController?
    var timers: [Timer] = []
    var keysRunning = false
    static weak var shared: AppDelegate?

    func applicationDidFinishLaunching(_ note: Notification) {
        AppDelegate.shared = self
        let args = CommandLine.arguments
        let noKeys = args.contains("--no-keys") || ProcessInfo.processInfo.environment["TOURBILLON_NO_KEYS"] == "1"
        Core.setHotkeyCallback { id in AppDelegate.shared?.hotkey(id) }
        let status = Core.initialise(noKeys: noKeys)
        keysRunning = status?.running ?? false
        NSLog("tourbillon: started; keys running=\(keysRunning) note=\(status?.note ?? "-") config=\(status?.config_path ?? "?")")

        HotKeys.shared.handler = { [weak self] id in self?.hotkey(id) }
        registerHotkeys()

        launcher.openSettings = { [weak self] tab in self?.showSettings(tab) }
        PerfModel.shared.config = Core.config()?.perf ?? .defaults

        let si = StatusItemController()
        // Defer so the menu has closed (and focus settled) before the panel opens.
        // Wait until menu tracking has fully ended, otherwise the panel loses key
        // status as the menu closes and hides itself again.
        si.onLauncher = { [weak self] in DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { self?.launcher.show(.search) } }
        si.onClipboard = { [weak self] in DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { self?.launcher.show(.clip) } }
        si.onSettings = { [weak self] in self?.showSettings(nil) }
        statusItem = si
        settings.model.onApplied = { [weak self] c in
            self?.registerHotkeys()
            PerfModel.shared.config = c.perf
        }

        // Clipboard history: poll the pasteboard change count.
        timers.append(Timer.scheduledTimer(withTimeInterval: 0.4, repeats: true) { _ in _ = Core.clipPoll() })
        timers.append(Timer.scheduledTimer(withTimeInterval: 15, repeats: true) { _ in Core.clipSave() })
        // Accessibility may be granted later: re-check while the tap isn't running.
        timers.append(Timer.scheduledTimer(withTimeInterval: 3, repeats: true) { [weak self] _ in
            guard let self, !noKeys else { return }
            if !Core.keysRunning() && AXIsProcessTrusted() && !self.geckoRunning() { self.refreshKeys() }
            // Every tick: Mac Mouse Fix's helper is a UI element app, so no
            // workspace launch/quit notification tells us when it starts or
            // stops. This only touches the mouse tap (a held hyper key is
            // never reset) and is a no-op when nothing changed.
            let before = self.settings.model.status
            let s = Core.mouseRefresh()
            // refreshStatus also reloads Settings when the core re-read the file.
            if s?.mouse_running != before?.mouse_running || s?.mouse_note != before?.mouse_note
                || self.settings.model.isStale {
                self.settings.model.refreshStatus()
            }
        })
        for t in timers { RunLoop.main.add(t, forMode: .common) }

        let ws = NSWorkspace.shared.notificationCenter
        for name in [NSWorkspace.didLaunchApplicationNotification, NSWorkspace.didTerminateApplicationNotification] {
            ws.addObserver(forName: name, object: nil, queue: .main) { [weak self] n in
                let app = n.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
                guard !noKeys else { return }
                if app?.bundleIdentifier == "app.gecko.Gecko" { self?.refreshKeys() }
            }
        }
        ws.addObserver(forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main) { _ in
            // Snapshot nothing; the launcher reads the frontmost app when it opens.
        }

        DistributedNotificationCenter.default().addObserver(forName: Notification.Name("com.wabarurse.tourbillon.command"),
                                                            object: nil, queue: .main) { [weak self] n in
            self?.command((n.object as? String) ?? "")
        }

        for a in args {
            if a == "--show" { launcher.show() }
            else if a.hasPrefix("--show=") { launcher.show(.search, query: String(a.dropFirst(7))) }
            else if a == "--settings" { showSettings(nil) }
            else if a.hasPrefix("--settings=") { showSettings(String(a.dropFirst(11))) }
        }
    }

    func geckoRunning() -> Bool {
        !NSRunningApplication.runningApplications(withBundleIdentifier: "app.gecko.Gecko").isEmpty
    }

    func refreshKeys() {
        let s = Core.keysRefresh()
        keysRunning = s?.running ?? false
        settings.model.refreshStatus()
        registerHotkeys()
    }

    /// Carbon hotkeys for the launcher; the keyboard tap (when running)
    /// handles them itself, including hyper combos.
    func registerHotkeys() {
        guard let c = Core.config() else { return }
        HotKeys.shared.register([(c.launcher.hotkey, 1), (c.launcher.clipboard_hotkey, 2)])
    }

    func hotkey(_ id: UInt32) {
        if settings.model.recording != nil { return }
        switch id {
        case 1: launcher.toggle(.search)
        case 2: launcher.toggle(.clip)
        default: break
        }
    }

    @objc func openSettingsMenu() { showSettings(nil) }

    /// Open the island straight into the Performance panel (`perf` command).
    func openPerf() {
        launcher.openPerf()
    }

    func showSettings(_ tab: String?) {
        settings.show(tab: tab)
    }

    func command(_ c: String) {
        if c.hasPrefix("show") {
            let q = c.hasPrefix("show:") ? String(c.dropFirst(5)) : ""
            if launcher.isOpen { launcher.hide { [weak self] in self?.launcher.show(.search, query: q) } } else { launcher.show(.search, query: q) }
        } else if c == "clip" { launcher.isOpen ? launcher.setMode(.clip) : launcher.show(.clip) }
        else if c == "snap" { launcher.isOpen ? launcher.setMode(.snap) : launcher.show(.snap) }
        else if c == "perf" { openPerf() }
        else if c == "hide" { launcher.hide() }
        else if c.hasPrefix("settings") { showSettings(c.hasPrefix("settings:") ? String(c.dropFirst(9)) : nil) }
        else if c == "reindex" { Core.reindex(force: true) }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        // Double-clicking the app again opens Settings (it has no Dock icon).
        showSettings(nil)
        return false
    }

    func applicationWillTerminate(_ notification: Notification) {
        Core.shutdown()
    }
}

var signalSources: [DispatchSourceSignal] = []

func buildMainMenu() -> NSMenu {
    let main = NSMenu()
    let appItem = NSMenuItem()
    let appMenu = NSMenu()
    appMenu.addItem(withTitle: "Settings…", action: #selector(AppDelegate.openSettingsMenu), keyEquivalent: ",")
    appMenu.addItem(.separator())
    appMenu.addItem(withTitle: "Quit Tourbillon", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
    appItem.submenu = appMenu
    main.addItem(appItem)
    let editItem = NSMenuItem()
    let edit = NSMenu(title: "Edit")
    edit.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
    edit.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "Z")
    edit.addItem(.separator())
    edit.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
    edit.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
    edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
    edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
    editItem.submenu = edit
    main.addItem(editItem)
    let winItem = NSMenuItem()
    let win = NSMenu(title: "Window")
    win.addItem(withTitle: "Close", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
    win.addItem(withTitle: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
    winItem.submenu = win
    main.addItem(winItem)
    return main
}

// Restore caps lock on SIGTERM/SIGINT too (applicationWillTerminate doesn't run then).
for sig in [SIGTERM, SIGINT, SIGHUP] {
    signal(sig, SIG_IGN)
    let src = DispatchSource.makeSignalSource(signal: sig, queue: .main)
    src.setEventHandler { Core.shutdown(); exit(0) }
    src.resume()
    signalSources.append(src)
}

let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.accessory)
app.mainMenu = buildMainMenu()
app.run()
