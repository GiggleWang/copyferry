import Observation

@MainActor @Observable
public final class SettingsModel {
    /// The settings in effect.
    public private(set) var settings: HistorySettings?
    public private(set) var problem: String?
    private let core: Core

    public init(core: Core = .shared) {
        self.core = core
    }

    public func load() async {
        problem = nil
        await read()
    }

    private func read() async {
        do {
            if case .settings(let current) = try await core.send(.settings) {
                settings = current
            }
        } catch {
            problem = error.localizedDescription
        }
    }

    /// Whether entries may disappear as soon as `new` is applied.
    public func deletesEntries(_ new: HistorySettings) -> Bool {
        guard let settings else { return false }
        return new.retentionDays < settings.retentionDays || new.maxEntries < settings.maxEntries
            || new.maxImageMB < settings.maxImageMB
    }

    public func apply(_ new: HistorySettings) async {
        do {
            try await core.send(.configure(new))
            problem = nil
        } catch {
            problem = error.localizedDescription
        }
        await read()
    }

    /// Returns how many entries were removed.
    public func clear(all: Bool) async -> Int? {
        do {
            guard case .cleared(let count) = try await core.send(.clear(all: all)) else {
                return nil
            }
            problem = nil
            return count
        } catch {
            problem = error.localizedDescription
            return nil
        }
    }

    /// The usual choices, and the current value in case it was set elsewhere.
    public static func choices<T: Comparable>(_ usual: [T], current: T) -> [T] {
        usual.contains(current) ? usual : (usual + [current]).sorted()
    }
}
