import AppKit
import CopyferryKit
import SwiftUI
import UniformTypeIdentifiers

struct SettingsView: View {
    @State private var model = SettingsModel()
    @State private var link: LinkModel
    @State private var startsAtLogin = LoginItem.isOn
    @State private var needsApproval = LoginItem.needsApproval
    @State private var loginProblem: String?
    /// Waits for a confirmation, because it removes entries.
    @State private var pending: HistorySettings?
    @State private var asksToClear = false
    @State private var cleared: Int?

    init(link: LinkModel = LinkModel()) {
        _link = State(initialValue: link)
    }

    var body: some View {
        Form {
            general
            DevicesSection(model: link)
            if let settings = model.settings {
                history(settings)
                ignoredApps(settings)
            }
            if let problem = model.problem {
                Label(problem, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
            }
            about
        }
        .formStyle(.grouped)
        .frame(width: 480)
        .frame(minHeight: 640)
        .task { await model.load() }
        // Not in the section: nothing starts there while it is empty.
        .task { await link.follow() }
        .onReceive(
            NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)
        ) { _ in readLoginItem() }
        .confirmationDialog(
            "现在就删除超出新范围的记录？", isPresented: .constant(pending != nil), presenting: pending
        ) { new in
            Button("删除并应用", role: .destructive) {
                pending = nil
                Task { await model.apply(new) }
            }
            Button("取消", role: .cancel) { pending = nil }
        } message: { _ in
            Text("置顶的内容会保留。删除后无法恢复。")
        }
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.callout)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.leading)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    // General

    private var general: some View {
        Section("常规") {
            Toggle(
                "登录时启动",
                isOn: Binding(get: { startsAtLogin }, set: { setLoginItem($0) }))
            if needsApproval {
                LabeledContent("系统设置里关闭了 copyferry 的登录项。") {
                    Button("打开系统设置…") { LoginItem.openSystemSettings() }
                }
            }
            if let loginProblem {
                Text(loginProblem).foregroundStyle(.orange)
            }
        }
    }

    private func setLoginItem(_ on: Bool) {
        do {
            try LoginItem.set(on)
            loginProblem = nil
        } catch {
            loginProblem = "未能更改：" + error.localizedDescription
        }
        readLoginItem()
    }

    private func readLoginItem() {
        startsAtLogin = LoginItem.isOn
        needsApproval = LoginItem.needsApproval
    }

    // History

    private func history(_ settings: HistorySettings) -> some View {
        Section {
            picker("保留时间", settings, \.retentionDays, [1, 3, 7, 14, 30, 90, 365]) { "\($0) 天" }
            picker("最多条数", settings, \.maxEntries, [100, 200, 500, 1000, 2000, 5000]) {
                "\($0) 条"
            }
            picker("图片最多占用", settings, \.maxImageMB, [100, 250, 500, 1000, 2000, 5000]) {
                $0 < 1000 || $0 % 1000 != 0 ? "\($0) MB" : "\($0 / 1000) GB"
            }
            LabeledContent(cleared.map { "已删除 \($0) 条" } ?? "已保存的历史") {
                Button("清空…") { asksToClear = true }
                    .confirmationDialog("清空剪贴板历史？", isPresented: $asksToClear) {
                        Button("清空，保留置顶", role: .destructive) { clear(all: false) }
                        Button("全部清空", role: .destructive) { clear(all: true) }
                        Button("取消", role: .cancel) {}
                    } message: {
                        Text("清空后无法恢复。")
                    }
            }
        } header: {
            Text("历史")
        } footer: {
            note("置顶的内容不受这些限制。")
        }
    }

    private func picker<T: BinaryInteger & Hashable>(
        _ title: String, _ settings: HistorySettings, _ field: WritableKeyPath<HistorySettings, T>,
        _ usual: [T], name: @escaping (T) -> String
    ) -> some View {
        Picker(
            title,
            selection: Binding(
                get: { settings[keyPath: field] },
                set: { value in
                    var new = settings
                    new[keyPath: field] = value
                    change(to: new)
                })
        ) {
            ForEach(SettingsModel.choices(usual, current: settings[keyPath: field]), id: \.self) {
                Text(name($0)).tag($0)
            }
        }
    }

    private func change(to new: HistorySettings) {
        if model.deletesEntries(new) {
            pending = new
        } else {
            Task { await model.apply(new) }
        }
    }

    private func clear(all: Bool) {
        Task { cleared = await model.clear(all: all) }
    }

    // Ignored apps

    private func ignoredApps(_ settings: HistorySettings) -> some View {
        Section {
            ForEach(settings.ignoredApps, id: \.self) { id in
                HStack {
                    let app = Self.app(id)
                    if let icon = app.icon {
                        Image(nsImage: icon).resizable().frame(width: 18, height: 18)
                    } else {
                        Image(systemName: "app.dashed").frame(width: 18, height: 18)
                            .foregroundStyle(.secondary)
                    }
                    Text(app.name)
                    if app.icon == nil {
                        Text("未安装").foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button {
                        var new = settings
                        new.ignoredApps.removeAll { $0 == id }
                        change(to: new)
                    } label: {
                        Image(systemName: "minus.circle")
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                    .help("不再忽略")
                    .accessibilityLabel("不再忽略 \(app.name)")
                }
            }
            Button("添加应用…") { addApp(settings) }
        } header: {
            Text("忽略的应用")
        } footer: {
            note("在这些应用里复制的内容不会记录。判断依据是复制时位于最前面的应用，偶尔可能不准。")
        }
    }

    /// Of the apps that are ignored from the start, in case they are missing.
    private static let names = [
        "com.apple.passwords": "密码",
        "com.1password.1password": "1Password",
        "com.agilebits.onepassword7": "1Password 7",
        "com.bitwarden.desktop": "Bitwarden",
        "org.keepassxc.keepassxc": "KeePassXC",
    ]

    private static func app(_ id: String) -> (name: String, icon: NSImage?) {
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: id) else {
            return (names[id.lowercased()] ?? id, nil)
        }
        let name = FileManager.default.displayName(atPath: url.path)
        return (
            name.hasSuffix(".app") ? String(name.dropLast(4)) : name,
            NSWorkspace.shared.icon(forFile: url.path)
        )
    }

    private func addApp(_ settings: HistorySettings) {
        let panel = NSOpenPanel()
        panel.directoryURL = URL(filePath: "/Applications")
        panel.allowedContentTypes = [.application]
        panel.allowsMultipleSelection = true
        panel.prompt = "忽略"
        guard panel.runModal() == .OK else { return }
        var new = settings
        for id in panel.urls.compactMap({ Bundle(url: $0)?.bundleIdentifier })
        where !new.ignoredApps.contains(where: { $0.caseInsensitiveCompare(id) == .orderedSame }) {
            new.ignoredApps.append(id)
        }
        if new != settings {
            change(to: new)
        }
    }

    // About

    private var about: some View {
        Section {
            LabeledContent("版本", value: Self.version)
            LabeledContent("数据位置") {
                Button("在访达中显示") {
                    NSWorkspace.shared.activateFileViewerSelecting([Self.data])
                }
            }
        } header: {
            Text("关于")
        } footer: {
            note("历史保存在这台电脑上，没有加密。以你的账户运行的程序可以读取它。")
        }
    }

    private static let version =
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "开发版"

    private static let data = URL.applicationSupportDirectory.appending(path: "copyferry")
}
