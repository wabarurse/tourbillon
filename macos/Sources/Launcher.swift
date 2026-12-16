// The launcher panel: state, keyboard handling and the open/close choreography.
import AppKit

final class SearchField: NSTextField {
    override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if let ed = currentEditor() as? NSTextView {
            ed.insertionPointColor = Theme.text
            ed.selectedTextAttributes = [.backgroundColor: NSColor(white: 1, alpha: 0.25)]
        }
        return ok
    }
}

/// A window the island animates in after the panel gave up keyboard focus.
final class AnimWindow: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }
}

final class LauncherController: NSObject, NSTextFieldDelegate, NSWindowDelegate {
    enum Mode { case search, clip, snap, perf }

    let panel = IslandPanel()
    let animWindow: AnimWindow
    let island: IslandView
    let content = FlippedView()
    let field = SearchField()
    let ghost = NSTextField(labelWithString: "")
    let modeLabel = NSTextField(labelWithString: "")
    let gear = NSButton()
    let list = ListView()
    let perfView = PerfPanelView()
    /// Chips beside the notch, drawn on the island itself so they stay put
    /// while it opens and closes.
    let islandChips = ShoulderChips()
    /// The always-on closed readout (set by the app delegate).
    weak var shoulders: ShoulderController?
    /// Where the Performance panel was opened from: Esc goes back to "/"
    /// from the launcher, otherwise it closes.
    private var perfFromLauncher = false
    private var perfObserver: UUID?

    var openSettings: ((String?) -> Void)?

    private(set) var mode: Mode = .search
    private var query = ""
    private var rows: [Row] = []
    private var clips: [ClipRow] = []
    private var snaps: [SnapRow] = []
    private var completion: String?
    private var confirmID: String?
    private var prevPID: pid_t = 0
    private(set) var isOpen = false
    private var ready = false
    private var seq = 0
    private var notch = Notch(rect: .zero, radius: 11, hardware: true)
    private var config: KeysConfig?

    private var panelWidth: CGFloat = 400
    private var loggedNotch: NSRect = .zero
    private var reduceMotion: Bool {
        NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
            || ProcessInfo.processInfo.environment["TOURBILLON_REDUCE_MOTION"] == "1"
    }

    override init() {
        island = IslandView(content: content)
        animWindow = AnimWindow(contentRect: .zero, styleMask: [.borderless], backing: .buffered, defer: false)
        super.init()
        animWindow.isOpaque = false
        animWindow.backgroundColor = .clear
        animWindow.hasShadow = false
        animWindow.ignoresMouseEvents = true
        animWindow.level = panel.level
        animWindow.collectionBehavior = panel.collectionBehavior
        animWindow.isReleasedWhenClosed = false
        animWindow.animationBehavior = .none

        panel.delegate = self
        panel.contentView = island
        panel.onKeyEquivalent = { [weak self] e in self?.keyEquivalent(e) ?? false }
        island.onOutsideClick = { [weak self] in self?.hide() }
        island.onSettled = { [weak self] in self?.settled() }

        modeLabel.font = .systemFont(ofSize: 13)
        modeLabel.textColor = Theme.text3
        content.addSubview(modeLabel)

        ghost.font = .systemFont(ofSize: 13)
        ghost.textColor = Theme.text3
        ghost.lineBreakMode = .byClipping
        content.addSubview(ghost)

        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.font = .systemFont(ofSize: 13)
        field.textColor = Theme.text
        field.delegate = self
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.placeholderAttributedString = NSAttributedString(string: "Search", attributes: [.foregroundColor: Theme.text3, .font: NSFont.systemFont(ofSize: 13)])
        content.addSubview(field)

        gear.isBordered = false
        gear.bezelStyle = .regularSquare
        gear.imagePosition = .imageOnly
        let cfg = NSImage.SymbolConfiguration(pointSize: 12, weight: .regular)
        gear.image = NSImage(systemSymbolName: "gearshape", accessibilityDescription: "Settings")?.withSymbolConfiguration(cfg)
        gear.contentTintColor = Theme.text2
        gear.target = self
        gear.action = #selector(gearClicked)
        gear.toolTip = "Settings (⌘,)"
        content.addSubview(gear)

        perfView.isHidden = true
        perfView.onEscape = { [weak self] in self?.perfEscape() }
        perfView.onHeightChange = { [weak self] in self?.fit() }
        content.addSubview(perfView)
        islandChips.install(in: island)
        islandChips.left.onClick = { [weak self] in self?.chipClicked() }
        islandChips.right.onClick = { [weak self] in self?.chipClicked() }
        perfObserver = PerfModel.shared.observe { [weak self] in self?.perfUpdated() }

        list.onClick = { [weak self] i in self?.list.selected = i; self?.activate(i) }
        list.onHover = { [weak self] i in self?.list.selected = i }
        content.addSubview(list)
    }

    // MARK: - geometry

    private var contentHeight: CGFloat {
        if mode == .perf { return notch.rect.height + 4 + perfView.contentHeight }
        let n = list.items.count
        return notch.rect.height + Theme.inputHeight + (n > 0 ? list.visibleHeight + Theme.listPadBottom : 0)
    }

    private var panelShape: Shape3 { Shape3(w: panelWidth, h: contentHeight, r: 18) }
    /// The closed island: the notch, widened when the readout chips show.
    private var notchShape: Shape3 {
        shoulders?.closedShape(for: notch) ?? Shape3(w: notch.rect.width, h: notch.rect.height, r: notch.radius)
    }
    /// Launcher width: wide enough that the chips clear the ⚙.
    private var launcherWidth: CGFloat {
        max(400, round(notch.rect.width + 2 * 110), notchShape.w + 80)
    }
    private static let perfMaxHeight: CGFloat = 620

    private func place(on screen: NSScreen) {
        notch = Notch.of(screen)
        panelWidth = mode == .perf ? max(PerfPanelView.width, launcherWidth) : launcherWidth
        island.panelWidth = panelWidth
        island.hardwareNotch = notch.hardware
        let pad = IslandView.shadowPad
        let w = max(launcherWidth, PerfPanelView.width) + 46 + 2 * IslandView.shoulder + 2 * pad
        let h = max(notch.rect.height + Theme.inputHeight + Theme.maxListHeight + Theme.listPadBottom,
                    notch.rect.height + 4 + Self.perfMaxHeight) + 10 + pad
        let frame = NSRect(x: round(notch.rect.midX - w / 2), y: screen.frame.maxY - h, width: w, height: h)
        panel.setFrame(frame, display: false)
        animWindow.setFrame(frame, display: false)
        island.frame = NSRect(origin: .zero, size: frame.size)
        layoutContent()
        if loggedNotch != notch.rect {
            loggedNotch = notch.rect
            NSLog("tourbillon: screen \(screen.frame) notch \(notch.rect) hardware=\(notch.hardware) panel width \(panelWidth)")
        }
    }

    private func layoutContent() {
        let band = notch.rect.height
        let W = panelWidth
        content.frame = NSRect(x: (island.current.w - W) / 2, y: 0, width: W,
                               height: max(band + Theme.inputHeight + Theme.maxListHeight + Theme.listPadBottom, band + 4 + Self.perfMaxHeight))
        gear.frame = NSRect(x: W - 10 - 24, y: (band - 24) / 2, width: 24, height: 24)
        let rowY = band
        modeLabel.sizeToFit()
        let ml = modeLabel.stringValue.isEmpty ? 0 : modeLabel.frame.width + 4
        modeLabel.frame = NSRect(x: 16, y: rowY + (Theme.inputHeight - modeLabel.frame.height) / 2, width: modeLabel.frame.width, height: modeLabel.frame.height)
        let fh: CGFloat = 18
        let fx = 16 + ml
        field.frame = NSRect(x: fx, y: rowY + (Theme.inputHeight - fh) / 2, width: W - fx - 16, height: fh)
        ghost.frame = field.frame
        list.frame = NSRect(x: 0, y: band + Theme.inputHeight, width: W, height: list.visibleHeight)
        perfView.frame = NSRect(x: (W - PerfPanelView.width) / 2, y: band, width: PerfPanelView.width, height: perfView.contentHeight)
        let perf = mode == .perf
        perfView.isHidden = !perf
        for v in [field, ghost, modeLabel, list] as [NSView] { v.isHidden = perf }
        updateChips()
    }

    /// Chips on the open/closing island, at the same place as the closed readout.
    private func updateChips() {
        let cfg = PerfModel.shared.config
        let onNotchScreen = shoulders != nil && notchShape.w > notch.rect.width + 0.5
        var c = cfg
        c.shoulders = cfg.shoulders && onNotchScreen
        islandChips.update(cfg: c, sample: PerfModel.shared.latest, centerX: island.bounds.midX,
                           notchWidth: notch.rect.width, height: notch.rect.height)
    }

    private func perfUpdated() {
        guard isOpen || animWindow.isVisible else { return }
        updateChips()
        if mode == .perf { perfView.refresh() }
    }

    private func chipClicked() {
        if mode != .perf { perfFromLauncher = false; setMode(.perf) }
    }

    /// Open (or switch) the island straight into the Performance panel.
    func openPerf() {
        if isOpen { chipClicked() } else { show(.perf) }
    }

    private func perfEscape() {
        if perfFromLauncher {
            setMode(.search)
            query = "/"
            field.stringValue = "/"
            panel.makeFirstResponder(field)
            if let ed = field.currentEditor() { ed.selectedRange = NSRange(location: 1, length: 0) }
            refresh()
        } else {
            hide()
        }
    }

    // MARK: - show / hide

    func toggle(_ m: Mode) {
        if isOpen {
            if m == mode || m == .search { hide() } else { setMode(m) }
        } else {
            show(m)
        }
    }

    func show(_ m: Mode = .search, query q: String = "") {
        // The display with the mouse pointer (the notch lives on the built-in one).
        let mouse = NSEvent.mouseLocation
        guard let screen = NSScreen.screens.first(where: { NSMouseInRect(mouse, $0.frame, false) })
            ?? NSScreen.main ?? NSScreen.screens.first else { return }
        config = Core.config()
        list.browserID = config?.launcher.browser ?? ""
        if let front = NSWorkspace.shared.frontmostApplication, front.processIdentifier != getpid() {
            prevPID = front.processIdentifier
        }
        Core.reindex()
        seq += 1
        let s = seq
        let wasAnimatingClose = animWindow.isVisible
        isOpen = true
        openedAt = Date()
        ready = false
        mode = m
        query = q
        field.stringValue = q
        if m == .perf { enterPerf(fromLauncher: false) }
        selectFirst()
        place(on: screen)
        refresh(fit: false)

        // Move the island back into the key panel.
        if island.window !== panel { panel.contentView = island }
        animWindow.orderOut(nil)
        panel.alphaValue = 1
        panel.orderFrontRegardless()
        // The island now covers the closed readout (same shape, same chips).
        shoulders?.suspend(true)
        // Become the active app with the panel already on this Space, so macOS
        // has no reason to switch Space. Left half-active (key panel, inactive
        // app), the system reactivates the previous app as soon as the panel
        // blips, and with "switch to a Space with open windows" on that can
        // yank the user to another desktop and close the panel.
        if !NSApp.isActive { NSApp.activate(ignoringOtherApps: true) }
        panel.makeKey()
        panel.makeFirstResponder(mode == .perf ? perfView : field)
        if mode != .perf, let ed = field.currentEditor() {
            ed.selectedRange = NSRange(location: (q as NSString).length, length: 0)
        }
        debugSpaces("show")
        after(0.5) { [weak self] in self?.debugSpaces("show+0.5") }

        if reduceMotion {
            island.go(panelShape, instant: true)
            fadeContent(in: true, duration: 0.08)
            ready = true
            return
        }
        if !wasAnimatingClose || island.current.h <= notchShape.h + 0.5 {
            island.jump(to: notchShape)
        }
        if !notch.hardware { panel.alphaValue = 0; NSAnimationContext.runAnimationGroup { $0.duration = 0.08 * SLOW; panel.animator().alphaValue = 1 } }
        content.alphaValue = 0
        island.go(Shape3(w: panelWidth + 46, h: notchShape.h + 4, r: 14), w: (520, 26), h: (520, 26), r: (520, 26))
        after(0.12) { [weak self] in
            guard let self, self.seq == s else { return }
            self.fadeContent(in: true, duration: 0.17)
            self.island.go(self.panelShape, w: (230, 15), h: (260, 16), r: (260, 20))
            self.ready = true
        }
    }

    /// `returnFocus: false` when Tourbillon keeps the focus (opening Settings).
    func hide(returnFocus: Bool = true, then done: (() -> Void)? = nil) {
        guard isOpen else { done?(); return }
        isOpen = false
        ready = false
        seq += 1
        let s = seq
        confirmID = nil
        leavePerf()
        closeDone = done
        // Hand keyboard focus back immediately: animate in a non-key window.
        animWindow.setFrame(panel.frame, display: false)
        animWindow.alphaValue = 1
        animWindow.contentView = island
        animWindow.orderFrontRegardless()
        panel.orderOut(nil)
        if returnFocus { handFocusBack() }
        debugSpaces("hide")
        if reduceMotion {
            fadeContent(in: false, duration: 0.08)
            closeTarget = notchShape
            island.go(closeTarget!, instant: true)
            return
        }
        fadeContent(in: false, duration: 0.12)
        after(0.07) { [weak self] in
            guard let self, self.seq == s else { return }
            self.island.go(Shape3(w: self.panelWidth + 30, h: self.notchShape.h + 6, r: 15), w: (300, 24), h: (420, 30), r: (420, 30))
            self.after(0.15) { [weak self] in
                guard let self, self.seq == s else { return }
                let t = self.notchShape
                self.closeTarget = t
                self.island.go(t, w: (380, 20), h: (420, 26), r: (420, 26))
                if !self.notch.hardware {
                    NSAnimationContext.runAnimationGroup { $0.duration = 0.25 * SLOW; self.animWindow.animator().alphaValue = 0 }
                }
            }
        }
    }

    private var closeDone: (() -> Void)?
    /// The shape the closing island springs to (settled() compares against it).
    private var closeTarget: Shape3?

    /// Give activation back explicitly while we still hold it. Otherwise
    /// macOS picks the next app itself, which may only have windows on
    /// another Space, and switches the user to that desktop.
    private func handFocusBack() {
        guard NSApp.isActive else { return } // the user already went elsewhere
        let target = Self.hasWindowOnActiveSpace(pid: prevPID)
            ? NSRunningApplication(processIdentifier: prevPID)
            // Finder owns the desktop on every Space, so this never switches.
            : NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.finder").first
        target?.activate()
    }

    /// Whether `pid` has a normal on-screen window on the current Space(s).
    static func hasWindowOnActiveSpace(pid: pid_t) -> Bool {
        guard pid > 0, pid != getpid(),
              let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]
        else { return false }
        return list.contains { w in
            (w[kCGWindowOwnerPID as String] as? pid_t) == pid && (w[kCGWindowLayer as String] as? Int) == 0
        }
    }

    /// TOURBILLON_DEBUG_SPACES=1: log the panel's Space/key state.
    private let debugSpacesOn = ProcessInfo.processInfo.environment["TOURBILLON_DEBUG_SPACES"] == "1"
    private func debugSpaces(_ tag: String) {
        guard debugSpacesOn else { return }
        NSLog("tourbillon: [spaces] \(tag) open=\(isOpen) visible=\(panel.isVisible) onActiveSpace=\(panel.isOnActiveSpace) key=\(panel.isKeyWindow) appActive=\(NSApp.isActive) front=\(NSWorkspace.shared.frontmostApplication?.localizedName ?? "-") prev=\(prevPID) screen=\(panel.screen?.frame ?? .zero)")
    }

    private func settled() {
        guard !isOpen, animWindow.isVisible else { return }
        let c = island.current, n = closeTarget ?? notchShape
        if abs(c.w - n.w) < 0.5 && abs(c.h - n.h) < 0.5 {
            shoulders?.suspend(false)
            animWindow.orderOut(nil)
            let d = closeDone
            closeDone = nil
            d?()
        }
    }

    private func fadeContent(in fadeIn: Bool, duration: Double) {
        NSAnimationContext.runAnimationGroup { ctx in
            ctx.duration = duration * SLOW
            ctx.timingFunction = CAMediaTimingFunction(name: .easeOut)
            content.animator().alphaValue = fadeIn ? 1 : 0
        }
        if fadeIn && !reduceMotion, let layer = content.layer {
            let a = CASpringAnimation(keyPath: "transform.translation.y")
            a.fromValue = -6
            a.toValue = 0
            a.stiffness = 300
            a.damping = 20
            a.duration = 0.3
            a.speed = Float(1 / SLOW)
            layer.add(a, forKey: "drop")
        }
    }

    private func fit() {
        guard isOpen, ready else { return }
        if abs(island.current.w - panelWidth) > 0.5 || abs(island.panelWidth - panelWidth) > 0.5 {
            island.panelWidth = panelWidth
            layoutContent()
            island.go(panelShape, w: (320, 24), h: (320, 24), instant: reduceMotion)
        } else {
            island.goHeight(contentHeight, k: (320, 24), instant: reduceMotion)
        }
    }

    private func after(_ t: Double, _ f: @escaping () -> Void) {
        DispatchQueue.main.asyncAfter(deadline: .now() + t * SLOW, execute: f)
    }

    func windowDidResignKey(_ notification: Notification) {
        // Ignore the brief focus blip right after opening (e.g. from the menu bar menu).
        guard isOpen, Date().timeIntervalSince(openedAt) > 0.3 else {
            if isOpen { DispatchQueue.main.async { [weak self] in
                guard let self, self.isOpen else { return }
                self.panel.makeKey(); self.panel.makeFirstResponder(self.mode == .perf ? self.perfView : self.field)
            } }
            return
        }
        hide()
    }
    private var openedAt = Date.distantPast

    // MARK: - state

    func setMode(_ m: Mode) {
        let wasPerf = mode == .perf
        mode = m
        query = ""
        field.stringValue = ""
        confirmID = nil
        if m == .perf {
            enterPerf(fromLauncher: perfFromLauncher)
            panel.makeFirstResponder(perfView)
        } else if wasPerf {
            leavePerf()
            panel.makeFirstResponder(field)
        }
        panelWidth = m == .perf ? max(PerfPanelView.width, launcherWidth) : launcherWidth
        selectFirst()
        refresh()
    }

    /// ⌥P pauses only while the panel is up; leaving it resumes the readout.
    private func leavePerf() {
        if PerfModel.shared.paused { PerfModel.shared.togglePause() }
        PerfModel.shared.use("panel", false)
    }

    private func enterPerf(fromLauncher: Bool) {
        perfFromLauncher = fromLauncher
        perfView.config = PerfModel.shared.config
        perfView.reset()
        PerfModel.shared.use("panel", true)
    }

    private func selectFirst() { list.selected = 0; list.scroll = 0 }

    func refresh(fit doFit: Bool = true) {
        switch mode {
        case .search:
            let r = Core.query(query)
            rows = r.rows
            completion = r.completion
            list.items = rows.map(item(for:))
        case .clip:
            clips = Core.clips(query)
            completion = nil
            list.items = clips.map(item(for:))
        case .snap:
            snaps = Core.snaps(query)
            completion = nil
            list.items = snaps.map { ListItem(icon: .snap($0.id), title: $0.title, keys: $0.keys ?? []) }
        case .perf:
            completion = nil
            list.items = []
        }
        if list.selected >= list.items.count { list.selected = max(0, list.items.count - 1) }
        modeLabel.stringValue = mode == .clip ? "clipboard ›" : mode == .snap ? "snapping ›" : ""
        updateGhost()
        layoutContent()
        list.needsDisplay = true
        if doFit { fit() }
    }

    private func updateGhost() {
        guard mode == .search, let c = completion, !query.isEmpty,
              c.lowercased().hasPrefix(query.lowercased()), c.count > query.count else {
            ghost.stringValue = ""
            return
        }
        let s = NSMutableAttributedString(string: query, attributes: [.foregroundColor: NSColor.clear, .font: NSFont.systemFont(ofSize: 13)])
        s.append(NSAttributedString(string: String(c.dropFirst(query.count)), attributes: [.foregroundColor: Theme.text3, .font: NSFont.systemFont(ofSize: 13)]))
        ghost.attributedStringValue = s
    }

    private func item(for r: Row) -> ListItem {
        var it = ListItem(icon: .glyph("?"), title: r.title)
        if let h = r.highlight, h.count == 2 { it.highlight = h[0]..<h[1] }
        it.keys = r.keys ?? []
        switch r.kind {
        case "app": it.icon = .app(r.path ?? "")
        case "system": it.icon = .symbol(systemSymbol(r.id))
        case "url": it.icon = .symbol("globe")
        case "math": it.icon = .glyph("=")
        case "web": it.icon = .browser
        case "command":
            it.icon = .symbol(r.id == "cmd:clip" ? "doc.on.clipboard" : r.id == "cmd:snap" ? "rectangle.split.2x1"
                              : r.id == "cmd:perf" ? "gauge.with.dots.needle.33percent" : "gearshape")
        case "snap": it.icon = .snap(r.id)
        default: break
        }
        if confirmID == r.id { it.hint = "Press ↩ again to confirm"; it.keys = [] }
        return it
    }

    private func systemSymbol(_ id: String) -> String {
        switch id {
        case "sys:sleep": return "moon.fill"
        case "sys:shutdown": return "power"
        case "sys:restart": return "arrow.clockwise"
        case "sys:logout": return "rectangle.portrait.and.arrow.right"
        case "sys:emptytrash": return "trash"
        case "sys:ejectalldisks": return "eject.fill"
        case "sys:sleepalldisplays": return "display"
        case "sys:quit": return "xmark"
        default: return "command"
        }
    }

    private func item(for c: ClipRow) -> ListItem {
        var it = ListItem(icon: .symbol("doc.text"), title: c.title)
        switch c.kind {
        case "url": it.icon = .symbol("link")
        case "image": it.icon = .image(c.id)
        case "files": it.icon = .app(c.path ?? "")
        case "color": it.icon = .color(NSColor(hex: c.color ?? "") ?? .gray)
        default: break
        }
        it.hint = ago(c.time)
        return it
    }

    private func ago(_ t: UInt64) -> String {
        let d = Date().timeIntervalSince1970 - Double(t)
        if d < 60 { return "now" }
        if d < 3600 { return "\(Int(d / 60))m" }
        if d < 86400 { return "\(Int(d / 3600))h" }
        return "\(Int(d / 86400))d"
    }

    // MARK: - input

    func controlTextDidChange(_ obj: Notification) {
        query = field.stringValue
        confirmID = nil
        selectFirst()
        refresh()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy sel: Selector) -> Bool {
        let n = list.items.count
        switch sel {
        case #selector(NSResponder.moveDown(_:)):
            if n > 0 { list.selected = (list.selected + 1) % n; confirmID = nil; refreshItemsOnly() }
            return true
        case #selector(NSResponder.moveUp(_:)):
            if n > 0 { list.selected = (list.selected - 1 + n) % n; confirmID = nil; refreshItemsOnly() }
            return true
        case #selector(NSResponder.insertTab(_:)):
            if mode == .search, let c = completion, !ghost.stringValue.isEmpty {
                field.stringValue = c
                textView.string = c
                textView.setSelectedRange(NSRange(location: (c as NSString).length, length: 0))
                query = c
                selectFirst()
                refresh()
            }
            return true
        case #selector(NSResponder.insertBacktab(_:)):
            return true
        case #selector(NSResponder.cancelOperation(_:)):
            escape()
            return true
        case #selector(NSResponder.insertNewline(_:)):
            if NSApp.currentEvent?.modifierFlags.contains(.command) == true { webSearch(query) } else { activate(list.selected) }
            return true
        case #selector(NSResponder.deleteBackward(_:)):
            if field.stringValue.isEmpty && mode != .search { setMode(.search); return true }
            return false
        default:
            return false
        }
    }

    private func refreshItemsOnly() {
        if mode == .search { list.items = rows.map(item(for:)) }
    }

    private func escape() {
        if !query.isEmpty {
            query = ""
            field.stringValue = ""
            confirmID = nil
            selectFirst()
            refresh()
        } else if mode != .search {
            setMode(.search)
        } else {
            hide()
        }
    }

    private func keyEquivalent(_ e: NSEvent) -> Bool {
        let f = e.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if f == .command && e.charactersIgnoringModifiers == "," { openSettingsFromPanel(nil); return true }
        if f == [.command, .shift] && e.charactersIgnoringModifiers?.lowercased() == "v" { setMode(.clip); return true }
        if f == .command && (e.keyCode == 36 || e.keyCode == 76) { webSearch(query); return true }
        if f == .command && e.keyCode == 51 && mode == .clip, list.selected < clips.count {
            Core.clipDelete(clips[list.selected].id); refresh(); return true
        }
        if f == .command && e.charactersIgnoringModifiers == "w" { hide(); return true }
        return false
    }

    @objc private func gearClicked() { openSettingsFromPanel(nil) }

    private func openSettingsFromPanel(_ tab: String?) {
        hide(returnFocus: false)
        openSettings?(tab)
    }

    // MARK: - actions

    private func activate(_ i: Int) {
        switch mode {
        case .clip:
            guard i < clips.count else { return }
            let id = clips[i].id
            guard Core.clipCopy(id) else { NSSound.beep(); return }
            hide()
            // The previous app got keyboard focus back when the panel hid.
            if AXIsProcessTrusted() { after(0.06) { Core.postPaste() } }
        case .perf:
            return
        case .snap:
            guard i < snaps.count else { return }
            let id = snaps[i].id
            hide()
            run(id)
        case .search:
            guard i < rows.count else { return }
            let r = rows[i]
            let id = r.id
            if id.hasPrefix("url:") { hide(); openURL(String(id.dropFirst(4))); return }
            if id.hasPrefix("web:") { let t = String(id.dropFirst(4)); if !t.isEmpty { hide(); webOpen(t) }; return }
            if id == "cmd:clip" { setMode(.clip); return }
            if id == "cmd:snap" { setMode(.snap); return }
            if id == "cmd:perf" { perfFromLauncher = true; setMode(.perf); return }
            if id == "cmd:settings" { openSettingsFromPanel(nil); return }
            if id.hasPrefix("sys:") && Core.needsConfirmation(id) && confirmID != id {
                confirmID = id
                refreshItemsOnly()
                return
            }
            hide()
            run(id)
        }
    }

    private func run(_ id: String) {
        let r = Core.activate(id, pid: prevPID)
        if !r.ok {
            NSLog("tourbillon: \(id): \(r.message ?? "failed")")
            NSSound.beep()
        }
    }

    private func webSearch(_ q: String) {
        var t = q.trimmingCharacters(in: .whitespaces)
        if t.hasPrefix("?") { t = String(t.dropFirst()).trimmingCharacters(in: .whitespaces) }
        guard !t.isEmpty, mode == .search else { return }
        hide()
        webOpen(t)
    }

    private func webOpen(_ term: String) {
        let tmpl = config?.launcher.search_url ?? "https://www.google.com/search?q=%s"
        var allowed = CharacterSet.urlQueryAllowed
        allowed.remove(charactersIn: "&+=?#")
        let enc = term.addingPercentEncoding(withAllowedCharacters: allowed) ?? term
        openURL(tmpl.replacingOccurrences(of: "%s", with: enc))
    }

    private func openURL(_ s: String) {
        guard let url = URL(string: s) else { NSSound.beep(); return }
        let bid = config?.launcher.browser ?? ""
        if !bid.isEmpty, let app = NSWorkspace.shared.urlForApplication(withBundleIdentifier: bid) {
            let c = NSWorkspace.OpenConfiguration()
            c.activates = true
            NSWorkspace.shared.open([url], withApplicationAt: app, configuration: c)
        } else {
            NSWorkspace.shared.open(url)
        }
    }
}

extension NSColor {
    convenience init?(hex: String) {
        var s = hex
        if s.hasPrefix("#") { s.removeFirst() }
        guard s.count == 6 || s.count == 8, let v = UInt64(s, radix: 16) else { return nil }
        let r, g, b, a: CGFloat
        if s.count == 8 {
            r = CGFloat((v >> 24) & 255) / 255; g = CGFloat((v >> 16) & 255) / 255
            b = CGFloat((v >> 8) & 255) / 255; a = CGFloat(v & 255) / 255
        } else {
            r = CGFloat((v >> 16) & 255) / 255; g = CGFloat((v >> 8) & 255) / 255
            b = CGFloat(v & 255) / 255; a = 1
        }
        self.init(srgbRed: r, green: g, blue: b, alpha: a)
    }
}
