// Menu bar icon: a monochrome template version of the app icon (the island
// hanging from the top edge, with ✦ below) and a menu: Settings… and Quit.
import AppKit

final class StatusItemController: NSObject, NSMenuDelegate {
    private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    private let menu = NSMenu()
    var onSettings: (() -> Void)?

    override init() {
        super.init()
        item.button?.image = StatusItemController.templateImage()
        item.button?.toolTip = "Tourbillon"
        menu.delegate = self
        menu.autoenablesItems = false
        item.menu = menu
        rebuild()
    }

    static func templateImage() -> NSImage {
        let img = NSImage(size: NSSize(width: 18, height: 18), flipped: true) { _ in
            NSColor.black.setFill()
            // Island: flush with the top, rounded bottom corners.
            let island = NSBezierPath()
            let x0: CGFloat = 2.5, x1: CGFloat = 15.5, h: CGFloat = 6.5, r: CGFloat = 2.5
            island.move(to: NSPoint(x: x0, y: 1.5))
            island.line(to: NSPoint(x: x0, y: h - r))
            island.appendArc(withCenter: NSPoint(x: x0 + r, y: h - r), radius: r, startAngle: 180, endAngle: 90, clockwise: true)
            island.line(to: NSPoint(x: x1 - r, y: h))
            island.appendArc(withCenter: NSPoint(x: x1 - r, y: h - r), radius: r, startAngle: 90, endAngle: 0, clockwise: true)
            island.line(to: NSPoint(x: x1, y: 1.5))
            island.close()
            island.fill()
            // ✦ (four-point star) below.
            let c = NSPoint(x: 9, y: 12.3), R: CGFloat = 5.2, k: CGFloat = 2.2
            let star = NSBezierPath()
            star.move(to: NSPoint(x: c.x, y: c.y - R))
            star.curve(to: NSPoint(x: c.x + R, y: c.y), controlPoint1: NSPoint(x: c.x + k * 0.35, y: c.y - k * 0.35), controlPoint2: NSPoint(x: c.x + k * 0.35, y: c.y - k * 0.35))
            star.curve(to: NSPoint(x: c.x, y: c.y + R), controlPoint1: NSPoint(x: c.x + k * 0.35, y: c.y + k * 0.35), controlPoint2: NSPoint(x: c.x + k * 0.35, y: c.y + k * 0.35))
            star.curve(to: NSPoint(x: c.x - R, y: c.y), controlPoint1: NSPoint(x: c.x - k * 0.35, y: c.y + k * 0.35), controlPoint2: NSPoint(x: c.x - k * 0.35, y: c.y + k * 0.35))
            star.curve(to: NSPoint(x: c.x, y: c.y - R), controlPoint1: NSPoint(x: c.x - k * 0.35, y: c.y - k * 0.35), controlPoint2: NSPoint(x: c.x - k * 0.35, y: c.y - k * 0.35))
            star.close()
            star.fill()
            return true
        }
        img.isTemplate = true
        img.accessibilityDescription = "Tourbillon"
        return img
    }

    func menuNeedsUpdate(_ menu: NSMenu) { rebuild() }

    /// Just Settings and Quit; the launcher and clipboard keep their hotkeys.
    private func rebuild() {
        menu.removeAllItems()
        let settings = NSMenuItem(title: "Settings…", action: #selector(settings), keyEquivalent: ",")
        settings.keyEquivalentModifierMask = .command
        settings.target = self
        menu.addItem(settings)
        menu.addItem(.separator())
        let quit = NSMenuItem(title: "Quit Tourbillon", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        quit.keyEquivalentModifierMask = .command
        menu.addItem(quit)
    }

    @objc private func settings() { onSettings?() }
}
