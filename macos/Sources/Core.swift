// Swift wrappers over the Rust core (src/ffi.rs). Main thread only.
import AppKit

struct Row: Decodable, Equatable {
    var id: String
    var kind: String
    var title: String
    var highlight: [Int]?
    var path: String?
    var keys: [String]?
}

struct QueryResult: Decodable {
    var rows: [Row]
    var completion: String?
}

struct ClipRow: Decodable, Equatable {
    var id: UInt64
    var kind: String
    var title: String
    var app_name: String?
    var time: UInt64
    var color: String?
    var path: String?
}

struct SnapRow: Decodable, Equatable {
    var id: String
    var title: String
    var group: String
    var keys: [String]?
}

struct ActionResult: Decodable {
    var ok: Bool
    var message: String?
}

/// What the button-capture field recognised, or when to ask again.
struct CaptureResult: Decodable {
    var button: Int?
    var trigger: String?
    var deadline: Double?
}

struct KeysStatus: Decodable {
    var running: Bool
    var note: String?
    var trusted: Bool
    var gecko_running: Bool
    var hyper_remapped: Bool
    var mouse_running: Bool?
    /// [mouse] has something turned on (so the tap should run).
    var mouse_wanted: Bool?
    var mouse_note: String?
    var config_path: String
    var config_exists: Bool
    var config_error: String?
    /// Set while the file's [mouse] is invalid: mouse settings can't be edited.
    var mouse_config_error: String?
    var history_count: Int
}

// MARK: - shortcuts.toml mirror

struct AppHotkey: Codable, Equatable, Identifiable {
    var name: String
    var bundle_id: String
    var path: String?
    var shortcut: String?
    var id: String { bundle_id }
}

struct KeyAlias: Codable, Equatable {
    var bundle_id: String
    var app_name: String
    var from: String
    var to: String
}

struct LauncherConfig: Codable, Equatable {
    var hotkey: String
    var clipboard_hotkey: String
    var browser: String
    var search_url: String
    var launch_at_login: Bool
}

struct ClipboardConfig: Codable, Equatable {
    var history: Int
    var skip_concealed: Bool
    var ignore: [String]
}

struct PerfConfig: Codable, Equatable {
    var accent: Bool
    var extras: [String]
    static let defaults = PerfConfig(accent: false, extras: [])
}

/// One `[[mouse.buttons]]` entry. action: "key:cmd+[", "snap:left_half",
/// "app:<bundle id>", "launcher" or "clipboard".
struct MouseBinding: Codable, Hashable {
    var button: Int
    var trigger: String   // click | double_click | hold
    var action: String
}

struct MouseConfig: Codable, Equatable {
    var reverse_wheel: Bool
    var linear_wheel: Bool
    var wheel_lines: Int
    var hold_ms: Int
    var double_click_ms: Int
    var buttons: [MouseBinding]
    static let defaults = MouseConfig(reverse_wheel: false, linear_wheel: false, wheel_lines: 3,
                                      hold_ms: 250, double_click_ms: 260, buttons: [])
}

struct KeysConfig: Codable, Equatable {
    var enabled: Bool
    var hyper_key: Bool
    var hyper_tap_escape: Bool
    var hide_if_frontmost: Bool
    var snap: [String: String]
    var apps: [AppHotkey]
    var aliases: [KeyAlias]
    var launcher: LauncherConfig
    var clipboard: ClipboardConfig
    var perf: PerfConfig
    var mouse: MouseConfig
}

enum Core {
    private static func take(_ p: UnsafeMutablePointer<CChar>?) -> String? {
        guard let p else { return nil }
        defer { tb_free_string(p) }
        return String(cString: p)
    }

    private static func decode<T: Decodable>(_ type: T.Type, _ p: UnsafeMutablePointer<CChar>?) -> T? {
        guard let s = take(p), let d = s.data(using: .utf8) else { return nil }
        do { return try JSONDecoder().decode(T.self, from: d) } catch {
            NSLog("tourbillon: decode \(T.self) failed: \(error) in \(s.prefix(300))")
            return nil
        }
    }

    @discardableResult
    static func initialise(noKeys: Bool) -> KeysStatus? { decode(KeysStatus.self, tb_init(noKeys)) }
    static func shutdown() { tb_shutdown() }
    static func reindex(force: Bool = false) { tb_reindex(force) }

    static func query(_ q: String) -> QueryResult {
        decode(QueryResult.self, tb_query(q)) ?? QueryResult(rows: [], completion: nil)
    }
    static func needsConfirmation(_ id: String) -> Bool { tb_needs_confirmation(id) }
    static func activate(_ id: String, pid: pid_t) -> ActionResult {
        decode(ActionResult.self, tb_activate(id, pid)) ?? ActionResult(ok: false, message: "no result")
    }
    static func snaps(_ q: String = "") -> [SnapRow] { decode([SnapRow].self, tb_snap_list(q)) ?? [] }

    static func clipPoll() -> Bool { tb_clip_poll() }
    static func clipSave() { tb_clip_save() }
    static func clips(_ q: String) -> [ClipRow] { decode([ClipRow].self, tb_clip_list(q)) ?? [] }
    static func clipCopy(_ id: UInt64) -> Bool { tb_clip_copy(id) }
    static func clipDelete(_ id: UInt64) { _ = tb_clip_delete(id) }
    static func clipClear() { tb_clip_clear() }
    static func clipImage(_ id: UInt64) -> NSImage? {
        var len = 0
        guard let p = tb_clip_image(id, &len) else { return nil }
        let data = Data(bytes: p, count: len)
        tb_free_bytes(p, len)
        return NSImage(data: data)
    }
    static func postPaste() { tb_post_paste() }

    static func config() -> KeysConfig? { decode(KeysConfig.self, tb_config_get()) }
    /// Save a change: `c` is the window's config, based on the snapshot of
    /// `generation`. The core applies only what differs from that snapshot,
    /// to the file as it is on disk now.
    static func setConfig(_ c: KeysConfig, generation: UInt64) -> ActionResult {
        guard let d = try? JSONEncoder().encode(c), let s = String(data: d, encoding: .utf8) else {
            return ActionResult(ok: false, message: "encode failed")
        }
        return decode(ActionResult.self, tb_config_set(s, generation)) ?? ActionResult(ok: false, message: "no result")
    }
    /// Changes whenever the core's config changes (a save or a re-read of the file).
    static func configGeneration() -> UInt64 { tb_config_generation() }

    private static var glyphCache: [String: [String]] = [:]
    static func glyphs(_ shortcut: String?) -> [String] {
        guard let s = shortcut, !s.isEmpty else { return [] }
        if let g = glyphCache[s] { return g }
        let g = decode([String].self, tb_shortcut_glyphs(s)) ?? []
        glyphCache[s] = g
        return g
    }
    /// mods: 1 ctrl, 2 opt, 4 shift, 8 cmd.
    static func makeShortcut(keyCode: UInt16, mods: UInt8) -> String? { take(tb_shortcut_make(keyCode, mods)) }
    /// Any key (no modifier needed), for keys pressed by mouse buttons.
    static func makeKey(keyCode: UInt16, mods: UInt8) -> String? { take(tb_key_make(keyCode, mods)) }
    static func parseShortcut(_ s: String) -> (UInt16, UInt8)? {
        guard let a = decode([Int].self, tb_shortcut_parse(s)), a.count == 2 else { return nil }
        return (UInt16(a[0]), UInt8(a[1]))
    }

    static func setHotkeyCallback(_ cb: @escaping @convention(c) (UInt32) -> Void) { tb_set_hotkey_callback(cb) }
    @discardableResult
    static func keysRefresh() -> KeysStatus? { decode(KeysStatus.self, tb_keys_refresh()) }
    static func keysStatus() -> KeysStatus? { decode(KeysStatus.self, tb_keys_status()) }
    static func keysRunning() -> Bool { tb_keys_running() }
    static func setRecording(_ on: Bool) { tb_keys_set_recording(on) }
    @discardableResult
    static func mouseRefresh() -> KeysStatus? { decode(KeysStatus.self, tb_mouse_refresh()) }
    /// The pointer is over the button-capture field: the tap lets presses through.
    static func mouseSetCapturing(_ on: Bool) { tb_mouse_set_capturing(on) }
    /// kind 0 down, 1 up, 2 tick; `now` in NSEvent timestamp seconds (system uptime).
    static func mouseCapture(kind: UInt8, button: UInt8, now: TimeInterval) -> CaptureResult? {
        decode(CaptureResult.self, tb_mouse_capture(kind, button, now))
    }
    @discardableResult
    static func requestAccessibility() -> Bool { tb_request_accessibility() }

    /// needs: 1 temperatures, 2 extras, 4 top processes, 8 clocks + bandwidth.
    static func perfStart(intervalMs: UInt32 = 1000, needs: UInt32 = 0) { tb_perf_start(intervalMs, needs) }
    static func perfStop() { tb_perf_stop() }
    static func perfSeq() -> UInt64 { tb_perf_seq() }
    static func perfLatest() -> PerfSample? { decode(PerfSample?.self, tb_perf_latest()) ?? nil }
    static func perfHistory() -> [PerfSample] { decode([PerfSample].self, tb_perf_history()) ?? [] }
}

/// Gecko modifier bits from Cocoa flags.
func geckoMods(_ f: NSEvent.ModifierFlags) -> UInt8 {
    var m: UInt8 = 0
    if f.contains(.control) { m |= 1 }
    if f.contains(.option) { m |= 2 }
    if f.contains(.shift) { m |= 4 }
    if f.contains(.command) { m |= 8 }
    return m
}
