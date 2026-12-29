import Foundation
import Testing

@testable import CopyferryKit

struct MenuTests {
    let now = Date(timeIntervalSince1970: 1_798_515_121)

    func entry(_ id: Int64) -> Entry {
        Entry(
            id: id, kind: .text, preview: "e\(id)", bytes: 1, width: nil, height: nil,
            copiedAt: id, source: "mac", uses: 1, pinned: false)
    }

    func status(
        clipboard: String? = nil, pausedUntil: Int64? = nil, notice: String? = nil
    ) -> Status {
        Status(
            version: "1", device: "mac", clipboard: clipboard, pausedUntil: pausedUntil,
            stats: .init(entries: 0, pinned: 0, textBytes: 0, imageBytes: 0), notice: notice)
    }

    func milliseconds(after seconds: Double) -> Int64 {
        Int64((now.timeIntervalSince1970 + seconds) * 1000)
    }

    @Test func theUsualMenu() {
        let state = Overview.State(status: status(), recent: [entry(2), entry(1)])
        #expect(state.mood(now: now) == .recording)
        #expect(
            state.menu(now: now) == [
                .entry(entry(2)), .entry(entry(1)), .separator,
                .history, .pause, .separator, .settings, .quit,
            ])
    }

    @Test func theOtherComputerIsInTheMenu() {
        let settings = LinkSettings(
            line: .auto, addresses: [], publicServer: "default", text: true, images: false)
        var link = LinkStatus(
            peer: .init(id: "x", name: "desk"),
            active: .init(line: .tailscale, relayed: false, rttMs: 5), settings: settings)
        func state() -> Overview.State {
            var status = status()
            status.link = link
            return Overview.State(status: status)
        }
        func sync() -> (Bool, LinkSettings)? {
            for case .sync(let on, let change) in state().menu(now: now) { return (on, change) }
            return nil
        }
        #expect(state().mood(now: now) == .recording)
        #expect(state().menu(now: now).first == .note("desk · Tailscale · 5 毫秒"))
        #expect(sync()?.0 == true && sync()?.1.isSyncing == false)

        #expect(state().menu(now: now).contains(.route(link.routes)))
        link.stream = .running
        #expect(state().menu(now: now)[1] == .note("正在串流"))
        link.stream = nil

        link.active = nil
        link.trouble = "要更新"
        #expect(state().mood(now: now) == .apart)
        #expect(state().menu(now: now).prefix(2) == [.note("desk · 未连接"), .note("要更新")])
        link.settings = settings.switched
        #expect(state().mood(now: now) == .recording, "nothing is expected")
        #expect(sync()?.0 == false && sync()?.1 == settings, "as before")
        // On means that something is shared.
        link.settings = settings
        link.settings.text = false
        #expect(sync()?.0 == false && sync()?.1.text == true && sync()?.1.images == true)

        // Without a partner there is nothing to say, except about trouble.
        link.peer = nil
        link.trouble = nil
        #expect(state().menu(now: now) == Overview.State(status: status()).menu(now: now))
    }

    @Test func anEmptyHistorySaysSo() {
        #expect(Overview.State(status: status()).menu(now: now).first == .note("还没有记录"))
    }

    @Test func pausingIsReplacedByResuming() {
        var state = Overview.State(status: status(pausedUntil: .max))
        #expect(state.mood(now: now) == .paused)
        #expect(state.menu(now: now).contains(.resume(until: nil)))
        #expect(!state.menu(now: now).contains(.pause))
        state.status = status(pausedUntil: milliseconds(after: 60))
        #expect(state.mood(now: now) == .paused)
        #expect(state.menu(now: now).contains(.resume(until: now + 60)))
        // The core announces nothing when the time is up.
        #expect(state.mood(now: now + 61) == .recording)
        #expect(state.menu(now: now + 61).contains(.pause))
    }

    @Test func troubleComesFirst() {
        var state = Overview.State(status: status(clipboard: "不允许", notice: "太大"))
        #expect(state.mood(now: now) == .broken)
        #expect(
            state.menu(now: now).prefix(3) == [
                .note("剪贴板不可用：不允许"), .note("太大"), .separator,
            ])
        // A skipped copy is worth a note, but nothing is broken.
        state.status = status(notice: "太大")
        #expect(state.mood(now: now) == .recording)
        state = Overview.State(problem: "没有运行")
        #expect(state.mood(now: now) == .broken)
        #expect(state.menu(now: now).first == .note("没有运行"))
    }

    @Test func aSystemThatAsksOrRefusesIsExplained() {
        var state = Overview.State(status: status(), access: .asks)
        #expect(state.menu(now: now).first == .allowAccess(.asks))
        #expect(state.mood(now: now) == .recording)
        state = Overview.State(status: status(clipboard: "不允许"), access: .denied)
        #expect(state.menu(now: now).prefix(2) == [
            .note("剪贴板不可用：不允许"), .allowAccess(.denied),
        ])
    }
}

struct PlacementTests {
    let screen = CGRect(x: 0, y: 0, width: 1440, height: 870)
    let size = CGSize(width: 700, height: 460)

    @Test func belowTheIconInsideTheScreen() {
        let middle = CGRect(x: 700, y: 874, width: 30, height: 24)
        var frame = Placement.frame(size: size, under: middle, in: screen)
        #expect(frame.size == size && frame.midX == 715 && frame.maxY == 864)
        let right = CGRect(x: 1400, y: 874, width: 30, height: 24)
        frame = Placement.frame(size: size, under: right, in: screen)
        #expect(frame.maxX == 1432)
        let left = CGRect(x: 0, y: 874, width: 30, height: 24)
        frame = Placement.frame(size: size, under: left, in: screen)
        #expect(frame.minX == 8)
    }

    @Test func otherScreensHaveOtherOrigins() {
        let screen = CGRect(x: -1920, y: 200, width: 1920, height: 1050)
        let icon = CGRect(x: -100, y: 1254, width: 30, height: 24)
        let frame = Placement.frame(size: size, under: icon, in: screen)
        #expect(screen.contains(frame) && frame.maxX == -8)
    }

    @Test func aSmallScreenShrinksIt() {
        let small = CGRect(x: 0, y: 0, width: 600, height: 400)
        let frame = Placement.frame(
            size: size, under: CGRect(x: 500, y: 404, width: 30, height: 24), in: small)
        #expect(small.contains(frame))
    }

    @Test func aHiddenIconMeansTheMiddle() {
        for icon in [nil, CGRect(x: 3000, y: 5000, width: 30, height: 24)] {
            let frame = Placement.frame(size: size, under: icon, in: screen)
            #expect(frame.midX == screen.midX && screen.contains(frame))
        }
    }
}
