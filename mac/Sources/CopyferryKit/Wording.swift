import Foundation

/// Wording shared by the menu and the windows.
public enum Wording {
    /// One short line that describes an entry.
    public static func menuTitle(_ e: Entry, limit: Int = 40) -> String {
        switch e.kind {
        case .image: "图片 " + dimensions(e)
        case .text where e.preview.isEmpty: "（空白文字）"
        case .text where e.preview.count > limit: e.preview.prefix(limit - 1) + "…"
        case .text: e.preview
        }
    }

    public static func size(_ bytes: UInt64) -> String {
        let n = Double(bytes)
        return switch bytes {
        case ..<1_000: "\(bytes) B"
        case ..<1_000_000: String(format: "%.0f KB", n / 1e3)
        case ..<1_000_000_000: String(format: "%.1f MB", n / 1e6)
        default: String(format: "%.1f GB", n / 1e9)
        }
    }

    public static func dimensions(_ e: Entry) -> String {
        "\(e.width ?? 0)×\(e.height ?? 0)"
    }

    /// The time of day, as in "15:30".
    public static func clock(_ date: Date, calendar: Calendar = .current) -> String {
        let c = calendar.dateComponents([.hour, .minute], from: date)
        return String(format: "%02d:%02d", c.hour ?? 0, c.minute ?? 0)
    }

    public static func time(
        _ date: Date, now: Date = .now, calendar: Calendar = .current
    ) -> String {
        let age = now.timeIntervalSince(date)
        if (0..<60).contains(age) {
            return "刚刚"
        }
        if (60..<3600).contains(age) {
            return "\(Int(age / 60)) 分钟前"
        }
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.calendar = calendar
        format.timeZone = calendar.timeZone
        let yesterday = calendar.date(byAdding: .day, value: -1, to: now)!
        format.dateFormat =
            if calendar.isDate(date, inSameDayAs: now) {
                "'今天' HH:mm"
            } else if calendar.isDate(date, inSameDayAs: yesterday) {
                "'昨天' HH:mm"
            } else if calendar.isDate(date, equalTo: now, toGranularity: .year) {
                "MM-dd HH:mm"
            } else {
                "yyyy-MM-dd"
            }
        return format.string(from: date)
    }
}
