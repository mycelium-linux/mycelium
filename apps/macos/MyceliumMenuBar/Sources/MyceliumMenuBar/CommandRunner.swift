//! Runs the `mycelium` CLI and decodes its JSON.
//!
//! The daemon owns the truth; the menu bar is a client. Every read is a
//! `--json` call on the same binary the terminal uses, so the panel and the
//! shell can never disagree about the shape of the state.

import AppKit
import Foundation

struct CommandResult {
    let status: Int32
    let stdout: String
    let stderr: String

    var ok: Bool { status == 0 }

    var json: Any? {
        guard let data = stdout.data(using: .utf8), !data.isEmpty else { return nil }
        return try? JSONSerialization.jsonObject(with: data)
    }
}

enum MyceliumCLI {
    /// The binary the app should call. A packaged app cannot assume PATH, so
    /// the installer's location wins over a developer checkout.
    static func binary() -> String? {
        if let override = ProcessInfo.processInfo.environment["MYCELIUM_BIN"],
           FileManager.default.isExecutableFile(atPath: override) {
            return override
        }
        if !LaneProfile.current.myceliumBin.isEmpty,
           FileManager.default.isExecutableFile(atPath: LaneProfile.current.myceliumBin) {
            return LaneProfile.current.myceliumBin
        }
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        let candidates = [
            "/usr/local/bin/mycelium",
            "/opt/homebrew/bin/mycelium",
            home + "/.local/bin/mycelium",
            home + "/bin/mycelium",
        ]
        if let found = candidates.first(where: { FileManager.default.isExecutableFile(atPath: $0) }) {
            return found
        }
        return nil
    }

    static func run(_ arguments: [String], timeout: TimeInterval = 8) async -> CommandResult {
        guard let binary = binary() else {
            return CommandResult(status: 127, stdout: "", stderr: "mycelium is not installed")
        }
        // A lane app is not a window onto the production install. Give the
        // child the lane's home, socket, cache, VFS, Loam endpoint and
        // Keychain namespace explicitly; never rely on inherited defaults.
        var environment = ProcessInfo.processInfo.environment
        for (key, value) in LaneProfile.current.environment where !value.isEmpty {
            environment[key] = value
        }
        return await run(binary: binary, arguments, timeout: timeout, environment: environment)
    }

    /// Read the enrolled device transport for a lane app. The lane still owns
    /// its release feed, VFS, Spores and Loam; only node/fleet/overlay reads
    /// cross into the production home.
    static func runShared(_ arguments: [String], timeout: TimeInterval = 8) async -> CommandResult {
        var environment = ProcessInfo.processInfo.environment
        for (key, value) in LaneProfile.current.transportEnvironment where !value.isEmpty {
            environment[key] = value
        }
        guard let binary = sharedBinary() else {
            return CommandResult(status: 127, stdout: "", stderr: "shared mycelium transport is not installed")
        }
        return await run(binary: binary, arguments, timeout: timeout, environment: environment)
    }

    static func sharedBinary() -> String? {
        if let override = LaneProfile.current.transportBin,
           !override.isEmpty,
           FileManager.default.isExecutableFile(atPath: override) {
            return override
        }
        return binary()
    }

    private static func run(binary: String, _ arguments: [String], timeout: TimeInterval, environment: [String: String]) async -> CommandResult {
        await withCheckedContinuation { continuation in
            let process = Process()
            process.executableURL = URL(fileURLWithPath: binary)
            process.arguments = arguments
            process.environment = environment

            let out = Pipe()
            let err = Pipe()
            process.standardOutput = out
            process.standardError = err

            // A daemon that is not answering must not leave the panel spinning
            // forever; terminate the child and report the timeout as an error.
            let deadline = DispatchWorkItem {
                if process.isRunning { process.terminate() }
            }
            DispatchQueue.global().asyncAfter(deadline: .now() + timeout, execute: deadline)

            do {
                try process.run()
            } catch {
                deadline.cancel()
                continuation.resume(
                    returning: CommandResult(status: 127, stdout: "", stderr: error.localizedDescription)
                )
                return
            }
            process.terminationHandler = { finished in
                deadline.cancel()
                let stdout = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
                let stderr = String(data: err.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
                continuation.resume(
                    returning: CommandResult(status: finished.terminationStatus, stdout: stdout, stderr: stderr)
                )
            }
        }
    }

    /// Open a web surface in the existing Wry host. The webview owns only the
    /// URL; the lane profile supplies its environment.
    static func launchWeb(url: String, title: String, profile: LaneProfile) -> Bool {
        guard let binary = profile.loamWindow else { return false }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: binary)
        process.arguments = ["--url", url, "--title", title, "--size", "1280x900"]
        var environment = ProcessInfo.processInfo.environment
        for (key, value) in profile.environment where !value.isEmpty {
            environment[key] = value
        }
        process.environment = environment
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
            return true
        } catch {
            return false
        }
    }

    /// Launch a native Spore through the existing Canvas host. The host gets
    /// the lane's VFS and Spore roots explicitly, so this cannot fall back to
    /// the production workspace.
    static func launchCanvas(module: String, profile: LaneProfile) -> Bool {
        guard let binary = profile.canvasHost else { return false }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: binary)
        process.arguments = [
            module,
            "--vfs-root", profile.vfsRoot,
            "--spores", profile.sporesRoots.first ?? "",
            "--size", "1000x700",
        ]
        var environment = ProcessInfo.processInfo.environment
        for (key, value) in profile.environment where !value.isEmpty {
            environment[key] = value
        }
        process.environment = environment
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
            return true
        } catch {
            return false
        }
    }

    static func open(_ url: String) {
        guard let target = URL(string: url) else { return }
        NSWorkspace.shared.open(target)
    }
}
