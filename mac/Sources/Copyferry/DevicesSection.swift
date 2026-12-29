import AppKit
import CopyferryKit
import SwiftUI

/// The other computer, in the settings window.
struct DevicesSection: View {
    let model: LinkModel
    @State private var code = ""
    @State private var copied = false
    @State private var asksToUnpair = false
    @State private var newAddress = ""
    @State private var showsAddresses = false
    /// The choice before an address is entered.
    @State private var ownServer = false
    @State private var serverURL = ""

    var body: some View {
        if let status = model.status {
            Section {
                warning(status)
                if let peer = status.peer {
                    partner(peer, status)
                } else {
                    pairing
                }
                server(status)
            } header: {
                Text("另一台电脑")
            } footer: {
                Text("配对后，在一台电脑上复制，在另一台上就能粘贴。")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    @ViewBuilder private func warning(_ status: LinkStatus) -> some View {
        if let text = model.problem ?? status.trouble {
            Label(text, systemImage: "exclamationmark.triangle.fill")
                .foregroundStyle(.orange)
        }
    }

    // Pairing

    @ViewBuilder private var pairing: some View {
        LabeledContent {
            if model.isOffering {
                ProgressView().controlSize(.small)
            } else {
                Button("生成并复制") { offer() }
            }
        } label: {
            Text("这台电脑的配对码")
            Text(
                copied
                    ? "已复制。在另一台电脑的设置里粘贴，10 分钟内有效，只能用一次。不要发给别人。"
                    : "在另一台电脑上粘贴它，或者反过来，在下面粘贴另一台的。")
        }
        LabeledContent {
            if model.isPairing {
                ProgressView().controlSize(.small)
            } else {
                Button("配对") { pair() }
                    .disabled(code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        } label: {
            TextField("另一台电脑的配对码", text: $code, prompt: Text("粘贴另一台电脑的配对码"))
                .labelsHidden()
                .textFieldStyle(.roundedBorder)
                .disabled(model.isPairing)
                .onSubmit(pair)
        }
    }

    private func offer() {
        Task {
            guard let code = await model.offer() else { return }
            Secret.copy(code)
            copied = true
        }
    }

    private func pair() {
        Task {
            if await model.pair(code) {
                code = ""
                copied = false
            }
        }
    }

    // Paired

    @ViewBuilder private func partner(_ peer: LinkStatus.Peer, _ status: LinkStatus) -> some View {
        LabeledContent {
            Button("取消配对…", role: .destructive) { asksToUnpair = true }
                .confirmationDialog("取消与 \(peer.name) 的配对？", isPresented: $asksToUnpair) {
                    Button("取消配对", role: .destructive) { Task { await model.unpair() } }
                    Button("保持配对", role: .cancel) {}
                } message: {
                    Text("两台电脑不再同步。以后需要重新交换配对码。历史会保留。")
                }
        } label: {
            Text(peer.name)
            Text(status.state)
        }
        toggle("同步剪贴板", status, \.on)
        toggle("同步文字", status, \.text).disabled(!status.settings.on)
        toggle("同步图片", status, \.images).disabled(!status.settings.on)
        Picker("线路", selection: setting(status, \.line)) {
            ForEach(status.choices, id: \.self) { Text($0.wording).tag($0) }
        }
        LabeledContent {
        } label: {
            Text("串流")
            Text(status.streamText)
        }
        DisclosureGroup("对方的其他地址", isExpanded: $showsAddresses) {
            ForEach(status.settings.addresses, id: \.self) { address in
                LabeledContent(address) {
                    Button {
                        remove(address)
                    } label: {
                        Image(systemName: "minus.circle")
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                    .accessibilityLabel("删除 \(address)")
                }
            }
            LabeledContent {
                Button("添加") { addAddress() }.disabled(newAddress.isEmpty)
            } label: {
                TextField("IP 地址", text: $newAddress, prompt: Text("IP 地址"))
                    .labelsHidden()
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(addAddress)
            }
            Text("通常不需要。用于没有自动找到的网络。")
                .font(.callout)
                .foregroundStyle(.secondary)
        }
    }

    private func setting<T: Sendable>(
        _ status: LinkStatus, _ field: WritableKeyPath<LinkSettings, T> & Sendable
    ) -> Binding<T> {
        Binding(
            get: { status.settings[keyPath: field] },
            set: { value in Task { await model.change { $0[keyPath: field] = value } } })
    }

    private func toggle(
        _ title: String, _ status: LinkStatus,
        _ field: WritableKeyPath<LinkSettings, Bool> & Sendable
    ) -> some View {
        Toggle(title, isOn: setting(status, field))
    }

    private func addAddress() {
        let address = newAddress.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !address.isEmpty else { return }
        Task {
            await model.change {
                if !$0.addresses.contains(address) { $0.addresses.append(address) }
            }
            if model.problem == nil { newAddress = "" }
        }
    }

    private func remove(_ address: String) {
        Task {
            await model.change {
                $0.addresses.removeAll { $0 == address }
                // It can't be used without being tried.
                if $0.line == .address(address) { $0.line = .auto }
            }
        }
    }

    // The public server

    private enum Server: Hashable {
        case standard, off, own
    }

    @ViewBuilder private func server(_ status: LinkStatus) -> some View {
        let current: Server =
            switch status.settings.publicServer {
            case "default": .standard
            case "off": .off
            default: .own
            }
        Picker(
            selection: Binding(
                get: { ownServer ? .own : current },
                set: { choose($0, status) })
        ) {
            Text("默认").tag(Server.standard)
            Text("不使用").tag(Server.off)
            Text("自己的服务器").tag(Server.own)
        } label: {
            Text("公共服务器")
            Text("帮两台电脑互相找到对方，直连不通时负责中转。它看不到内容。")
        }
        if ownServer || current == .own {
            LabeledContent {
                Button("使用") { useOwnServer() }
                    .disabled(serverURL.isEmpty || serverURL == status.settings.publicServer)
            } label: {
                TextField("服务器地址", text: $serverURL, prompt: Text("https://"))
                    .labelsHidden()
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(useOwnServer)
            }
            .onAppear {
                if current == .own { serverURL = status.settings.publicServer }
            }
        }
    }

    private func choose(_ server: Server, _ status: LinkStatus) {
        ownServer = server == .own
        // Nothing changes until there is an address.
        guard server != .own else { return }
        Task { await model.change { $0.publicServer = server == .off ? "off" : "default" } }
    }

    private func useOwnServer() {
        Task {
            if await model.use(server: serverURL) { ownServer = false }
        }
    }
}
