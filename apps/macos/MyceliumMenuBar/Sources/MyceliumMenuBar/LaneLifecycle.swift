//! Dock/menu-bar lifecycle for a lane app.
//!
//! The same executable ships in both lanes. A lane bundle removes
//! `LSUIElement` and asks AppKit for the regular activation policy so it has a
//! Dock tile. Production keeps the historical menu-bar-only policy.

import AppKit
import SwiftUI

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
        LaneWindows.shared.showSpores()
        return true
    }
}

struct LaneMenuBarLabel: View {
    @EnvironmentObject private var model: MyceliumModel

    var body: some View {
        Image(nsImage: model.menuBarImage)
            .accessibilityLabel(LaneProfile.current.displayName)
    }
}
