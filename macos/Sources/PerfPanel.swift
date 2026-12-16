// The island's Performance panel (final.html option E). Drawn by hand in one
// flipped view: tab bar with live numbers and page dots, a big number, the
// page's items and the always-on 60 s graph of the selected item. No footer:
// the keys (←→ page, ↑↓ item, ⏎/⇥ graph metric, ⌥P pause, Esc) are not shown.
import AppKit

private let PAGES: [(String, String)] = [("cpu", "CPU"), ("gpu", "GPU"), ("mem", "Memory"), ("power", "Power")]
private let RAILS: [(String, String, CGFloat)] = [("CPU", "cpu", 0.85), ("GPU", "gpu", 0.5), ("ANE", "ane", 0.3), ("DRAM", "dram", 0.16)]
private let LEVELS = ["Nominal", "Fair", "Serious", "Critical"]

/// One graph metric of an item: its series over the history and formatting.
struct GraphTab {
    var name: String
    var values: [Double?]
    var max: Double
    var min: Double = 0
    var fmt: (Double) -> String
}

final class PerfPanelView: NSView {
    static let width: CGFloat = 500

    var page = "cpu"
    var sel = "cpu"
    var met = 0
    private var metKey: String?
    var config = PerfConfig.defaults { didSet { needsDisplay = true } }
    var onHeightChange: (() -> Void)?
    var onEscape: (() -> Void)?

    private var regions: [(NSRect, Hit)] = []
    private var graphRect: NSRect = .zero
    private var mouse: NSPoint?
    private var tracking: NSTrackingArea?
    private(set) var contentHeight: CGFloat = 320

    enum Hit { case page(String), item(String), seg(Int), tip(String) }

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }

    private var model: PerfModel { PerfModel.shared }
    private var s: PerfSample? { model.latest }
    private var hist: [PerfSample] { model.history }
    private var accent: Bool { config.accent }

    // MARK: items

    func pages() -> [String] { PAGES.map(\.0) }

    func items(_ p: String? = nil) -> [String] {
        let base: [String]
        switch p ?? page {
        case "cpu":
            let cl = (s?.clusters.indices).map { $0.map { "cluster:\($0)" } } ?? []
            let co = (s?.cores.indices).map { $0.map { "core:\($0)" } } ?? []
            base = ["cpu"] + cl + co
        case "gpu": base = ["gpu:0", "gpu:1", "power:2"]
        case "mem": base = ["mem:0", "mem:1", "mem:2", "mem:3"]
        default: base = ["power:0", "power:1", "power:2", "power:3", "power:4"]
        }
        return base + extras().map(\.key)
    }

    func setPage(_ p: String) {
        page = p
        sel = items().first ?? p
        met = 0
        metKey = nil
        changed()
    }

    private func changed() {
        needsDisplay = true
        let h = measure()
        if abs(h - contentHeight) > 0.5 { contentHeight = h; onHeightChange?() }
    }

    func reset() {
        page = "cpu"; sel = "cpu"; met = 0; metKey = nil
        contentHeight = measure()
    }

    func refresh() { changed() }

    // MARK: keys

    /// Returns true when handled.
    func handleKey(_ e: NSEvent) -> Bool {
        let f = e.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if f.contains(.option) && e.keyCode == 35 { model.togglePause(); needsDisplay = true; return true }   // ⌥P
        let pg = pages()
        let its = items()
        switch e.keyCode {
        case 53: onEscape?(); return true                                                    // Esc
        case 123, 124:                                                                        // ← →
            let i = pg.firstIndex(of: page) ?? 0
            setPage(pg[(i + (e.keyCode == 124 ? 1 : -1) + pg.count) % pg.count]); return true
        case 125, 126:                                                                        // ↓ ↑
            let i = its.firstIndex(of: sel) ?? 0
            let j = max(0, min(its.count - 1, i + (e.keyCode == 125 ? 1 : -1)))
            select(its[j]); return true
        case 36, 76, 49:                                                                      // ⏎ space
            cycleMetric(1); return true
        case 48:                                                                              // ⇥ / ⇧⇥
            cycleMetric(f.contains(.shift) ? -1 : 1); return true
        default: return false
        }
    }

    override func keyDown(with event: NSEvent) { if !handleKey(event) { super.keyDown(with: event) } }

    private func cycleMetric(_ d: Int) {
        let n = max(1, graph(for: sel).tabs.count)
        met = ((met + d) % n + n) % n
        metKey = sel
        changed()
    }

    private func select(_ k: String) {
        sel = k
        metKey = nil
        changed()
    }

    // MARK: mouse

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let t = tracking { removeTrackingArea(t) }
        let t = NSTrackingArea(rect: bounds, options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self)
        addTrackingArea(t)
        tracking = t
    }

    override func mouseMoved(with e: NSEvent) { mouse = convert(e.locationInWindow, from: nil); needsDisplay = true }
    override func mouseExited(with e: NSEvent) { mouse = nil; needsDisplay = true }

    override func mouseDown(with e: NSEvent) {
        let p = convert(e.locationInWindow, from: nil)
        window?.makeFirstResponder(self)
        for (r, h) in regions.reversed() where r.contains(p) {
            switch h {
            case .page(let k): setPage(k); return
            case .seg(let i): met = i; metKey = sel; changed(); return
            case .item(let k): select(k); return
            case .tip: continue
            }
        }
    }

    // MARK: graph data

    private func series(_ f: (PerfSample) -> Double?) -> [Double?] { hist.map(f) }

    private func graph(for key: String) -> (title: String, tabs: [GraphTab]) {
        let parts = key.split(separator: ":")
        let r = String(parts.first ?? "")
        let i = parts.count > 1 ? Int(parts[1]) ?? 0 : 0
        let usage = { (n: String, v: [Double?]) in GraphTab(name: n, values: v, max: 1, fmt: { String(format: "%.1f %%", $0 * 100) }) }
        let temp = { (n: String, v: [Double?]) in GraphTab(name: n, values: v, max: 100, min: 30, fmt: { String(format: "%.1f °C", $0) }) }
        let ghz = { (v: [Double?], mx: Double?, mn: Double?) in
            GraphTab(name: "GHz", values: v, max: mx ?? 5, min: max(0, (mn ?? 1) - 0.2), fmt: { String(format: "%.3f GHz", $0) })
        }
        let watts = { (n: String, v: [Double?], mx: Double) in GraphTab(name: n, values: v, max: mx, fmt: { String(format: "%.2f W", $0) }) }
        switch r {
        case "cpu":
            return ("CPU total", [usage("Usage", series { $0.cpu }), temp("Max °C", series { $0.temp_max })].filter(hasData))
        case "core":
            guard let c = s?.cores[safe: i], let cl = s?.clusters[safe: c.cluster] else { return ("", []) }
            let kind = cl.name.split(separator: " ").first.map(String.init) ?? cl.name
            return ("\(c.id) · \(kind) core", [usage("Usage", series { $0.cores[safe: i]?.usage }),
                                                ghz(series { $0.cores[safe: i]?.ghz }, cl.ghz_max, cl.ghz_min),
                                                temp("°C", series { $0.cores[safe: i]?.temp })].filter(hasData))
        case "cluster":
            guard let cl = s?.clusters[safe: i] else { return ("", []) }
            return ("\(cl.name) cluster", [usage("Avg usage", series { $0.clusters[safe: i]?.usage }),
                                            ghz(series { $0.clusters[safe: i]?.ghz }, cl.ghz_max, cl.ghz_min),
                                            temp("Max °C", series { $0.clusters[safe: i]?.temp })].filter(hasData))
        case "gpu":
            return ("GPU", [usage("Usage", series { $0.gpu.usage }),
                            GraphTab(name: "GHz", values: series { $0.gpu.ghz }, max: s?.gpu.ghz_max ?? 1.6, min: 0.3, fmt: { String(format: "%.3f GHz", $0) })])
        case "mem":
            let total = gb(s?.mem.total ?? 0)
            return ("Memory", [
                GraphTab(name: "Used", values: series { gb($0.mem.used) }, max: total, fmt: { String(format: "%.1f GB", $0) }),
                GraphTab(name: "Bandwidth", values: series { $0.mem.bandwidth }, max: 140, fmt: { String(format: "%.1f GB/s", $0) }),
                GraphTab(name: "Compressed", values: series { gb($0.mem.compressed) }, max: 8, fmt: { String(format: "%.2f GB", $0) }),
                GraphTab(name: "Swap", values: series { gb($0.mem.swap) }, max: 3, fmt: { String(format: "%.2f GB", $0) }),
            ])
        case "power":
            return ("Power", [watts("Package", series { $0.power.package }, 45), watts("CPU", series { $0.power.cpu }, 40),
                              watts("GPU", series { $0.power.gpu }, 15), watts("ANE", series { $0.power.ane }, 3),
                              watts("DRAM", series { $0.power.dram }, 6)])
        case "thermal":
            return ("Thermal pressure", [GraphTab(name: "Level", values: series { p in p.extra.thermal.flatMap { LEVELS.firstIndex(of: $0) }.map(Double.init) },
                                                  max: 3, fmt: { LEVELS[max(0, min(3, Int($0.rounded())))] })])
        case "fan":
            return ("Fans", [GraphTab(name: "RPM", values: series { $0.extra.fans.first }, max: 6000, fmt: { "\(Int($0.rounded())) rpm" })])
        case "load":
            return ("Load average", [GraphTab(name: "1 min", values: series { $0.extra.load?.first }, max: 20, fmt: { String(format: "%.2f", $0) })])
        default:
            return ("Top processes", [])
        }
    }

    private func hasData(_ t: GraphTab) -> Bool { t.values.contains { $0 != nil } }

    // MARK: extras

    private func extras() -> [(key: String, label: String, value: NSAttributedString, tip: String)] {
        guard let s else { return [] }
        var out: [(String, String, NSAttributedString, String)] = []
        let on = Set(config.extras)
        if on.contains("thermal"), let t = s.extra.thermal {
            out.append(("thermal", "Thermal", PStyle.n(t, hot: t != "Nominal", accent: accent), "ProcessInfo thermal state = \(t.lowercased())"))
        }
        if on.contains("fan"), !s.extra.fans.isEmpty {
            out.append(("fan", "Fans", PStyle.n(s.extra.fans.map { Fmt.t($0) }.joined(separator: " · "), "rpm"),
                        s.extra.fans.enumerated().map { "fan \($0.offset + 1) \(Fmt.t($0.element)) rpm" }.joined(separator: " · ")))
        }
        if on.contains("load"), let l = s.extra.load {
            out.append(("load", "Load avg", PStyle.n(l.map { Fmt.f2($0) }.joined(separator: "  ")), "1 / 5 / 15 min"))
        }
        if on.contains("procs"), let t = s.extra.procs.first {
            out.append(("procs", "Top process", PStyle.join([PStyle.s2(t.name), PStyle.n(Fmt.f1(t.cpu), "%")]),
                        "⏎ for the top 5 by CPU (your own processes; root-owned ones need sudo)"))
        }
        return out
    }

    // MARK: layout + drawing

    private let padX: CGFloat = 16

    /// Height of the content for the current page (also lays out regions).
    func measure() -> CGFloat { layout(draw: false) }

    override func draw(_ dirty: NSRect) { _ = layout(draw: true) }

    // Tooltip text under the mouse, collected during layout.
    private var tipText: String?

    @discardableResult
    private func layout(draw: Bool) -> CGFloat {
        regions.removeAll()
        let W = PerfPanelView.width
        var y: CGFloat = 0
        func put(_ a: NSAttributedString, _ x: CGFloat, _ yy: CGFloat) { if draw { a.draw(at: NSPoint(x: x, y: yy)) } }
        func fill(_ r: NSRect, _ c: NSColor, radius: CGFloat = 0) {
            guard draw else { return }
            c.setFill()
            if radius > 0 { NSBezierPath(roundedRect: r, xRadius: radius, yRadius: radius).fill() } else { r.fill() }
        }
        func tip(_ r: NSRect, _ t: String) { regions.append((r, .tip(t))) }

        // Tab bar: tabs with live numbers, dots on the right.
        let tv: [String: NSAttributedString] = [
            "cpu": PStyle.n(Fmt.pct(s?.cpu), "%", size: 12.5),
            "gpu": PStyle.n(Fmt.pct(s?.gpu.usage), "%", size: 12.5),
            "mem": PStyle.n(Fmt.pct(s?.memFrac), "%", size: 12.5),
            "power": PStyle.n(Fmt.f1(s?.power.package), "W", size: 12.5),
        ]
        var x: CGFloat = 14
        let tabTop: CGFloat = 6, tabH: CGFloat = 26
        for (k, name) in PAGES {
            let t = PStyle.join([PStyle.lb(name), tv[k] ?? NSAttributedString()])
            let sz = t.size()
            let r = NSRect(x: x, y: tabTop, width: ceil(sz.width) + 18, height: tabH)
            if page == k { fill(r, NSColor(white: 1, alpha: 0.14), radius: 7) }
            else if let m = mouse, r.contains(m) { fill(r, NSColor(white: 1, alpha: 0.06), radius: 7) }
            put(t, r.minX + 9, r.midY - sz.height / 2)
            regions.append((r, .page(k)))
            x = r.maxX + 4
        }
        var dx = W - 14 - CGFloat(PAGES.count) * 10 + 5
        if model.paused {
            let p = PStyle.s2("❚❚ paused", color: Theme.text3)
            put(p, dx - p.size().width - 10, tabTop + tabH / 2 - p.size().height / 2)
        }
        for (k, _) in PAGES {
            let r = NSRect(x: dx, y: tabTop + tabH / 2 - 2.5, width: 5, height: 5)
            if draw { (page == k ? NSColor.white : NSColor(white: 1, alpha: 0.2)).setFill(); NSBezierPath(ovalIn: r).fill() }
            regions.append((r.insetBy(dx: -3, dy: -6), .page(k)))
            dx += 10
        }
        y = tabTop + tabH + 4
        fill(NSRect(x: 0, y: y, width: W, height: 1), NSColor(white: 1, alpha: 0.08))
        y += 1

        // Page.
        let pgTop = y
        y += 8
        guard let s else {
            put(PStyle.s2("sampling…"), padX, y + 8)
            return max(y + 280, pgTop + 280)
        }
        let big: NSAttributedString
        var sub = ""
        switch page {
        case "cpu":
            big = PStyle.n(Fmt.pct(s.cpu), "%", size: 34, hot: Fmt.hotL(s.cpu), accent: accent)
            if s.temp_max != nil { sub = "avg \(Fmt.t(s.temp_avg))° · max \(Fmt.t(s.temp_max))° on \(s.hottest ?? "—")" }
        case "gpu":
            big = PStyle.n(Fmt.pct(s.gpu.usage), "%", size: 34, hot: Fmt.hotL(s.gpu.usage), accent: accent)
            sub = "\(Fmt.f2(s.gpu.ghz)) GHz · \(Fmt.f1(s.gpu.watts)) W"
        case "mem":
            big = PStyle.n(Fmt.pct(s.memFrac), "%", size: 34)
            sub = "\(Fmt.f1(gb(s.mem.used))) of \(Int(gb(s.mem.total).rounded())) GB used"
        default:
            big = PStyle.n(Fmt.f1(s.power.package), "W", size: 34)
            sub = "package"
        }
        let bs = big.size()
        put(big, padX, y)
        let subA = PStyle.s2(sub)
        put(subA, padX + bs.width + 10, y + bs.height - subA.size().height - 6)
        y += 34 + 8

        switch page {
        case "cpu": y = layoutCPU(s, y, draw: draw, put: put, fill: fill, tip: tip)
        case "gpu":
            y = bar(s.gpu.usage ?? 0, y, hot: Fmt.hotL(s.gpu.usage), draw: draw)
            y = cells([
                ("gpu:0", "Usage", PStyle.n(Fmt.pct(s.gpu.usage), "%", size: 15, hot: Fmt.hotL(s.gpu.usage), accent: accent), gpuTip(s)),
                ("gpu:1", "Clock", PStyle.n(Fmt.f2(s.gpu.ghz), "GHz", size: 15), gpuTip(s) + " · max \(Fmt.f2(s.gpu.ghz_max)) GHz"),
                ("power:2", "Power", PStyle.n(Fmt.f1(s.gpu.watts), "W", size: 15), pwrTip(s)),
                ("", "Cores", PStyle.n(s.gpu.cores.map { "\($0)" } ?? "—", size: 15), "GPU core count from IORegistry (AGXAccelerator gpu-core-count)"),
            ], y, draw: draw, put: put, fill: fill, tip: tip)
        case "mem":
            y = bar(s.memFrac, y, hot: false, draw: draw)
            let mt = memTip(s)
            y = cells([
                ("mem:0", "Used", PStyle.n(Fmt.f1(gb(s.mem.used)), "GB", size: 15), mt),
                ("mem:1", "Bandwidth", PStyle.n(Fmt.f1(s.mem.bandwidth), "GB/s", size: 15), mt + " · DRAM read+write from IOReport PMP DCS histograms (±8 GB/s)"),
                ("mem:2", "Compressed", PStyle.n(Fmt.f1(gb(s.mem.compressed)), "GB", size: 15), mt),
                ("mem:3", "Swap", PStyle.n(Fmt.f2(gb(s.mem.swap)), "GB", size: 15), mt),
            ], y, draw: draw, put: put, fill: fill, tip: tip)
        default:
            y = stack(s, y, draw: draw, tip: tip)
            let vals: [String: Double?] = ["cpu": s.power.cpu, "gpu": s.power.gpu, "ane": s.power.ane, "dram": s.power.dram]
            y = cells(RAILS.enumerated().map { i, r in
                ("power:\(i + 1)", r.0, PStyle.n(Fmt.f1(vals[r.1] ?? nil), "W", size: 15), pwrTip(s))
            }, y, draw: draw, put: put, fill: fill, tip: tip)
        }

        // Detail graph of the selected item.
        y = detail(y + 8, draw: draw, put: put, fill: fill) + 4
        y = max(y + 4, pgTop + 280)

        // Extras (off by default).
        let ex = extras()
        if !ex.isEmpty {
            y += 6
            fill(NSRect(x: padX, y: y, width: W - 2 * padX, height: 1), NSColor(white: 1, alpha: 0.08))
            y += 7
            for e in ex {
                let r = NSRect(x: padX - 6, y: y, width: W - 2 * padX + 12, height: 22)
                if sel == e.key { fill(r, Theme.sel, radius: 5) }
                put(PStyle.lb(e.label), padX, r.midY - 6)
                let vs = e.value.size()
                put(e.value, W - padX - vs.width, r.midY - vs.height / 2)
                regions.append((r, .item(e.key)))
                tip(r, e.tip)
                y += 22
            }
        }
        y += 6

        if draw { drawTip() }
        return ceil(y)
    }

    private func bar(_ f: Double, _ y: CGFloat, hot: Bool, draw: Bool) -> CGFloat {
        let r = NSRect(x: padX, y: y + 2, width: PerfPanelView.width - 2 * padX, height: 6)
        if draw {
            NSColor(white: 1, alpha: 0.1).setFill(); NSBezierPath(roundedRect: r, xRadius: 2, yRadius: 2).fill()
            (hot && accent ? PStyle.accent : NSColor(white: 1, alpha: 0.78)).setFill()
            NSBezierPath(roundedRect: NSRect(x: r.minX, y: r.minY, width: r.width * CGFloat(max(0, min(1, f))), height: r.height), xRadius: 2, yRadius: 2).fill()
        }
        return y + 2 + 6 + 8
    }

    private func stack(_ s: PerfSample, _ y: CGFloat, draw: Bool, tip: (NSRect, String) -> Void) -> CGFloat {
        let r = NSRect(x: padX, y: y + 2, width: PerfPanelView.width - 2 * padX, height: 6)
        let vals: [String: Double] = ["cpu": s.power.cpu ?? 0, "gpu": s.power.gpu ?? 0, "ane": s.power.ane ?? 0, "dram": s.power.dram ?? 0]
        let pkg = max(0.001, s.power.package ?? 0)
        if draw {
            NSGraphicsContext.saveGraphicsState()
            NSBezierPath(roundedRect: r, xRadius: 2, yRadius: 2).addClip()
            NSColor(white: 1, alpha: 0.08).setFill(); r.fill()
        }
        var x = r.minX
        for (n, k, o) in RAILS {
            let w = r.width * CGFloat((vals[k] ?? 0) / pkg)
            let seg = NSRect(x: x, y: r.minY, width: w, height: r.height)
            if draw { NSColor(white: 1, alpha: o).setFill(); seg.fill() }
            tip(seg.insetBy(dx: 0, dy: -4), "\(n) \(Fmt.f2(vals[k])) W")
            x += w
        }
        if draw { NSGraphicsContext.restoreGraphicsState() }
        return y + 2 + 6 + 8
    }

    private func cells(_ cs: [(String, String, NSAttributedString, String)], _ y: CGFloat, draw: Bool,
                       put: (NSAttributedString, CGFloat, CGFloat) -> Void, fill: (NSRect, NSColor, CGFloat) -> Void,
                       tip: (NSRect, String) -> Void) -> CGFloat {
        let gap: CGFloat = 8
        let w = (PerfPanelView.width - 2 * padX - 3 * gap) / 4
        let h: CGFloat = 44
        for (i, c) in cs.enumerated() {
            let r = NSRect(x: padX + CGFloat(i) * (w + gap), y: y, width: w, height: h)
            fill(r, sel == c.0 && !c.0.isEmpty ? Theme.sel : NSColor(white: 1, alpha: 0.04), 6)
            put(PStyle.lb(c.1), r.minX + 8, r.minY + 6)
            put(c.2, r.minX + 8, r.minY + 19)
            if !c.0.isEmpty { regions.append((r, .item(c.0))) }
            tip(r, c.3)
        }
        return y + h
    }

    private func layoutCPU(_ s: PerfSample, _ y0: CGFloat, draw: Bool, put: (NSAttributedString, CGFloat, CGFloat) -> Void,
                           fill: (NSRect, NSColor, CGFloat) -> Void, tip: (NSRect, String) -> Void) -> CGFloat {
        var y = y0
        let W = PerfPanelView.width - 2 * padX
        let gap: CGFloat = 14
        let total = CGFloat(max(1, s.cores.count))
        let avail = W - gap * CGFloat(max(0, s.clusters.count - 1))
        var x = padX
        let colGap: CGFloat = 3
        let hasF = s.cores.contains { $0.ghz != nil }
        let hasT = s.cores.contains { $0.temp != nil }
        var bottom = y
        for (ci, cl) in s.clusters.enumerated() {
            let cw = avail * CGFloat(cl.cores.count) / total
            // Cluster header: label · shared clock · max °C
            let hr = NSRect(x: x - 4, y: y, width: cw + 8, height: 14)
            if sel == "cluster:\(ci)" { fill(hr, Theme.sel, 5) }
            put(PStyle.lb(cl.label), x, y + 2)
            let sec = [cl.ghz.map { String(format: "%.2f GHz", $0) }, cl.temp.map { "\(Fmt.t($0))°" }].compactMap { $0 }.joined(separator: " · ")
            let secA = PStyle.s2(sec)
            put(secA, x + cw - secA.size().width, y + 1)
            regions.append((hr, .item("cluster:\(ci)")))
            tip(hr, cluTip(cl))
            // Core columns.
            let n = CGFloat(max(1, cl.cores.count))
            let colW = (cw - colGap * (n - 1)) / n
            let yy = y + 18
            for (k, idx) in cl.cores.enumerated() {
                guard let c = s.cores[safe: idx] else { continue }
                let cx = x + CGFloat(k) * (colW + colGap)
                let colR = NSRect(x: cx, y: yy, width: colW, height: 95)
                if sel == "core:\(idx)" {
                    fill(colR, Theme.sel, 5)
                    if draw { NSColor(white: 1, alpha: 0.25).setStroke(); let p = NSBezierPath(roundedRect: colR.insetBy(dx: 0.5, dy: 0.5), xRadius: 5, yRadius: 5); p.lineWidth = 1; p.stroke() }
                }
                // vertical bar 14×40
                let br = NSRect(x: colR.midX - 7, y: yy + 3, width: 14, height: 40)
                if draw {
                    NSColor(white: 1, alpha: 0.1).setFill(); NSBezierPath(roundedRect: br, xRadius: 2, yRadius: 2).fill()
                    let fh = br.height * CGFloat(max(0, min(1, c.usage ?? 0)))
                    (Fmt.hotL(c.usage) && accent ? PStyle.accent : NSColor(white: 1, alpha: 0.78)).setFill()
                    NSGraphicsContext.saveGraphicsState()
                    NSBezierPath(roundedRect: br, xRadius: 2, yRadius: 2).addClip()
                    NSRect(x: br.minX, y: br.maxY - fh, width: br.width, height: fh).fill()
                    NSGraphicsContext.restoreGraphicsState()
                }
                var ly = br.maxY + 2
                func centered(_ a: NSAttributedString, _ h: CGFloat) {
                    let sz = a.size()
                    put(a, colR.midX - sz.width / 2, ly)
                    ly += h
                }
                centered(PStyle.n(Fmt.pct(c.usage), size: 9.5, hot: Fmt.hotL(c.usage), accent: accent), 14)
                if hasF { centered(PStyle.s2(Fmt.f2(c.ghz), size: 8.5), 11) }
                if hasT { centered(PStyle.s2(c.temp.map { "\(Fmt.t($0))°" } ?? "—", size: 8.5, color: Fmt.hotT(c.temp) && accent ? PStyle.accent : Theme.text2), 11) }
                centered(PStyle.lb(c.id, size: 8), 11)
                regions.append((colR, .item("core:\(idx)")))
                tip(colR, coreTip(c, idx))
                bottom = max(bottom, colR.maxY)
            }
            x += cw + gap
        }
        y = bottom + 6
        // Legend
        let left = PStyle.join([PStyle.lb("per core"), PStyle.s2((["%"] + (hasF ? ["GHz"] : []) + (hasT ? ["°C"] : [])).joined(separator: " · "), size: 10)], gap: "  ")
        let right = PStyle.join([PStyle.lb("cluster"), PStyle.s2((["shared clock GHz"] + (hasT ? ["max °C"] : [])).joined(separator: " · "), size: 10)], gap: "  ")
        put(left, padX, y)
        put(right, PerfPanelView.width - padX - right.size().width, y)
        return y + 14 + 8
    }

    private func detail(_ y0: CGFloat, draw: Bool, put: (NSAttributedString, CGFloat, CGFloat) -> Void,
                        fill: (NSRect, NSColor, CGFloat) -> Void) -> CGFloat {
        if sel == "procs" { return procsDetail(y0, draw: draw, put: put, fill: fill) }
        // mem:N / power:N / gpu:N pick their own metric when first selected.
        let parts = sel.split(separator: ":")
        if ["mem", "power", "gpu"].contains(String(parts.first ?? "")), parts.count > 1, metKey != sel {
            met = Int(parts[1]) ?? 0
            metKey = sel
        }
        let d = graph(for: sel)
        guard !d.tabs.isEmpty else { graphRect = .zero; return y0 }
        met = max(0, min(met, d.tabs.count - 1))
        let tab = d.tabs[met]
        let W = PerfPanelView.width - 2 * padX
        let box = NSRect(x: padX, y: y0, width: W, height: 160)
        fill(box, NSColor(white: 1, alpha: 0.04), 8)
        var y = y0 + 8
        put(PStyle.lb(d.title), box.minX + 10, y + 4)
        // seg tabs on the right
        let segs: [(NSAttributedString, CGFloat)] = d.tabs.enumerated().map { i, t in
            let a = NSAttributedString(string: t.name, attributes: [.font: NSFont.systemFont(ofSize: 11), .foregroundColor: i == met ? Theme.text : Theme.text2])
            return (a, ceil(a.size().width) + 16)
        }
        let segW = segs.reduce(0) { $0 + $1.1 } + CGFloat(segs.count - 1) * 2 + 4
        var sx = box.maxX - 10 - segW
        let segR = NSRect(x: sx, y: y, width: segW, height: 19)
        fill(segR, NSColor(white: 1, alpha: 0.08), 6)
        sx += 2
        for (i, sg) in segs.enumerated() {
            let r = NSRect(x: sx, y: y + 2, width: sg.1, height: 15)
            if i == met { fill(r, NSColor(white: 1, alpha: 0.2), 4) }
            put(sg.0, r.minX + 8, r.midY - sg.0.size().height / 2)
            regions.append((r, .seg(i)))
            sx += sg.1 + 2
        }
        y += 19 + 6

        // Graph: last 60 s.
        let gw = W - 20, gh: CGFloat = 72
        let g = NSRect(x: box.minX + 10, y: y, width: gw, height: gh)
        graphRect = g
        let vals = Array(tab.values.suffix(60))
        let nums = vals.compactMap { $0 }
        let lo = tab.min
        let hi = max(tab.max, nums.max() ?? tab.max)
        let dx = gw / 59
        let off = 60 - vals.count
        func py(_ v: Double) -> CGFloat { g.maxY - CGFloat(max(0, min(1, (v - lo) / max(0.0001, hi - lo)))) * (gh - 4) - 2 }
        if draw {
            NSColor(white: 1, alpha: 0.05).setStroke()
            for sec in [0, 15, 30, 45, 60] {
                let p = NSBezierPath(); let gx = g.minX + CGFloat(sec) / 60 * gw
                p.move(to: NSPoint(x: gx, y: g.minY)); p.line(to: NSPoint(x: gx, y: g.maxY)); p.lineWidth = 1; p.stroke()
            }
            let line = NSBezierPath()
            var first: NSPoint?
            var lastP: NSPoint?
            for (k, v) in vals.enumerated() {
                guard let v else { continue }
                let p = NSPoint(x: g.minX + CGFloat(k + off) * dx, y: py(v))
                if first == nil { line.move(to: p); first = p } else { line.line(to: p) }
                lastP = p
            }
            if let f = first, let l = lastP {
                let area = line.copy() as! NSBezierPath
                area.line(to: NSPoint(x: l.x, y: g.maxY)); area.line(to: NSPoint(x: f.x, y: g.maxY)); area.close()
                NSColor(white: 1, alpha: 0.10).setFill(); area.fill()
                NSColor(white: 1, alpha: 0.9).setStroke(); line.lineWidth = 1.3; line.lineJoinStyle = .round; line.stroke()
            }
            if let m = mouse, g.contains(m), !vals.isEmpty {
                let k = max(off, min(59, Int(((m.x - g.minX) / dx).rounded())))
                let gx = g.minX + CGFloat(k) * dx
                let p = NSBezierPath(); p.move(to: NSPoint(x: gx, y: g.minY)); p.line(to: NSPoint(x: gx, y: g.maxY))
                NSColor(white: 1, alpha: 0.35).setStroke(); p.lineWidth = 1; p.stroke()
                if let v = vals[k - off] {
                    NSColor.white.setFill(); NSBezierPath(ovalIn: NSRect(x: gx - 3, y: py(v) - 3, width: 6, height: 6)).fill()
                    let ago = vals.count - 1 - (k - off)
                    tipText = "\(d.title) · \(tab.name) · \(tab.fmt(v)) · \(ago == 0 ? "now" : "−\(ago) s")"
                }
            }
        }
        y += gh + 3
        // axis labels
        let labels = ["−60 s", "−45", "−30", "−15", "now"]
        for (i, l) in labels.enumerated() {
            let a = PStyle.lb(l)
            let lx = g.minX + CGFloat(i) / 4 * (gw - a.size().width)
            put(a, lx, y)
        }
        y += 12 + 4
        // now / min / avg / max
        let now = nums.last, mn = nums.min(), mx = nums.max(), av = nums.isEmpty ? nil : nums.reduce(0, +) / Double(nums.count)
        var stx = g.minX
        for (l, v) in [("now", now), ("min", mn), ("avg", av), ("max", mx)] {
            let a = PStyle.join([PStyle.lb(l), NSAttributedString(string: v.map(tab.fmt) ?? "—", attributes: [
                .font: NSFont.monospacedDigitSystemFont(ofSize: 13, weight: .semibold), .foregroundColor: Theme.text])])
            put(a, stx, y)
            stx += a.size().width + 14
        }
        y += 18 + 8
        return y
    }

    private func procsDetail(_ y0: CGFloat, draw: Bool, put: (NSAttributedString, CGFloat, CGFloat) -> Void,
                             fill: (NSRect, NSColor, CGFloat) -> Void) -> CGFloat {
        graphRect = .zero
        let W = PerfPanelView.width - 2 * padX
        let ps = Array((s?.extra.procs ?? []).prefix(5))
        let h = CGFloat(8 + 14 + ps.count * 18 + 8)
        fill(NSRect(x: padX, y: y0, width: W, height: h), NSColor(white: 1, alpha: 0.04), 8)
        put(PStyle.lb("By CPU"), padX + 10, y0 + 8)
        var y = y0 + 22
        for p in ps {
            put(NSAttributedString(string: p.name, attributes: [.font: NSFont.systemFont(ofSize: 11.5), .foregroundColor: Theme.text]), padX + 10, y)
            let v = PStyle.n(Fmt.f1(p.cpu), "%", size: 11.5)
            put(v, padX + W - 10 - v.size().width, y)
            regions.append((NSRect(x: padX, y: y, width: W, height: 18), .tip("\(p.name) · pid \(p.pid)")))
            y += 18
        }
        return y0 + h
    }

    private func drawTip() {
        var text = tipText
        tipText = nil
        guard let m = mouse else { return }
        if text == nil || !graphRect.contains(m) {
            text = nil
            for (r, h) in regions.reversed() where r.contains(m) { if case .tip(let t) = h { text = t; break } }
        }
        guard let t = text else { return }
        let a = NSAttributedString(string: t, attributes: [.font: NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular), .foregroundColor: Theme.text])
        let sz = a.size()
        var r = NSRect(x: m.x + 14, y: m.y + 16, width: sz.width + 16, height: sz.height + 8)
        if r.maxX > bounds.width - 4 { r.origin.x = max(4, m.x - 14 - r.width) }
        if r.maxY > bounds.height - 4 { r.origin.y = max(4, m.y - 8 - r.height) }
        NSColor(srgbRed: 40 / 255, green: 40 / 255, blue: 40 / 255, alpha: 0.97).setFill()
        let p = NSBezierPath(roundedRect: r, xRadius: 6, yRadius: 6)
        p.fill()
        NSColor(white: 1, alpha: 0.12).setStroke(); p.lineWidth = 1; p.stroke()
        a.draw(at: NSPoint(x: r.minX + 8, y: r.minY + 4))
    }

    // MARK: tips

    private func cluTip(_ cl: PerfCluster) -> String {
        "\(cl.name) cluster · avg \(Fmt.f1(cl.usage.map { $0 * 100 })) % · \(Fmt.f3(cl.ghz)) GHz (shared clock) · max \(Fmt.f1(cl.temp)) °C"
            + (cl.watts.map { " · \(Fmt.f2($0)) W" } ?? "")
    }

    private func coreTip(_ c: PerfCore, _ i: Int) -> String {
        let tmax = hist.compactMap { $0.cores[safe: i]?.temp }.max()
        return "\(c.id) · \(Fmt.f1(c.usage.map { $0 * 100 })) % · \(Fmt.f3(c.ghz)) GHz · \(Fmt.f1(c.temp)) °C (max \(Fmt.f1(tmax)))"
            + (c.watts.map { " · \(Fmt.f2($0)) W" } ?? "") + " · °C per core is approximate"
    }

    private func memTip(_ s: PerfSample) -> String {
        "Used \(Fmt.f2(gb(s.mem.used))) of \(Int(gb(s.mem.total).rounded())) GB (\(Fmt.f1(s.memFrac * 100)) %) · \(Fmt.f1(s.mem.bandwidth)) GB/s · compressed \(Fmt.f2(gb(s.mem.compressed))) GB · swap \(Fmt.f2(gb(s.mem.swap))) GB"
    }

    private func pwrTip(_ s: PerfSample) -> String {
        let p = s.power
        return "Package \(Fmt.f2(p.package)) W = CPU \(Fmt.f2(p.cpu)) + GPU \(Fmt.f2(p.gpu)) + ANE \(Fmt.f2(p.ane)) + DRAM \(Fmt.f2(p.dram))"
            + (p.system.map { " · system \(Fmt.f1($0)) W" } ?? "")
    }

    private func gpuTip(_ s: PerfSample) -> String {
        "GPU \(Fmt.f1(s.gpu.usage.map { $0 * 100 })) % · \(s.gpu.ghz.map { String(Int(($0 * 1000).rounded())) } ?? "—") MHz · \(Fmt.f2(s.gpu.watts)) W"
    }
}

extension Array {
    subscript(safe i: Int) -> Element? { indices.contains(i) ? self[i] : nil }
}
