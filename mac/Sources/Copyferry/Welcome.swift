import AppKit

/// Explains at the first start what is recorded and how to prevent it.
@MainActor
enum Welcome {
    private static let key = "welcomed"

    static func showOnce(replacesService: Bool, openSettings: () -> Void) async {
        #if !FAKE
            guard !UserDefaults.standard.bool(forKey: key) else { return }
        #endif
        let (alert, login) = alert(replacesService: replacesService)
        let answer = await alert.ask()
        UserDefaults.standard.set(true, forKey: key)
        do {
            if login.state == .on {
                try LoginItem.set(true)
            }
        } catch {
            let alert = NSAlert()
            alert.messageText = "没有设置登录时启动"
            alert.informativeText = error.localizedDescription + "\n\n可以稍后在设置里重试。"
            await alert.ask()
        }
        if answer == .alertSecondButtonReturn {
            openSettings()
        }
    }

    static func alert(replacesService: Bool) -> (NSAlert, login: NSButton) {
        let alert = NSAlert()
        alert.messageText = "copyferry 开始记录剪贴板"
        alert.informativeText = """
            你复制的文字和图片会保存在这台电脑上，默认保留 7 天。只有你自己配对的另一台电脑也会收到，不会发送到别处。从菜单栏图标可以查看和重新复制。

            历史没有加密。密码管理器标记为敏感的内容不会记录，但其他地方复制的密码和验证码会。复制这类内容前可以在菜单里暂停记录，也可以在设置里忽略某些应用。
            """
        if replacesService {
            alert.informativeText += "\n\n原来在后台运行的命令行服务已由本软件接替，历史都还在。"
        }
        let login = NSButton(checkboxWithTitle: "登录时启动", target: nil, action: nil)
        login.state = .on
        login.sizeToFit()
        alert.accessoryView = login
        alert.addButton(withTitle: "好")
        alert.addButton(withTitle: "打开设置…")
        return (alert, login)
    }
}
