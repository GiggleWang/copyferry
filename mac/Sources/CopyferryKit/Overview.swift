import Foundation

/// What the status bar icon and its menu show.
@MainActor
public final class Overview {
    public enum Mood: Sendable {
        case recording, paused, broken
    }

    public enum Line: Equatable, Sendable {
        case note(String)
        /// Opens the system settings.
        case allowAccess
        case entry(Entry)
        case separator
        case history
        case pause
        /// Without a time, paused until resumed.
        case resume(until: Date?)
        case settings
        case quit
    }

    public struct State: Equatable, Sendable {
        public var status: Status?
        /// Newest first, pinned or not.
        public var recent: [Entry] = []
        /// PNG data of the images among them.
        public var thumbnails: [Int64: Data] = [:]
        /// Why the core does not answer.
        public var problem: String?
        /// The system interrupts with a question after every copy.
        public var asksEachTime = false

        /// The pause as of `now`. The core does not announce its end.
        func pause(now: Date) -> Status.Pause? {
            if case .until(let end) = status?.pause, end <= now {
                return nil
            }
            return status?.pause
        }

        public func mood(now: Date = .now) -> Mood {
            if problem != nil || status?.clipboard != nil {
                return .broken
            }
            return pause(now: now) == nil ? .recording : .paused
        }

        public func menu(now: Date = .now) -> [Line] {
            var lines: [Line] = []
            if let problem {
                lines.append(.note(problem))
            }
            if let why = status?.clipboard {
                lines.append(.note("剪贴板不可用：" + why))
            }
            if let notice = status?.notice {
                lines.append(.note(notice))
            }
            if asksEachTime {
                lines.append(.allowAccess)
            }
            if !lines.isEmpty {
                lines.append(.separator)
            }
            lines += recent.isEmpty ? [.note("还没有记录")] : recent.map { .entry($0) }
            lines += [.separator, .history]
            switch pause(now: now) {
            case nil: lines.append(.pause)
            case .untilResumed: lines.append(.resume(until: nil))
            case .until(let end): lines.append(.resume(until: end))
            }
            return lines + [.separator, .settings, .quit]
        }
    }

    public private(set) var state = State()

    private let core: Core
    private let asksEachTime: @MainActor () -> Bool
    private var following: Task<Void, Never>?
    private var pauseEnd: Task<Void, Never>?
    private static let count = 5

    public init(core: Core = .shared, asksEachTime: @escaping @MainActor () -> Bool = { false }) {
        self.core = core
        self.asksEachTime = asksEachTime
    }

    /// Calls `onUpdate` now and whenever the state may look different.
    public func follow(_ onUpdate: @escaping @MainActor () -> Void) {
        let changes = core.changes()
        following = Task { [weak self] in
            await self?.update(onUpdate)
            for await _ in changes {
                await self?.update(onUpdate)
            }
        }
    }

    private func update(_ onUpdate: @escaping @MainActor () -> Void) async {
        await refresh()
        onUpdate()
        pauseEnd?.cancel()
        pauseEnd = nil
        if case .until(let end) = state.pause(now: .now) {
            pauseEnd = Task {
                try? await Task.sleep(for: .seconds(end.timeIntervalSinceNow + 0.1))
                if !Task.isCancelled {
                    onUpdate()
                }
            }
        }
    }

    public func refresh() async {
        var new = State(asksEachTime: asksEachTime())
        do {
            guard case .status(let status) = try await core.send(.status) else { return }
            new.status = status
            // Pinned entries come first, however old they are.
            let limit = Self.count + Int(status.stats.pinned)
            guard case .entries(let list) = try await core.send(.list(limit: limit)) else { return }
            new.recent = Array(list.sorted { $0.copiedAt > $1.copiedAt }.prefix(Self.count))
            for entry in new.recent where entry.kind == .image {
                if let known = state.thumbnails[entry.id] {
                    new.thumbnails[entry.id] = known
                } else if case .image(let png) = try? await core.send(.thumbnail(entry.id)) {
                    new.thumbnails[entry.id] = png
                }
            }
        } catch {
            new.problem = error.localizedDescription
        }
        state = new
    }
}
