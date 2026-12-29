import Foundation

// The Swift side of crates/core/src/protocol.rs.

public struct Entry: Codable, Identifiable, Equatable, Sendable {
    public enum Kind: String, Codable, Sendable {
        case text, image
    }

    public let id: Int64
    public let kind: Kind
    /// One line of text. Empty for images.
    public let preview: String
    public let bytes: UInt64
    public let width: UInt32?
    public let height: UInt32?
    let copiedAt: Int64
    public let source: String
    public let uses: UInt32
    public let pinned: Bool

    public var date: Date { Date(milliseconds: copiedAt) }

    enum CodingKeys: String, CodingKey {
        case id, kind, preview, bytes, width, height, source, uses, pinned
        case copiedAt = "copied_at"
    }
}

public struct Status: Codable, Equatable, Sendable {
    public struct Stats: Codable, Equatable, Sendable {
        public let entries: UInt64
        public let pinned: UInt64
        public let textBytes: UInt64
        public let imageBytes: UInt64

        enum CodingKeys: String, CodingKey {
            case entries, pinned
            case textBytes = "text_bytes"
            case imageBytes = "image_bytes"
        }
    }

    public enum Pause: Equatable, Sendable {
        case untilResumed
        case until(Date)
    }

    public let version: String
    public let device: String
    /// Why the clipboard is unavailable. `nil` when it works.
    public let clipboard: String?
    let pausedUntil: Int64?
    public let stats: Stats
    public let notice: String?
    /// Without a channel, nothing.
    public var link: LinkStatus?

    public var pause: Pause? {
        pausedUntil.map { $0 == .max ? .untilResumed : .until(Date(milliseconds: $0)) }
    }

    enum CodingKeys: String, CodingKey {
        case version, device, clipboard, stats, notice, link
        case pausedUntil = "paused_until"
    }
}

public struct HistorySettings: Codable, Equatable, Sendable {
    public var retentionDays: UInt32
    public var maxEntries: UInt
    public var maxImageMB: UInt64
    public var ignoredApps: [String]

    enum CodingKeys: String, CodingKey {
        case retentionDays = "retention_days"
        case maxEntries = "max_entries"
        case maxImageMB = "max_image_mb"
        case ignoredApps = "ignored_apps"
    }
}

public enum Request: Equatable, Sendable {
    case list(limit: Int)
    case search(String, limit: Int)
    case show(Int64)
    case thumbnail(Int64)
    case copy(Int64)
    case pin(Int64, on: Bool)
    case delete(Int64)
    case clear(all: Bool)
    /// Without minutes, until resumed.
    case pause(minutes: Int?)
    case resume
    case status
    case settings
    case configure(HistorySettings)
    case link(LinkRequest)
}

extension Request: Encodable {
    private enum Key: String, CodingKey {
        case op, limit, query, id, on, all, minutes
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        func entry(_ op: String, _ id: Int64) throws {
            try c.encode(op, forKey: .op)
            try c.encode(id, forKey: .id)
        }
        switch self {
        case .list(let limit):
            try c.encode("list", forKey: .op)
            try c.encode(limit, forKey: .limit)
        case .search(let query, let limit):
            try c.encode("search", forKey: .op)
            try c.encode(query, forKey: .query)
            try c.encode(limit, forKey: .limit)
        case .show(let id): try entry("show", id)
        case .thumbnail(let id): try entry("thumbnail", id)
        case .copy(let id): try entry("copy", id)
        case .delete(let id): try entry("delete", id)
        case .pin(let id, let on):
            try entry("pin", id)
            try c.encode(on, forKey: .on)
        case .clear(let all):
            try c.encode("clear", forKey: .op)
            try c.encode(all, forKey: .all)
        case .pause(let minutes):
            try c.encode("pause", forKey: .op)
            try c.encode(minutes, forKey: .minutes)
        case .resume: try c.encode("resume", forKey: .op)
        case .status: try c.encode("status", forKey: .op)
        case .settings: try c.encode("settings", forKey: .op)
        case .configure(let settings):
            try c.encode("configure", forKey: .op)
            try settings.encode(to: encoder)
        case .link(let request):
            try c.encode("link", forKey: .op)
            try request.encode(to: encoder)
        }
    }
}

public enum Reply: Equatable, Sendable {
    case entries([Entry])
    case text(String)
    case image(Data)
    case done
    case cleared(Int)
    case status(Status)
    case settings(HistorySettings)
    /// The numbers of the transfers.
    case sending([UInt64])
    case error(String)
}

extension Reply: Decodable {
    private enum Key: String, CodingKey {
        case op, data
    }

    private struct Image: Decodable {
        let png_base64: Data
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        func data<T: Decodable>(_ type: T.Type = T.self) throws -> T {
            try c.decode(type, forKey: .data)
        }
        let op = try c.decode(String.self, forKey: .op)
        switch op {
        case "entries": self = .entries(try data())
        case "text": self = .text(try data())
        case "image": self = .image(try data(Image.self).png_base64)
        case "done": self = .done
        case "cleared": self = .cleared(try data())
        case "status": self = .status(try data())
        case "settings": self = .settings(try data())
        case "sending": self = .sending(try data())
        case "error": self = .error(try data())
        default:
            throw DecodingError.dataCorruptedError(
                forKey: .op, in: c, debugDescription: "unknown reply \(op)")
        }
    }
}

extension Date {
    init(milliseconds: Int64) {
        self.init(timeIntervalSince1970: Double(milliseconds) / 1000)
    }
}
