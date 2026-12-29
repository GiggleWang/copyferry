import AppKit
import Foundation
import Testing

@testable import CopyferryKit

struct LinkTests {
    // The same texts are in crates/core/src/link.rs.
    static let status = """
        {"peer":{"id":"x","name":"desk","addresses":["100.64.0.1:47650","10.88.0.1:47650",\
        "[fd00::1]:47650","127.0.0.1:9"],"direct":[],"relay":null},\
        "active":{"line":"10.88.0.1","relayed":true,"rtt_ms":5},\
        "lines":[{"line":"10.88.0.1","relayed":true,"rtt_ms":5}],\
        "settings":{"line":"10.0.0.7","addresses":["10.88.0.1"],\
        "public_server":"https://relay.example.com","on":false,"text":true,"images":false},\
        "trouble":null}
        """
    static let configure = """
        {"addresses":["10.88.0.1"],"images":false,"line":"10.0.0.7","link":"configure",\
        "on":false,"op":"link","public_server":"https:\\/\\/relay.example.com","text":true}
        """

    static func parsed() throws -> LinkStatus {
        try JSONDecoder().decode(LinkStatus.self, from: Data(status.utf8))
    }

    @Test func speaksLikeTheCore() throws {
        let link = try Self.parsed()
        #expect(link.summary == "desk · 公共服务器中继 · 5 毫秒")
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        func json(_ request: LinkRequest) throws -> String {
            String(decoding: try encoder.encode(Request.link(request)), as: UTF8.self)
        }
        #expect(try json(.configure(link.settings)) == Self.configure)
        #expect(try json(.pairCode) == #"{"link":"pair_code","op":"link"}"#)
        #expect(try json(.pair(code: "c")) == #"{"code":"c","link":"pair","op":"link"}"#)
        #expect(try json(.unpair) == #"{"link":"unpair","op":"link"}"#)
    }

    @Test func theChoicesAreWhatCouldWork() throws {
        #expect(
            try Self.parsed().choices == [
                .auto, .direct, .tailscale, .address("10.0.0.7"), .address("10.88.0.1"),
                .address("127.0.0.1:9"), .address("fd00::1"),
            ])
    }

    @MainActor @Test func aSecretIsMarked() {
        let pasteboard = NSPasteboard(name: .init("copyferry-test-\(UUID().uuidString)"))
        defer { pasteboard.releaseGlobally() }
        Secret.copy("copyferry-code", to: pasteboard)
        #expect(pasteboard.string(forType: .string) == "copyferry-code")
        #expect(pasteboard.types?.contains(.init("org.nspasteboard.ConcealedType")) == true)
    }
}

/// Answers like a core with a channel.
private actor FakeChannel {
    var link: LinkStatus
    var refuses = false
    private(set) var asked: [Request] = []

    init(_ link: LinkStatus) { self.link = link }

    func set(_ change: @Sendable (inout LinkStatus) -> Void) { change(&link) }
    func refuse(_ on: Bool) { refuses = on }

    func answer(_ request: Request) throws -> Reply {
        asked.append(request)
        switch request {
        case .link where refuses: throw CoreError(message: "不行")
        case .link(.configure(let new)): link.settings = new
        case .link(.pairCode): return .text("copyferry-code")
        case .link(.unpair): link.peer = nil
        case .link(.pair): link.peer = .init(id: "x", name: "desk")
        case .status:
            var status = MenuTests().status()
            status.link = link
            return .status(status)
        default: break
        }
        return .done
    }
}

@MainActor struct LinkModelTests {
    @Test func pairingAndUnpairing() async throws {
        var link = try LinkTests.parsed()
        link.peer = nil
        let core = FakeChannel(link)
        let model = LinkModel { try await core.answer($0) }
        #expect(model.status == nil)
        await model.refresh()
        #expect(model.status != nil)
        #expect(await model.offer() == "copyferry-code")
        await core.refuse(true)
        #expect(await model.pair("wrong") == false)
        #expect(model.problem == "不行" && !model.isPairing)
        await core.refuse(false)
        #expect(await model.pair("right"))
        #expect(model.problem == nil && model.status?.peer?.name == "desk")
        await model.unpair()
        #expect(model.status?.peer == nil)
    }

    @Test func aChangeKeepsWhatOthersChanged() async throws {
        let core = FakeChannel(try LinkTests.parsed())
        let model = LinkModel { try await core.answer($0) }
        await model.refresh()
        await core.set { $0.settings.addresses = ["1.2.3.4"] }
        await model.change { $0.images = true }
        let now = await core.link.settings
        #expect(now.images && now.addresses == ["1.2.3.4"])
        #expect(model.status?.settings == now)
        // Nothing to do, nothing asked.
        let before = await core.asked.count
        await model.change { _ in }
        #expect(await core.asked.dropFirst(before) == [.status])
    }

    @Test func aServerNeedsAnAddress() async throws {
        let core = FakeChannel(try LinkTests.parsed())
        let model = LinkModel { try await core.answer($0) }
        await model.refresh()
        #expect(await model.use(server: "example.com") == false)
        #expect(model.problem?.contains("https://") == true)
        #expect(await model.use(server: " https://b.example.com "))
        #expect(model.status?.settings.publicServer == "https://b.example.com")
    }
}
