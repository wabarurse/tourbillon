// Performance monitor: live samples from the Rust sampler (src/perf) and
// the island's Performance panel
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

/// Samples only while someone shows the numbers (the "panel"), once a
/// second, and reads only what it needs (extras and processes only when
/// enabled).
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
    /// 8 clocks + bandwidth.
    var needs: UInt32 {
        let panel = users.contains("panel")
        var n: UInt32 = 0
        if panel { n |= 1 }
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
