//! One existing launcher window per lane process.
//!
//! Dock reopen must work even before the menu bar label has ever been opened.
//! Use an AppKit window hosting the existing SwiftUI Spores view rather than a
//! second renderer or a second window scene.

import AppKit
import SwiftUI

@MainActor
final class LaneWindows {
    static let shared = LaneWindows()
    private var window: NSWindow?

    func showSpores() {
        if window == nil {
            let root = SporesWindow()
                .environmentObject(MyceliumModel.shared)
            let controller = NSHostingController(rootView: root)
            let window = NSWindow(contentViewController: controller)
            window.title = "Spores"
            window.styleMask = [.titled, .closable, .miniaturizable, .resizable]
            window.setContentSize(NSSize(width: 560, height: 460))
            window.isReleasedWhenClosed = false
            self.window = window
        }
        NSApp.activate(ignoringOtherApps: true)
        window?.makeKeyAndOrderFront(nil)
    }
}
