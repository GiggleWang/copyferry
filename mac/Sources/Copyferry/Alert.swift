import AppKit

extension NSAlert {
    /// Shows the alert in front of other programs. `runModal` directly inside
    /// a task would keep all other tasks waiting, and with them the menu.
    @discardableResult
    func ask() async -> NSApplication.ModalResponse {
        await withCheckedContinuation { done in
            RunLoop.main.perform(inModes: [.common]) {
                MainActor.assumeIsolated {
                    NSApp.activate()
                    done.resume(returning: self.runModal())
                }
            }
        }
    }
}
