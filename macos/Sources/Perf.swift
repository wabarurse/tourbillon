// Performance monitor: live samples from the Rust sampler (src/perf), the
// readout chips beside the notch and the island's Performance panel
// (final.html option E: tabs CPU · GPU · Memory · Power, one page at a time,
// a big number and an always-on 60 s graph). Black / white / grey; one
// optional accent for hot (≥ 80 °C) or high load (≥ 90 %).
import AppKit

// MARK: - samples (mirror of perf::Sample)

// Plain numbers are optional too: a non-finite value (sanitised to 0 in Rust)
// must never make a whole sample fail to decode.
struct PerfCore: Decodable { var id: String; var cluster: Int; var usage: Double?; var ghz: Double?; var temp: Double?; var watts: Double? }
struct PerfCluster: Decodable {
    var id: String; var name: String; var label: String; var usage: Double?
    var ghz: Double?; var ghz_min: Double?; var ghz_max: Double?; var temp: Double?; var watts: Double?; var cores: [Int]
}
struct PerfGpu: Decodable { var usage: Double?; var ghz: Double?; var ghz_max: Double?; var watts: Double?; var cores: UInt32?; var temp: Double? }
struct PerfMem: Decodable { var total: UInt64; var used: UInt64; var compressed: UInt64; var swap: UInt64; var bandwidth: Double? }
struct PerfPower: Decodable { var cpu: Double?; var gpu: Double?; var ane: Double?; var dram: Double?; var package: Double?; var system: Double? }
struct PerfProc: Decodable { var pid: Int32; var name: String; var cpu: Double? }
struct PerfExtra: Decodable { var thermal: String?; var fans: [Double]; var load: [Double]?; var procs: [PerfProc] }
struct PerfSample: Decodable {
    var seq: UInt64; var time: Double?; var dt: Double?; var cpu: Double?
    var temp_max: Double?; var temp_avg: Double?; var hottest: String?
    var clusters: [PerfCluster]; var cores: [PerfCore]
    var gpu: PerfGpu; var mem: PerfMem; var power: PerfPower; var extra: PerfExtra

    var memFrac: Double { mem.total > 0 ? Double(mem.used) / Double(mem.total) : 0 }
}

/// GiB, shown as "GB" like Activity Monitor.
func gb(_ b: UInt64) -> Double { Double(b) / 1_073_741_824 }

// MARK: - sampling lifecycle

/// Samples only while someone shows the numbers ("panel", "shoulders"), once
/// a second, and reads only what they need (temperatures when the panel or a
/// "max °C" chip shows, extras only in the panel).
final class PerfModel {
    static let shared = PerfModel()
    private(set) var history: [PerfSample] = []
    var latest: PerfSample? { history.last }
    private(set) var paused = false
    private var users = Set<String>()
    private var timer: Timer?
    private var lastSeq: UInt64 = 0
    private var startedNeeds: UInt32?
    private var observers: [UUID: () -> Void] = [:]
    var config = PerfConfig.defaults { didSet { if config != oldValue { restartIfNeeded() } } }

    /// Bits for `tb_perf_start`: 1 temperatures, 2 extras, 4 processes,
    /// 8 clocks + bandwidth (the panel only; the default chips need none).
    var needs: UInt32 {
        let panel = users.contains("panel")
        let tempChip = users.contains("shoulders") && (config.left == "temp" || config.right == "temp")
        var n: UInt32 = 0
        if panel || tempChip { n |= 1 }
        if panel && !config.extras.isEmpty { n |= 2 }
        if panel && config.extras.contains("procs") { n |= 4 }
        if panel { n |= 8 }
        return n
    }

    @discardableResult
    func observe(_ f: @escaping () -> Void) -> UUID {
        let id = UUID()
        observers[id] = f
        return id
    }
    func unobserve(_ id: UUID?) { if let id { observers[id] = nil } }

    func use(_ who: String, _ on: Bool) {
        let before = !users.isEmpty
        if on { users.insert(who) } else { users.remove(who) }
        let after = !users.isEmpty
        if after && !before { start() } else if !after && before { stop() } else { restartIfNeeded() }
    }

    func togglePause() {
        paused.toggle()
        if paused { stop() } else if !users.isEmpty { start() }
        notify()
    }

    /// Pass changed needs on (cheap: the sampler keeps running).
    private func restartIfNeeded() {
        guard !users.isEmpty, !paused, startedNeeds != needs else { return }
        startedNeeds = needs
        Core.perfStart(intervalMs: 1000, needs: needs)
    }

    private func start() {
        guard !paused else { return }
        startedNeeds = needs
        Core.perfStart(intervalMs: 1000, needs: needs)
        // Keep the graph across pause/resume and short stops; drop it only
        // after a gap longer than the 60 s it shows.
        if let t = latest?.time, Date().timeIntervalSince1970 - t > 60 { history.removeAll() }
        if history.isEmpty { history = Core.perfHistory() }
        lastSeq = latest?.seq ?? 0
        timer?.invalidate()
        // Cheap poll of the sample counter; JSON only when it changed.
        let t = Timer(timeInterval: 0.5, repeats: true) { [weak self] _ in self?.poll() }
        t.tolerance = 0.2
        RunLoop.main.add(t, forMode: .common)
        timer = t
        notify()
    }

    private func stop() {
        Core.perfStop()
        startedNeeds = nil
        timer?.invalidate()
        timer = nil
    }

    private func poll() {
        let seq = Core.perfSeq()
        guard seq != 0, seq != lastSeq, let s = Core.perfLatest(), s.seq != lastSeq else { return }
        lastSeq = s.seq
        history.append(s)
        if history.count > 60 { history.removeFirst(history.count - 60) }
        notify()
    }

    private func notify() { for f in observers.values { f() } }
}

// MARK: - text styles (the mockup's .lb / .n / .u / .s2)

enum PStyle {
    static let accent = NSColor(srgbRed: 1, green: 0.624, blue: 0.039, alpha: 1)   // #ff9f0a
    static func lb(_ s: String, size: CGFloat = 9.5, color: NSColor = Theme.text3) -> NSAttributedString {
        NSAttributedString(string: s.uppercased(), attributes: [
            .font: NSFont.systemFont(ofSize: size, weight: .semibold), .foregroundColor: color, .kern: size * 0.09,
        ])
    }
    static func n(_ v: String, _ unit: String = "", size: CGFloat = 12, hot: Bool = false, accent: Bool = false) -> NSAttributedString {
        let a = NSMutableAttributedString(string: v, attributes: [
            .font: NSFont.monospacedDigitSystemFont(ofSize: size, weight: .semibold),
            .foregroundColor: hot && accent ? PStyle.accent : Theme.text,
        ])
        if !unit.isEmpty {
            a.append(NSAttributedString(string: " ", attributes: [.font: NSFont.systemFont(ofSize: size * 0.82 * 0.35)]))
            a.append(NSAttributedString(string: unit, attributes: [
                .font: NSFont.systemFont(ofSize: size * 0.82), .foregroundColor: Theme.text2,
            ]))
        }
        return a
    }
    static func s2(_ s: String, size: CGFloat = 10.5, color: NSColor = Theme.text2) -> NSAttributedString {
        NSAttributedString(string: s, attributes: [.font: NSFont.monospacedDigitSystemFont(ofSize: size, weight: .regular), .foregroundColor: color])
    }
    static func join(_ parts: [NSAttributedString], gap: String = " ") -> NSAttributedString {
        let m = NSMutableAttributedString()
        for (i, p) in parts.enumerated() {
            if i > 0 { m.append(NSAttributedString(string: gap, attributes: [.font: NSFont.systemFont(ofSize: 9)])) }
            m.append(p)
        }
        return m
    }
}

enum Fmt {
    static func pct(_ v: Double?) -> String { v.map { String(Int(($0 * 100).rounded())) } ?? "—" }
    static func f1(_ v: Double?) -> String { v.map { String(format: "%.1f", $0) } ?? "—" }
    static func f2(_ v: Double?) -> String { v.map { String(format: "%.2f", $0) } ?? "—" }
    static func f3(_ v: Double?) -> String { v.map { String(format: "%.3f", $0) } ?? "—" }
    static func t(_ v: Double?) -> String { v.map { String(Int($0.rounded())) } ?? "—" }
    static func hotT(_ v: Double?) -> Bool { (v ?? 0) >= 80 }
    static func hotL(_ v: Double?) -> Bool { (v ?? 0) >= 0.9 }
}

// MARK: - shoulder chips

/// One readout: "CPU 32 %" in a rounded grey chip.
struct ChipValue {
    var label: String
    var value: String
    var unit: String
    var hot: Bool

    static func of(_ kind: String, _ s: PerfSample?) -> ChipValue? {
        switch kind {
        case "cpu": return ChipValue(label: "CPU", value: Fmt.pct(s?.cpu), unit: "%", hot: Fmt.hotL(s?.cpu))
        case "w": return ChipValue(label: "PWR", value: Fmt.f1(s?.power.package), unit: "W", hot: false)
        case "temp": return ChipValue(label: "MAX", value: Fmt.t(s?.temp_max), unit: "°C", hot: Fmt.hotT(s?.temp_max))
        case "gpu": return ChipValue(label: "GPU", value: Fmt.pct(s?.gpu.usage), unit: "%", hot: Fmt.hotL(s?.gpu.usage))
        case "ram": return ChipValue(label: "MEM", value: Fmt.pct(s?.memFrac), unit: "%", hot: false)
        default: return nil
        }
    }

    func text(accent: Bool) -> NSAttributedString {
        PStyle.join([PStyle.lb(label), PStyle.n(value, unit, size: 12, hot: hot, accent: accent)])
    }
}

final class ChipView: NSView {
    var chip: ChipValue? { didSet { needsDisplay = true } }
    var accent = false
    var onClick: (() -> Void)?
    override var isFlipped: Bool { true }

    /// Width the chip needs for `c` (padding 8 each side).
    static func width(_ c: ChipValue?, accent: Bool) -> CGFloat {
        guard let c else { return 0 }
        return ceil(c.text(accent: accent).size().width) + 16
    }

    override func draw(_ dirty: NSRect) {
        guard let c = chip else { return }
        let t = c.text(accent: accent)
        let sz = t.size()
        let h: CGFloat = 20
        let r = NSRect(x: 0, y: (bounds.height - h) / 2, width: bounds.width, height: h)
        NSColor(white: 1, alpha: 0.10).setFill()
        NSBezierPath(roundedRect: r, xRadius: 7, yRadius: 7).fill()
        t.draw(at: NSPoint(x: 8, y: r.midY - sz.height / 2))
    }

    override func mouseDown(with event: NSEvent) { if let f = onClick { f() } else { super.mouseDown(with: event) } }
    override func resetCursorRects() { if onClick != nil { addCursorRect(bounds, cursor: .pointingHand) } }
}

/// Lays the two chips out beside the notch inside an island-shaped view.
final class ShoulderChips {
    let left = ChipView()
    let right = ChipView()
    static let gap: CGFloat = 12     // notch edge → chip
    static let edge: CGFloat = 14    // chip → island edge

    func install(in v: NSView) {
        for c in [left, right] { c.removeFromSuperview(); v.addSubview(c) }
    }

    /// Chip slot width (rounded up to 8 pt so the island doesn't twitch).
    static func slot(_ cfg: PerfConfig, _ s: PerfSample?) -> CGFloat {
        guard cfg.shoulders else { return 0 }
        let w = max(ChipView.width(ChipValue.of(cfg.left, s), accent: cfg.accent),
                    ChipView.width(ChipValue.of(cfg.right, s), accent: cfg.accent))
        return w > 0 ? ceil(w / 8) * 8 : 0
    }

    /// Closed island width with the chips shown.
    static func closedWidth(notch: CGFloat, slot: CGFloat) -> CGFloat {
        slot > 0 ? notch + 2 * (slot + gap + edge) : notch
    }

    func update(cfg: PerfConfig, sample: PerfSample?, centerX: CGFloat, notchWidth: CGFloat, height: CGFloat) {
        let show = cfg.shoulders
        for (c, kind) in [(left, cfg.left), (right, cfg.right)] {
            c.accent = cfg.accent
            c.chip = show ? ChipValue.of(kind, sample) : nil
            c.isHidden = c.chip == nil
        }
        let lw = ChipView.width(left.chip, accent: cfg.accent)
        let rw = ChipView.width(right.chip, accent: cfg.accent)
        left.frame = NSRect(x: round(centerX - notchWidth / 2 - ShoulderChips.gap - lw), y: 0, width: lw, height: height)
        right.frame = NSRect(x: round(centerX + notchWidth / 2 + ShoulderChips.gap), y: 0, width: rw, height: height)
    }
}

// MARK: - the closed island with chips

final class ShoulderWindow: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }
}

/// The readout beside the notch while the island is closed. Only on a display
/// with a real camera notch, and it samples only while it can actually be
/// seen: displays awake, session active, window not occluded, at least one
/// chip that isn't "Nothing".
final class ShoulderController {
    let window = ShoulderWindow(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    let island = IslandView(content: FlippedView())
    let chips = ShoulderChips()
    let click = ClickCatcher()
    var onOpen: (() -> Void)?
    private var notch = Notch(rect: .zero, radius: 11, hardware: true)
    private var slot: CGFloat = 0
    private var observer: UUID?
    /// True while the launcher island covers the notch (it draws the same chips).
    private(set) var suspended = false
    private var config = PerfConfig.defaults
    private var screensAwake = true
    private var sessionActive = true
    private var occluded = false

    init() {
        window.isOpaque = false
        window.backgroundColor = .clear
        window.hasShadow = false
        window.level = NSWindow.Level(rawValue: NSWindow.Level.mainMenu.rawValue + 2)
        window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        window.isReleasedWhenClosed = false
        window.animationBehavior = .none
        island.shapeLayer.shadowOpacity = 0
        let root = FlippedView()
        root.addSubview(island)
        chips.install(in: root)
        root.addSubview(click)
        window.contentView = root
        click.onClick = { [weak self] in self?.onOpen?() }
        let nc = NotificationCenter.default
        nc.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            self?.slot = -1; self?.refresh()
        }
        nc.addObserver(forName: NSWindow.didChangeOcclusionStateNotification, object: window, queue: .main) { [weak self] _ in
            guard let self, self.window.isVisible else { return }
            self.occluded = !self.window.occlusionState.contains(.visible)
            self.updateSampling()
        }
        let ws = NSWorkspace.shared.notificationCenter
        let flags: [(Notification.Name, (ShoulderController) -> Void)] = [
            (NSWorkspace.screensDidSleepNotification, { $0.screensAwake = false }),
            (NSWorkspace.screensDidWakeNotification, { $0.screensAwake = true }),
            (NSWorkspace.sessionDidResignActiveNotification, { $0.sessionActive = false }),
            (NSWorkspace.sessionDidBecomeActiveNotification, { $0.sessionActive = true }),
        ]
        for (name, f) in flags {
            ws.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                guard let self else { return }
                f(self)
                self.refresh()
            }
        }
    }

    /// The display with a hardware notch, if any (no fake pill elsewhere).
    static func screen() -> NSScreen? {
        NSScreen.screens.first { Notch.of($0).hardware }
    }

    private var hasChip: Bool { config.left != "none" || config.right != "none" }

    /// Whether the readout is on and has somewhere to be (ignores sleep/occlusion).
    var enabled: Bool { config.shoulders && hasChip && ShoulderController.screen() != nil }

    func apply(_ cfg: PerfConfig) {
        config = cfg
        PerfModel.shared.config = cfg
        if observer == nil {
            observer = PerfModel.shared.observe { [weak self] in self?.refresh() }
        }
        slot = -1
        refresh()
    }

    /// Closed shape for the launcher (wider while the readout shows).
    func closedShape(for n: Notch) -> Shape3 {
        guard enabled, n.hardware, let s = ShoulderController.screen(), Notch.of(s).rect == n.rect else {
            return Shape3(w: n.rect.width, h: n.rect.height, r: n.radius)
        }
        let w = ShoulderChips.closedWidth(notch: n.rect.width, slot: max(slot, ShoulderChips.slot(config, PerfModel.shared.latest)))
        return Shape3(w: w, h: n.rect.height, r: n.radius)
    }

    func suspend(_ on: Bool) {
        suspended = on
        refresh()
    }

    /// Sample for the chips only while they can be seen (on the island
    /// while suspended, else in this window).
    private func updateSampling() {
        let seen = enabled && screensAwake && sessionActive && (suspended || (window.isVisible && !occluded))
        PerfModel.shared.use("shoulders", seen)
    }

    func refresh() {
        defer { updateSampling() }
        guard enabled, screensAwake, sessionActive, !suspended, let screen = ShoulderController.screen() else {
            window.orderOut(nil)
            return
        }
        let n = Notch.of(screen)
        let want = ShoulderChips.slot(config, PerfModel.shared.latest)
        // Grow at once, shrink only when 12+ pt narrower (as in the mockup).
        if n.rect != notch.rect || want > slot || want < slot - 12 {
            notch = n
            slot = want
            let w = ShoulderChips.closedWidth(notch: n.rect.width, slot: slot)
            let full = w + 2 * IslandView.shoulder
            let frame = NSRect(x: round(n.rect.midX - full / 2), y: screen.frame.maxY - n.rect.height, width: full, height: n.rect.height)
            window.setFrame(frame, display: false)
            window.contentView?.frame = NSRect(origin: .zero, size: frame.size)
            island.frame = NSRect(origin: .zero, size: frame.size)
            island.panelWidth = w
            island.jump(to: Shape3(w: w, h: n.rect.height, r: n.radius))
            click.frame = NSRect(x: IslandView.shoulder, y: 0, width: w, height: n.rect.height)
        }
        let cx = window.frame.width / 2
        chips.update(cfg: config, sample: PerfModel.shared.latest, centerX: cx, notchWidth: notch.rect.width, height: notch.rect.height)
        if !window.isVisible {
            occluded = false   // until the occlusion notification says otherwise
            window.orderFrontRegardless()
        }
    }
}

/// Transparent view that turns a click into an action (the closed readout).
final class ClickCatcher: NSView {
    var onClick: (() -> Void)?
    override func mouseDown(with event: NSEvent) { onClick?() }
    override func resetCursorRects() { addCursorRect(bounds, cursor: .pointingHand) }
}
