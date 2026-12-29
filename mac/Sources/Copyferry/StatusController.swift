import AppKit
import CopyferryKit

/// The icon in the menu bar and its menu.
@MainActor
final class StatusController: NSObject, NSMenuDelegate {
    private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    private let overview = Overview { Clipboard.access() }
    private let history = HistoryWindow()
    private let settings = SettingsWindow()
    private let notifications = Notifications()
    /// While it is open.
    private weak var menu: NSMenu?
    private var isChoosing = false
    private var activity: (any NSObjectProtocol)?

    override init() {
        super.init()
        let menu = NSMenu()
        menu.delegate = self
        menu.autoenablesItems = false
        item.menu = menu
        updateIcon()
        overview.follow { [weak self] in self?.update() }
    }

    private func update() {
        updateIcon()
        updateTransfers()
        notifications.update(overview.state.status?.link)
        stayAwake(overview.state.status?.link?.stream == .running)
    }

    /// Without this, the system saves power by holding back what a program in
    /// the background sends and receives. A picture can't wait.
    private func stayAwake(_ needed: Bool) {
        if needed, activity == nil {
            activity = ProcessInfo.processInfo.beginActivity(
                options: [.userInitiatedAllowingIdleSystemSleep, .latencyCritical], reason: "串流")
        } else if !needed, let running = activity {
            ProcessInfo.processInfo.endActivity(running)
            activity = nil
        }
    }

    /// Moves the numbers on in an open menu. Its lines stay where they are.
    private func updateTransfers() {
        for case .transfer(let ids, let text) in overview.state.transfers {
            let item = menu?.items.first { $0.representedObject as? [UInt64] == ids }
            item?.title = text
        }
    }

    private func updateIcon() {
        let (symbol, text) = Self.icon(overview.state)
        let image = NSImage(systemSymbolName: symbol, accessibilityDescription: text)
        image?.isTemplate = true
        item.button?.image = image
        item.button?.toolTip = text
        // Dimmed, because this is nothing to act on: the other computer may be off.
        item.button?.appearsDisabled = overview.state.mood() == .apart
    }

    static func icon(_ state: Overview.State) -> (symbol: String, text: String) {
        switch state.mood() {
        case .recording: ("list.clipboard", "copyferry")
        case .apart: ("list.clipboard", "copyferry：未连接到另一台电脑")
        case .paused: ("pause.circle", "copyferry：已暂停记录")
        case .broken: ("exclamationmark.triangle", "copyferry：剪贴板不可用")
        }
    }

    // The menu

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.items = overview.state.menu().map(item)
    }

    func menuWillOpen(_ menu: NSMenu) {
        self.menu = menu
    }

    func menuDidClose(_ menu: NSMenu) {
        self.menu = nil
        // The answer to the system's question may have changed meanwhile.
        Task { await overview.refresh() }
    }

    func item(_ line: Overview.Line) -> NSMenuItem {
        switch line {
        case .separator:
            return .separator()
        case .note(let text):
            let item = NSMenuItem(title: text, action: nil, keyEquivalent: "")
            item.isEnabled = false
            // Notes may be long, and a menu is as wide as its widest line.
            if text.count > 40 {
                item.title = text.prefix(39) + "…"
                item.toolTip = text
            }
            return item
        case .allowAccess(let access):
            let title =
                access == .denied ? "在系统设置中允许读取剪贴板…" : "系统每次复制都会询问，点此改为允许…"
            let item = ActionItem(title) { Clipboard.openSystemSettings() }
            item.image = Self.symbol("hand.raised")
            return item
        case .entry(let entry):
            let item = ActionItem(Wording.menuTitle(entry)) { [weak self] in self?.copy(entry.id) }
            if let png = overview.state.thumbnails[entry.id] {
                item.image = Self.thumbnail(png)
            }
            return item
        case .history:
            return ActionItem("打开剪贴板历史") { [weak self] in self?.showHistory() }
        case .sendFiles:
            return ActionItem("发送文件…") { [weak self] in self?.chooseFiles() }
        case .transfer(let ids, let text):
            let item = NSMenuItem(title: text, action: nil, keyEquivalent: "")
            item.representedObject = ids
            item.submenu = NSMenu()
            item.submenu?.addItem(
                ActionItem("取消") { [weak self] in self?.ask(.link(.cancel(ids: ids))) })
            return item
        case .route(let routes):
            let item = NSMenuItem(title: "线路", action: nil, keyEquivalent: "")
            let choices = NSMenu()
            choices.items = routes.map { route in
                let item = ActionItem(route.text) { [weak self] in
                    self?.ask(.link(.configure(route.change)))
                }
                item.state = route.chosen ? .on : .off
                return item
            }
            item.submenu = choices
            return item
        case .sync(let on, let change):
            let item = ActionItem("同步剪贴板") { [weak self] in
                self?.ask(.link(.configure(change)))
            }
            item.state = on ? .on : .off
            return item
        case .pause:
            let item = NSMenuItem(title: "暂停记录", action: nil, keyEquivalent: "")
            let choices = NSMenu()
            choices.items = [
                ActionItem("15 分钟") { [weak self] in self?.ask(.pause(minutes: 15)) },
                ActionItem("1 小时") { [weak self] in self?.ask(.pause(minutes: 60)) },
                ActionItem("直到手动恢复") { [weak self] in self?.ask(.pause(minutes: nil)) },
            ]
            item.submenu = choices
            return item
        case .resume(let end):
            let title = end.map { "恢复记录（\(Wording.clock($0))自动恢复）" } ?? "恢复记录"
            return ActionItem(title) { [weak self] in self?.ask(.resume) }
        case .settings:
            return ActionItem("设置…", key: ",") { [weak self] in self?.showSettings() }
        case .quit:
            return ActionItem("退出 copyferry", key: "q") { NSApp.terminate(nil) }
        }
    }

    private static func symbol(_ name: String) -> NSImage? {
        NSImage(systemSymbolName: name, accessibilityDescription: nil)
    }

    private static func thumbnail(_ png: Data) -> NSImage? {
        guard let image = Picture.decode(png, maxPixels: 96) else { return nil }
        let scale = min(64 / CGFloat(image.width), 32 / CGFloat(image.height))
        return NSImage(
            cgImage: image,
            size: NSSize(width: CGFloat(image.width) * scale, height: CGFloat(image.height) * scale)
        )
    }

    // Actions

    private func copy(_ id: Int64) {
        ask(.copy(id))
    }

    private func chooseFiles() {
        guard !isChoosing else { return }
        isChoosing = true
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        panel.prompt = "发送"
        let peer = overview.state.status?.link?.peer?.name ?? "另一台电脑"
        panel.message = "选择要发送到 \(peer) 的文件"
        // Otherwise it opens behind the program in front.
        NSApp.activate()
        panel.begin { [weak self] answer in
            self?.isChoosing = false
            if answer == .OK {
                self?.ask(.link(.send(paths: panel.urls.map { $0.path(percentEncoded: false) })))
            }
        }
    }

    private func ask(_ request: Request) {
        Task {
            do {
                try await Core.shared.send(request)
            } catch {
                let alert = NSAlert()
                alert.messageText = "没有完成"
                alert.informativeText = error.localizedDescription
                await alert.ask()
            }
        }
    }

    func showHistory() {
        history.open(under: item.button?.window)
    }

    func showSettings() {
        settings.open()
    }
}

private final class ActionItem: NSMenuItem {
    private let act: () -> Void

    init(_ title: String, key: String = "", act: @escaping () -> Void) {
        self.act = act
        super.init(title: title, action: #selector(run), keyEquivalent: key)
        target = self
    }

    required init(coder: NSCoder) { fatalError("not used") }

    @objc private func run() { act() }
}
