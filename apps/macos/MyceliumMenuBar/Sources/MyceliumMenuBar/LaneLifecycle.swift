//! Dock/menu-bar lifecycle for a lane app.
//!
//! The same executable ships in both lanes. A lane bundle removes
//! `LSUIElement` and asks AppKit for the regular activation policy so it has a
//! Dock tile. Production keeps the historical menu-bar-only policy.

import AppKit
import SwiftUI

extension Notification.Name {
    static let openSporesWindow = Notification.Name("dev.fpl.mycelium.openSporesWindow")
}

final class LaneAppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        if LaneProfile.current.showsInDock {
            NSApp.setActivationPolicy(.regular)
        } else {
            NSApp.setActivationPolicy(.accessory)
        }
    }

    /// A Dock click on an already-running lane app brings its existing Spores
    /// window forward. It does not create a second window or a new UI surface.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        guard LaneProfile.current.showsInDock else { return false }
        NSApp.activate(ignoringOtherApps: true)
        NotificationCenter.default.post(name: .openSporesWindow, object: nil)
        return true
    }
}

/// The menu bar label owns the openWindow environment, so a Dock reopen can
/// reuse the existing `spores` Window scene.
struct LaneMenuBarLabel: View {
    @EnvironmentObject private var model: MyceliumModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Image(nsImage: model.menuBarImage)
            .accessibilityLabel(LaneProfile.current.displayName)
            .onReceive(NotificationCenter.default.publisher(for: .openSporesWindow)) { _ in
                openWindow(id: "spores")
            }
    }
}
