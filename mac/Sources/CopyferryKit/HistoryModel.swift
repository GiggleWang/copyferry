import Foundation
import Observation

/// The history window without its looks: search, selection and actions.
@MainActor @Observable
public final class HistoryModel {
    public enum Content: Equatable, Sendable {
        case text(String)
        case image(Data)
    }

    public var query = "" {
        didSet {
            if isOpen && query != oldValue {
                load(selectFirst: true)
            }
        }
    }
    public private(set) var entries: [Entry] = []
    public var selection: Int64? {
        didSet {
            if selection != confirming { confirming = nil }
        }
    }
    /// The entry whose delete button was clicked once.
    public private(set) var confirming: Int64?
    /// False until the first answer, when an empty list means nothing yet.
    public private(set) var isLoaded = false
    /// Why the history can't be shown or the latest action failed.
    public var problem: String? { actionProblem ?? loadProblem }

    private var actionProblem: String?
    private var loadProblem: String?
    private let core: Core
    private var isOpen = false
    /// Counts loads, so that a late answer to an older one can be dropped.
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var loading: Task<Void, Never>?
    @ObservationIgnored private var wantsFirst = false
    @ObservationIgnored private var watching: Task<Void, Never>?

    public init(core: Core = .shared) {
        self.core = core
    }

    /// Shows the whole history with the newest entry selected, and follows changes.
    public func open() async {
        reset()
        isOpen = true
        let changes = core.changes()
        watching = Task { [weak self] in
            for await _ in changes {
                self?.load(selectFirst: false)
                await self?.settled()
            }
        }
        load(selectFirst: true)
        await settled()
    }

    /// Lets go of everything. A closed window does no work.
    public func close() {
        reset()
        entries = []
        selection = nil
        isLoaded = false
    }

    private func reset() {
        isOpen = false
        watching?.cancel()
        watching = nil
        generation += 1
        loading = nil
        query = ""
        actionProblem = nil
        loadProblem = nil
    }

    private func load(selectFirst: Bool) {
        guard isOpen else { return }
        wantsFirst = wantsFirst || selectFirst
        generation += 1
        let generation = generation
        let request: Request =
            query.isEmpty ? .list(limit: Self.limit) : .search(query, limit: Self.limit)
        loading = Task {
            let result: Result<Reply, any Error>
            do {
                result = .success(try await core.send(request))
            } catch {
                result = .failure(error)
            }
            guard generation == self.generation else { return }
            switch result {
            case .success(.entries(let new)):
                loadProblem = nil
                show(new)
            case .success:
                loadProblem = "无法读取历史"
            case .failure(let error):
                loadProblem = error.localizedDescription
                show([])
            }
        }
    }

    /// More than the settings allow to keep, apart from pinned entries.
    private static let limit = 100_000

    private func show(_ new: [Entry]) {
        isLoaded = true
        let old = entries
        entries = new
        if wantsFirst {
            wantsFirst = false
            selection = new.first?.id
        } else if !new.contains(where: { $0.id == selection }) {
            // The selected entry is gone: take the one that followed it, or
            // else the one before.
            let left = Set(new.map(\.id))
            let place = old.firstIndex { $0.id == selection } ?? 0
            let neighbour =
                old.dropFirst(place).first { left.contains($0.id) }
                ?? old.prefix(place).last { left.contains($0.id) }
            selection = neighbour?.id ?? new.first?.id
        }
    }

    /// Waits until the list shows the answer to the latest request.
    func settled() async {
        var seen: Int
        repeat {
            seen = generation
            await loading?.value
        } while seen != generation
    }

    public func moveSelection(_ step: Int) {
        guard !entries.isEmpty else { return }
        let place = entries.firstIndex { $0.id == selection } ?? 0
        selection = entries[min(max(place + step, 0), entries.count - 1)].id
    }

    public func copySelected() async -> Bool {
        // Return may come before the answer to what was just typed.
        await settled()
        guard let selection else { return false }
        return await copy(selection)
    }

    public func copy(_ id: Int64) async -> Bool {
        await act(.copy(id))
    }

    public func togglePin(_ id: Int64) async {
        guard let entry = entries.first(where: { $0.id == id }) else { return }
        await act(.pin(id, on: !entry.pinned))
    }

    public func delete(_ id: Int64) async {
        await act(.delete(id))
    }

    /// Deletes with the second click. The button is close to where a click
    /// copies, and there is no undo.
    public func clickDelete(_ id: Int64) async {
        if confirming == id {
            confirming = nil
            await delete(id)
        } else {
            selection = id
            confirming = id
        }
    }

    @discardableResult
    private func act(_ request: Request) async -> Bool {
        do {
            try await core.send(request)
            actionProblem = nil
        } catch {
            actionProblem = error.localizedDescription
        }
        load(selectFirst: false)
        await settled()
        return actionProblem == nil
    }

    /// A small PNG. `nil` for text and for entries that are gone.
    public func thumbnail(_ id: Int64) async -> Data? {
        guard case .image(let png) = try? await core.send(.thumbnail(id)) else { return nil }
        return png
    }

    public func content(_ id: Int64) async -> Content? {
        switch try? await core.send(.show(id)) {
        case .text(let text): .text(text)
        case .image(let png): .image(png)
        default: nil
        }
    }
}
