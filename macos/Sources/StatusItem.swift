// Menu bar icon: a monochrome template version of the app icon (the island
// hanging from the top edge, with ✦ below) and a small menu.
import AppKit

final class StatusItemController: NSObject, NSMenuDelegate {
    private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    private let menu = NSMenu()
    var onLauncher: (() -> Void)?
    var onClipboard: (() -> Void)?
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

    private func rebuild() {
        menu.removeAllItems()
        let cfg = Core.config()
        let open = NSMenuItem(title: "Open Launcher", action: #selector(launcher), keyEquivalent: "")
        apply(cfg?.launcher.hotkey, to: open)
        let clip = NSMenuItem(title: "Clipboard History", action: #selector(clipboard), keyEquivalent: "")
        apply(cfg?.launcher.clipboard_hotkey, to: clip)
        let settings = NSMenuItem(title: "Settings…", action: #selector(settings), keyEquivalent: ",")
        settings.keyEquivalentModifierMask = .command
        for i in [open, clip, settings] { i.target = self; menu.addItem(i) }
        menu.addItem(.separator())
        let quit = NSMenuItem(title: "Quit Tourbillon", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        quit.keyEquivalentModifierMask = .command
        menu.addItem(quit)
    }

    /// Show the global shortcut next to the item, the way menus show key equivalents.
    private func apply(_ shortcut: String?, to item: NSMenuItem) {
        guard let s = shortcut, let (code, mods) = Core.parseShortcut(s) else { return }
        guard let key = StatusItemController.keyEquivalent(code) else {
            item.title += "    " + Core.glyphs(s).joined()
            return
        }
        var m: NSEvent.ModifierFlags = []
        if mods & 1 != 0 { m.insert(.control) }
        if mods & 2 != 0 { m.insert(.option) }
        if mods & 4 != 0 { m.insert(.shift) }
        if mods & 8 != 0 { m.insert(.command) }
        item.keyEquivalent = key
        item.keyEquivalentModifierMask = m
    }

    static func keyEquivalent(_ code: UInt16) -> String? {
        func f(_ c: Int) -> String { String(Character(UnicodeScalar(c)!)) }
        switch code {
        case 49: return " "
        case 36: return "\r"
        case 48: return "\t"
        case 51: return f(0x08)
        case 53: return f(0x1B)
        case 123: return f(NSLeftArrowFunctionKey)
        case 124: return f(NSRightArrowFunctionKey)
        case 125: return f(NSDownArrowFunctionKey)
        case 126: return f(NSUpArrowFunctionKey)
        default:
            let g = Core.glyphs(Core.makeShortcut(keyCode: code, mods: 8) ?? "").last ?? ""
            return g.count == 1 ? g.lowercased() : nil
        }
    }

    @objc private func launcher() { onLauncher?() }
    @objc private func clipboard() { onClipboard?() }
    @objc private func settings() { onSettings?() }
}
