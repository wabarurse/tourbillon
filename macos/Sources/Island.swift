// The "Island": one continuous black shape that grows out of the notch.
//
// Port of the mockup's N2a variant: three damped springs (width, height,
// corner radius) integrated at 240 Hz, painted as a single path that is flush
// with the top of the screen, with concave 10 pt "shoulders" joining it to
// the screen edge. Open = stretch wide and flat, then drop into the panel
// with overshoot; close = squash wide, then snap back into the notch.
import AppKit
import QuartzCore

/// Debug slow-motion factor for the animations (TOURBILLON_SLOW=4).
let SLOW: Double = max(1, Double(ProcessInfo.processInfo.environment["TOURBILLON_SLOW"] ?? "") ?? 1)

// MARK: - notch geometry

struct Notch {
    /// In screen coordinates (bottom-left origin); maxY == screen top.
    var rect: NSRect
    var radius: CGFloat
    /// False when faked on a screen without a camera housing.
    var hardware: Bool

    static func of(_ screen: NSScreen) -> Notch {
        let f = screen.frame
        let forceFake = ProcessInfo.processInfo.environment["TOURBILLON_FAKE_NOTCH"] == "1"
        if !forceFake, screen.safeAreaInsets.top > 0,
           let l = screen.auxiliaryTopLeftArea, let r = screen.auxiliaryTopRightArea {
            let h = screen.safeAreaInsets.top
            let w = f.width - l.width - r.width
            if w > 40 {
                return Notch(rect: NSRect(x: f.minX + l.width, y: f.maxY - h, width: w, height: h),
                             radius: min(11, h / 3), hardware: true)
            }
        }
        // No notch: a notch-shaped tab as tall as the menu bar.
        let menuBar = max(24, f.maxY - screen.visibleFrame.maxY)
        let h = min(max(menuBar, 24), 38)
        let w: CGFloat = 190
        return Notch(rect: NSRect(x: f.midX - w / 2, y: f.maxY - h, width: w, height: h),
                     radius: 10, hardware: false)
    }
}

// MARK: - springs

struct Spring {
    var value: CGFloat
    var velocity: CGFloat = 0
    var target: CGFloat
    var k: CGFloat = 300
    var d: CGFloat = 25

    init(_ v: CGFloat) { value = v; target = v }

    var settled: Bool { abs(value - target) <= 0.05 && abs(velocity) <= 0.5 }

    mutating func step(_ h: CGFloat) {
        velocity += (-k * (value - target) - d * velocity) * h
        value += velocity * h
    }

    mutating func snap() { value = target; velocity = 0 }
}

struct Shape3 { var w: CGFloat; var h: CGFloat; var r: CGFloat }

// MARK: - window

final class IslandPanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
    // Allow the frame to cover the menu bar / notch area.
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }

    var onKeyEquivalent: ((NSEvent) -> Bool)?
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if let f = onKeyEquivalent, f(event) { return true }
        return super.performKeyEquivalent(with: event)
    }

    init() {
        super.init(contentRect: NSRect(x: 0, y: 0, width: 600, height: 420),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        level = NSWindow.Level(rawValue: NSWindow.Level.mainMenu.rawValue + 3)
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        isMovable = false
        hidesOnDeactivate = false
        becomesKeyOnlyIfNeeded = false
        isReleasedWhenClosed = false
        animationBehavior = .none
    }
}

// MARK: - shape view

final class IslandView: NSView {
    static let shoulder: CGFloat = 10
    static let shadowPad: CGFloat = 40

    let shapeLayer = CAShapeLayer()
    let maskLayer = CAShapeLayer()
    /// Clips the content to the shape; its frame follows the springs.
    let clip = FlippedView()
    /// Fixed-width content (band, input row, list), centred in `clip`.
    let content: NSView

    var notch = Shape3(w: 200, h: 37, r: 11)
    var panelWidth: CGFloat = 400
    var hardwareNotch = true

    private var w = Spring(200), h = Spring(37), r = Spring(11)
    private var link: CADisplayLink?
    private var last: CFTimeInterval = 0
    var onSettled: (() -> Void)?

    override var isFlipped: Bool { true }

    init(content: NSView) {
        self.content = content
        super.init(frame: .zero)
        wantsLayer = true
        layer?.masksToBounds = false
        shapeLayer.fillColor = NSColor.black.cgColor
        shapeLayer.shadowColor = NSColor.black.cgColor
        shapeLayer.shadowOpacity = 0.35
        shapeLayer.shadowRadius = 15
        shapeLayer.shadowOffset = CGSize(width: 0, height: -10)
        layer?.addSublayer(shapeLayer)
        clip.wantsLayer = true
        clip.layer?.mask = maskLayer
        addSubview(clip)
        clip.addSubview(content)
    }

    required init?(coder: NSCoder) { fatalError() }

    var current: Shape3 { Shape3(w: w.value, h: h.value, r: r.value) }
    var isMoving: Bool { link != nil }

    /// Animate towards `t`; `k` gives (stiffness, damping) per axis.
    func go(_ t: Shape3, w kw: (CGFloat, CGFloat)? = nil, h kh: (CGFloat, CGFloat)? = nil,
            r kr: (CGFloat, CGFloat)? = nil, instant: Bool = false) {
        w.target = t.w; h.target = t.h; r.target = t.r
        if let kw { w.k = kw.0; w.d = kw.1 }
        if let kh { h.k = kh.0; h.d = kh.1 }
        if let kr { r.k = kr.0; r.d = kr.1 }
        if instant {
            w.snap(); h.snap(); r.snap()
            stopLink(); paint(); onSettled?()
            return
        }
        startLink()
    }

    func goHeight(_ v: CGFloat, k: (CGFloat, CGFloat), instant: Bool) {
        go(Shape3(w: w.target, h: v, r: r.target), h: k, instant: instant)
    }

    func jump(to s: Shape3) {
        w = Spring(s.w); h = Spring(s.h); r = Spring(s.r)
        stopLink()
        paint()
    }

    private func startLink() {
        guard link == nil else { return }
        last = CACurrentMediaTime()
        let l = displayLink(target: self, selector: #selector(tick(_:)))
        l.add(to: .main, forMode: .common)
        link = l
    }

    private func stopLink() {
        link?.invalidate()
        link = nil
    }

    @objc private func tick(_ l: CADisplayLink) {
        let now = CACurrentMediaTime()
        let dt = max(0, min(0.05, now - last)) / SLOW
        last = now
        let n = max(1, Int(ceil(dt * 240)))
        let step = CGFloat(dt) / CGFloat(n)
        for _ in 0..<n { w.step(step); h.step(step); r.step(step) }
        let done = w.settled && h.settled && r.settled
        if done { w.snap(); h.snap(); r.snap() }
        paint()
        if done { stopLink(); onSettled?() }
    }

    override func layout() {
        super.layout()
        paint()
    }

    /// The black shape's outline (flipped coordinates, top = 0).
    func path(w: CGFloat, h: CGFloat, r: CGFloat) -> CGPath {
        let p = CGMutablePath()
        let cx = bounds.midX
        let x0 = cx - w / 2, x1 = cx + w / 2
        let rad = max(0, min(r, h, w / 2))
        let s = max(0, min(IslandView.shoulder, h - rad))
        let k: CGFloat = 0.5523
        p.move(to: CGPoint(x: x0 - s, y: 0))
        if s > 0 {
            p.addCurve(to: CGPoint(x: x0, y: s), control1: CGPoint(x: x0 - s + k * s, y: 0),
                       control2: CGPoint(x: x0, y: s - k * s))
        }
        p.addLine(to: CGPoint(x: x0, y: h - rad))
        p.addCurve(to: CGPoint(x: x0 + rad, y: h), control1: CGPoint(x: x0, y: h - rad + k * rad),
                   control2: CGPoint(x: x0 + rad - k * rad, y: h))
        p.addLine(to: CGPoint(x: x1 - rad, y: h))
        p.addCurve(to: CGPoint(x: x1, y: h - rad), control1: CGPoint(x: x1 - rad + k * rad, y: h),
                   control2: CGPoint(x: x1, y: h - rad + k * rad))
        p.addLine(to: CGPoint(x: x1, y: s))
        if s > 0 {
            p.addCurve(to: CGPoint(x: x1 + s, y: 0), control1: CGPoint(x: x1, y: s - k * s),
                       control2: CGPoint(x: x1 + s - k * s, y: 0))
        }
        p.closeSubpath()
        return p
    }

    func paint() {
        let cw = max(0, w.value), ch = max(0, h.value)
        let rad = max(0, min(r.value, ch, cw / 2))
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        // Extend 1 pt above the top so no hairline shows at the screen edge.
        let shape = path(w: cw, h: ch, r: rad)
        var t = CGAffineTransform(translationX: 0, y: -1)
        let grown = shape.copy(using: &t) ?? shape
        let full = CGMutablePath()
        full.addPath(grown)
        full.addRect(CGRect(x: bounds.midX - cw / 2 - IslandView.shoulder, y: -1, width: cw + 2 * IslandView.shoulder, height: 1.5))
        shapeLayer.frame = bounds
        shapeLayer.path = full
        shapeLayer.shadowPath = shape
        let cf = NSRect(x: bounds.midX - cw / 2, y: 0, width: cw, height: ch)
        clip.frame = cf
        // Mask in the clip layer's space: square top, rounded bottom corners.
        let flipped = clip.layer?.contentsAreFlipped() ?? false
        let m = CGMutablePath()
        let k: CGFloat = 0.5523
        // y(t): distance from the top edge -> layer y.
        func y(_ fromTop: CGFloat) -> CGFloat { flipped ? fromTop : ch - fromTop }
        m.move(to: CGPoint(x: 0, y: y(0)))
        m.addLine(to: CGPoint(x: 0, y: y(ch - rad)))
        m.addCurve(to: CGPoint(x: rad, y: y(ch)), control1: CGPoint(x: 0, y: y(ch - rad + k * rad)),
                   control2: CGPoint(x: rad - k * rad, y: y(ch)))
        m.addLine(to: CGPoint(x: cw - rad, y: y(ch)))
        m.addCurve(to: CGPoint(x: cw, y: y(ch - rad)), control1: CGPoint(x: cw - rad + k * rad, y: y(ch)),
                   control2: CGPoint(x: cw, y: y(ch - rad + k * rad)))
        m.addLine(to: CGPoint(x: cw, y: y(0)))
        m.closeSubpath()
        maskLayer.frame = clip.bounds
        maskLayer.path = m
        content.setFrameOrigin(NSPoint(x: (cw - panelWidth) / 2, y: 0))
        CATransaction.commit()
    }

    /// Clicks outside the shape fall through to `onOutsideClick`.
    var onOutsideClick: (() -> Void)?
    override func hitTest(_ point: NSPoint) -> NSView? {
        let local = convert(point, from: superview)
        let c = current
        let box = NSRect(x: bounds.midX - c.w / 2, y: 0, width: c.w, height: c.h)
        if box.contains(local) { return super.hitTest(point) }
        return self
    }

    override func mouseDown(with event: NSEvent) { onOutsideClick?() }
}

class FlippedView: NSView {
    override var isFlipped: Bool { true }
}
