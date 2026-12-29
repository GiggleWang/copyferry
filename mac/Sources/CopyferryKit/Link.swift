import Foundation

// The Swift side of crates/core/src/link.rs and crates/view/src/link.rs.

/// A way to the other computer.
public enum LinkLine: Hashable, Sendable {
    /// Whichever is fastest.
    case auto
    /// Through the network card, also by punching holes.
    case direct
    case tailscale
    case address(String)

    public var wording: String {
        switch self {
        case .auto: "自动"
        case .direct: "直连"
        case .tailscale: "Tailscale"
        case .address(let address): address
        }
    }
}

extension LinkLine: Codable {
    public init(from decoder: Decoder) throws {
        switch try decoder.singleValueContainer().decode(String.self) {
        case "auto": self = .auto
        case "direct": self = .direct
        case "tailscale": self = .tailscale
        case let address: self = .address(address)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .auto: try c.encode("auto")
        case .direct: try c.encode("direct")
        case .tailscale: try c.encode("tailscale")
        case .address(let address): try c.encode(address)
        }
    }
}

public struct LinkSettings: Codable, Equatable, Sendable {
    public var line: LinkLine
    public var addresses: [String]
    /// "default", "off", or an address.
    public var publicServer: String
    /// Whether anything is shared at all.
    public var on = true
    public var text: Bool
    public var images: Bool

    public var isSyncing: Bool { on && (text || images) }

    /// Switches all of it off or on again, with the kinds chosen before.
    public var switched: Self {
        var new = self
        new.on = !isSyncing
        if new.on, !text, !images {
            (new.text, new.images) = (true, true)
        }
        return new
    }

    enum CodingKeys: String, CodingKey {
        case line, addresses, on, text, images
        case publicServer = "public_server"
    }
}

public struct LinkStatus: Codable, Equatable, Sendable {
    public struct Peer: Codable, Equatable, Sendable {
        public let id: String
        public let name: String
        public var addresses: [String] = []
    }

    public struct Active: Codable, Equatable, Sendable {
        public let line: LinkLine
        /// Through the public server.
        public let relayed: Bool
        public let rttMs: UInt32?

        /// How the other computer is reached, and how fast.
        public var way: String {
            let name = relayed ? "公共服务器中继" : line.wording
            return rttMs.map { "\(name) · \($0) 毫秒" } ?? name
        }

        enum CodingKeys: String, CodingKey {
            case line, relayed
            case rttMs = "rtt_ms"
        }
    }

    public var peer: Peer?
    public var active: Active?
    public var settings: LinkSettings
    public var trouble: String?
    /// Files on their way, and those that ended a short while ago.
    public var transfers: [Transfer]?

    /// One line for the menu. `nil` without a paired computer.
    public var summary: String? {
        peer.map { "\($0.name) · \(state)" }
    }

    public var state: String { active?.way ?? "未连接" }

    /// Whether something should work that does not.
    public var isApart: Bool {
        peer != nil && active == nil && settings.isSyncing
    }

    /// The lines to choose from, with the current choice in any case.
    public var choices: [LinkLine] {
        var all: [LinkLine] = [.auto, .direct]
        let known = (peer?.addresses ?? []) + settings.addresses
        let tailscale = known.contains(where: Self.isTailscale)
        if tailscale || settings.line == .tailscale {
            all.append(.tailscale)
        }
        var addresses = known.filter { !Self.isTailscale($0) }.map(Self.plain)
        if case .address(let current) = settings.line {
            addresses.append(current)
        }
        for address in Set(addresses).sorted() {
            all.append(.address(address))
        }
        return all
    }

    /// The usual port is not worth mentioning.
    private static func plain(_ address: String) -> String {
        guard address.hasSuffix(":47650"), !address.hasPrefix("[") || address.contains("]:") else {
            return address
        }
        return address.dropLast(6).trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
    }

    /// Tailscale gives every device an address from these ranges.
    private static func isTailscale(_ address: String) -> Bool {
        let host = plain(address)
        if host.lowercased().hasPrefix("fd7a:115c:a1e0:") || host.hasPrefix("[fd7a:115c:a1e0:") {
            return true
        }
        let parts = host.split(separator: ".").prefix(2).compactMap { Int($0) }
        return parts.count == 2 && parts[0] == 100 && (64...127).contains(parts[1])
    }
}

public enum LinkRequest: Equatable, Sendable {
    /// Answered with a text, for the other computer.
    case pairCode
    case pair(code: String)
    case unpair
    case configure(LinkSettings)
    /// Sends these files, given by their full paths.
    case send(paths: [String])
    /// Ends these transfers, in whichever direction.
    case cancel(ids: [UInt64])
}

extension LinkRequest: Encodable {
    private enum Key: String, CodingKey {
        case link, code, paths, ids
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        switch self {
        case .pairCode: try c.encode("pair_code", forKey: .link)
        case .pair(let code):
            try c.encode("pair", forKey: .link)
            try c.encode(code, forKey: .code)
        case .unpair: try c.encode("unpair", forKey: .link)
        case .configure(let settings):
            try c.encode("configure", forKey: .link)
            try settings.encode(to: encoder)
        case .send(let paths):
            try c.encode("send", forKey: .link)
            try c.encode(paths, forKey: .paths)
        case .cancel(let ids):
            try c.encode("cancel", forKey: .link)
            try c.encode(ids, forKey: .ids)
        }
    }
}
