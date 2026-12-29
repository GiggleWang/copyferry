import AppKit
import SwiftUI

/// Created when needed and gone when closed.
@MainActor
final class SettingsWindow: NSObject, NSWindowDelegate {
    private var window: NSWindow?

    func open() {
        if window == nil {
            let window = NSWindow(contentViewController: Self.content())
            window.title = "copyferry 设置"
            window.styleMask = [.titled, .closable]
            window.isReleasedWhenClosed = false
            window.delegate = self
            window.center()
            self.window = window
        }
        NSApp.activate()
        window?.makeKeyAndOrderFront(nil)
    }

    static func content() -> NSViewController {
        NSHostingController(rootView: SettingsView())
    }

    func windowWillClose(_ notification: Notification) {
        window = nil
    }
}
