//! Observable state for the panel. One refresh reads four small JSON documents
//! and never blocks the main thread.

import AppKit
import Foundation
import SwiftUI

struct PeerRow: Identifiable, Hashable {
    let id: String
    let hostname: String
    let site: String
    let lastSeen: TimeInterval
    let daemonVersion: String
    let ssh: Bool?

    var lastSeenText: String {
        guard lastSeen > 0 else { return "never" }
        let seconds = Date().timeIntervalSince1970 - lastSeen
        switch seconds {
        case ..<5: return "now"
        case ..<90: return "\(Int(seconds))s ago"
        case ..<5400: return "\(Int(seconds / 60))m ago"
        case ..<172800: return "\(Int(seconds / 3600))h ago"
        default: return "\(Int(seconds / 86400))d ago"
        }
    }
}

struct Spore: Identifiable, Hashable {
    let id: String
    let name: String
    let title: String
    let path: URL
    let hosts: [String]
    let modulePath: String?
    let hasWebSurface: Bool
    let webEntry: String?

    var openURL: String? {
        guard let host = hosts.first, !host.isEmpty else { return nil }
        return "https://\(host)"
    }

    var canOpen: Bool {
        openURL != nil || modulePath != nil || hasWebSurface
    }

    var displayTitle: String { title.isEmpty ? name : title }
}

@MainActor
final class MyceliumModel: ObservableObject {
    static let shared = MyceliumModel()
    @Published var hostname = LaneProfile.current.displayName
    @Published var site = ""
    @Published var nodeID = ""
    @Published var daemonRunning = false
    @Published var daemonDetail = ""
    @Published var peers: [PeerRow] = []
    @Published var tunnelEnabled = false
    @Published var tunnelRunning = false
    @Published var tunnelPublishing = false
    @Published var tunnelOverlay = "—"
    @Published var tunnelDetail = ""
    @Published var frontdoorRunning = false
    @Published var frontdoorDetail = ""
    @Published var syncEnabled = false
    @Published var publicRelays = false
    @Published var spores: [Spore] = []
    @Published var busy = false
    @Published var lastError: String?
    @Published var lastRefresh = Date.distantPast

    private var refreshing = false
    private var poll: Task<Void, Never>?

    init() {
        // The menu bar label is visible before the panel is ever opened, so the
        // first read cannot wait for `.onAppear`. Poll slowly: the daemon is the
        // source of truth, and a menu item is not a status stream.
        refresh()
        poll = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 20 * 1_000_000_000)
                await self?.refresh()
            }
        }
    }

    deinit { poll?.cancel() }

    /// The Spore mark from `Resources/MenuBarIconTemplate*.png`. AppKit treats
    /// a name ending in `Template` as a template image, so the menu bar recolors
    /// it for light/dark and for the selected (inverted) state. A build that
    /// lost its resources still gets a status-bearing SF Symbol.
    var menuBarImage: NSImage {
        if let image = NSImage(named: LaneProfile.current.menuBarIconName) {
            image.isTemplate = LaneProfile.current.menuBarIconIsTemplate
            return image
        }
        if let image = NSImage(named: "MenuBarIconTemplate") {
            image.isTemplate = true
            return image
        }
        let symbol = !daemonRunning ? "network.slash" : "network"
        return NSImage(systemSymbolName: symbol, accessibilityDescription: "Mycelium")
            ?? NSImage()
    }

    var statusColor: Color {
        if !daemonRunning { return .secondary }
        if !tunnelEnabled { return .orange }
        // "running" for an external tunnel only means the owner is configured.
        // Green requires the child's fresh, published evidence; a stopped or
        // stale owner is yellow until it publishes.
        if tunnelRunning && tunnelPublishing { return .green }
        return .yellow
    }

    var usesSharedTransport: Bool { LaneProfile.current.usesSharedTransport }
    var canControlDaemon: Bool { !usesSharedTransport }
    var canRestartTunnel: Bool { !usesSharedTransport }

    func refresh() {
        if refreshing { return }
        refreshing = true
        Task {
            defer { refreshing = false }
            let shared = LaneProfile.current.usesSharedTransport
            async let node = shared
                ? MyceliumCLI.runShared(["node", "status", "--json"])
                : MyceliumCLI.run(["node", "status", "--json"])
            async let fleet = shared
                ? MyceliumCLI.runShared(["fleet", "status", "--json"])
                : MyceliumCLI.run(["fleet", "status", "--json"])
            async let tunnel = shared
                ? MyceliumCLI.runShared(["iroh-tun", "status", "--json"])
                : MyceliumCLI.run(["iroh-tun", "status", "--json"])
            async let front = MyceliumCLI.run(["frontdoor", "status", "--json"])
            async let selfCheck = MyceliumCLI.run(["_self-check"])

            let (nodeResult, fleetResult, tunnelResult, frontResult, checkResult) =
                await (node, fleet, tunnel, front, selfCheck)

            applyNode(nodeResult)
            applyFleet(fleetResult)
            applyTunnel(tunnelResult)
            applyFrontdoor(frontResult)
            applySelfCheck(checkResult)
            loadSpores()
            lastRefresh = Date()
        }
    }

    // MARK: - Reads

    private func applyNode(_ result: CommandResult) {
        guard result.ok, let root = result.json as? [String: Any],
              let node = root["node"] as? [String: Any],
              let hello = node["hello"] as? [String: Any] else {
            daemonRunning = false
            daemonDetail = result.stderr.isEmpty ? "daemon is not running" : result.stderr
            return
        }
        daemonRunning = true
        daemonDetail = ""
        hostname = hello["hostname"] as? String ?? "Mycelium"
        site = hello["site"] as? String ?? ""
        nodeID = hello["node_id"] as? String ?? ""
    }

    private func applyFleet(_ result: CommandResult) {
        guard result.ok, let rows = result.json as? [[String: Any]] else {
            peers = []
            return
        }
        // `fleet status --json` is already the flat projection this panel
        // needs, so the same code also accepts a raw `peers --json` row when
        // an older binary answers.
        peers = rows.map { row in
            let hello = row["hello"] as? [String: Any] ?? row
            let health = row["health"] as? [String: Any] ?? [:]
            let id = hello["node_id"] as? String ?? UUID().uuidString
            return PeerRow(
                id: id,
                hostname: hello["hostname"] as? String ?? "unknown",
                site: hello["site"] as? String ?? "",
                lastSeen: (hello["last_seen"] as? NSNumber)?.doubleValue
                    ?? (row["last_seen"] as? NSNumber)?.doubleValue ?? 0,
                daemonVersion: hello["daemon_version"] as? String ?? "?",
                ssh: (row["ssh_listening"] as? Bool) ?? (health["ssh_listening"] as? Bool)
            )
        }
        .sorted { $0.hostname.localizedCaseInsensitiveCompare($1.hostname) == .orderedAscending }
    }

    private func applyTunnel(_ result: CommandResult) {
        guard result.ok, let value = result.json as? [String: Any] else {
            tunnelEnabled = false
            tunnelRunning = false
            tunnelPublishing = false
            tunnelOverlay = "not configured"
            tunnelDetail = result.stderr.isEmpty ? "not configured" : result.stderr
            return
        }
        tunnelEnabled = value["enabled"] as? Bool ?? false
        tunnelRunning = value["running"] as? Bool ?? false
        tunnelPublishing = value["publishing"] as? Bool ?? false
        if let overlay = value["overlay"] as? [String], !overlay.isEmpty {
            tunnelOverlay = overlay.joined(separator: ", ")
        } else {
            tunnelOverlay = tunnelEnabled ? "no overlay" : "not configured"
        }
        if let error = value["config_error"] as? String, !error.isEmpty {
            tunnelDetail = error
        } else if tunnelPublishing {
            tunnelDetail = "publishing"
        } else if tunnelEnabled {
            let error = (value["last_error"] as? String) ?? ""
            tunnelDetail = error.isEmpty ? "configured, not publishing" : error
        } else {
            tunnelDetail = "not configured"
        }
    }

    private func applyFrontdoor(_ result: CommandResult) {
        guard result.ok, let value = result.json as? [String: Any] else {
            // Older installs call this `gateway`.
            frontdoorRunning = false
            frontdoorDetail = ""
            return
        }
        let installed = value["installed"] as? Bool
            ?? value["running"] as? Bool
            ?? value["listen"] != nil
        frontdoorRunning = installed
        frontdoorDetail = value["listen"] as? String ?? ""
    }

    private func applySelfCheck(_ result: CommandResult) {
        let text = result.stdout
        syncEnabled = text.contains("iroh-sync=true")
        if !syncEnabled {
            publicRelays = false
            return
        }
        // The feature can be compiled in while the config says relays are off.
        // Read the same file the daemon follows instead of guessing from the
        // build flag: that is what made the panel disagree with Settings.
        let home = URL(fileURLWithPath: LaneProfile.current.myceliumHome)
        let path = home.appendingPathComponent("iroh-sync.json")
        guard let data = try? Data(contentsOf: path),
              let value = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return
        }
        if let relays = value["public_relays"] as? Bool {
            publicRelays = relays
        }
    }

    // MARK: - Writes

    func toggleDaemon() {
        guard canControlDaemon else { return }
        perform(busyLabel: daemonRunning ? "Stopping daemon…" : "Starting daemon…") {
            if self.daemonRunning {
                _ = await MyceliumCLI.run(["daemon", "stop"])
            } else {
                _ = await MyceliumCLI.run(["daemon", "start"])
            }
        }
    }

    func restartTunnel() {
        guard canRestartTunnel else { return }
        perform(busyLabel: "Restarting tunnel…") {
            _ = await MyceliumCLI.run(["iroh-tun", "restart", "--write"])
        }
    }

    func togglePublicRelays() {
        let enable = !publicRelays
        // Optimistic: a Toggle that snaps back while the command runs reads as
        // a broken control. The refresh below reconciles with the file.
        publicRelays = enable
        perform(busyLabel: enable ? "Enabling relays…" : "Disabling relays…") {
            let result = await MyceliumCLI.run(["sync", "relays", enable ? "enable" : "disable", "--write"])
            if !result.ok {
                await MainActor.run { self.publicRelays = !enable }
            }
        }
    }

    private func perform(busyLabel: String, _ work: @escaping () async -> Void) {
        busy = true
        lastError = nil
        Task {
            await work()
            busy = false
            refresh()
        }
    }

    // MARK: - Spores

    private func loadSpores() {
        let roots = LaneProfile.current.sporesRoots.map(URL.init(fileURLWithPath:))
        var found: [String: Spore] = [:]
        for root in roots {
            guard let children = try? FileManager.default.contentsOfDirectory(
                at: root, includingPropertiesForKeys: [.isDirectoryKey]
            ) else { continue }
            for child in children {
                let manifest = child.appendingPathComponent("spore.toml")
                guard FileManager.default.fileExists(atPath: manifest.path),
                      let spore = Self.parseSpore(at: child, manifest: manifest) else { continue }
                found[spore.id] = spore
            }
        }
        // Docs web is still a separate host process from the PR #61 slice, not
        // yet a Loam static surface. Present it in the same launcher until the
        // Spores owner makes it one.
        if let docs = LaneProfile.current.docsURL, URL(string: docs) != nil {
            found["dev.fungos.docs-web"] = Spore(
                id: "dev.fungos.docs-web",
                name: "docs",
                title: "Docs",
                path: URL(fileURLWithPath: LaneProfile.current.myceliumHome),
                hosts: [],
                modulePath: nil,
                hasWebSurface: true,
                webEntry: nil
            )
        }
        spores = found.values.sorted { $0.displayTitle.localizedCaseInsensitiveCompare($1.displayTitle) == .orderedAscending }
    }

    /// A deliberately small TOML reader: the Spore manifest is a flat table plus
    /// a `[http] hosts = [...]` list, and adding a TOML dependency for five keys
    /// would be the larger program.
    static func parseSpore(at directory: URL, manifest: URL) -> Spore? {
        guard let text = try? String(contentsOf: manifest, encoding: .utf8) else { return nil }
        var section = ""
        var values: [String: String] = [:]
        var hosts: [String] = []
        var webSurface = false
        for rawLine in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.isEmpty || line.hasPrefix("#") { continue }
            if line.hasPrefix("[") && line.hasSuffix("]") {
                section = String(line.dropFirst().dropLast())
                continue
            }
            guard let equals = line.firstIndex(of: "=") else { continue }
            let key = line[..<equals].trimmingCharacters(in: .whitespaces)
            var value = line[line.index(after: equals)...].trimmingCharacters(in: .whitespaces)
            if value.hasPrefix("\"") && value.hasSuffix("\"") && value.count >= 2 {
                value = String(value.dropFirst().dropLast())
            }
            switch (section, key) {
            case ("spore", "id"): values["id"] = value
            case ("spore", "name"): values["name"] = value
            case ("spore", "title"): values["title"] = value
            case ("module", "path"): values["module"] = value
            case ("surfaces", "kind") where value == "web": webSurface = true
            case ("surfaces", "entry") where webSurface || value.hasSuffix("drive.html") || value.hasSuffix("index.html"):
                values["web-entry"] = value
            case ("http", "hosts"):
                hosts = value
                    .trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
                    .split(separator: ",")
                    .map { $0.trimmingCharacters(in: .whitespaces).trimmingCharacters(in: CharacterSet(charactersIn: "\"")) }
                    .filter { !$0.isEmpty }
            default:
                break
            }
        }
        guard let id = values["id"], !id.isEmpty else { return nil }
        let module = values["module"].map { module in
            module.hasPrefix("/") ? module : directory.appendingPathComponent(module).path
        }
        return Spore(
            id: id,
            name: values["name"] ?? id,
            title: values["title"] ?? "",
            path: directory,
            hosts: hosts,
            modulePath: module,
            hasWebSurface: webSurface || !hosts.isEmpty,
            webEntry: values["web-entry"]
        )
    }

    func reveal(_ spore: Spore) {
        NSWorkspace.shared.activateFileViewerSelecting([spore.path])
    }

    func open(_ spore: Spore) {
        if spore.id == "dev.fungos.docs-web",
           let url = LaneProfile.current.docsURL,
           MyceliumCLI.launchWeb(url: url, title: "Mycelium Canary Docs", profile: LaneProfile.current) {
            return
        }
        // The Files web app uses the lane's Loam listener, but its Drive route
        // needs the selected desktop. Keep that route in the lane profile.
        if spore.id == "dev.fungos.files",
           let url = LaneProfile.current.filesURL,
           MyceliumCLI.launchWeb(url: url, title: spore.displayTitle, profile: LaneProfile.current) {
            return
        }
        if let url = spore.openURL {
            MyceliumCLI.open(url)
            return
        }
        // Native surfaces use the already-installed Canvas host and the
        // lane's VFS/Spore roots. No second app or runtime is created.
        if let module = spore.modulePath,
           FileManager.default.fileExists(atPath: module),
           MyceliumCLI.launchCanvas(module: module, profile: LaneProfile.current) {
            return
        }
        // A static web surface is served by the lane's own Loam daemon and
        // presented by the existing Wry host, not the system browser.
        if spore.hasWebSurface, LaneProfile.current.loamPort > 0 {
            var path = (spore.webEntry as NSString?)?.lastPathComponent ?? ""
            if path == "index.html" { path = "" }
            let url = "http://127.0.0.1:\(LaneProfile.current.loamPort)/\(path)"
            if MyceliumCLI.launchWeb(url: url, title: spore.displayTitle, profile: LaneProfile.current) {
                return
            }
            MyceliumCLI.open(url)
            return
        }
        MyceliumCLI.open("https://home.myc/")
    }
}
