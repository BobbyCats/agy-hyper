import AppKit
import Combine
import ImageIO
import Darwin
import Foundation
import SwiftUI

// MARK: - Daemon JSON Contracts

struct AnyScalarString: Decodable, Equatable {
    let value: String
    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if let s = try? c.decode(String.self) {
            self.value = s
        } else if let i = try? c.decode(Int.self) {
            self.value = String(i)
        } else if let d = try? c.decode(Double.self) {
            self.value = String(d)
        } else if let b = try? c.decode(Bool.self) {
            self.value = b ? "true" : "false"
        } else {
            self.value = ""
        }
    }
}

struct QuotaAlertItem: Decodable, Identifiable, Equatable {
    let code: String
    let severity: String
    let title: String
    let detail: String
    let action_hint: String?
    let session_id: String?
    let metric_value: Double?
    let params: [String: String]

    var id: String { "\(code)-\(session_id ?? title)" }

    var isAbnormal: Bool {
        let s = severity.lowercased()
        return s == "critical" || s == "error" || s == "warning"
    }

    enum CodingKeys: String, CodingKey {
        case code, severity, title, detail, action_hint, session_id, metric_value, params
    }

    init(
        code: String,
        severity: String,
        title: String,
        detail: String,
        action_hint: String? = nil,
        session_id: String? = nil,
        metric_value: Double? = nil,
        params: [String: String] = [:]
    ) {
        self.code = code
        self.severity = severity
        self.title = title
        self.detail = detail
        self.action_hint = action_hint
        self.session_id = session_id
        self.metric_value = metric_value
        self.params = params
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.code = (try? c.decodeIfPresent(String.self, forKey: .code)) ?? ""
        self.severity = (try? c.decodeIfPresent(String.self, forKey: .severity)) ?? "info"
        self.title = (try? c.decodeIfPresent(String.self, forKey: .title)) ?? ""
        self.detail = (try? c.decodeIfPresent(String.self, forKey: .detail)) ?? ""
        self.action_hint = try? c.decodeIfPresent(String.self, forKey: .action_hint)
        self.session_id = try? c.decodeIfPresent(String.self, forKey: .session_id)
        self.metric_value = try? c.decodeIfPresent(Double.self, forKey: .metric_value)
        if let raw = try? c.decodeIfPresent([String: AnyScalarString].self, forKey: .params) {
            self.params = raw.mapValues(\.value)
        } else {
            self.params = [:]
        }
    }
}

struct SnapshotAlertsPayload: Decodable, Equatable {
    let quota_alerts: [QuotaAlertItem]?
    let orchestrator_active: Bool?
}

struct RadarSessionItem: Decodable, Identifiable, Equatable {
    let id: String
    let client: String
    let title: String
    let group: String
    let code: String
    let workspace: String
    let live_state: String
    let state_reason: String
    let updated_at_ms: UInt64
    let open_url: String?
}

struct SessionRadarPayload: Decodable, Equatable {
    let ok: Bool
    let waiting_count: Int
    let stalled_count: Int
    let unread_count: Int
    let running_count: Int
    let sound_enabled: Bool
    let ui_language: String?
    let glyph_style: String?
    let attention_items: [RadarSessionItem]
    let recent_items: [RadarSessionItem]
    let quota_alerts: [QuotaAlertItem]?
    let burn_pet_enabled: Bool?
    let burn_pet_id: String?
    let burn_pet_sfw: Bool?
    let burn_pet_size: String?
    let orchestrator_active: Bool?

    init(
        ok: Bool,
        waiting_count: Int,
        stalled_count: Int,
        unread_count: Int,
        running_count: Int,
        sound_enabled: Bool,
        ui_language: String?,
        glyph_style: String?,
        attention_items: [RadarSessionItem],
        recent_items: [RadarSessionItem],
        quota_alerts: [QuotaAlertItem]? = nil,
        burn_pet_enabled: Bool? = nil,
        burn_pet_id: String? = nil,
        burn_pet_sfw: Bool? = nil,
        burn_pet_size: String? = nil,
        orchestrator_active: Bool? = nil
    ) {
        self.ok = ok
        self.waiting_count = waiting_count
        self.stalled_count = stalled_count
        self.unread_count = unread_count
        self.running_count = running_count
        self.sound_enabled = sound_enabled
        self.ui_language = ui_language
        self.glyph_style = glyph_style
        self.attention_items = attention_items
        self.recent_items = recent_items
        self.quota_alerts = quota_alerts
        self.burn_pet_enabled = burn_pet_enabled
        self.burn_pet_id = burn_pet_id
        self.burn_pet_sfw = burn_pet_sfw
        self.burn_pet_size = burn_pet_size
        self.orchestrator_active = orchestrator_active
    }
}

struct DaemonEnvelope<T: Decodable>: Decodable {
    let status: String
    let data: T?
}

// MARK: - Shared JSON i18n Loader (Zero Hardcoded UI Copy)

final class SharedLocalizer: @unchecked Sendable {
    static let supported = ["zh-CN", "en", "ja"]
    private let bundles: [String: [String: Any]]

    init() {
        var loaded: [String: [String: Any]] = [:]
        if let dir = Self.resolveLocalesDir() {
            for code in Self.supported {
                let url = dir.appendingPathComponent("\(code).json")
                if let data = try? Data(contentsOf: url),
                   let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                    loaded[code] = obj
                }
            }
        }
        self.bundles = loaded
    }

    static func resolveLocalesDir() -> URL? {
        if let custom = ProcessInfo.processInfo.environment["AGY_HYPER_LOCALES_DIR"], !custom.isEmpty {
            let url = URL(fileURLWithPath: custom)
            if FileManager.default.fileExists(atPath: url.path) { return url }
        }
        let arg0 = URL(fileURLWithPath: CommandLine.arguments[0]).resolvingSymlinksInPath()
        let binDir = arg0.deletingLastPathComponent()
        let candidates = [
            URL(fileURLWithPath: FileManager.default.currentDirectoryPath).appendingPathComponent("plugin/sidecars/hyper_deck/locales"),
            binDir.deletingLastPathComponent().appendingPathComponent("sidecars/hyper_deck/locales"),
            binDir.deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("plugin/sidecars/hyper_deck/locales"),
            URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent(".gemini/config/plugins/agy-hyper/sidecars/hyper_deck/locales"),
        ]
        return candidates.first { FileManager.default.fileExists(atPath: $0.path) }
    }

    static func detectSystemLanguage() -> String {
        let pref = (Locale.preferredLanguages.first ?? "en").lowercased()
        if pref.hasPrefix("zh") { return "zh-CN" }
        if pref.hasPrefix("ja") { return "ja" }
        return "en"
    }

    func resolveLanguage(_ configured: String?) -> String {
        let raw = (configured ?? "auto").trimmingCharacters(in: .whitespacesAndNewlines)
        if Self.supported.contains(raw) { return raw }
        return Self.detectSystemLanguage()
    }

    func t(_ keyPath: String, lang: String, vars: [String: String] = [:]) -> String {
        let parts = keyPath.split(separator: ".").map(String.init)
        let raw = lookup(parts, in: bundles[lang])
            ?? lookup(parts, in: bundles["en"])
            ?? keyPath
        var out = raw
        for (k, v) in vars {
            out = out.replacingOccurrences(of: "{{\(k)}}", with: v)
        }
        return out
    }

    private func lookup(_ parts: [String], in dict: [String: Any]?) -> String? {
        guard var cur: Any = dict else { return nil }
        for p in parts {
            guard let next = (cur as? [String: Any])?[p] else { return nil }
            cur = next
        }
        return cur as? String
    }
}

// MARK: - Sub-Millisecond UDS Client

enum HyperUdsClient {
    static func socketPath() -> String {
        if let custom = ProcessInfo.processInfo.environment["AGY_HYPER_DATA_DIR"], !custom.isEmpty {
            return (custom as NSString).appendingPathComponent("run/agy-hyper-v1.sock")
        }
        return (NSHomeDirectory() as NSString)
            .appendingPathComponent(".gemini/antigravity/agy-hyper/run/agy-hyper-v1.sock")
    }

    static func sendRaw(_ jsonLine: String) -> Data? {
        let path = socketPath()
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        defer { close(fd) }

        var tv = timeval(tv_sec: 1, tv_usec: 500_000)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let utf8 = Array(path.utf8CString)
        let maxLen = MemoryLayout.size(ofValue: addr.sun_path)
        guard utf8.count <= maxLen else { return nil }
        withUnsafeMutablePointer(to: &addr.sun_path) { ptr in
            ptr.withMemoryRebound(to: CChar.self, capacity: maxLen) { dst in
                for (idx, ch) in utf8.enumerated() { dst[idx] = ch }
            }
        }

        let connectRes = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                connect(fd, sa, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connectRes == 0 else { return nil }

        let payload = Array((jsonLine + "\n").utf8)
        let sent = payload.withUnsafeBytes { rawBuf in
            Darwin.write(fd, rawBuf.baseAddress, rawBuf.count)
        }
        guard sent == payload.count else { return nil }

        var out = Data()
        var chunk = [UInt8](repeating: 0, count: 8192)
        while true {
            let n = Darwin.read(fd, &chunk, chunk.count)
            if n <= 0 { break }
            out.append(chunk, count: n)
            if chunk[0..<n].contains(0x0A) { break }
        }
        return out.isEmpty ? nil : out
    }

    static func fetchRadar() -> SessionRadarPayload? {
        guard let raw = sendRaw(#"{"op":"session_radar","recent_limit":6}"#) else { return nil }
        return try? JSONDecoder().decode(DaemonEnvelope<SessionRadarPayload>.self, from: raw).data
    }

    static func fetchSnapshotAlerts() -> SnapshotAlertsPayload? {
        guard let raw = sendRaw(#"{"op":"snapshot"}"#) else { return nil }
        return try? JSONDecoder().decode(DaemonEnvelope<SnapshotAlertsPayload>.self, from: raw).data
    }

    static func sendJson(_ obj: [String: Any]) {
        if let data = try? JSONSerialization.data(withJSONObject: obj),
           let s = String(data: data, encoding: .utf8) {
            _ = sendRaw(s)
        }
    }
}

// MARK: - Observable Radar Store

@MainActor
final class RadarStore: ObservableObject {
    @Published var payload: SessionRadarPayload?
    @Published var quotaAlerts: [QuotaAlertItem] = []
    @Published var orchestratorActive: Bool = false
    @Published var lang: String
    @Published var glyphStyle: String = "waveform"
    @Published var isSyncingTitles: Bool = false
    @Published var isPopoverShown: Bool = false
    let i18n = SharedLocalizer()
    private var lastAlertFetchAt: Date = .distantPast
    private var refreshGeneration = 0
    private var polling = false

    var abnormalAlerts: [QuotaAlertItem] {
        quotaAlerts.filter { $0.isAbnormal }
    }

    init() {
        self.lang = SharedLocalizer.detectSystemLanguage()
    }

    func refresh(forceAlerts: Bool = false) {
        refreshGeneration += 1
        let fetched = HyperUdsClient.fetchRadar()
        let snapshot = Self.fetchRadarAlerts(fetched, refreshAlerts: shouldFetchAlerts(forceAlerts))
        applyRadar(fetched, snapshot: snapshot)
    }

    func pollRadar(onUpdate: @escaping @MainActor () -> Void) {
        guard !polling else { return }
        polling = true
        let generation = refreshGeneration
        let refreshAlerts = shouldFetchAlerts(false)
        DispatchQueue.global(qos: .utility).async { [weak self] in
            let fetched = HyperUdsClient.fetchRadar()
            let snapshot = Self.fetchRadarAlerts(fetched, refreshAlerts: refreshAlerts)
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.polling = false
                guard self.refreshGeneration == generation else { return }
                self.applyRadar(fetched, snapshot: snapshot)
                onUpdate()
            }
        }
    }

    private func shouldFetchAlerts(_ force: Bool) -> Bool {
        force || Date().timeIntervalSince(lastAlertFetchAt) >= 6
    }

    private nonisolated static func fetchRadarAlerts(
        _ payload: SessionRadarPayload?, refreshAlerts: Bool
    ) -> SnapshotAlertsPayload? {
        guard let payload, refreshAlerts, payload.quota_alerts == nil,
              payload.orchestrator_active == nil else { return nil }
        return HyperUdsClient.fetchSnapshotAlerts()
    }

    private func applyRadar(_ fetched: SessionRadarPayload?, snapshot: SnapshotAlertsPayload?) {
        if let p = fetched {
            if let enabled = p.burn_pet_enabled, burnPetEnabled != enabled { burnPetEnabled = enabled }
            if let id = p.burn_pet_id, burnPetID != id { burnPetID = id }
            if let size = p.burn_pet_size, burnPetSize != size { burnPetSize = size }
            if let sfw = p.burn_pet_sfw, burnPetSFW != sfw { burnPetSFW = sfw }
            let resolved = i18n.resolveLanguage(p.ui_language)
            if lang != resolved { lang = resolved }
            if let gs = p.glyph_style, !gs.isEmpty, glyphStyle != gs {
                glyphStyle = gs
            }
            if p.quota_alerts != nil || p.orchestrator_active != nil {
                let nextAlerts = p.quota_alerts ?? []
                let nextOrch = p.orchestrator_active ?? false
                if quotaAlerts != nextAlerts { quotaAlerts = nextAlerts }
                if orchestratorActive != nextOrch { orchestratorActive = nextOrch }
            } else if let snapshot {
                lastAlertFetchAt = Date()
                let nextAlerts = snapshot.quota_alerts ?? []
                let nextOrch = snapshot.orchestrator_active ?? false
                if quotaAlerts != nextAlerts { quotaAlerts = nextAlerts }
                if orchestratorActive != nextOrch { orchestratorActive = nextOrch }
            }
        } else {
            if !quotaAlerts.isEmpty { quotaAlerts = [] }
            if orchestratorActive { orchestratorActive = false }
        }
        if payload != fetched {
            payload = fetched
        }
    }

    func t(_ key: String, _ vars: [String: String] = [:]) -> String {
        i18n.t(key, lang: lang, vars: vars)
    }

    @Published private(set) var burnPetEnabled = false
    @Published private(set) var burnPetID = ""
    @Published private(set) var burnPetSize = "md"
    @Published private(set) var burnPetSFW = false

    var burnPetState: BurnPetState {
        if (payload?.waiting_count ?? 0) > 0 { return .waiting }
        if (payload?.stalled_count ?? 0) > 0 || abnormalAlerts.contains(where: { $0.severity == "critical" || $0.severity == "error" }) { return .failed }
        let running = payload?.running_count ?? 0
        if running >= 2 { return .running }
        if (payload?.unread_count ?? 0) > 0 { return .jumping }
        return running == 1 ? .review : .idle
    }

    var burnPetFocus: RadarSessionItem? {
        let items = payload?.attention_items ?? []
        return items.first { $0.live_state == "waiting" } ?? items.first { $0.live_state == "unread" }
    }

    var burnPetHint: String? {
        if burnPetFocus != nil { return t("menubar.pet_focus") }
        if [.idle, .review].contains(burnPetState) { return t("menubar.pet_poke") }
        return nil
    }

    func updatePet(_ request: [String: Any]) {
        HyperUdsClient.sendJson(request)
        refresh()
    }

    func setBurnPetEnabled(_ enabled: Bool) {
        updatePet(["op": "set_toggle", "key": "burn_pet_enabled", "value": enabled])
    }

    func selectLanguage(_ code: String) {
        lang = code
        HyperUdsClient.sendJson(["op": "set_language", "language": code])
        refresh()
    }

    func selectGlyphStyle(_ style: String) {
        glyphStyle = style
        HyperUdsClient.sendJson(["op": "set_glyph_style", "style": style])
        refresh()
    }

    func toggleSound() {
        let next = !(payload?.sound_enabled ?? true)
        HyperUdsClient.sendJson([
            "op": "set_toggle",
            "key": "enable_radar_sound",
            "value": next,
        ])
        refresh()
    }

    func syncTitles() {
        guard !isSyncingTitles else { return }
        isSyncingTitles = true
        let storeRef = self
        DispatchQueue.global(qos: .userInitiated).async {
            HyperUdsClient.sendJson(["op": "namer_sync", "limit": 16])
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.8) {
                storeRef.refresh()
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + 5.0) {
                storeRef.isSyncingTitles = false
                storeRef.refresh()
            }
        }
    }

    func formatAge(_ tsMs: UInt64) -> String {
        guard tsMs > 0 else { return "—" }
        let nowMs = UInt64(Date().timeIntervalSince1970 * 1000)
        let sec = nowMs > tsMs ? Int((nowMs - tsMs) / 1000) : 0
        if sec < 5 { return t("menubar.age_now") }
        if sec < 60 { return t("menubar.age_s", ["n": "\(sec)"]) }
        let min = sec / 60
        if min < 60 { return t("menubar.age_m", ["n": "\(min)"]) }
        let hr = min / 60
        if hr < 24 { return t("menubar.age_h", ["n": "\(hr)"]) }
        return t("menubar.age_d", ["n": "\(hr / 24)"])
    }

    static func cleanTitle(_ raw: String, code: String, group: String) -> String {
        let s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !s.isEmpty else { return s }
        // Strip duplicate `<Code>·` when group pill is already displayed right beneath
        let parts = s.split(separator: " ", maxSplits: 1, omittingEmptySubsequences: true)
        if parts.count == 2 {
            let emoji = String(parts[0])
            let body = String(parts[1])
            if let dotIdx = body.firstIndex(of: "·") {
                let prefix = String(body[..<dotIdx]).trimmingCharacters(in: .whitespaces)
                let rest = String(body[body.index(after: dotIdx)...]).trimmingCharacters(in: .whitespaces)
                if !prefix.isEmpty,
                   !rest.isEmpty,
                   (prefix.caseInsensitiveCompare(code) == .orderedSame || group.localizedCaseInsensitiveContains(prefix)) {
                    return "\(emoji) \(rest)"
                }
            }
        }
        return s
    }
}

// MARK: - 120Hz ProMotion Open-Source Inspired Animated Status Glyphs

enum RadarPalette {
    static func color(for state: String) -> Color {
        switch state {
        case "waiting": return Color(red: 0.96, green: 0.62, blue: 0.08)
        case "stalled": return Color(red: 0.94, green: 0.28, blue: 0.38)
        case "unread":  return Color(red: 0.16, green: 0.64, blue: 0.96)
        case "running": return Color(red: 0.14, green: 0.76, blue: 0.52)
        default:        return Color.secondary
        }
    }
}

struct LiveWaveformGlyph: View {
    let state: String
    let style: String
    let size: CGFloat
    var paused: Bool = false

    var body: some View {
        let tint = RadarPalette.color(for: state)
        Group {
            switch state {
            case "running":
                TimelineView(.animation(minimumInterval: 1.0 / 8.0, paused: paused)) { timeline in
                    let t = timeline.date.timeIntervalSinceReferenceDate
                    Canvas { ctx, sz in
                        if style == "pulse_rings" {
                            // uiball/ldrs `l-ripples`: dual expanding concentric wave rings
                            let center = CGPoint(x: sz.width / 2, y: sz.height / 2)
                            let maxR = min(sz.width, sz.height) * 0.46
                            for offset in [0.0, 0.5] {
                                let p = (t * 0.65 + offset).truncatingRemainder(dividingBy: 1.0)
                                let r = max(1.5, maxR * p)
                                let alpha = 1.0 - p
                                var ring = Path()
                                ring.addArc(center: center, radius: r, startAngle: .zero, endAngle: .degrees(360), clockwise: false)
                                ctx.stroke(ring, with: .color(tint.opacity(alpha)), lineWidth: 1.45)
                            }
                            let coreR: CGFloat = 1.9
                            ctx.fill(
                                Path(ellipseIn: CGRect(x: center.x - coreR, y: center.y - coreR, width: coreR * 2, height: coreR * 2)),
                                with: .color(tint)
                            )
                        } else if style == "bars_fade" {
                            // n3r4zzurr0/svg-spinners `bars-scale-fade`
                            let count = 3
                            let barW = sz.width * 0.19
                            let gap = (sz.width - barW * CGFloat(count)) / CGFloat(count + 1)
                            for i in 0..<count {
                                let phase = t * 6.2 - Double(i) * 0.85
                                let norm = (sin(phase) + 1.0) * 0.5
                                let h = sz.height * (0.34 + 0.56 * norm)
                                let x = gap + CGFloat(i) * (barW + gap)
                                let y = (sz.height - h) * 0.5
                                let rect = CGRect(x: x, y: y, width: barW, height: h)
                                ctx.fill(
                                    Path(roundedRect: rect, cornerRadius: barW * 0.5),
                                    with: .color(tint.opacity(0.42 + 0.58 * norm))
                                )
                            }
                        } else {
                            // Default: uiball/ldrs `l-waveform` 4-bar harmonic traveling sine wave
                            let count = 4
                            let barW = sz.width * 0.145
                            let totalBarsW = barW * CGFloat(count)
                            let gap = (sz.width - totalBarsW) / CGFloat(count + 1)
                            for i in 0..<count {
                                let phase = t * 6.8 - Double(i) * 1.05
                                let norm = (sin(phase) + 1.0) * 0.5
                                let h = sz.height * (0.26 + 0.64 * norm)
                                let x = gap + CGFloat(i) * (barW + gap)
                                let y = (sz.height - h) * 0.5
                                let rect = CGRect(x: x, y: y, width: barW, height: h)
                                ctx.fill(
                                    Path(roundedRect: rect, cornerRadius: barW * 0.5),
                                    with: .color(tint.opacity(0.56 + 0.44 * norm))
                                )
                            }
                        }
                    }
                }
            case "waiting":
                // uiball/ldrs `l-dot-wave`: 3 traveling prompt beads
                TimelineView(.animation(minimumInterval: 1.0 / 8.0, paused: paused)) { timeline in
                    let t = timeline.date.timeIntervalSinceReferenceDate
                    Canvas { ctx, sz in
                        let r = sz.width * 0.115
                        let xs = [sz.width * 0.22, sz.width * 0.50, sz.width * 0.78]
                        for (i, cx) in xs.enumerated() {
                            let wave = sin(t * 5.2 - Double(i) * 0.95)
                            let cy = sz.height * 0.5 + CGFloat(wave) * (sz.height * 0.14)
                            let alpha = 0.55 + 0.45 * ((wave + 1.0) * 0.5)
                            ctx.fill(
                                Path(ellipseIn: CGRect(x: cx - r, y: cy - r, width: r * 2, height: r * 2)),
                                with: .color(tint.opacity(alpha))
                            )
                        }
                    }
                }
            case "unread":
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: size * 0.88, weight: .semibold))
                    .foregroundStyle(tint)
            case "stalled":
                Image(systemName: "waveform.slash")
                    .font(.system(size: size * 0.84, weight: .semibold))
                    .foregroundStyle(tint)
            default:
                Image(systemName: "waveform")
                    .font(.system(size: size * 0.78, weight: .regular))
                    .foregroundStyle(Color.secondary.opacity(0.55))
            }
        }
        .frame(width: size, height: size)
    }
}

// MARK: - Native GPU MenuBar Status Capsule View

struct MenuBarStatusCapsule: View {
    @ObservedObject var store: RadarStore

    private var leadState: String {
        guard let p = store.payload else { return "idle" }
        if p.waiting_count > 0 { return "waiting" }
        if p.stalled_count > 0 { return "stalled" }
        if p.unread_count > 0  { return "unread" }
        if p.running_count > 0 { return "running" }
        return "idle"
    }

    private var countText: String {
        guard let p = store.payload else { return "" }
        var parts: [String] = []
        if p.waiting_count + p.stalled_count > 0 { parts.append("\(p.waiting_count + p.stalled_count)") }
        if p.unread_count > 0  { parts.append("\(p.unread_count)") }
        if p.running_count > 0 { parts.append("\(p.running_count)") }
        return parts.joined(separator: "·")
    }

    var body: some View {
        let lead = leadState
        let badge = countText
        HStack(spacing: 4) {
            if lead == "running" {
                Image(systemName: "waveform")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(RadarPalette.color(for: "running"))
            } else if lead == "waiting" {
                Image(systemName: "waveform.badge.exclamationmark")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(RadarPalette.color(for: "waiting"))
            } else if lead == "stalled" {
                Image(systemName: "waveform.slash")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(RadarPalette.color(for: "stalled"))
            } else if lead == "unread" {
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(RadarPalette.color(for: "unread"))
            } else {
                Image(systemName: "waveform")
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(.primary.opacity(0.85))
            }

            if !badge.isEmpty {
                Text(badge)
                    .font(.system(size: 11, weight: .semibold, design: .monospaced))
                    .foregroundStyle(.primary)
            }

            if let topAlert = store.abnormalAlerts.first {
                let isCritical = topAlert.severity.lowercased() == "critical"
                Circle()
                    .fill(isCritical ? RadarPalette.color(for: "stalled") : RadarPalette.color(for: "waiting"))
                    .frame(width: 5.5, height: 5.5)
            }
        }
        .padding(.horizontal, 4)
        .frame(height: 22)
        .fixedSize()
    }
}

final class PassthroughHostingView<Content: View>: NSHostingView<Content> {
    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }
}

// MARK: - Popover Session Card & Full Layout

struct RadarControlButtonStyle: ButtonStyle {
    let pressScale: CGFloat

    init(pressScale: CGFloat = 0.96) {
        self.pressScale = pressScale
    }

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? pressScale : 1.0)
            .opacity(configuration.isPressed ? 0.84 : 1.0)
            .animation(.easeOut(duration: 0.10), value: configuration.isPressed)
    }
}

struct RadarSessionRowView: View {
    let item: RadarSessionItem
    @ObservedObject var store: RadarStore
    let onSelect: (RadarSessionItem, Bool) -> Void
    @State private var isHovered = false

    private var isCodex: Bool { item.client == "codex" }

    private var stateLabel: String {
        store.t("menubar.state_\(item.live_state)")
    }

    var body: some View {
        let stateColor = RadarPalette.color(for: item.live_state)
        let isUrgent = item.live_state == "waiting" || item.live_state == "stalled" || item.live_state == "unread"
        let displayTitle = RadarStore.cleanTitle(item.title, code: item.code, group: item.group)
        let biz = item.group.isEmpty ? item.code : item.group

        Button {
            let flags = NSEvent.modifierFlags
            let splitRight = flags.contains(.option) || flags.contains(.command)
            onSelect(item, splitRight)
        } label: {
            HStack(alignment: .center, spacing: 10) {
                // Fixed 26x26 icon badge -> strict left alignment across all rows
                ZStack {
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .fill(stateColor.opacity(item.live_state == "idle" ? 0.08 : 0.14))
                    LiveWaveformGlyph(
                        state: item.live_state,
                        style: store.glyphStyle,
                        size: 15,
                        paused: !store.isPopoverShown
                    )
                }
                .frame(width: 26, height: 26)

                // Flexible 2-line content column
                VStack(alignment: .leading, spacing: 3) {
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        Text(displayTitle)
                            .font(.system(size: 12.5, weight: isUrgent ? .semibold : .medium))
                            .foregroundStyle(.primary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                        Spacer(minLength: 4)
                        Text(store.formatAge(item.updated_at_ms))
                            .font(.system(size: 10.5, weight: .regular, design: .monospaced))
                            .foregroundStyle(.secondary)
                    }

                    HStack(spacing: 5) {
                        Text(isCodex ? "Codex" : "AGY")
                            .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(
                                Capsule()
                                    .fill(isCodex ? Color.green.opacity(0.15) : Color.cyan.opacity(0.15))
                            )
                            .foregroundStyle(isCodex ? Color.green : Color.cyan)

                        if !biz.isEmpty {
                            Text(biz)
                                .font(.system(size: 10.5, weight: .medium))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }

                        if item.live_state != "idle" {
                            Text("·")
                                .font(.system(size: 10))
                                .foregroundStyle(.tertiary)
                            Text(stateLabel)
                                .font(.system(size: 10.5, weight: .medium))
                                .foregroundStyle(stateColor)
                        }

                        Spacer(minLength: 0)

                        Image(systemName: isCodex ? "arrow.up.right" : "chevron.right")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(.secondary.opacity(isHovered ? 0.9 : 0.25))
                    }
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7.5)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .fill(
                        isUrgent
                            ? stateColor.opacity(isHovered ? 0.14 : 0.08)
                            : Color.primary.opacity(isHovered ? 0.08 : 0.035)
                    )
            )
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .strokeBorder(
                        isUrgent
                            ? stateColor.opacity(isHovered ? 0.42 : 0.24)
                            : Color.primary.opacity(isHovered ? 0.16 : 0.07),
                        lineWidth: 1
                    )
            )
            .contentShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
        }
        .buttonStyle(RadarControlButtonStyle(pressScale: 0.988))
        .focusable(false)
        .focusEffectDisabled()
        .onHover { hovering in
            withAnimation(.easeOut(duration: 0.14)) {
                isHovered = hovering
            }
        }
        .help(isCodex ? store.t("menubar.row_codex_tip") : store.t("menubar.row_agy_tip"))
    }
}

struct SummaryChip: View {
    let text: String
    let color: Color

    var body: some View {
        HStack(spacing: 4) {
            Circle()
                .fill(color)
                .frame(width: 5.5, height: 5.5)
            Text(text)
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(color)
        }
        .padding(.horizontal, 7)
        .padding(.vertical, 2.5)
        .background(
            Capsule()
                .fill(color.opacity(0.13))
        )
    }
}

struct QuotaAlertBannerView: View {
    let alerts: [QuotaAlertItem]
    @ObservedObject var store: RadarStore

    var body: some View {
        if let primary = alerts.first(where: { $0.severity.lowercased() == "critical" }) ?? alerts.first {
            let isCritical = primary.severity.lowercased() == "critical"
            let tint = isCritical ? RadarPalette.color(for: "stalled") : RadarPalette.color(for: "waiting")
            let tagText = isCritical ? store.t("menubar.alert_critical_tag") : store.t("menubar.alert_warning_tag")
            let extraCount = max(0, alerts.count - 1)
            let codeKey = primary.code.lowercased()
            let tTitleKey = "alerts.title_\(codeKey)"
            let tTitle = store.t(tTitleKey, primary.params)
            let headline = (tTitle != tTitleKey && !tTitle.contains("{{"))
                ? tTitle
                : (primary.title.isEmpty ? primary.code : primary.title)
            let tHintKey = "alerts.hint_\(codeKey)"
            let tHint = store.t(tHintKey, primary.params)
            let tDetailKey = "alerts.detail_\(codeKey)"
            let tDetail = store.t(tDetailKey, primary.params)
            let subline: String = (tHint != tHintKey && !tHint.contains("{{"))
                ? tHint
                : ((tDetail != tDetailKey && !tDetail.contains("{{"))
                    ? tDetail
                    : (primary.action_hint?.isEmpty == false ? (primary.action_hint ?? "") : primary.detail))

            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .center, spacing: 6) {
                    Image(systemName: isCritical ? "exclamationmark.octagon.fill" : "exclamationmark.triangle.fill")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(tint)
                    Text(tagText)
                        .font(.system(size: 9.5, weight: .bold))
                        .foregroundStyle(tint)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(Capsule().fill(tint.opacity(0.16)))
                    Text(headline)
                        .font(.system(size: 11.5, weight: .semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Spacer(minLength: 4)
                    if extraCount > 0 {
                        Text(store.t("menubar.alert_more", ["count": "\(extraCount)"]))
                            .font(.system(size: 9.5, weight: .semibold, design: .monospaced))
                            .foregroundStyle(.secondary)
                    }
                }
                if !subline.isEmpty {
                    Text(subline)
                        .font(.system(size: 10.5))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 7)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 8.5, style: .continuous)
                    .fill(tint.opacity(0.10))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 8.5, style: .continuous)
                    .strokeBorder(tint.opacity(0.34), lineWidth: 1)
            )
        }
    }
}

struct RadarPopoverRootView: View {
    @ObservedObject var store: RadarStore
    let onSelectSession: (RadarSessionItem, Bool) -> Void
    let onQuit: () -> Void

    private let langChoices: [(code: String, label: String)] = [
        ("zh-CN", "中"),
        ("en", "EN"),
        ("ja", "日"),
    ]

    private var styleChoices: [(id: String, key: String)] {
        [
            ("waveform", "menubar.style_waveform"),
            ("bars_fade", "menubar.style_bars"),
            ("pulse_rings", "menubar.style_ripples"),
        ]
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            // Top Header Rail
            HStack(alignment: .center, spacing: 8) {
                HStack(spacing: 6) {
                    Image(systemName: "waveform.circle.fill")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(Color.cyan)
                    Text(store.t("menubar.title"))
                        .font(.system(size: 13.5, weight: .semibold))
                        .foregroundStyle(.primary)
                    if store.orchestratorActive {
                        Text(store.t("menubar.orchestrator_badge"))
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(Color.indigo)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Capsule().fill(Color.indigo.opacity(0.14)))
                    }
                }

                Spacer(minLength: 6)

                Button {
                    store.setBurnPetEnabled(!store.burnPetEnabled)
                } label: {
                    Image(systemName: store.burnPetEnabled ? "flame.fill" : "flame")
                        .foregroundStyle(store.burnPetEnabled ? Color.orange : Color.secondary)
                }
                .buttonStyle(RadarControlButtonStyle())
                .accessibilityLabel(store.t("menubar.pet_toggle"))
                .help(store.t("menubar.pet_toggle"))

                // Compact i18n Switcher (synced with Hyper Deck)
                HStack(spacing: 2) {
                    ForEach(langChoices, id: \.code) { item in
                        let active = store.lang == item.code
                        Button {
                            store.selectLanguage(item.code)
                        } label: {
                            Text(item.label)
                                .font(.system(size: 10, weight: active ? .bold : .medium))
                                .padding(.horizontal, 5.5)
                                .padding(.vertical, 2.5)
                                .background(
                                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                                        .fill(active ? Color.primary.opacity(0.12) : Color.clear)
                                )
                                .foregroundStyle(active ? .primary : .secondary)
                                .contentShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
                        }
                        .buttonStyle(RadarControlButtonStyle())
                        .focusable(false)
                        .focusEffectDisabled()
                    }
                }
                .padding(2)
                .background(
                    RoundedRectangle(cornerRadius: 6.5, style: .continuous)
                        .fill(Color.primary.opacity(0.05))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 6.5, style: .continuous)
                        .strokeBorder(Color.primary.opacity(0.07), lineWidth: 0.75)
                )

                // 1-Click Smart Rename Sync Button
                Button {
                    store.syncTitles()
                } label: {
                    Image(systemName: store.isSyncingTitles ? "sparkles" : "wand.and.stars")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(store.isSyncingTitles ? Color.cyan : .primary)
                        .symbolEffect(.pulse, options: .repeating, isActive: store.isSyncingTitles)
                        .frame(width: 26, height: 23)
                        .background(
                            RoundedRectangle(cornerRadius: 6.5, style: .continuous)
                                .fill(store.isSyncingTitles ? Color.cyan.opacity(0.14) : Color.primary.opacity(0.055))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 6.5, style: .continuous)
                                .strokeBorder(
                                    store.isSyncingTitles ? Color.cyan.opacity(0.32) : Color.primary.opacity(0.07),
                                    lineWidth: 0.75
                                )
                        )
                        .contentShape(RoundedRectangle(cornerRadius: 6.5, style: .continuous))
                }
                .buttonStyle(RadarControlButtonStyle())
                .focusable(false)
                .focusEffectDisabled()
                .help(store.t("menubar.sync_titles_tip"))

                // Chime Toggle Icon Button
                let soundOn = store.payload?.sound_enabled ?? true
                Button {
                    store.toggleSound()
                } label: {
                    Image(systemName: soundOn ? "speaker.wave.2.fill" : "speaker.slash.fill")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(soundOn ? .primary : .tertiary)
                        .frame(width: 26, height: 23)
                        .background(
                            RoundedRectangle(cornerRadius: 6.5, style: .continuous)
                                .fill(Color.primary.opacity(0.055))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 6.5, style: .continuous)
                                .strokeBorder(Color.primary.opacity(0.07), lineWidth: 0.75)
                        )
                        .contentShape(RoundedRectangle(cornerRadius: 6.5, style: .continuous))
                }
                .buttonStyle(RadarControlButtonStyle())
                .focusable(false)
                .focusEffectDisabled()
                .help(soundOn ? store.t("menubar.sound_on_tip") : store.t("menubar.sound_off_tip"))
            }

            // Summary Chips + Motion Preset Switcher Rail (strictly left/right aligned)
            if let p = store.payload {
                HStack(alignment: .center, spacing: 5) {
                    if p.waiting_count > 0 {
                        SummaryChip(
                            text: store.t("menubar.waiting_chip", ["count": "\(p.waiting_count)"]),
                            color: RadarPalette.color(for: "waiting")
                        )
                    }
                    if p.stalled_count > 0 {
                        SummaryChip(
                            text: store.t("menubar.stalled_chip", ["count": "\(p.stalled_count)"]),
                            color: RadarPalette.color(for: "stalled")
                        )
                    }
                    if p.unread_count > 0 {
                        SummaryChip(
                            text: store.t("menubar.unread_chip", ["count": "\(p.unread_count)"]),
                            color: RadarPalette.color(for: "unread")
                        )
                    }
                    if p.running_count > 0 {
                        SummaryChip(
                            text: store.t("menubar.running_chip", ["count": "\(p.running_count)"]),
                            color: RadarPalette.color(for: "running")
                        )
                    }
                    if p.waiting_count + p.stalled_count + p.unread_count + p.running_count == 0 {
                        Text(store.t("menubar.subtitle_calm"))
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                    }

                    Spacer(minLength: 4)

                    // Open-source loader motion preset selector
                    HStack(spacing: 2) {
                        ForEach(styleChoices, id: \.id) { sc in
                            let on = store.glyphStyle == sc.id
                            Button {
                                store.selectGlyphStyle(sc.id)
                            } label: {
                                Text(store.t(sc.key))
                                    .font(.system(size: 9.5, weight: on ? .semibold : .regular))
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 2)
                                    .background(
                                        RoundedRectangle(cornerRadius: 4.5, style: .continuous)
                                            .fill(on ? Color.primary.opacity(0.11) : Color.clear)
                                    )
                                    .foregroundStyle(on ? .primary : .secondary)
                                    .contentShape(RoundedRectangle(cornerRadius: 4.5, style: .continuous))
                            }
                            .buttonStyle(RadarControlButtonStyle())
                            .focusable(false)
                            .focusEffectDisabled()
                        }
                    }
                    .padding(1.5)
                    .background(
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .fill(Color.primary.opacity(0.04))
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .strokeBorder(Color.primary.opacity(0.065), lineWidth: 0.75)
                    )
                }

                // Auto-surface concise abnormal alert banner ONLY when warning/critical alerts exist
                if !store.abnormalAlerts.isEmpty {
                    QuotaAlertBannerView(alerts: store.abnormalAlerts, store: store)
                }

                Divider().opacity(0.5)

                let attSlice = Array(p.attention_items.prefix(5))
                let recSlice = Array(p.recent_items.prefix(4))
                let totalRows = attSlice.count + recSlice.count

                let listContent = VStack(alignment: .leading, spacing: 10) {
                    if !attSlice.isEmpty {
                        VStack(alignment: .leading, spacing: 5) {
                            Text(store.t("menubar.sec_attention"))
                                .font(.system(size: 10.5, weight: .semibold))
                                .foregroundStyle(.secondary)
                                .padding(.leading, 2)

                            ForEach(attSlice) { item in
                                RadarSessionRowView(item: item, store: store, onSelect: onSelectSession)
                            }
                        }
                    }

                    if !recSlice.isEmpty {
                        VStack(alignment: .leading, spacing: 5) {
                            Text(store.t("menubar.sec_recent"))
                                .font(.system(size: 10.5, weight: .semibold))
                                .foregroundStyle(.secondary)
                                .padding(.leading, 2)

                            ForEach(recSlice) { item in
                                RadarSessionRowView(item: item, store: store, onSelect: onSelectSession)
                            }
                        }
                    }
                }

                if totalRows > 9 {
                    ScrollView(.vertical, showsIndicators: false) {
                        listContent
                            .padding(.horizontal, 1)
                    }
                    .frame(height: 410)
                } else {
                    listContent
                }
            } else {
                Text(store.t("menubar.offline"))
                    .font(.system(size: 11.5))
                    .foregroundStyle(.secondary)
                    .padding(.vertical, 8)
            }

            Divider().opacity(0.45)

            // Footer Rail
            HStack(alignment: .center) {
                Text(store.t("menubar.split_hint"))
                    .font(.system(size: 10.5))
                    .foregroundStyle(.tertiary)
                Spacer()
                Button {
                    onQuit()
                } label: {
                    Text(store.t("menubar.quit"))
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(RadarControlButtonStyle())
                .focusable(false)
                .focusEffectDisabled()
            }
        }
        .padding(13)
        .frame(width: 392)
    }
}

// MARK: - AppKit StatusBar Host + SwiftUI Popover Controller

// MARK: - Burn Pet

enum BurnPetState: Int, CaseIterable {
    case idle, right, left, waving, jumping, failed, waiting, running, review

    var beats: [Int] {
        switch self {
        case .idle: [280, 110, 110, 140, 140, 320]
        case .right, .left: [120, 120, 120, 120, 120, 120, 120, 220]
        case .waving: [140, 140, 140, 280]
        case .jumping: [140, 140, 140, 140, 280]
        case .failed: [140, 140, 140, 140, 140, 140, 140, 240]
        case .waiting: [150, 150, 150, 150, 150, 260]
        case .running: [120, 120, 120, 120, 120, 220]
        case .review: [150, 150, 150, 150, 150, 280]
        }
    }

    var label: String {
        switch self {
        case .idle: "idle"
        case .right, .left, .running: "running"
        case .waving: "waving"
        case .jumping: "jumping"
        case .failed: "failed"
        case .waiting: "waiting"
        case .review: "review"
        }
    }

    func frame(at elapsed: Double) -> Int {
        frameAndDelay(at: elapsed).index
    }

    func frameAndDelay(at elapsed: Double) -> (index: Int, delay: Double) {
        let durations = beats
        let period = Double(durations.reduce(0, +))
        var phase = max(0, elapsed * 1000).truncatingRemainder(dividingBy: period)
        for (index, duration) in durations.enumerated() {
            let d = Double(duration)
            if phase < d {
                return (index, max(0.05, (d - phase) / 1000.0))
            }
            phase -= d
        }
        return (0, max(0.05, Double(durations.first ?? 150) / 1000.0))
    }
}

struct BurnPetPack: Sendable {
    struct Manifest: Decodable, Equatable, Sendable {
        let id: String
        let displayName: String
        let description: String
        let spritesheetPath: String
    }

    struct AtlasStamp: Equatable, Sendable {
        let url: URL
        let modifiedAt: Date?
        let bytes: Int?
        let createdAt: Date?
    }

    let manifest: Manifest
    let stamp: AtlasStamp
    let rows: [[CGImage]]
}

enum BurnPetPackLoader {
    static let builtinID = "builtin:ember"

    static var roots: [URL] {
        let home = FileManager.default.homeDirectoryForCurrentUser
        return [".gemini/antigravity/agy-hyper/pets", ".codex/pets"].map { home.appendingPathComponent($0) }
    }

    static func ordered(_ lhs: String, _ rhs: String) -> Bool {
        lhs.utf8.lexicographicallyPrecedes(rhs.utf8)
    }

    static func scan(reusing previous: [BurnPetPack]) -> [BurnPetPack] {
        let cached = Dictionary(uniqueKeysWithValues: previous.map { ($0.manifest.id, $0) })
        var packs: [String: BurnPetPack] = [:]
        for root in roots {
            let base = root.resolvingSymlinksInPath().standardizedFileURL
            let children = (try? FileManager.default.contentsOfDirectory(
                at: base, includingPropertiesForKeys: [.isDirectoryKey, .isSymbolicLinkKey]
            )) ?? []
            for directory in children.sorted(by: { ordered($0.lastPathComponent, $1.lastPathComponent) }) {
                guard let values = try? directory.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
                      values.isDirectory == true, values.isSymbolicLink != true,
                      let pack = load(directory, cached: cached, ignoring: packs) else { continue }
                packs[pack.manifest.id] = pack
            }
        }
        return packs.values.sorted { ordered($0.manifest.id, $1.manifest.id) }
    }

    static func load(_ directory: URL) -> BurnPetPack? {
        load(directory, cached: [:], ignoring: [:])
    }

    private static func load(
        _ directory: URL, cached: [String: BurnPetPack], ignoring discovered: [String: BurnPetPack]
    ) -> BurnPetPack? {
        let base = directory.resolvingSymlinksInPath().standardizedFileURL
        func confinedFile(_ path: String) -> URL? {
            guard !path.isEmpty, !path.hasPrefix("/"), !path.contains("\\"),
                  !path.contains("\0"), !path.split(separator: "/").contains("..") else { return nil }
            let url = base.appendingPathComponent(path).resolvingSymlinksInPath().standardizedFileURL
            guard url.pathComponents.starts(with: base.pathComponents),
                  url.pathComponents.count > base.pathComponents.count,
                  (try? url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true else { return nil }
            return url
        }
        guard let metadata = confinedFile("pet.json"),
              let data = try? Data(contentsOf: metadata),
              let manifest = try? JSONDecoder().decode(BurnPetPack.Manifest.self, from: data),
              !manifest.id.isEmpty, manifest.id != ".", manifest.id != builtinID, discovered[manifest.id] == nil,
              manifest.id.trimmingCharacters(in: .whitespacesAndNewlines) == manifest.id,
              !manifest.id.contains(".."), !manifest.id.contains("/"), !manifest.id.contains("\\"),
              !manifest.id.contains("\0"),
              !manifest.displayName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              ["png", "webp"].contains((manifest.spritesheetPath as NSString).pathExtension.lowercased()),
              let imageURL = confinedFile(manifest.spritesheetPath),
              let dates = try? imageURL.resourceValues(forKeys: [.fileSizeKey, .contentModificationDateKey, .creationDateKey])
        else { return nil }
        let stamp = BurnPetPack.AtlasStamp(url: imageURL, modifiedAt: dates.contentModificationDate,
                                          bytes: dates.fileSize, createdAt: dates.creationDate)
        if let pack = cached[manifest.id], pack.stamp == stamp, pack.manifest == manifest { return pack }
        guard let source = CGImageSourceCreateWithURL(imageURL as CFURL, nil),
              let atlas = CGImageSourceCreateImageAtIndex(source, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary),
              atlas.width.isMultiple(of: 8), atlas.height.isMultiple(of: 9) else { return nil }
        let width = atlas.width / 8
        let height = atlas.height / 9
        var rows: [[CGImage]] = []
        for state in BurnPetState.allCases {
            var frames: [CGImage] = []
            for column in state.beats.indices {
                let rect = CGRect(x: column * width, y: state.rawValue * height, width: width, height: height)
                guard let frame = atlas.cropping(to: rect) else { return nil }
                frames.append(frame)
            }
            rows.append(frames)
        }
        return BurnPetPack(manifest: manifest, stamp: stamp, rows: rows)
    }
}

private enum EmberArt {
    static let coal = Color(red: 0.14, green: 0.12, blue: 0.13)
    static let charcoal = Color(red: 0.27, green: 0.23, blue: 0.24)
    static let vermilion = Color(red: 0.98, green: 0.29, blue: 0.14)
    static let gold = Color(red: 1, green: 0.66, blue: 0.24)
    static let sage = Color(red: 0.48, green: 0.73, blue: 0.48)
    static let cream = Color(red: 1, green: 0.89, blue: 0.69)

    static func oval(_ x: Double, _ y: Double, _ w: Double, _ h: Double) -> Path {
        Path(ellipseIn: CGRect(x: x, y: y, width: w, height: h))
    }

    static func stroke(_ context: GraphicsContext, _ points: [CGPoint], _ color: Color, width: Double) {
        guard let first = points.first else { return }
        var path = Path()
        path.move(to: first)
        path.addLines(Array(points.dropFirst()))
        context.stroke(path, with: .color(color), style: StrokeStyle(lineWidth: width, lineCap: .round, lineJoin: .round))
    }

    static func mascot(_ context: GraphicsContext, state: BurnPetState, sfw: Bool, time: Double) {
        let wave = sin(time * 9)
        let sprint = [.running, .left, .right].contains(state)
        let step = sprint ? wave * 5 : 0
        let rise = state == .jumping ? abs(sin(time * 4)) * 9 : 0
        let slump = state == .failed ? 5.0 : 0
        context.fill(oval(22, 91, 69, 10), with: .color(coal.opacity(0.21 - rise * 0.01)))
        var c = context
        c.translateBy(x: 0, y: slump - rise)
        if state == .left { c.translateBy(x: 112, y: 0); c.scaleBy(x: -1, y: 1) }
        c.fill(oval(29 + step, 82, 22, 12), with: .color(coal))
        c.fill(oval(62 - step, 82, 22, 12), with: .color(coal))

        var flame = Path()
        flame.move(to: CGPoint(x: 32, y: 57))
        flame.addCurve(to: CGPoint(x: 56 + wave * 3, y: 8), control1: CGPoint(x: 23, y: 34),
                       control2: CGPoint(x: 58, y: 35))
        flame.addQuadCurve(to: CGPoint(x: 68, y: 34), control: CGPoint(x: 71, y: 21))
        flame.addQuadCurve(to: CGPoint(x: 77, y: 23), control: CGPoint(x: 77, y: 31))
        flame.addCurve(to: CGPoint(x: 75, y: 57), control1: CGPoint(x: 94, y: 39), control2: CGPoint(x: 87, y: 51))
        flame.closeSubpath()
        c.fill(flame, with: .linearGradient(Gradient(colors: [gold, vermilion, Color(red: 0.71, green: 0.15, blue: 0.1)]),
                                           startPoint: CGPoint(x: 55, y: 9), endPoint: CGPoint(x: 55, y: 55)))
        c.stroke(flame, with: .color(coal), style: StrokeStyle(lineWidth: 2, lineJoin: .round))

        var body = Path()
        body.move(to: CGPoint(x: 25, y: 70))
        body.addCurve(to: CGPoint(x: 81, y: 45), control1: CGPoint(x: 17, y: 42), control2: CGPoint(x: 55, y: 31))
        body.addCurve(to: CGPoint(x: 85, y: 82), control1: CGPoint(x: 96, y: 51), control2: CGPoint(x: 98, y: 71))
        body.addCurve(to: CGPoint(x: 25, y: 70), control1: CGPoint(x: 70, y: 97), control2: CGPoint(x: 29, y: 94))
        body.closeSubpath()
        c.fill(body, with: .linearGradient(Gradient(colors: [charcoal, coal]), startPoint: .zero, endPoint: CGPoint(x: 62, y: 89)))
        c.stroke(body, with: .color(Color.black.opacity(0.65)), lineWidth: 2)
        var texture = c
        texture.clip(to: body)
        for index in 0..<60 {
            let x = Double((index * 43) % 77) + 18
            let y = Double((index * 31) % 49) + 43
            texture.fill(oval(x, y, 1.5, 0.8), with: .color(cream.opacity(Double(index % 5) * 0.03)))
        }
        stroke(c, [CGPoint(x: 32, y: 54), CGPoint(x: 40, y: 49), CGPoint(x: 48, y: 47)], cream.opacity(0.22), width: 1.5)
        let blink = time.truncatingRemainder(dividingBy: 4.2) > 4.03
        let eyeHeight = blink || state == .failed ? 2.0 : (state == .waiting ? 9.0 : 6.0)
        let shift = sprint ? 5.0 : 0
        for x in [44 + shift, 64 + shift] {
            c.fill(oval(x, 65 - eyeHeight / 2, 5, eyeHeight), with: .color(cream))
        }
        c.fill(oval(36, 72, 7, 3), with: .color(vermilion.opacity(0.76)))
        c.fill(oval(72, 72, 7, 3), with: .color(vermilion.opacity(0.76)))
        if state == .waiting || state == .jumping {
            c.fill(oval(55, 73, 5, 6), with: .color(cream))
        } else {
            let curl: Double = state == .failed ? -2 : 2
            stroke(c, [CGPoint(x: 54, y: 74), CGPoint(x: 57, y: 74 + curl), CGPoint(x: 61, y: 73)], cream, width: 1.5)
        }

        if state == .waving {
            let x = 94 + wave * 3
            stroke(c, [CGPoint(x: 83, y: 76), CGPoint(x: 92, y: 70), CGPoint(x: x, y: 60)], coal, width: 5)
            c.fill(oval(x - 4, 53, 9, 10), with: .color(charcoal))
        } else if state == .review || sprint {
            let rect = CGRect(x: 25, y: 75 + step / 3, width: 16, height: 8)
            c.fill(Path(roundedRect: rect, cornerRadius: 2), with: .color(sage))
            c.stroke(Path(roundedRect: rect.insetBy(dx: 2, dy: 2), cornerRadius: 1), with: .color(coal.opacity(0.5)), lineWidth: 0.8)
        } else if state == .idle && !sfw {
            stroke(c, [CGPoint(x: 61, y: 75), CGPoint(x: 77, y: 78)], cream, width: 2)
            c.fill(oval(76, 76, 3, 3), with: .color(vermilion))
        }
    }

    static func particles(_ c: GraphicsContext, state: BurnPetState, sfw: Bool, time: Double) {
        switch state {
        case .waiting:
            let radius = 42 + 5 * sin(time * 5)
            let halo = oval(56 - radius, 57 - radius, radius * 2, radius * 2)
            c.fill(halo, with: .radialGradient(Gradient(colors: [gold.opacity(0.05), gold.opacity(0.36), gold.opacity(0)]),
                                              center: CGPoint(x: 56, y: 57), startRadius: 10, endRadius: radius))
            c.stroke(halo, with: .color(gold.opacity(0.3 + 0.15 * sin(time * 5))), lineWidth: 1.2)
        case .idle where !sfw:
            for index in 0..<3 {
                let phase = (time * 0.46 + Double(index) / 3).truncatingRemainder(dividingBy: 1)
                let x = 77 + 22 * phase
                let y = 75 - phase * 56
                var wisp = Path()
                wisp.move(to: CGPoint(x: x, y: y))
                wisp.addQuadCurve(to: CGPoint(x: x + 3, y: y - 12),
                                  control: CGPoint(x: x + sin(phase * 14) * 13, y: y - 6))
                c.stroke(wisp, with: .color(Color(red: 0.48, green: 0.43, blue: 0.43).opacity(0.56 * sin(.pi * phase))), lineWidth: 1.5)
            }
        default: break
        }

        let burst = [.running, .left, .right].contains(state)
        let count = burst ? 17 : state == .jumping ? 13 : state == .failed ? 8 : 5
        for index in 0..<count {
            let phase = (time * (burst ? 0.85 : state == .failed ? 0.27 : 0.56) + Double(index) * 0.173)
                .truncatingRemainder(dividingBy: 1)
            let spread = Double((index * 31) % 81) - 40
            let x = 56 + spread * (0.56 + phase * 0.68) + sin(time * 4 + Double(index)) * 4
            let y = state == .failed ? 25 + phase * 64 : 82 - phase * (burst ? 78 : 67)
            let alpha = sin(.pi * phase)
            if burst && index.isMultiple(of: 3) {
                var scrap = c
                scrap.translateBy(x: x, y: y)
                scrap.rotate(by: .radians(time * 4 + Double(index)))
                scrap.fill(Path(roundedRect: CGRect(x: -3, y: -1.5, width: 6, height: 3), cornerRadius: 0.5),
                           with: .color(sage.opacity(alpha)))
            } else if state == .jumping {
                stroke(c, [CGPoint(x: x - 2, y: y), CGPoint(x: x + 2, y: y)], sage.opacity(alpha), width: 1.3)
                stroke(c, [CGPoint(x: x, y: y - 2), CGPoint(x: x, y: y + 2)], sage.opacity(alpha), width: 1.3)
            } else {
                let color = state == .failed ? charcoal : (state == .waiting || sfw ? gold : vermilion)
                let radius = burst ? 2.5 : 1.8
                if sfw && state == .idle {
                    c.fill(oval(x - 3, y - 3, 6, 6), with: .color(gold.opacity(alpha * 0.17)))
                }
                c.fill(oval(x, y, radius, radius), with: .color(color.opacity(alpha * 0.9)))
            }
        }
    }
}

struct BurnPetPicture: View, Equatable {
    let pack: BurnPetPack?
    let state: BurnPetState
    let sfw: Bool
    let time: Double
    var motionTime: Double = 0
    var grabbed = false
    var velocity: Double = 0

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.pack?.stamp == rhs.pack?.stamp && lhs.state == rhs.state && lhs.sfw == rhs.sfw
            && lhs.time == rhs.time && lhs.motionTime == rhs.motionTime && lhs.grabbed == rhs.grabbed
            && lhs.velocity == rhs.velocity
    }

    var body: some View {
        let stretch = grabbed ? -0.065 : 0.13 * exp(-8 * motionTime) * cos(18 * motionTime)
        ZStack {
            if pack == nil {
                Canvas { c, size in
                    var drawing = c
                    drawing.scaleBy(x: size.width / 112, y: size.height / 112)
                    EmberArt.particles(drawing, state: state, sfw: sfw, time: time)
                }
            }
            Group {
                if let pack {
                    let frame = pack.rows[state.rawValue][state.frame(at: time)]
                    Image(decorative: frame, scale: 1, orientation: .up)
                        .resizable().interpolation(.high).aspectRatio(contentMode: .fit)
                } else {
                    Canvas { c, size in
                        var drawing = c
                        drawing.scaleBy(x: size.width / 112, y: size.height / 112)
                        EmberArt.mascot(drawing, state: state, sfw: sfw, time: time)
                    }
                }
            }
            .scaleEffect(x: 1 + stretch, y: 1 - stretch)
            .rotationEffect(.degrees(max(-11, min(11, velocity / 48)) * (grabbed ? 1 : exp(-8 * motionTime))))
            .offset(y: sin(time * 3.3) * 1.8 - (grabbed ? 0 : 12 * exp(-6 * motionTime) * max(0, sin(17 * motionTime))))
        }
        .allowsHitTesting(false)
    }
}

struct BurnPetHUD: View {
    let status: String
    let hint: String?

    var body: some View {
        VStack(spacing: 2) {
            Text(status).font(.system(size: 11, weight: .semibold))
            if let hint { Text(hint).font(.system(size: 9)).foregroundStyle(.secondary) }
        }
        .lineLimit(1)
        .padding(.horizontal, 11)
        .padding(.vertical, 5)
        .background(.regularMaterial, in: Capsule())
        .overlay { Capsule().strokeBorder(.primary.opacity(0.12)) }
        .fixedSize()
    }
}

@MainActor
final class BurnPetMotion: ObservableObject {
    @Published var pack: BurnPetPack?
    @Published var hovered = false
    @Published var grabbed = false
    @Published var direction: BurnPetState?
    @Published var velocity = 0.0
    @Published var movedAt = Date.distantPast
    @Published var poke: BurnPetState?
    @Published var pokeBannerUntil = Date.distantPast
    @Published var demoState: BurnPetState?
    @Published var bouncing = false
    var hudSize = CGSize.zero
    var hudVisible: Bool { !grabbed && (hovered || pokeBannerUntil > Date()) }

}

// Only update CALayer.contents when (state, frameIndex) changes (~6-8Hz), avoiding SwiftUI tree rebuilds.
struct BurnPetSpriteView: NSViewRepresentable {
    let pack: BurnPetPack?
    let state: BurnPetState
    let sfw: Bool
    let start: Date
    let paused: Bool

    func makeNSView(context: Context) -> SpriteView {
        SpriteView()
    }

    func updateNSView(_ view: SpriteView, context: Context) {
        view.configure(pack: pack, state: state, sfw: sfw, start: start, paused: paused)
    }

    static func dismantleNSView(_ view: SpriteView, coordinator: ()) {
        view.stop()
    }

    final class SpriteView: NSView {
        private struct EmberKey: Hashable {
            let state: BurnPetState
            let sfw: Bool
        }

        private static var emberFrames: [EmberKey: [CGImage]] = [:]
        private let spriteLayer = CALayer()
        private var timer: Timer?
        private var frames: [CGImage] = []
        private var stamp: BurnPetPack.AtlasStamp?
        private var manifest: BurnPetPack.Manifest?
        private var currentState: BurnPetState = .idle
        private var sfw = false
        private var start = Date()
        private var paused = false
        private var shownState: BurnPetState?
        private var shownIndex: Int?

        func configure(pack: BurnPetPack?, state: BurnPetState, sfw: Bool, start: Date, paused: Bool) {
            self.paused = paused
            if paused {
                stop()
                return
            }
            let packChanged = stamp != pack?.stamp || manifest != pack?.manifest
            let stateChanged = currentState != state
            let flavorChanged = pack == nil && self.sfw != sfw
            let startChanged = self.start != start
            self.start = start

            if frames.isEmpty || packChanged || stateChanged || flavorChanged {
                stamp = pack?.stamp
                manifest = pack?.manifest
                currentState = state
                self.sfw = sfw
                frames = pack?.rows[state.rawValue] ?? Self.makeEmberFrames(state: state, sfw: sfw)
                shownState = nil
                shownIndex = nil
                if spriteLayer.superlayer == nil {
                    wantsLayer = true
                    spriteLayer.contentsGravity = .resizeAspect
                    layer?.addSublayer(spriteLayer)
                }
                spriteLayer.frame = bounds
                showFrameAndScheduleNext()
            } else if startChanged || timer == nil {
                showFrameAndScheduleNext()
            }
        }

        override func layout() {
            super.layout()
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            spriteLayer.frame = bounds
            CATransaction.commit()
        }

        private static func makeEmberFrames(state: BurnPetState, sfw: Bool) -> [CGImage] {
            let key = EmberKey(state: state, sfw: sfw)
            if let frames = emberFrames[key] { return frames }
            var time = 0.0
            let frames = state.beats.compactMap { beat in
                let renderer = ImageRenderer(content: BurnPetPicture(pack: nil, state: state, sfw: sfw,
                    time: time, motionTime: 10).frame(width: 144, height: 144))
                renderer.scale = 2
                time += Double(beat) / 1000
                return renderer.cgImage
            }
            emberFrames[key] = frames
            return frames
        }

        private func showFrameAndScheduleNext() {
            guard !paused else {
                stop()
                return
            }
            let elapsed = max(0, Date().timeIntervalSince(start))
            let (index, delay) = currentState.frameAndDelay(at: elapsed)
            if (shownState != currentState || shownIndex != index), frames.indices.contains(index) {
                shownState = currentState
                shownIndex = index
                CATransaction.begin()
                CATransaction.setDisableActions(true)
                spriteLayer.contents = frames[index]
                CATransaction.commit()
            }
            scheduleNext(in: delay)
        }

        private func scheduleNext(in delay: Double) {
            timer?.invalidate()
            let next = Timer(timeInterval: delay, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated {
                    self?.showFrameAndScheduleNext()
                }
            }
            next.tolerance = min(0.015, delay * 0.15)
            timer = next
            RunLoop.main.add(next, forMode: .common)
        }

        func stop() {
            timer?.invalidate()
            timer = nil
        }
    }
}

struct BurnPetPanelView: View {
    @ObservedObject var store: RadarStore
    @ObservedObject var motion: BurnPetMotion
    @State private var continuousStart = Date()
    @State private var burstStart = Date()
    let size: CGFloat
    static let hudHeight: CGFloat = 38

    var body: some View {
        let state = motion.direction ?? motion.poke ?? motion.demoState ?? store.burnPetState
        let isGesture = motion.grabbed || motion.bouncing
        let start = (motion.poke != nil || motion.demoState != nil || [.waving, .jumping].contains(state))
            ? burstStart : continuousStart
        Group {
            if store.burnPetEnabled && isGesture {
                TimelineView(.animation(minimumInterval: 1.0 / 60, paused: !store.burnPetEnabled)) { tick in
                    let elapsed = max(0, tick.date.timeIntervalSince(start))
                    BurnPetPicture(pack: motion.pack, state: state, sfw: store.burnPetSFW,
                                   time: elapsed,
                                   motionTime: motion.bouncing ? max(0, tick.date.timeIntervalSince(motion.movedAt)) : 10,
                                   grabbed: motion.grabbed, velocity: motion.velocity)
                        .equatable()
                }
            } else {
                BurnPetSpriteView(pack: motion.pack, state: state, sfw: store.burnPetSFW,
                                  start: start, paused: !store.burnPetEnabled)
                    .allowsHitTesting(false)
            }
        }
        .frame(width: size, height: size)
        .onChange(of: state) { _, next in
            if [.waving, .jumping].contains(next) { burstStart = Date() }
        }
        .onChange(of: motion.pokeBannerUntil) { _, _ in burstStart = Date() }
        .onChange(of: motion.demoState) { _, _ in burstStart = Date() }
        .padding(.top, Self.hudHeight)
        .frame(width: max(180, size))
        .overlay(alignment: .top) {
            if motion.hudVisible {
                BurnPetHUD(status: store.t("menubar.pet_" + state.label), hint: store.burnPetHint)
                    .background {
                        GeometryReader { geometry in
                            Color.clear
                                .onAppear { motion.hudSize = geometry.size }
                                .onChange(of: geometry.size) { _, value in motion.hudSize = value }
                        }
                    }
            }
        }
    }
}

@MainActor
final class BurnPetMouseView: NSView {
    weak var controller: BurnPetPanelController?
    private var hoverArea: NSTrackingArea?
    private var hoverExit: Task<Void, Never>?
    var spriteSize: CGFloat = 112

    private var spriteBounds: NSRect {
        NSRect(x: (bounds.width - spriteSize) / 2, y: 0, width: spriteSize, height: spriteSize)
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        let local = convert(point, from: superview)
        return containsPet(local) ? self : nil
    }

    private func containsPet(_ point: NSPoint) -> Bool {
        if spriteBounds.contains(point) { return true }
        guard let motion = controller?.motion, motion.hudVisible else { return false }
        let hud = NSRect(x: bounds.midX - motion.hudSize.width / 2, y: bounds.maxY - motion.hudSize.height,
                         width: motion.hudSize.width, height: motion.hudSize.height)
        return bounds.contains(point) && NSBezierPath(roundedRect: hud, xRadius: hud.height / 2,
                                                     yRadius: hud.height / 2).contains(point)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let hoverArea { removeTrackingArea(hoverArea) }
        let area = NSTrackingArea(rect: bounds, options: [.activeAlways, .mouseEnteredAndExited, .mouseMoved],
                                  owner: self, userInfo: nil)
        addTrackingArea(area)
        hoverArea = area
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseEntered(with event: NSEvent) {
        mouseMoved(with: event)
    }
    override func mouseMoved(with event: NSEvent) {
        if containsPet(convert(event.locationInWindow, from: nil)) {
            hoverExit?.cancel()
            hoverExit = nil
            controller?.beginHover()
        } else {
            scheduleHoverExit()
        }
    }
    override func mouseExited(with event: NSEvent) { scheduleHoverExit() }
    private func scheduleHoverExit() {
        guard hoverExit == nil, controller?.motion.hovered == true else { return }
        hoverExit = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(180))
            guard !Task.isCancelled else { return }
            self?.hoverExit = nil
            self?.controller?.motion.hovered = false
        }
    }
    override func mouseDown(with event: NSEvent) { controller?.beginDrag(at: NSEvent.mouseLocation) }
    override func mouseDragged(with event: NSEvent) { controller?.drag(to: NSEvent.mouseLocation) }
    override func mouseUp(with event: NSEvent) { controller?.endDrag(clickCount: event.clickCount) }
    override func rightMouseDown(with event: NSEvent) {
        if let menu = controller?.makeMenu() { NSMenu.popUpContextMenu(menu, with: event, for: self) }
    }
}

@MainActor
final class BurnPetPanelController: NSObject {
    let motion = BurnPetMotion()
    private let store: RadarStore
    private let onOpenDeck: () -> Void
    private let onFocus: (RadarSessionItem) -> Void
    private let panel: NSPanel
    private let host: NSHostingView<BurnPetPanelView>
    private let mouse = BurnPetMouseView()
    private var packs: [BurnPetPack] = []
    private var scanning = false
    private var subscriptions: Set<AnyCancellable> = []
    private var size: CGFloat = 0
    private var firstPosition = true
    private var mouseStart = NSPoint.zero
    private var panelStart = NSPoint.zero
    private var lastMouse = NSPoint.zero
    private var lastDrag = Date.distantPast
    private var pokeTask: Task<Void, Never>?
    private var bounceTask: Task<Void, Never>?
    private var patrolTimer: Timer?
    private var patrolling = false
    private var mouseHeld = false
    private var focusTask: Task<Void, Never>?
    private var dragDeltaX = 0.0
    private var lastFlip = Date.distantPast
    private var reactionIndex = 0
    private static let patrolKey = "BurnPetPatrolEnabled"
    private var patrolEnabled: Bool { UserDefaults.standard.object(forKey: Self.patrolKey) as? Bool ?? true }
    private var canPatrol: Bool {
        store.burnPetEnabled && patrolEnabled && store.burnPetState == .idle
            && !mouseHeld && !motion.hovered && !motion.grabbed && motion.poke == nil && motion.demoState == nil
    }
    private static let positionKey = "BurnPetPanelOrigin"

    init(store: RadarStore, onOpenDeck: @escaping () -> Void, onFocus: @escaping (RadarSessionItem) -> Void) {
        self.store = store
        self.onOpenDeck = onOpenDeck
        self.onFocus = onFocus
        panel = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        host = NSHostingView(rootView: BurnPetPanelView(store: store, motion: motion, size: 112))
        super.init()
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.level = .floating
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        panel.hidesOnDeactivate = false
        panel.acceptsMouseMovedEvents = true
        let content = NSView()
        panel.contentView = content
        mouse.controller = self
        for view in [host, mouse] as [NSView] {
            view.frame = content.bounds
            view.autoresizingMask = [.width, .height]
            content.addSubview(view)
        }
        Publishers.CombineLatest3(store.$burnPetEnabled, store.$burnPetID, store.$burnPetSize)
            .receive(on: RunLoop.main).sink { [weak self] _ in self?.sync() }.store(in: &subscriptions)
        Timer.publish(every: 15, on: .main, in: .common).autoconnect()
            .sink { [weak self] _ in self?.rescan() }.store(in: &subscriptions)
        NotificationCenter.default.publisher(for: NSApplication.didChangeScreenParametersNotification)
            .sink { [weak self] _ in self?.stopPatrol(); self?.reposition() }.store(in: &subscriptions)
        store.objectWillChange.receive(on: RunLoop.main)
            .sink { [weak self] in
                guard let self, !self.canPatrol else { return }
                self.stopPatrol()
            }.store(in: &subscriptions)
        rescan()
        sync()
        schedulePatrol()
    }

    func rescan() {
        guard !scanning else { return }
        scanning = true
        let previous = packs
        DispatchQueue.global(qos: .utility).async { [weak self] in
            let packs = BurnPetPackLoader.scan(reusing: previous)
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.scanning = false
                self.packs = packs
                self.sync()
            }
        }
    }

    private func sync() {
        let id = store.burnPetID
        let pack = id.isEmpty ? packs.first : packs.first { $0.manifest.id == id }
        if motion.pack?.stamp != pack?.stamp || motion.pack?.manifest != pack?.manifest {
            motion.pack = pack
        }
        let nextSize: CGFloat = switch store.burnPetSize {
        case "sm": 88
        case "lg": 144
        default: 112
        }
        if nextSize != size {
            size = nextSize
            host.rootView = BurnPetPanelView(store: store, motion: motion, size: size)
            mouse.spriteSize = size
            panel.setContentSize(NSSize(width: max(180, size), height: size + BurnPetPanelView.hudHeight))
            mouse.updateTrackingAreas()
            reposition()
        }
        if store.burnPetEnabled {
            if !panel.isVisible { reposition(); panel.orderFrontRegardless() }
        } else if panel.isVisible {
            stopPatrol()
            mouseHeld = false
            focusTask?.cancel()
            panel.orderOut(nil)
            motion.hovered = false
            motion.grabbed = false
            motion.direction = nil
        }
    }

    private func clamped(_ origin: NSPoint, on screen: NSScreen) -> NSPoint {
        let bounds = screen.visibleFrame
        return NSPoint(x: min(max(origin.x, bounds.minX), max(bounds.minX, bounds.maxX - panel.frame.width)),
                       y: min(max(origin.y, bounds.minY), max(bounds.minY, bounds.maxY - panel.frame.height)))
    }

    private func reposition() {
        let saved = firstPosition ? UserDefaults.standard.string(forKey: Self.positionKey).map(NSPointFromString) : nil
        let origin = saved ?? panel.frame.origin
        let anchor = firstPosition && saved == nil ? NSEvent.mouseLocation : origin
        let screen = NSScreen.screens.first { $0.frame.contains(anchor) } ?? panel.screen ?? NSScreen.main
        guard let screen else { return }
        let corner = NSPoint(x: screen.visibleFrame.maxX - panel.frame.width - 12, y: screen.visibleFrame.minY + 18)
        panel.setFrameOrigin(clamped(firstPosition && saved == nil ? corner : origin, on: screen))
        firstPosition = false
    }

    func beginHover() {
        stopPatrol()
        if !motion.hovered { motion.hovered = true }
    }

    private func savePosition() {
        UserDefaults.standard.set(NSStringFromPoint(panel.frame.origin), forKey: Self.positionKey)
    }

    private func stopPatrol() {
        guard patrolling else { return }
        patrolTimer?.invalidate()
        patrolling = false
        motion.direction = nil
        savePosition()
        schedulePatrol()
    }

    private func schedulePatrol() {
        patrolTimer?.invalidate()
        let timer = Timer(timeInterval: Double.random(in: 20...35), repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.startPatrol() }
        }
        timer.tolerance = 1
        patrolTimer = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    private func startPatrol() {
        guard canPatrol, let screen = panel.screen else { schedulePatrol(); return }
        let origin = panel.frame.origin
        let distance = CGFloat.random(in: 80...220)
        let sign: CGFloat = Bool.random() ? 1 : -1
        let first = clamped(NSPoint(x: origin.x + sign * distance, y: origin.y), on: screen)
        let second = clamped(NSPoint(x: origin.x - sign * distance, y: origin.y), on: screen)
        let target = abs(first.x - origin.x) >= 80 ? first : second
        guard abs(target.x - origin.x) >= 1 else { schedulePatrol(); return }
        let started = ProcessInfo.processInfo.systemUptime
        let duration = abs(target.x - origin.x) / 40
        let visibleFrame = screen.visibleFrame
        patrolling = true
        motion.direction = target.x < origin.x ? .left : .right
        let timer = Timer(timeInterval: 1.0 / 60, repeats: true) { [weak self] timer in
            MainActor.assumeIsolated {
                guard let self else { timer.invalidate(); return }
                guard self.canPatrol, self.panel.screen?.visibleFrame == visibleFrame else { self.stopPatrol(); return }
                let progress = min(1, (ProcessInfo.processInfo.systemUptime - started) / duration)
                let eased: CGFloat
                if progress < 0.1 { eased = 5 * progress * progress / 0.9 }
                else if progress > 0.9 { eased = 1 - 5 * pow(1 - progress, 2) / 0.9 }
                else { eased = (progress - 0.05) / 0.9 }
                self.panel.setFrameOrigin(NSPoint(x: origin.x + (target.x - origin.x) * eased, y: origin.y))
                if progress >= 1 { self.stopPatrol() }
            }
        }
        patrolTimer = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    func beginDrag(at point: NSPoint) {
        stopPatrol()
        mouseHeld = true
        dragDeltaX = 0
        lastFlip = .distantPast
        mouseStart = point
        lastMouse = point
        panelStart = panel.frame.origin
        lastDrag = Date()
        motion.velocity = 0
    }

    func drag(to point: NSPoint) {
        let dx = point.x - mouseStart.x
        let dy = point.y - mouseStart.y
        guard motion.grabbed || hypot(dx, dy) >= 4 else { return }
        let now = Date()
        if !motion.grabbed {
            motion.grabbed = true
            motion.direction = .running
            motion.movedAt = now
        }
        let step = point.x - lastMouse.x
        motion.velocity = motion.velocity * 0.4 + step / max(0.008, now.timeIntervalSince(lastDrag)) * 0.6
        dragDeltaX += step
        if abs(dragDeltaX) >= 3.5 {
            let direction: BurnPetState = dragDeltaX < 0 ? .left : .right
            if direction == motion.direction {
                dragDeltaX = 0
            } else if now.timeIntervalSince(lastFlip) >= 0.16 {
                motion.direction = direction
                lastFlip = now
                dragDeltaX = 0
            }
        }
        lastMouse = point
        lastDrag = now
        if let screen = NSScreen.screens.first(where: { $0.frame.contains(point) }) ?? panel.screen {
            panel.setFrameOrigin(clamped(NSPoint(x: panelStart.x + dx, y: panelStart.y + dy), on: screen))
        }
    }

    private func bounce() {
        motion.movedAt = Date()
        motion.bouncing = true
        bounceTask?.cancel()
        bounceTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(1))
            if !Task.isCancelled { self?.motion.bouncing = false }
        }
    }

    private func play(_ state: BurnPetState, demo: Bool = false) {
        stopPatrol()
        bounce()
        let duration = demo ? 3.5 : 2.2
        motion.poke = demo ? nil : state
        motion.demoState = demo ? state : nil
        motion.pokeBannerUntil = Date().addingTimeInterval(duration)
        pokeTask?.cancel()
        pokeTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(duration))
            guard !Task.isCancelled else { return }
            self?.motion.poke = nil
            self?.motion.demoState = nil
            self?.motion.pokeBannerUntil = .distantPast
        }
    }

    func endDrag(clickCount: Int) {
        mouseHeld = false
        if motion.grabbed {
            savePosition()
            motion.grabbed = false
            motion.direction = nil
            bounce()
        } else if clickCount == 2 {
            focusTask?.cancel()
            play(.jumping)
            onOpenDeck()
        } else if let session = store.burnPetFocus {
            play(.jumping)
            focusTask?.cancel()
            focusTask = Task { [weak self] in
                try? await Task.sleep(for: .seconds(NSEvent.doubleClickInterval))
                if !Task.isCancelled { self?.onFocus(session) }
            }
        } else {
            let reactions: [BurnPetState] = [.waving, .jumping, .review]
            play(reactions[reactionIndex])
            reactionIndex = (reactionIndex + 1) % reactions.count
        }
    }

    func makeMenu() -> NSMenu {
        func item(_ title: String, _ action: Selector, value: String = "", checked: Bool = false) -> NSMenuItem {
            let entry = NSMenuItem(title: title, action: action, keyEquivalent: "")
            entry.representedObject = value
            entry.target = self
            entry.state = checked ? .on : .off
            return entry
        }
        let menu = NSMenu()
        let packsEntry = NSMenuItem(title: store.t("menubar.pet_packs"), action: nil, keyEquivalent: "")
        let packMenu = NSMenu()
        let selected = store.burnPetID
        packMenu.addItem(item(store.t("menubar.pet_auto"), #selector(selectPack(_:)), checked: selected.isEmpty))
        for pack in packs {
            packMenu.addItem(item(pack.manifest.displayName, #selector(selectPack(_:)),
                                  value: pack.manifest.id, checked: selected == pack.manifest.id))
        }
        packMenu.addItem(item(store.t("menubar.pet_builtin"), #selector(selectPack(_:)),
                              value: BurnPetPackLoader.builtinID, checked: selected == BurnPetPackLoader.builtinID))
        packMenu.addItem(.separator())
        packMenu.addItem(item(store.t("menubar.pet_rescan"), #selector(rescanMenu(_:))))
        packMenu.addItem(item(store.t("menubar.pet_open_folder"), #selector(openFolder(_:))))
        packsEntry.submenu = packMenu
        menu.addItem(packsEntry)

        let sizeEntry = NSMenuItem(title: store.t("menubar.pet_size"), action: nil, keyEquivalent: "")
        let sizeMenu = NSMenu()
        for (id, label) in [("sm", "88px"), ("md", "112px"), ("lg", "144px")] {
            sizeMenu.addItem(item(label, #selector(selectSize(_:)), value: id,
                                  checked: id == (store.burnPetSize)))
        }
        sizeEntry.submenu = sizeMenu
        menu.addItem(sizeEntry)
        menu.addItem(item(store.t("menubar.pet_noir"), #selector(selectStyle(_:)), value: "noir", checked: !store.burnPetSFW))
        menu.addItem(item(store.t("menubar.pet_sfw"), #selector(selectStyle(_:)), value: "sfw", checked: store.burnPetSFW))
        menu.addItem(item(store.t("menubar.pet_patrol"), #selector(togglePatrol(_:)), checked: patrolEnabled))
        let demo = NSMenuItem(title: store.t("menubar.pet_demo"), action: nil, keyEquivalent: "")
        let actions = NSMenu()
        for state in BurnPetState.allCases {
            let label = state == .left ? "left" : state == .right ? "right" : state.label
            actions.addItem(item(store.t("menubar.pet_" + label), #selector(playDemo(_:)), value: String(state.rawValue)))
        }
        demo.submenu = actions
        menu.addItem(demo)
        menu.addItem(item(store.t("menubar.pet_open_deck"), #selector(openDeckMenu(_:))))
        menu.addItem(.separator())
        menu.addItem(item(store.t("menubar.pet_hide"), #selector(hidePet(_:))))
        return menu
    }

    @objc private func selectPack(_ item: NSMenuItem) {
        store.updatePet(["op": "set_burn_pet", "pet_id": item.representedObject as? String ?? ""])
    }
    @objc private func selectSize(_ item: NSMenuItem) {
        store.updatePet(["op": "set_burn_pet", "size": item.representedObject as? String ?? "md"])
    }
    @objc private func selectStyle(_ item: NSMenuItem) {
        store.updatePet(["op": "set_toggle", "key": "burn_pet_sfw", "value": (item.representedObject as? String) == "sfw"])
    }
    @objc private func togglePatrol(_ item: NSMenuItem) {
        UserDefaults.standard.set(!patrolEnabled, forKey: Self.patrolKey)
        if !patrolEnabled { stopPatrol() }
    }
    @objc private func playDemo(_ item: NSMenuItem) {
        guard let raw = Int(item.representedObject as? String ?? ""),
              let state = BurnPetState(rawValue: raw) else { return }
        play(state, demo: true)
    }
    @objc private func openDeckMenu(_ item: NSMenuItem) { onOpenDeck() }
    @objc private func hidePet(_ item: NSMenuItem) { store.setBurnPetEnabled(false) }
    @objc private func rescanMenu(_ item: NSMenuItem) { rescan() }
    @objc private func openFolder(_ item: NSMenuItem) {
        guard let folder = BurnPetPackLoader.roots.first else { return }
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        NSWorkspace.shared.open(folder)
    }
}

struct BurnPetPreview: View {
    let pack: BurnPetPack?
    let store: RadarStore

    var body: some View {
        VStack(spacing: 0) {
            desktop(dark: false)
            desktop(dark: true)
        }
        .frame(width: 720, height: 440)
    }

    private func desktop(dark: Bool) -> some View {
        let sky = dark ? Color(red: 0.10, green: 0.13, blue: 0.22) : Color(red: 0.94, green: 0.86, blue: 0.73)
        let horizon = dark ? Color(red: 0.35, green: 0.22, blue: 0.27) : Color(red: 0.73, green: 0.84, blue: 0.78)
        return ZStack(alignment: .topLeading) {
            LinearGradient(colors: [sky, horizon], startPoint: .topLeading, endPoint: .bottomTrailing)
            Canvas { context, size in
                for index in 0..<4 {
                    let y = 110.0 + Double(index) * 25
                    var ridge = Path()
                    ridge.move(to: CGPoint(x: 0, y: y))
                    ridge.addCurve(to: CGPoint(x: size.width, y: y + 8),
                                   control1: CGPoint(x: size.width * 0.35, y: y - 84),
                                   control2: CGPoint(x: size.width * 0.65, y: y + 99))
                    ridge.addLine(to: CGPoint(x: size.width, y: size.height))
                    ridge.addLine(to: CGPoint(x: 0, y: size.height))
                    ridge.closeSubpath()
                    context.fill(ridge, with: .color((dark ? Color.black : Color.white).opacity(0.10)))
                }
            }
            Text(store.t(dark ? "menubar.pet_dark" : "menubar.pet_light"))
                .font(.system(size: 12, weight: .medium, design: .monospaced))
                .padding(16)
            HStack(spacing: 0) {
                sample(.idle, time: 0.39)
                sample(.running, time: 0.42)
                sample(.waiting, time: 0.61)
            }
            .frame(maxHeight: .infinity)
            .padding(.top, 12)
        }
        .environment(\.colorScheme, dark ? .dark : .light)
        .foregroundStyle(dark ? Color.white : Color.black)
    }

    private func sample(_ state: BurnPetState, time: Double) -> some View {
        VStack(spacing: 2) {
            if state == .waiting {
                BurnPetHUD(status: store.t("menubar.pet_waiting"), hint: store.t("menubar.pet_focus"))
                    .frame(height: 35)
            } else {
                Color.clear.frame(height: 35)
            }
            BurnPetPicture(pack: pack, state: state, sfw: false, time: time, motionTime: 10)
                .frame(width: 112, height: 112)
            Text(store.t("menubar.pet_" + state.label))
                .font(.system(size: 12, weight: .medium))
        }
        .frame(maxWidth: .infinity)
    }
}

@MainActor
final class RadarBarDelegate: NSObject, NSApplicationDelegate, NSPopoverDelegate {
    private var statusItem: NSStatusItem!
    private var statusHosting: PassthroughHostingView<MenuBarStatusCapsule>!
    private let popover = NSPopover()
    private let store = RadarStore()
    private var pollTimer: Timer?
    private var burnPet: BurnPetPanelController?

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let btn = statusItem.button {
            btn.title = ""
            btn.image = nil
            btn.target = self
            btn.action = #selector(togglePopover(_:))

            let capsule = MenuBarStatusCapsule(store: store)
            statusHosting = PassthroughHostingView(rootView: capsule)
            statusHosting.translatesAutoresizingMaskIntoConstraints = false
            btn.addSubview(statusHosting)
            NSLayoutConstraint.activate([
                statusHosting.leadingAnchor.constraint(equalTo: btn.leadingAnchor),
                statusHosting.trailingAnchor.constraint(equalTo: btn.trailingAnchor),
                statusHosting.topAnchor.constraint(equalTo: btn.topAnchor),
                statusHosting.bottomAnchor.constraint(equalTo: btn.bottomAnchor),
            ])
        }

        let rootView = RadarPopoverRootView(
            store: store,
            onSelectSession: { [weak self] item, splitRight in
                self?.handleSelectSession(item, splitRight: splitRight)
            },
            onQuit: {
                NSApp.terminate(nil)
            }
        )
        let hostingController = NSHostingController(rootView: rootView)
        hostingController.sizingOptions = [.preferredContentSize]
        popover.contentViewController = hostingController
        popover.behavior = .transient
        popover.animates = true
        popover.delegate = self

        store.refresh()
        syncStatusLength()

        burnPet = BurnPetPanelController(store: store, onOpenDeck: { [weak self] in
            if let url = URL(string: "sidecar://agy-hyper/hyper_deck/"),
               NSWorkspace.shared.urlForApplication(toOpen: url) != nil,
               NSWorkspace.shared.open(url) { return }
            guard let self, !self.popover.isShown else { return }
            self.togglePopover(nil)
        }) { [weak self] item in
            self?.handleSelectSession(item, splitRight: false)
        }

        pollTimer = Timer.scheduledTimer(withTimeInterval: 2.0, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.store.pollRadar { [weak self] in self?.syncStatusLength() }
            }
        }
    }

    private func syncStatusLength() {
        let fitting = statusHosting.fittingSize
        statusItem.length = max(24, ceil(fitting.width))
        statusItem.button?.toolTip = store.t("menubar.title")
    }

    func popoverWillShow(_ notification: Notification) {
        store.isPopoverShown = true
    }

    func popoverDidClose(_ notification: Notification) {
        store.isPopoverShown = false
    }

    @objc private func togglePopover(_ sender: AnyObject?) {
        guard let btn = statusItem.button else { return }
        if popover.isShown {
            popover.performClose(sender)
        } else {
            store.refresh(forceAlerts: true)
            syncStatusLength()
            popover.show(relativeTo: btn.bounds, of: btn, preferredEdge: .minY)
            if let win = popover.contentViewController?.view.window {
                win.initialFirstResponder = nil
                win.makeKey()
                win.makeFirstResponder(nil)
            }
            NSApp.activate(ignoringOtherApps: true)
        }
    }

    private func handleSelectSession(_ item: RadarSessionItem, splitRight: Bool) {
        if item.client == "codex" {
            popover.performClose(nil)
            HyperUdsClient.sendJson(["op": "radar_ack", "conversation_id": item.id])
            let uriStr = item.open_url ?? "codex://threads/\(item.id)"
            if let url = URL(string: uriStr) {
                NSWorkspace.shared.open(url)
            }
        } else {
            var req: [String: Any] = [
                "op": "radar_focus",
                "client": "agy",
                "conversation_id": item.id,
            ]
            if splitRight { req["split"] = "right" }
            HyperUdsClient.sendJson(req)
            activateHostApp()
            popover.performClose(nil)
        }
        store.refresh()
        syncStatusLength()
    }

    private func activateHostApp() {
        // Match strictly `.regular` GUI app (`com.google.antigravity`), never helper/XPC services
        // such as `LookupViewService (Antigravity)` or `Antigravity Helper`.
        let regularApp = NSWorkspace.shared.runningApplications.first(where: { app in
            guard app.activationPolicy == .regular else { return false }
            let bid = (app.bundleIdentifier ?? "").lowercased()
            let name = (app.localizedName ?? "").lowercased()
            return bid == "com.google.antigravity" || name == "antigravity"
        })

        if let appURL = regularApp?.bundleURL
            ?? NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.google.antigravity")
        {
            let cfg = NSWorkspace.OpenConfiguration()
            cfg.activates = true
            NSWorkspace.shared.openApplication(at: appURL, configuration: cfg, completionHandler: nil)
            return
        }

        if let agy = regularApp {
            _ = agy.activate(options: [.activateAllWindows])
            return
        }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        proc.arguments = ["-a", "Antigravity"]
        try? proc.run()
    }
}

let args = CommandLine.arguments
if let idx = args.firstIndex(of: "--render-pet-preview") {
    guard idx + 1 < args.count else {
        fputs("Usage: --render-pet-preview <out.png> [lang] [pet_dir]\n", stderr)
        exit(2)
    }
    do {
        try MainActor.assumeIsolated {
            let store = RadarStore()
            store.lang = idx + 2 < args.count && SharedLocalizer.supported.contains(args[idx + 2]) ? args[idx + 2] : "en"
            var pack: BurnPetPack?
            if idx + 3 < args.count && !args[idx + 3].isEmpty {
                pack = BurnPetPackLoader.load(URL(fileURLWithPath: args[idx + 3]))
                guard pack != nil else { throw CocoaError(.fileReadCorruptFile) }
            }
            let renderer = ImageRenderer(content: BurnPetPreview(pack: pack, store: store))
            renderer.scale = 2
            guard let image = renderer.cgImage,
                  let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]) else {
                throw CocoaError(.fileWriteUnknown)
            }
            try png.write(to: URL(fileURLWithPath: args[idx + 1]), options: .atomic)
        }
        exit(0)
    } catch {
        fputs("Burn pet preview failed: \(error.localizedDescription)\n", stderr)
        exit(1)
    }
}
if let idx = args.firstIndex(of: "--render-mock"), idx + 1 < args.count {
    let outPath = args[idx + 1]
    let mockLang = (idx + 2 < args.count) ? args[idx + 2] : "en"
    MainActor.assumeIsolated {
        let store = RadarStore()
        store.lang = SharedLocalizer.supported.contains(mockLang) ? mockLang : "en"
        store.glyphStyle = "waveform"
        let nowMs = UInt64(Date().timeIntervalSince1970 * 1000)
        let isZh = store.lang == "zh-CN"
        store.payload = SessionRadarPayload(
            ok: true,
            waiting_count: 1,
            stalled_count: 0,
            unread_count: 1,
            running_count: 2,
            sound_enabled: true,
            ui_language: store.lang,
            glyph_style: "waveform",
            attention_items: [
                RadarSessionItem(
                    id: "00000000-0000-4000-8000-000000000001",
                    client: "agy",
                    title: isZh ? "🛠️ Auth·OAuth 令牌刷新｜修复并发重放竞态" : "🛠️ Auth·OAuth Refresh｜Fix Token Replay Race",
                    group: "Auth Core",
                    code: "Auth",
                    workspace: "/workspace/auth-core",
                    live_state: "waiting",
                    state_reason: "ask_user",
                    updated_at_ms: nowMs - 18_000,
                    open_url: nil
                ),
                RadarSessionItem(
                    id: "00000000-0000-4000-8000-000000000002",
                    client: "agy",
                    title: isZh ? "🔎 API·支付回调网关｜幂等键与签名审计" : "🔎 API·Webhook Gateway｜Idempotency & HMAC Audit",
                    group: "Gateway API",
                    code: "API",
                    workspace: "/workspace/gateway-api",
                    live_state: "unread",
                    state_reason: "completed",
                    updated_at_ms: nowMs - 120_000,
                    open_url: nil
                ),
                RadarSessionItem(
                    id: "00000000-0000-4000-8000-000000000003",
                    client: "agy",
                    title: isZh ? "🎨 UI·设计系统重构｜深浅双色语义变量" : "🎨 UI·Design System｜Semantic Dark-Mode Tokens",
                    group: "Web Studio",
                    code: "UI",
                    workspace: "/workspace/web-studio",
                    live_state: "running",
                    state_reason: "planner",
                    updated_at_ms: nowMs - 8_000,
                    open_url: nil
                ),
                RadarSessionItem(
                    id: "00000000-0000-4000-8000-000000000004",
                    client: "codex",
                    title: isZh ? "⚙️ CLI·跨平台构建矩阵｜ARM64 静态链接验证" : "⚙️ CLI·Release Matrix｜ARM64 Static Link Check",
                    group: "Rust SDK",
                    code: "CLI",
                    workspace: "/workspace/rust-sdk",
                    live_state: "running",
                    state_reason: "running",
                    updated_at_ms: nowMs - 34_000,
                    open_url: "codex://threads/00000000-0000-4000-8000-000000000004"
                ),
            ],
            recent_items: [
                RadarSessionItem(
                    id: "00000000-0000-4000-8000-000000000005",
                    client: "agy",
                    title: isZh ? "🧩 WAL·原子快照引擎｜ENOSPC 满盘回滚混沌测试" : "🧩 WAL·Snapshot Engine｜ENOSPC Chaos Rollback Test",
                    group: "Storage",
                    code: "WAL",
                    workspace: "/workspace/storage-wal",
                    live_state: "idle",
                    state_reason: "idle",
                    updated_at_ms: nowMs - 900_000,
                    open_url: nil
                ),
                RadarSessionItem(
                    id: "00000000-0000-4000-8000-000000000006",
                    client: "codex",
                    title: isZh ? "📊 Bench·缓存衰减曲线｜分模型 TTL 拐点回归" : "📊 Bench·Cache Decay｜Per-Model TTL Cliff Regression",
                    group: "Telemetry",
                    code: "Bench",
                    workspace: "/workspace/telemetry",
                    live_state: "idle",
                    state_reason: "idle",
                    updated_at_ms: nowMs - 2_400_000,
                    open_url: "codex://threads/00000000-0000-4000-8000-000000000006"
                ),
            ]
        )
        let preview = RadarPopoverRootView(
            store: store,
            onSelectSession: { _, _ in },
            onQuit: {}
        )
        .padding(6)
        .background(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .fill(Color(nsColor: .windowBackgroundColor))
        )
        let renderer = ImageRenderer(content: preview)
        renderer.scale = 2.0
        if let nsImg = renderer.nsImage,
           let tiff = nsImg.tiffRepresentation,
           let rep = NSBitmapImageRep(data: tiff),
           let png = rep.representation(using: .png, properties: [:]) {
            try? png.write(to: URL(fileURLWithPath: outPath))
        }
    }
    exit(0)
}

if let idx = args.firstIndex(of: "--render-preview"), idx + 1 < args.count {
    let outPath = args[idx + 1]
    MainActor.assumeIsolated {
        let store = RadarStore()
        store.refresh()
        let preview = RadarPopoverRootView(
            store: store,
            onSelectSession: { _, _ in },
            onQuit: {}
        )
        .background(Color(nsColor: .windowBackgroundColor))
        let renderer = ImageRenderer(content: preview)
        renderer.scale = 2.0
        if let nsImg = renderer.nsImage,
           let tiff = nsImg.tiffRepresentation,
           let rep = NSBitmapImageRep(data: tiff),
           let png = rep.representation(using: .png, properties: [:]) {
            try? png.write(to: URL(fileURLWithPath: outPath))
        }
    }
    exit(0)
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let delegate = MainActor.assumeIsolated { RadarBarDelegate() }
app.delegate = delegate
app.run()
