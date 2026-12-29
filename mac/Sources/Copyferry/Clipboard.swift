import AppKit

/// How the system treats programs that read the clipboard on their own.
@MainActor
enum Clipboard {
    static func asksEachTime() -> Bool {
        #if FAKE
            return false
        #else
            if #available(macOS 15.4, *) {
                return NSPasteboard.general.accessBehavior == .ask
            }
            return false
        #endif
    }

    static func openSystemSettings() {
        let pane = "x-apple.systempreferences:com.apple.preference.security?Privacy_Pasteboard"
        NSWorkspace.shared.open(URL(string: pane)!)
    }
}
