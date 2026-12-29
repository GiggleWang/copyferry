import ServiceManagement

/// Starts the app at login, through the list in System Settings.
@MainActor
enum LoginItem {
    static var isOn: Bool {
        SMAppService.mainApp.status == .enabled || needsApproval
    }

    /// Switched off by the person in System Settings. Only they can undo that.
    static var needsApproval: Bool {
        SMAppService.mainApp.status == .requiresApproval
    }

    static func set(_ on: Bool) throws {
        // Test builds change nothing outside of their own directory.
        #if !FAKE
            if on {
                try SMAppService.mainApp.register()
            } else {
                try SMAppService.mainApp.unregister()
            }
        #endif
    }

    static func openSystemSettings() {
        SMAppService.openSystemSettingsLoginItems()
    }
}
