import AppKit
import CopyferryKit

/// How the system treats programs that read the clipboard on their own.
@MainActor
enum Clipboard {
    static func access() -> Overview.Access {
        #if FAKE
            return .allowed
        #else
            if #available(macOS 15.4, *) {
                switch NSPasteboard.general.accessBehavior {
                case .ask: return .asks
                case .alwaysDeny: return .denied
                default: return .allowed
                }
            }
            return .allowed
        #endif
    }

    static func openSystemSettings() {
        let pane = "x-apple.systempreferences:com.apple.preference.security?Privacy_Pasteboard"
        NSWorkspace.shared.open(URL(string: pane)!)
    }
}
