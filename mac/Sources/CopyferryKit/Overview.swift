import Foundation

/// What the status bar icon and its menu show.
@MainActor
public final class Overview {
    public enum Mood: Sendable {
        case recording, paused, broken
        /// Records, but the paired computer can't be reached.
        case apart
    }

    /// How the system treats our reading of the clipboard.
    public enum Access: Sendable {
        case allowed
        /// Interrupts with a question after every copy.
        case asks
        case denied
    }

    public enum Line: Equatable, Sendable {
        case note(String)
        /// Opens the system settings.
        case allowAccess(Access)
        case entry(Entry)
        case separator
        case history
        case sendFiles
        /// Files on their way. A click may cancel these.
        case transfer(ids: [UInt64], text: String)
        /// The lines to the other computer, for a menu of their own.
        case route([Route])
        /// Shared with the other computer, or not. Holds what a click asks for.
        case sync(on: Bool, change: LinkSettings)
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
        public var access = Access.allowed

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
            if pause(now: now) != nil {
                return .paused
            }
            return status?.link?.isApart == true ? .apart : .recording
        }

        /// The lines about files on their way.
        public var transfers: [Line] {
            Transfer.rows(status?.link?.transfers ?? []).map {
                .transfer(ids: $0.ids, text: $0.text)
            }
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
            if let link = status?.link {
                lines += [link.summary, link.trouble, link.streamNote].compactMap { $0.map(Line.note) }
                lines += transfers
            }
            if access != .allowed {
                lines.append(.allowAccess(access))
            }
            if !lines.isEmpty {
                lines.append(.separator)
            }
            lines += recent.isEmpty ? [.note("还没有记录")] : recent.map { .entry($0) }
            lines += [.separator, .history]
            if let link = status?.link, link.peer != nil {
                let settings = link.settings
                lines.append(.sendFiles)
                lines.append(.route(link.routes))
                lines.append(.sync(on: settings.isSyncing, change: settings.switched))
            }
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
    private let access: @MainActor () -> Access
    private var following: Task<Void, Never>?
    private var pauseEnd: Task<Void, Never>?
    private static let count = 5
    /// Counts refreshes, so that a late answer to an older one can be dropped.
    private var generation = 0

    public init(core: Core = .shared, access: @escaping @MainActor () -> Access = { .allowed }) {
        self.core = core
        self.access = access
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
        generation += 1
        let generation = generation
        var new = State(access: access())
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
        if generation == self.generation {
            state = new
        }
    }
}
