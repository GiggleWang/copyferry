import AppKit
import Foundation
import Testing

@testable import CopyferryKit

/// The core exists once per process, so all tests that use it take turns.
@Suite(.serialized)
@MainActor
struct WithCore {
    nonisolated static func png(_ width: Int, _ height: Int) -> Data {
        let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height, bitsPerSample: 8,
            samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
            bytesPerRow: 0, bitsPerPixel: 0)!
        return rep.representation(using: .png, properties: [:])!
    }

    /// Runs with a core on a private directory and a fake clipboard.
    func with(_ items: [Any], _ test: (Core) async throws -> Void) async throws {
        // The usual temporary directory is too long for a socket path.
        let dir = URL(filePath: "/tmp/copyferry-test-\(UUID().uuidString)")
        try FileManager.default.createDirectory(
            at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        defer { try? FileManager.default.removeItem(at: dir) }
        try Core.shared.startFake(dir: dir, items: items)
        defer { Core.shared.stop() }
        try await test(.shared)
    }

    func model(_ core: Core) async -> HistoryModel {
        let model = HistoryModel(core: core)
        await model.open()
        return model
    }

    func eventually(_ what: Comment, _ condition: () -> Bool) async {
        for _ in 0..<400 where !condition() {
            try? await Task.sleep(for: .milliseconds(5))
        }
        #expect(condition(), what)
    }

    // The core

    @Test func everyReplyIsUnderstood() async throws {
        let image = Self.png(600, 300)
        try await with(["a\nb", image]) { core in
            guard case .entries(let list) = try await core.send(.list(limit: 9)) else {
                Issue.record("no entries")
                return
            }
            #expect(list.map(\.kind) == [.image, .text])
            #expect((list[0].width, list[0].height) == (600, 300))
            #expect(list[1].preview == "a b")
            #expect(abs(list[1].date.timeIntervalSinceNow + 120) < 30)
            #expect(try await core.send(.show(list[1].id)) == .text("a\nb"))
            #expect(try await core.send(.show(list[0].id)) == .image(image))
            guard case .image(let small) = try await core.send(.thumbnail(list[0].id)) else {
                Issue.record("no thumbnail")
                return
            }
            #expect(NSBitmapImageRep(data: small)?.pixelsWide == 256)
            #expect(try await core.send(.search("A B", limit: 9)) == .entries([]))
            #expect(try await core.send(.copy(list[1].id)) == .done)

            try await core.send(.pause(minutes: nil))
            guard case .status(let paused) = try await core.send(.status) else { return }
            #expect(paused.pause == .untilResumed && paused.stats.entries == 2)
            try await core.send(.pause(minutes: 15))
            guard case .status(let short) = try await core.send(.status),
                case .until(let date) = short.pause
            else {
                Issue.record("not paused")
                return
            }
            #expect(abs(date.timeIntervalSinceNow - 900) < 10)
            try await core.send(.resume)

            guard case .settings(var settings) = try await core.send(.settings) else { return }
            #expect(settings.retentionDays == 7 && settings.ignoredApps.count == 5)
            settings.maxEntries = 9
            #expect(try await core.send(.configure(settings)) == .done)
            #expect(try await core.send(.settings) == .settings(settings))
            #expect(try await core.send(.clear(all: true)) == .cleared(2))
        }
    }

    @Test func refusalsAndAMissingCoreAreErrors() async throws {
        try await with([]) { core in
            await #expect(throws: CoreError(message: "没有编号为 99 的记录")) {
                try await core.send(.copy(99))
            }
        }
        await #expect(throws: CoreError.self) { try await Core.shared.send(.status) }
    }

    // The history window

    @Test func opensWithTheNewestSelected() async throws {
        try await with(["a", "b", "c"]) { core in
            let m = await model(core)
            #expect(m.entries.map(\.preview) == ["c", "b", "a"])
            #expect(m.selection == m.entries[0].id)
        }
    }

    @Test func selectionStopsAtBothEnds() async throws {
        try await with(["a", "b", "c"]) { core in
            let m = await model(core)
            m.moveSelection(-1)
            #expect(m.selection == m.entries[0].id)
            m.moveSelection(1)
            #expect(m.selection == m.entries[1].id)
            m.moveSelection(9)
            #expect(m.selection == m.entries[2].id)
            m.moveSelection(1)
            #expect(m.selection == m.entries[2].id)
        }
        try await with([]) { core in
            let m = await model(core)
            m.moveSelection(1)
            #expect(m.selection == nil)
            #expect(await m.copySelected() == false)
        }
    }

    @Test func searchSelectsTheFirstResult() async throws {
        try await with(["apple", "banana", "apple pie"]) { core in
            let m = await model(core)
            m.moveSelection(1)
            m.query = "APPLE"
            await m.settled()
            #expect(m.entries.map(\.preview) == ["apple pie", "apple"])
            #expect(m.selection == m.entries[0].id)
            m.query = "nothing"
            await m.settled()
            #expect(m.entries.isEmpty && m.selection == nil)
            m.query = ""
            await m.settled()
            #expect(m.entries.count == 3)
        }
    }

    /// Typing and pressing Return at once must not copy what was selected before.
    @Test func returnWaitsForTheSearch() async throws {
        try await with(["needle", "b", "c"]) { core in
            let m = await model(core)
            m.query = "needle"
            #expect(await m.copySelected())
            guard case .entries(let list) = try await core.send(.list(limit: 9)) else { return }
            #expect(list.map(\.preview) == ["needle", "c", "b"])
            m.query = "nothing"
            #expect(await m.copySelected() == false)
        }
    }

    @Test func deletingTakesTwoClicks() async throws {
        try await with(["a", "b", "c"]) { core in
            let m = await model(core)
            let (c, b) = (m.entries[0].id, m.entries[1].id)
            await m.clickDelete(c)
            #expect(m.entries.count == 3 && m.confirming == c)
            m.moveSelection(1)
            #expect(m.confirming == nil, "looking at another entry is a no")
            m.moveSelection(-1)
            await m.clickDelete(c)
            await m.clickDelete(c)
            #expect(m.entries.map(\.preview) == ["b", "a"])
            #expect(m.selection == b && m.confirming == nil)
        }
    }

    @Test func aSecondCoreOnTheSameDataIsRecognised() async throws {
        try await with([]) { core in
            let error = #expect(throws: CoreError.self) {
                try core.startFake(dir: URL(filePath: "/tmp"), items: [])
            }
            #expect(error?.isAlreadyRunning == true)
            #expect(!CoreError(message: "磁盘已满").isAlreadyRunning)
        }
    }

    @Test func quickTypingEndsWithTheLastQuery() async throws {
        try await with((0..<200).map { "item \($0)" }) { core in
            let m = await model(core)
            for _ in 0..<20 {
                for query in ["i", "it", "item", "item 1", "item 19", "item 199"] {
                    m.query = query
                    await Task.yield()
                }
                await m.settled()
                #expect(m.entries.map(\.preview) == ["item 199"])
                m.query = ""
            }
        }
    }

    @Test func aNewCopyDoesNotMoveTheSelection() async throws {
        try await with(["a", "b", "c"]) { core in
            let m = await model(core)
            m.moveSelection(1)
            let selected = m.selection
            try core.fakeCopy("new")
            await eventually("the new entry appears") { m.entries.first?.preview == "new" }
            #expect(m.selection == selected)
            #expect(m.entries.count == 4)
        }
    }

    @Test func deletingSelectsTheNeighbour() async throws {
        try await with(["a", "b", "c"]) { core in
            let m = await model(core)
            m.moveSelection(1)
            let last = m.entries[2].id
            await m.delete(m.entries[1].id)
            #expect(m.entries.map(\.preview) == ["c", "a"])
            #expect(m.selection == last)
            await m.delete(last)
            #expect(m.selection == m.entries[0].id)
            await m.delete(m.entries[0].id)
            #expect(m.entries.isEmpty && m.selection == nil)
        }
    }

    @Test func pinningMovesTheEntryUpAndKeepsItSelected() async throws {
        try await with(["a", "b"]) { core in
            let m = await model(core)
            m.moveSelection(1)
            let a = m.selection!
            await m.togglePin(a)
            #expect(m.entries[0].id == a && m.entries[0].pinned && m.selection == a)
            await m.togglePin(a)
            #expect(m.entries[1].id == a && !m.entries[1].pinned)
        }
    }

    @Test func copyingMovesTheEntryToTheFront() async throws {
        try await with(["a", "b"]) { core in
            let m = await model(core)
            m.moveSelection(1)
            #expect(await m.copySelected())
            await m.open()
            #expect(m.entries.map(\.preview) == ["a", "b"] && m.entries[0].uses == 2)
        }
    }

    @Test func aFailureIsExplainedUntilTheNextSuccess() async throws {
        try await with(["a"]) { core in
            let m = await model(core)
            #expect(await m.copy(99) == false)
            #expect(m.problem == "没有编号为 99 的记录")
            #expect(await m.copySelected())
            #expect(m.problem == nil)
            core.stop()
            await m.open()
            #expect(m.problem != nil)
        }
    }

    @Test func reopeningForgetsTheSearch() async throws {
        try await with(["a", "b"]) { core in
            let m = await model(core)
            m.query = "a"
            await m.settled()
            #expect(m.isLoaded)
            m.close()
            #expect(m.entries.isEmpty && !m.isLoaded)
            try core.fakeCopy("while closed")
            try await Task.sleep(for: .milliseconds(100))
            #expect(m.entries.isEmpty, "a closed window does no work")
            await m.open()
            #expect(m.query.isEmpty && m.entries.count == 3)
        }
    }

    @Test func contentAndThumbnailsAreLoaded() async throws {
        let image = Self.png(600, 300)
        try await with(["a\nb", image]) { core in
            let m = await model(core)
            #expect(await m.content(m.entries[1].id) == .text("a\nb"))
            #expect(await m.content(m.entries[0].id) == .image(image))
            let small = try #require(await m.thumbnail(m.entries[0].id))
            #expect(NSBitmapImageRep(data: small)?.pixelsWide == 256)
            #expect(await m.thumbnail(m.entries[1].id) == nil)
            #expect(m.problem == nil)
        }
    }

    // The menu

    @Test func theOverviewFollowsTheCore() async throws {
        try await with(["1", "2", "3", "4", "5", Self.png(600, 300), "7"]) { core in
            let overview = Overview(core: core)
            var updates = 0
            overview.follow { updates += 1 }
            await eventually("the first state") { overview.state.status != nil }
            #expect(overview.state.recent.map(\.preview) == ["7", "", "5", "4", "3"])
            let image = overview.state.recent[1].id
            #expect(overview.state.thumbnails.keys.sorted() == [image])

            // Pinned entries are first in the history, but not the most recent.
            guard case .entries(let all) = try await core.send(.list(limit: 9)) else { return }
            for entry in all.suffix(5) {
                try await core.send(.pin(entry.id, on: true))
            }
            try core.fakeCopy("8")
            await eventually("the new entry") { overview.state.recent.first?.preview == "8" }
            #expect(overview.state.recent.map(\.preview) == ["8", "7", "", "5", "4"])
            #expect(updates >= 2)
            try await core.send(.pause(minutes: nil))
            await eventually("the pause") { overview.state.mood() == .paused }
        }
    }

    @Test func theOverviewExplainsAMissingCore() async throws {
        let overview = Overview(core: .shared)
        await overview.refresh()
        #expect(overview.state.problem != nil && overview.state.mood() == .broken)
    }

    // The settings

    @Test func settingsAreAppliedAtOnce() async throws {
        try await with(["a", "b", "c"]) { core in
            let m = SettingsModel(core: core)
            await m.load()
            var new = try #require(m.settings)
            #expect(m.problem == nil && !m.deletesEntries(new))
            new.retentionDays = 30
            #expect(!m.deletesEntries(new), "keeping more is harmless")
            new.maxEntries = 2
            #expect(m.deletesEntries(new))
            await m.apply(new)
            #expect(m.settings == new)
            guard case .entries(let left) = try await core.send(.list(limit: 9)) else { return }
            #expect(left.count == 2)
            new.maxEntries = 0
            await m.apply(new)
            #expect(m.problem != nil && m.settings?.maxEntries == 2, "shows what is in effect")
            #expect(await m.clear(all: false) == 2)
        }
    }

    @Test func choicesIncludeTheCurrentValue() {
        #expect(SettingsModel.choices([1, 7, 30], current: 7) == [1, 7, 30])
        #expect(SettingsModel.choices([1, 7, 30], current: 9) == [1, 7, 9, 30])
    }
}
