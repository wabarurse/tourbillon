// Global launcher hotkeys via Carbon RegisterEventHotKey (no permission needed).
// When the Rust keyboard tap runs it also owns these shortcuts (so they work
// with the hyper key); it swallows them, so the two never both fire.
import AppKit
import Carbon.HIToolbox

final class HotKeys {
    static let shared = HotKeys()
    var handler: ((UInt32) -> Void)?
    private var refs: [EventHotKeyRef] = []
    private var installed = false

    private func installHandler() {
        guard !installed else { return }
        installed = true
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, event, _ in
            var hk = EventHotKeyID()
            GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                              nil, MemoryLayout<EventHotKeyID>.size, nil, &hk)
            let id = hk.id
            DispatchQueue.main.async { HotKeys.shared.handler?(id) }
            return noErr
        }, 1, &spec, nil, nil)
    }

    /// Register `(shortcut string, id)` pairs, replacing earlier ones.
    func register(_ list: [(String, UInt32)]) {
        installHandler()
        unregisterAll()
        for (s, id) in list {
            guard let (code, mods) = Core.parseShortcut(s) else { continue }
            var carbon: UInt32 = 0
            if mods & 1 != 0 { carbon |= UInt32(controlKey) }
            if mods & 2 != 0 { carbon |= UInt32(optionKey) }
            if mods & 4 != 0 { carbon |= UInt32(shiftKey) }
            if mods & 8 != 0 { carbon |= UInt32(cmdKey) }
            var ref: EventHotKeyRef?
            let hkID = EventHotKeyID(signature: OSType(0x54424C4E), id: id) // 'TBLN'
            let err = RegisterEventHotKey(UInt32(code), carbon, hkID, GetApplicationEventTarget(), 0, &ref)
            if err == noErr, let ref { refs.append(ref) } else { NSLog("tourbillon: couldn't register \(s) (\(err))") }
        }
    }

    func unregisterAll() {
        for r in refs { UnregisterEventHotKey(r) }
        refs.removeAll()
    }
}
