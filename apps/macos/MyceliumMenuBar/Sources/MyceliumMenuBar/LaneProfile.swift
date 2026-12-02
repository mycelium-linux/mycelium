//! Which install this launcher belongs to.
//!
//! A release lane embeds one `LaneProfile.json` in the app bundle. The profile
//! is the only place the app learns its home, socket, cache, VFS namespace,
//! Loam endpoint, Keychain service and update feed. Two app bundles can run
//! side by side because nothing above this file guesses a shared default.

import Foundation

struct LaneProfile: Decodable {
    let schema: Int
    let lane: String
    let displayName: String
    let bundleID: String
    let myceliumBin: String
    let myceliumHome: String
    let myceliumSocket: String
    let cacheHome: String
    let vfsRoot: String
    let sporesRoots: [String]
    let loamSocket: String
    let loamPort: Int
    let keychainService: String
    let updateFeed: String
    let updateChannel: String
    /// The enrolled device transport this lane reports through. Lanes keep
    /// their own home, cache, VFS, Spores and release feed, but a lane app on a
    /// host whose production install owns the privileged tunnel must show the
    /// device's real overlay and peers rather than a second, empty identity.
    /// Empty means the lane owns its own transport (the isolated testbed case).
    let transportBin: String?
    let transportHome: String?
    let transportSocket: String?
    /// Optional lane web apps. Files uses its Drive route; Docs uses the
    /// separately running docs-serve slice until it becomes a Loam surface.
    let filesURL: String?
    let docsURL: String?

    static let current: LaneProfile = {
        if let path = ProcessInfo.processInfo.environment["MYCELIUM_LANE_PROFILE"],
           let profile = load(from: URL(fileURLWithPath: path)) {
            return profile
        }
        if let url = Bundle.main.url(forResource: "LaneProfile", withExtension: "json"),
           let profile = load(from: url) {
            return profile
        }
        return production
    }()

    /// Lane bundles are regular Dock apps. The historical production shape
    /// remains menu-bar-only.
    var showsInDock: Bool { lane != "production" }

    var menuBarIconName: String {
        switch lane {
        case "alpha": return "MenuBarIconAlpha"
        case "canary": return "MenuBarIconCanary"
        default: return "MenuBarIconTemplate"
        }
    }

    /// Lane icons are intentionally coloured and use their own badge. The
    /// production icon keeps the original template treatment.
    var menuBarIconIsTemplate: Bool { lane == "production" }

    /// Existing public Spore host used to launch packages that declare a
    /// native surface. This is the app host already installed by the installer,
    /// not a second runtime.
    var loamWindow: String? {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        for candidate in [
            home + "/.local/bin/loam-window",
            "/usr/local/bin/loam-window",
            "/opt/homebrew/bin/loam-window",
        ] where FileManager.default.isExecutableFile(atPath: candidate) {
            return candidate
        }
        return nil
    }

    var canvasHost: String? {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        for candidate in [
            home + "/Applications/fungOS.app/Contents/MacOS/canvas-winit",
            "/Applications/fungOS.app/Contents/MacOS/canvas-winit",
        ] where FileManager.default.isExecutableFile(atPath: candidate) {
            return candidate
        }
        return nil
    }

    var usesSharedTransport: Bool {
        !(transportHome ?? "").isEmpty
    }

    /// Environment for the shared device transport reads. It deliberately does
    /// not carry lane VFS/Spores/Loam/Keychain variables: those would make the
    /// production daemon resolve a lane's private state.
    var transportEnvironment: [String: String] {
        guard let home = transportHome, !home.isEmpty else { return [:] }
        let socket = (transportSocket?.isEmpty == false)
            ? transportSocket!
            : home + "/myceliumd.sock"
        return [
            "MYCELIUM_HOME": home,
            "MYCELIUM_SOCKET": socket,
        ]
    }

    var environment: [String: String] {
        [
            "MYCELIUM_HOME": myceliumHome,
            "MYCELIUM_SOCKET": myceliumSocket,
            "MYCELIUM_CHANNEL": updateChannel,
            "MYCELIUM_WORKSPACE_LANE": lane,
            "MYCELIUM_PROFILE": bundleID,
            "MYCELIUM_UPDATE_FEED": updateFeed,
            "XDG_CACHE_HOME": cacheHome,
            "FUNGOS_VFS_ROOT": vfsRoot,
            "FUNGOS_SPORES_ROOT": sporesRoots.first ?? "",
            "LOAM_SOCKET": loamSocket,
            "LOAM_HTTP_PORT": String(loamPort),
            "KEYCHAIN_SERVICE": keychainService,
        ]
    }

    private static func load(from url: URL) -> LaneProfile? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(LaneProfile.self, from: data)
    }

    /// The historical single-install shape. It keeps a source build working
    /// before any lane bundle is assembled.
    private static let production: LaneProfile = {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        return LaneProfile(
            schema: 1,
            lane: "production",
            displayName: "Mycelium",
            bundleID: "dev.fpl.mycelium-menubar",
            myceliumBin: "",
            myceliumHome: home + "/.mycelium",
            myceliumSocket: home + "/.mycelium/myceliumd.sock",
            cacheHome: home + "/Library/Caches/dev.fpl.mycelium",
            vfsRoot: home + "/.local/share/fungos-vfs",
            sporesRoots: [
                home + "/Library/Application Support/fungOS/spores",
                home + "/.local/share/fungos/spores",
            ],
            loamSocket: home + "/.local/share/loam/loamd.sock",
            loamPort: 0,
            keychainService: "dev.fpl.mycelium",
            updateFeed: "",
            updateChannel: "stable",
            transportBin: nil,
            transportHome: nil,
            transportSocket: nil,
            filesURL: nil,
            docsURL: nil
        )
    }()
}
