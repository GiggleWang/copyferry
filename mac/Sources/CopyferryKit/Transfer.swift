import Foundation

// The Swift side of the transfers in crates/core/src/link.rs and of
// crates/view/src/transfer.rs.

/// A file on its way to or from the other computer.
public struct Transfer: Codable, Equatable, Sendable {
    public enum State: String, Codable, Sendable {
        /// For its turn, or for a new connection.
        case waiting
        case running, done, cancelled, failed

        public var isActive: Bool { self == .waiting || self == .running }
    }

    public let id: UInt64
    public let name: String
    public let incoming: Bool
    /// In bytes, like `done`.
    public let size: UInt64
    public let done: UInt64
    public let state: State
    /// Why it failed, or that the other side cancelled it.
    public let why: String?
    /// Where a file that was received is now.
    public let path: String?

    /// Shortened in the middle, because the end says what kind it is.
    static func short(_ name: String) -> String {
        let clean = String(
            name.map { $0.unicodeScalars.contains { $0.value < 32 || $0.value == 127 } ? " " : $0 })
        return clean.count <= 32 ? clean : clean.prefix(21) + "…" + clean.suffix(10)
    }

    /// One line for a menu.
    var progress: String {
        let name = Self.short(name)
        // Only what is safely there is complete.
        let percent = size == 0 ? 0 : min(99, Int(Double(done) / Double(size) * 100))
        return switch (state, incoming) {
        case (.waiting, false): "等待发送 \(name)"
        case (.waiting, true): "等待重新连接 · \(name)"
        case (_, false): "正在发送 \(name) · \(percent)%"
        case (_, true): "正在接收 \(name) · \(percent)%"
        }
    }

    /// Everything on its way, short enough for a menu, with what each line
    /// cancels.
    static func rows(_ all: [Transfer]) -> [(ids: [UInt64], text: String)] {
        let running = all.filter { $0.state == .running }.prefix(3)
        let waiting = all.filter { $0.state == .waiting }
        let rows = running.map { (ids: [$0.id], text: $0.progress) }
        return switch waiting.count {
        case 0: rows
        case 1: rows + [(ids: [waiting[0].id], text: waiting[0].progress)]
        default: rows + [(ids: waiting.map(\.id), text: "另有 \(waiting.count) 个文件在等待")]
        }
    }
}

/// Something to notify about.
public struct News: Equatable, Sendable {
    public let title: String
    public let text: String
    /// The first of the files that arrived.
    public let path: String?
}

/// Decides when to tell about transfers: once all in a direction have ended.
public struct Announcer {
    /// Ended and noted, for as long as they are listed.
    private var noted: Set<UInt64> = []
    /// Those that nobody was told about.
    private var ended: [Transfer] = []

    public init() {}

    /// Call with every change.
    public mutating func news(_ all: [Transfer], peer: String) -> [News] {
        noted.formIntersection(all.map(\.id))
        // One that failed may come back and arrive after all.
        let active = Set(all.filter(\.state.isActive).map(\.id))
        noted.subtract(active)
        ended.removeAll { active.contains($0.id) }
        for t in all where !t.state.isActive && noted.insert(t.id).inserted {
            ended.append(t)
        }
        var news: [News] = []
        for incoming in [false, true]
        where !all.contains(where: { $0.incoming == incoming && $0.state.isActive }) {
            let these = ended.filter { $0.incoming == incoming }
            ended.removeAll { $0.incoming == incoming }
            news += Self.told(these, incoming, peer)
        }
        return news
    }

    private static func told(_ ended: [Transfer], _ incoming: Bool, _ peer: String) -> [News] {
        func what(_ files: [Transfer]) -> String {
            files.count == 1 ? Transfer.short(files[0].name) : "\(files.count) 个文件"
        }
        let done = ended.filter { $0.state == .done }
        // What was cancelled here needs no news.
        let rest = ended.filter {
            $0.state == .failed || $0.state == .cancelled && $0.why != nil
        }
        var news: [News] = []
        if let first = done.first {
            news.append(
                incoming
                    ? News(
                        title: "收到 \(what(done))", text: "来自 \(peer)，已存入「下载」文件夹",
                        path: first.path)
                    : News(title: "已发送 \(what(done))", text: "到 \(peer)", path: nil))
        }
        if let first = rest.first {
            news.append(
                News(
                    title: "\(what(rest)) 未能\(incoming ? "接收" : "发送")", text: first.why ?? "",
                    path: nil))
        }
        return news
    }
}
