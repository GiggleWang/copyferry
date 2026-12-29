import Foundation
import Testing

@testable import CopyferryKit

struct TransferTests {
    func transfer(
        _ id: UInt64, _ name: String, incoming: Bool = false,
        _ state: Transfer.State = .running, why: String? = nil, path: String? = nil
    ) -> Transfer {
        Transfer(
            id: id, name: name, incoming: incoming, size: 200, done: 86, state: state, why: why,
            path: path)
    }

    @Test func speaksLikeTheCore() throws {
        // The same texts are in crates/core/src/link.rs.
        let one =
            #"{"id":7,"name":"a.zip","incoming":true,"size":10,"done":4,"state":"running","why":null,"path":null}"#
        let parsed = try JSONDecoder().decode(Transfer.self, from: Data(one.utf8))
        #expect(parsed.id == 7 && parsed.incoming && parsed.done == 4 && parsed.state == .running)
        #expect(try LinkTests.parsed().transfers == nil, "from an older core")
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        func json(_ request: LinkRequest) throws -> String {
            String(decoding: try encoder.encode(Request.link(request)), as: UTF8.self)
        }
        #expect(try json(.send(paths: ["/a b"])) == #"{"link":"send","op":"link","paths":["/a b"]}"#)
        #expect(try json(.cancel(ids: [7, 8])) == #"{"ids":[7,8],"link":"cancel","op":"link"}"#)
        let reply = Data(#"{"op":"sending","data":[7]}"#.utf8)
        #expect(try JSONDecoder().decode(Reply.self, from: reply) == .sending([7]))
    }

    @Test func aMenuLineSaysHowFarItIs() {
        #expect(transfer(1, "a.zip").progress == "正在发送 a.zip · 43%")
        #expect(transfer(1, "a.zip", incoming: true).progress == "正在接收 a.zip · 43%")
        #expect(transfer(1, "a.zip", .waiting).progress == "等待发送 a.zip")
        #expect(transfer(1, "a.zip", incoming: true, .waiting).progress == "等待重新连接 · a.zip")
        let long = String(repeating: "长", count: 80) + ".tar.gz"
        #expect(Transfer.short(long) == String(repeating: "长", count: 21) + "…长长长.tar.gz")
    }

    @Test func theMenuHasFilesOnlyWithAPartner() {
        let usual = MenuTests()
        var link = LinkStatus(
            peer: .init(id: "x", name: "desk"), active: nil,
            settings: .init(
                line: .auto, addresses: [], publicServer: "off", text: true, images: true))
        link.transfers = [
            transfer(1, "a", .done), transfer(2, "b"), transfer(3, "c", .waiting),
            transfer(4, "d", .waiting),
        ]
        var status = usual.status()
        #expect(!Overview.State(status: status).menu().contains(.sendFiles))
        status.link = link
        let menu = Overview.State(status: status).menu()
        #expect(menu.contains(.sendFiles))
        #expect(
            menu.dropFirst().prefix(3) == [
                .transfer(ids: [2], text: "正在发送 b · 43%"),
                .transfer(ids: [3, 4], text: "另有 2 个文件在等待"), .separator,
            ])
    }

    @Test func newsComesOnceWhenAllHaveEnded() {
        var announcer = Announcer()
        #expect(announcer.news([transfer(1, "a.zip", incoming: true)], peer: "desk").isEmpty)
        let one = transfer(1, "a.zip", incoming: true, .done, path: "/d/a.zip")
        let two = transfer(2, "b.zip", incoming: true)
        #expect(announcer.news([one, two], peer: "desk").isEmpty)
        // The first is no longer listed when the second ends.
        let ended = transfer(2, "b.zip", incoming: true, .done)
        let news = announcer.news([ended], peer: "desk")
        #expect(
            news == [
                News(title: "收到 2 个文件", text: "来自 desk，已存入「下载」文件夹", path: "/d/a.zip")
            ])
        #expect(announcer.news([ended], peer: "desk").isEmpty)
        #expect(
            announcer.news([transfer(3, "c.zip", .done)], peer: "desk")
                == [News(title: "已发送 c.zip", text: "到 desk", path: nil)])
    }

    @Test func aFailureThatTurnsOutWellIsNewsAgain() {
        var announcer = Announcer()
        func news(_ states: Transfer.State...) -> [String] {
            let all = states.enumerated().map {
                transfer(UInt64($0.offset), "a\($0.offset)", incoming: true, $0.element)
            }
            return announcer.news(all, peer: "desk").map(\.title)
        }
        #expect(news(.failed) == ["a0 未能接收"])
        #expect(news(.running) == [])
        #expect(news(.done) == ["收到 a0"])
        // Nor is a failure mentioned that nobody was told about yet.
        #expect(news(.done, .running, .failed) == [])
        #expect(news(.done, .running, .running) == [])
        #expect(news(.done, .done, .done) == ["收到 2 个文件"])
    }

    @Test func failuresAreToldApartAndOwnDecisionsAreNotNews() {
        var announcer = Announcer()
        let all = [
            transfer(1, "a", .done), transfer(2, "b", .failed, why: "磁盘空间不足"),
            transfer(3, "c", .cancelled),
        ]
        #expect(
            announcer.news(all, peer: "desk") == [
                News(title: "已发送 a", text: "到 desk", path: nil),
                News(title: "b 未能发送", text: "磁盘空间不足", path: nil),
            ])
        let theirs = [transfer(4, "d", incoming: true, .cancelled, why: "对方已取消")]
        #expect(
            announcer.news(theirs, peer: "desk")
                == [News(title: "d 未能接收", text: "对方已取消", path: nil)])
    }
}
