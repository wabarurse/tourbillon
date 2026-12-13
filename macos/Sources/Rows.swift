// Drawing for the island list: rows, keycaps, icons, snap glyphs.
// Monochrome UI; only app/file icons, images and colour swatches have colour.
import AppKit

enum Theme {
    static let text = NSColor(srgbRed: 0.961, green: 0.961, blue: 0.969, alpha: 1)
    static let text2 = NSColor(srgbRed: 235 / 255, green: 235 / 255, blue: 245 / 255, alpha: 0.55)
    static let text3 = NSColor(srgbRed: 235 / 255, green: 235 / 255, blue: 245 / 255, alpha: 0.30)
    static let key = NSColor(white: 1, alpha: 0.13)
    static let keyText = NSColor(srgbRed: 235 / 255, green: 235 / 255, blue: 245 / 255, alpha: 0.75)
    static let sel = NSColor(white: 1, alpha: 0.14)
    static let rowHeight: CGFloat = 26
    static let listPadX: CGFloat = 6
    static let listPadBottom: CGFloat = 8
    static let maxListHeight: CGFloat = 290
    static let inputHeight: CGFloat = 34
}

/// What a list entry shows.
struct ListItem {
    enum Icon {
        case app(String)          // bundle/file path: full colour icon
        case symbol(String)       // SF Symbol, monochrome
        case glyph(String)        // a character in a mono box, e.g. "="
        case browser              // default browser's icon
        case image(UInt64)        // clipboard image thumbnail
        case color(NSColor)       // clipboard colour swatch
        case snap(String)         // snap action glyph
    }
    var icon: Icon
    var title: String
    var highlight: Range<Int>? = nil   // UTF-8 byte range in title
    var keys: [String] = []
    var hint: String? = nil            // grey text on the right instead of keys
}

final class IconCache {
    static let shared = IconCache()
    private var cache: [String: NSImage] = [:]
    private var thumbs: [UInt64: NSImage] = [:]

    func app(_ path: String) -> NSImage {
        if let i = cache[path] { return i }
        let i = NSWorkspace.shared.icon(forFile: path)
        i.size = NSSize(width: 32, height: 32)
        cache[path] = i
        return i
    }

    func browser(bundleID: String) -> NSImage? {
        let key = "browser:" + bundleID
        if let i = cache[key] { return i }
        var url: URL?
        if !bundleID.isEmpty { url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundleID) }
        if url == nil, let probe = URL(string: "https://example.com") {
            url = NSWorkspace.shared.urlForApplication(toOpen: probe)
        }
        guard let url else { return nil }
        let i = NSWorkspace.shared.icon(forFile: url.path)
        cache[key] = i
        return i
    }

    func thumb(_ id: UInt64) -> NSImage? {
        if let i = thumbs[id] { return i }
        guard let i = Core.clipImage(id) else { return nil }
        thumbs[id] = i
        return i
    }

    func symbol(_ name: String, size: CGFloat = 11) -> NSImage? {
        let key = "sym:\(name):\(size)"
        if let i = cache[key] { return i }
        let cfg = NSImage.SymbolConfiguration(pointSize: size, weight: .medium)
        guard let i = NSImage(systemSymbolName: name, accessibilityDescription: nil)?.withSymbolConfiguration(cfg) else { return nil }
        cache[key] = i
        return i
    }
}

/// Fractions [x, y, w, h] of the screen each snap action covers (for glyphs).
let snapFrames: [String: [CGFloat]] = [
    "left_half": [0, 0, 0.5, 1], "right_half": [0.5, 0, 0.5, 1],
    "top_half": [0, 0, 1, 0.5], "bottom_half": [0, 0.5, 1, 0.5],
    "left_third": [0, 0, 1 / 3, 1], "center_third": [1 / 3, 0, 1 / 3, 1], "right_third": [2 / 3, 0, 1 / 3, 1],
    "left_two_thirds": [0, 0, 2 / 3, 1], "right_two_thirds": [1 / 3, 0, 2 / 3, 1],
    "maximize": [0, 0, 1, 1], "almost_maximize": [0.05, 0.05, 0.9, 0.9],
]

enum Draw {
    /// Draw a tinted template image centred in `r`.
    static func tinted(_ img: NSImage, in r: NSRect, color: NSColor) {
        let s = img.size
        let scale = min(r.width / max(s.width, 1), r.height / max(s.height, 1), 1)
        let dst = NSRect(x: r.midX - s.width * scale / 2, y: r.midY - s.height * scale / 2,
                         width: s.width * scale, height: s.height * scale)
        let tinted = NSImage(size: s, flipped: false) { rect in
            img.draw(in: rect)
            color.set()
            rect.fill(using: .sourceAtop)
            return true
        }
        tinted.draw(in: dst, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
    }

    /// The 30×21 snap glyph from the mockup, scaled into `r` (flipped context).
    static func snapGlyph(_ id: String, in r: NSRect, color: NSColor = Theme.text) {
        let action = id.hasPrefix("snap:") ? String(id.dropFirst(5)) : id
        let sx = r.width / 30, sy = r.height / 21
        func R(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat) -> NSRect {
            NSRect(x: r.minX + x * sx, y: r.minY + y * sy, width: w * sx, height: h * sy)
        }
        let stroke = color.withAlphaComponent(0.5)
        if let f = snapFrames[action] {
            let frame = NSBezierPath(roundedRect: R(0.75, 0.75, 28.5, 19.5), xRadius: 3.2 * sx, yRadius: 3.2 * sy)
            frame.lineWidth = 1.3 * sx
            stroke.setStroke(); frame.stroke()
            let fill = NSBezierPath(roundedRect: R(2.6 + f[0] * 24.8, 2.6 + f[1] * 15.8, f[2] * 24.8, f[3] * 15.8),
                                    xRadius: 1.5 * sx, yRadius: 1.5 * sy)
            color.setFill(); fill.fill()
            return
        }
        let left = action.hasSuffix("left")
        if action.hasPrefix("display") {
            let mx: CGFloat = left ? 14 : 1
            let mon = NSBezierPath(roundedRect: R(mx, 3, 15, 11), xRadius: 2 * sx, yRadius: 2 * sy)
            mon.lineWidth = 1.3 * sx; stroke.setStroke(); mon.stroke()
            color.setFill(); NSBezierPath(roundedRect: R(mx + 2, 5, 11, 7), xRadius: sx, yRadius: sy).fill()
            let stand = NSBezierPath()
            stand.move(to: NSPoint(x: r.minX + (mx + 7.5) * sx, y: r.minY + 14 * sy))
            stand.line(to: NSPoint(x: r.minX + (mx + 7.5) * sx, y: r.minY + 17 * sy))
            stand.move(to: NSPoint(x: r.minX + (mx + 4.5) * sx, y: r.minY + 17.5 * sy))
            stand.line(to: NSPoint(x: r.minX + (mx + 10.5) * sx, y: r.minY + 17.5 * sy))
            stand.lineWidth = 1.3 * sx; stand.stroke()
            arrow(left: left, x0: left ? 10 : 20, r: r, sx: sx, sy: sy, color: color)
            return
        }
        let frame = NSBezierPath(roundedRect: R(0.75, 0.75, 28.5, 19.5), xRadius: 3.2 * sx, yRadius: 3.2 * sy)
        frame.lineWidth = 1.3 * sx
        stroke.setStroke(); frame.stroke()
        if action.hasPrefix("slide") {
            color.setFill()
            NSBezierPath(roundedRect: R(left ? 13 : 5, 5, 12, 11), xRadius: 1.5 * sx, yRadius: 1.5 * sy).fill()
        } else {
            color.withAlphaComponent(0.12).setFill()
            NSBezierPath(roundedRect: R(3, 3, 24, 15), xRadius: 1.5 * sx, yRadius: 1.5 * sy).fill()
        }
        arrow(left: left, x0: left ? 10 : 20, r: r, sx: sx, sy: sy,
              color: action.hasPrefix("slide") ? .black : color)
    }

    private static func arrow(left: Bool, x0: CGFloat, r: NSRect, sx: CGFloat, sy: CGFloat, color: NSColor) {
        let p = NSBezierPath()
        let y: CGFloat = 10.5
        func P(_ x: CGFloat, _ yy: CGFloat) -> NSPoint { NSPoint(x: r.minX + x * sx, y: r.minY + yy * sy) }
        if left {
            p.move(to: P(x0, y)); p.line(to: P(x0 - 6, y))
            p.move(to: P(x0 - 3.5, y - 2.5)); p.line(to: P(x0 - 6, y)); p.line(to: P(x0 - 3.5, y + 2.5))
        } else {
            p.move(to: P(x0, y)); p.line(to: P(x0 + 6, y))
            p.move(to: P(x0 + 3.5, y - 2.5)); p.line(to: P(x0 + 6, y)); p.line(to: P(x0 + 3.5, y + 2.5))
        }
        p.lineWidth = 1.6 * sx
        p.lineCapStyle = .round
        p.lineJoinStyle = .round
        color.setStroke(); p.stroke()
    }

    /// Keycaps right-aligned ending at `maxX`; returns their total width.
    @discardableResult
    static func keycaps(_ keys: [String], maxX: CGFloat, midY: CGFloat, draw: Bool = true) -> CGFloat {
        let font = NSFont.systemFont(ofSize: 9.5, weight: .medium)
        let attrs: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: Theme.keyText]
        let gap: CGFloat = 3
        let sizes = keys.map { k -> CGSize in
            let s = (k as NSString).size(withAttributes: attrs)
            return CGSize(width: max(15, ceil(s.width) + 6), height: 15)
        }
        let total = sizes.reduce(0) { $0 + $1.width } + gap * CGFloat(max(0, keys.count - 1))
        guard draw else { return total }
        var x = maxX - total
        for (k, s) in zip(keys, sizes) {
            let rr = NSRect(x: x, y: midY - s.height / 2, width: s.width, height: s.height)
            Theme.key.setFill()
            NSBezierPath(roundedRect: rr, xRadius: 4, yRadius: 4).fill()
            let ts = (k as NSString).size(withAttributes: attrs)
            (k as NSString).draw(at: NSPoint(x: rr.midX - ts.width / 2, y: rr.midY - ts.height / 2), withAttributes: attrs)
            x += s.width + gap
        }
        return total
    }

    static func icon(_ icon: ListItem.Icon, in r: NSRect, browserID: String) {
        switch icon {
        case .app(let path):
            IconCache.shared.app(path).draw(in: r.insetBy(dx: -1, dy: -1), from: .zero, operation: .sourceOver,
                                             fraction: 1, respectFlipped: true, hints: [.interpolation: NSImageInterpolation.high])
        case .browser:
            if let i = IconCache.shared.browser(bundleID: browserID) {
                i.draw(in: r.insetBy(dx: -1, dy: -1), from: .zero, operation: .sourceOver, fraction: 1,
                       respectFlipped: true, hints: [.interpolation: NSImageInterpolation.high])
            } else if let s = IconCache.shared.symbol("magnifyingglass") {
                tinted(s, in: r, color: Theme.text2)
            }
        case .symbol(let name):
            Theme.key.setFill()
            NSBezierPath(roundedRect: r, xRadius: 4, yRadius: 4).fill()
            if let s = IconCache.shared.symbol(name, size: 9) { tinted(s, in: r.insetBy(dx: 2.5, dy: 2.5), color: Theme.text) }
        case .glyph(let g):
            Theme.key.setFill()
            NSBezierPath(roundedRect: r, xRadius: 4, yRadius: 4).fill()
            let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 11, weight: .semibold), .foregroundColor: Theme.text]
            let s = (g as NSString).size(withAttributes: attrs)
            (g as NSString).draw(at: NSPoint(x: r.midX - s.width / 2, y: r.midY - s.height / 2), withAttributes: attrs)
        case .image(let id):
            if let i = IconCache.shared.thumb(id) {
                NSGraphicsContext.saveGraphicsState()
                NSBezierPath(roundedRect: r, xRadius: 3, yRadius: 3).addClip()
                let s = i.size
                let scale = max(r.width / max(s.width, 1), r.height / max(s.height, 1))
                let dst = NSRect(x: r.midX - s.width * scale / 2, y: r.midY - s.height * scale / 2, width: s.width * scale, height: s.height * scale)
                i.draw(in: dst, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
                NSGraphicsContext.restoreGraphicsState()
            } else if let s = IconCache.shared.symbol("photo") { tinted(s, in: r, color: Theme.text2) }
        case .color(let c):
            c.setFill()
            let p = NSBezierPath(roundedRect: r.insetBy(dx: 1, dy: 1), xRadius: 4, yRadius: 4)
            p.fill()
            NSColor(white: 1, alpha: 0.25).setStroke()
            p.lineWidth = 1
            p.stroke()
        case .snap(let id):
            snapGlyph(id, in: NSRect(x: r.midX - 9, y: r.midY - 6.5, width: 18, height: 13))
        }
    }
}

/// The scrollable list under the input row.
final class ListView: NSView {
    var items: [ListItem] = [] { didSet { needsDisplay = true } }
    var selected = 0 { didSet { scrollToSelection(); needsDisplay = true } }
    var scroll: CGFloat = 0 { didSet { needsDisplay = true } }
    var browserID = ""
    var onClick: ((Int) -> Void)?
    var onHover: ((Int) -> Void)?

    override var isFlipped: Bool { true }

    var contentHeight: CGFloat { CGFloat(items.count) * Theme.rowHeight }
    var visibleHeight: CGFloat { min(contentHeight, Theme.maxListHeight) }

    func scrollToSelection() {
        let top = CGFloat(selected) * Theme.rowHeight
        let h = visibleHeight
        if top < scroll { scroll = top }
        else if top + Theme.rowHeight > scroll + h { scroll = top + Theme.rowHeight - h }
        scroll = max(0, min(scroll, max(0, contentHeight - h)))
    }

    override func scrollWheel(with event: NSEvent) {
        scroll = max(0, min(scroll - event.scrollingDeltaY, max(0, contentHeight - visibleHeight)))
    }

    private func index(at p: NSPoint) -> Int? {
        let i = Int((p.y + scroll) / Theme.rowHeight)
        return i >= 0 && i < items.count ? i : nil
    }

    override func mouseDown(with event: NSEvent) {
        if let i = index(at: convert(event.locationInWindow, from: nil)) { onClick?(i) }
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseMoved, .activeAlways, .inVisibleRect], owner: self))
    }

    override func mouseMoved(with event: NSEvent) {
        if let i = index(at: convert(event.locationInWindow, from: nil)), i != selected { onHover?(i) }
    }

    override func draw(_ dirtyRect: NSRect) {
        let titleFont = NSFont.systemFont(ofSize: 12.5)
        let boldFont = NSFont.systemFont(ofSize: 12.5, weight: .semibold)
        let x0 = Theme.listPadX, x1 = bounds.width - Theme.listPadX
        let first = max(0, Int(scroll / Theme.rowHeight))
        let last = min(items.count - 1, Int((scroll + bounds.height) / Theme.rowHeight) + 1)
        guard first <= last else { return }
        for i in first...last {
            let it = items[i]
            let y = CGFloat(i) * Theme.rowHeight - scroll
            let row = NSRect(x: x0, y: y, width: x1 - x0, height: Theme.rowHeight)
            if i == selected {
                Theme.sel.setFill()
                NSBezierPath(roundedRect: row, xRadius: 7, yRadius: 7).fill()
            }
            let iconRect = NSRect(x: row.minX + 8, y: row.midY - 8, width: 16, height: 16)
            Draw.icon(it.icon, in: iconRect, browserID: browserID)
            var rightW: CGFloat = 0
            if let hint = it.hint {
                let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 11), .foregroundColor: Theme.text2]
                let s = (hint as NSString).size(withAttributes: attrs)
                (hint as NSString).draw(at: NSPoint(x: row.maxX - 8 - s.width, y: row.midY - s.height / 2), withAttributes: attrs)
                rightW = s.width + 8
            } else if !it.keys.isEmpty {
                rightW = Draw.keycaps(it.keys, maxX: row.maxX - 6, midY: row.midY) + 6
            }
            let tx = iconRect.maxX + 8
            let maxW = row.maxX - 8 - rightW - tx
            let title = NSMutableAttributedString(string: it.title, attributes: [.font: titleFont, .foregroundColor: Theme.text])
            if let h = it.highlight {
                let utf8 = Array(it.title.utf8)
                if h.lowerBound >= 0, h.upperBound <= utf8.count,
                   let pre = String(bytes: utf8[0..<h.lowerBound], encoding: .utf8),
                   let mid = String(bytes: utf8[h], encoding: .utf8) {
                    let loc = (pre as NSString).length, len = (mid as NSString).length
                    title.addAttribute(.font, value: boldFont, range: NSRange(location: loc, length: len))
                }
            }
            let para = NSMutableParagraphStyle()
            para.lineBreakMode = .byTruncatingTail
            title.addAttribute(.paragraphStyle, value: para, range: NSRange(location: 0, length: title.length))
            let th = title.size().height
            title.draw(with: NSRect(x: tx, y: row.midY - th / 2, width: max(0, maxW), height: th),
                       options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine])
        }
    }
}
