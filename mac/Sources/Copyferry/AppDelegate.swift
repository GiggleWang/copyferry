import AppKit
import CopyferryKit

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var status: StatusController?

    func applicationDidFinishLaunching(_ notification: Notification) {
        #if FAKE
            if Fake.takesOver() { return }
        #endif
        if Self.handOver() {
            return
        }
        NSApp.mainMenu = Self.mainMenu()
        Task { await begin() }
    }

    /// Runs the core, or explains why that is impossible.
    private func begin() async {
        while true {
            #if FAKE
                let outcome = await Fake.start()
            #else
                let outcome = await Takeover.system.run()
            #endif
            guard case .failed(let why) = outcome else {
                status = StatusController()
                Welcome.showOnce(replacesService: outcome == .tookOver) { [weak self] in
                    self?.status?.showSettings()
                }
                return
            }
            let alert = NSAlert()
            alert.messageText = "copyferry 无法启动"
            alert.informativeText =
                why + "\n\n如果在终端里运行了 copyferry daemon，请先在那里按 Ctrl+C 停止它。历史不受影响。"
            alert.addButton(withTitle: "重试")
            alert.addButton(withTitle: "退出")
            NSApp.activate()
            if alert.runModal() != .alertFirstButtonReturn {
                NSApp.terminate(nil)
                return
            }
        }
    }

    /// When another copy of the app is running, lets it show its window.
    private static func handOver() -> Bool {
        guard let id = Bundle.main.bundleIdentifier else { return false }
        let other = NSRunningApplication.runningApplications(withBundleIdentifier: id)
            .first { $0 != .current && !$0.isTerminated }
        guard let url = other?.bundleURL else { return false }
        NSWorkspace.shared.openApplication(at: url, configuration: .init()) { _, _ in
            DispatchQueue.main.async { NSApp.terminate(nil) }
        }
        return true
    }

    func applicationShouldHandleReopen(_ app: NSApplication, hasVisibleWindows: Bool) -> Bool {
        status?.showHistory()
        return false
    }

    func applicationWillTerminate(_ notification: Notification) {
        Core.shared.stop()
    }

    /// Never visible, but the usual shortcuts of text fields and windows need it.
    private static func mainMenu() -> NSMenu {
        func submenu(_ items: [(String, Selector, String)]) -> NSMenuItem {
            let menu = NSMenu()
            for (title, action, key) in items {
                menu.addItem(withTitle: title, action: action, keyEquivalent: key)
            }
            let item = NSMenuItem()
            item.submenu = menu
            return item
        }
        let menu = NSMenu()
        menu.addItem(
            submenu([
                ("关闭窗口", #selector(NSWindow.performClose), "w"),
                ("退出 copyferry", #selector(NSApplication.terminate), "q"),
            ]))
        menu.addItem(
            submenu([
                ("撤销", Selector(("undo:")), "z"),
                ("重做", Selector(("redo:")), "Z"),
                ("剪切", #selector(NSText.cut), "x"),
                ("拷贝", #selector(NSText.copy), "c"),
                ("粘贴", #selector(NSText.paste), "v"),
                ("全选", #selector(NSText.selectAll), "a"),
            ]))
        return menu
    }
}
