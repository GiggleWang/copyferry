import Foundation
import Testing

@testable import CopyferryKit

struct WordingTests {
    func entry(_ preview: String, _ kind: Entry.Kind = .text) -> Entry {
        Entry(
            id: 1, kind: kind, preview: preview, bytes: 1_234_567, width: 600, height: 300,
            copiedAt: 0, source: "mac", uses: 1, pinned: false)
    }

    @Test func menuTitlesAreShort() {
        #expect(Wording.menuTitle(entry("short")) == "short")
        let family = "👨‍👩‍👧"
        let long = Wording.menuTitle(entry(String(repeating: family, count: 50)))
        #expect(long == String(repeating: family, count: 39) + "…")
        #expect(Wording.menuTitle(entry("", .image)) == "图片 600×300")
        #expect(Wording.menuTitle(entry("")) == "（空白文字）")
    }

    @Test func sizesMatchTheCommandLine() {
        #expect(Wording.size(999) == "999 B")
        #expect(Wording.size(12_300) == "12 KB")
        #expect(Wording.size(1_234_567) == "1.2 MB")
        #expect(Wording.size(2_000_000_000) == "2.0 GB")
    }

    @Test func timesAreRelativeToToday() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "Asia/Shanghai")!
        let now = Date(timeIntervalSince1970: 1_798_515_121)  // 2026-12-29 11:32
        func time(_ secondsAgo: Double) -> String {
            Wording.time(now.addingTimeInterval(-secondsAgo), now: now, calendar: calendar)
        }
        #expect(Wording.clock(now, calendar: calendar) == "11:32")
        #expect(time(20) == "刚刚")
        #expect(time(5 * 60) == "5 分钟前")
        #expect(time(3 * 3600) == "今天 08:32")
        #expect(time(20 * 3600) == "昨天 15:32")
        #expect(time(5 * 86400) == "12-24 11:32")
        #expect(time(400 * 86400) == "2025-11-24")
        #expect(time(-600) == "今天 11:42")
    }
}
