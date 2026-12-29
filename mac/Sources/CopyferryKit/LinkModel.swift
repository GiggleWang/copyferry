import Foundation
import Observation

/// The other computer in the settings window, without its looks.
@MainActor @Observable
public final class LinkModel {
    /// `nil` until known, and when the core has no channel.
    public private(set) var status: LinkStatus?
    public private(set) var problem: String?
    public private(set) var isPairing = false
    /// A code is being made, which takes a moment while the channel opens.
    public private(set) var isOffering = false
    private let ask: @Sendable (Request) async throws -> Reply

    public convenience init(core: Core = .shared) {
        self.init { try await core.send($0) }
    }

    public init(ask: @escaping @Sendable (Request) async throws -> Reply) {
        self.ask = ask
    }

    /// For as long as the window is open.
    public func follow(_ changes: AsyncStream<Void> = Core.shared.changes()) async {
        await refresh()
        for await _ in changes {
            await refresh()
        }
    }

    public func refresh() async {
        guard case .status(let new) = try? await ask(.status) else { return }
        if status != new.link {
            status = new.link
        }
    }

    /// A code for the other computer.
    public func offer() async -> String? {
        isOffering = true
        defer { isOffering = false }
        guard case .text(let code) = await act(.pairCode) else { return nil }
        return code
    }

    public func pair(_ code: String) async -> Bool {
        isPairing = true
        defer { isPairing = false }
        let reply = await act(.pair(code: code))
        await refresh()
        return reply == .done
    }

    public func unpair() async {
        await act(.unpair)
        await refresh()
    }

    /// Starts from the settings in effect, which may be newer than what is shown.
    public func change(_ change: (inout LinkSettings) -> Void) async {
        await refresh()
        guard var settings = status?.settings else { return }
        let old = settings
        change(&settings)
        if settings != old {
            await act(.configure(settings))
            await refresh()
        }
    }

    /// An own public server.
    public func use(server: String) async -> Bool {
        let url = server.trimmingCharacters(in: .whitespacesAndNewlines)
        guard url.hasPrefix("https://"), url.count > 8 else {
            problem = "服务器地址要以 https:// 开头"
            return false
        }
        await change { $0.publicServer = url }
        return problem == nil
    }

    @discardableResult
    private func act(_ request: LinkRequest) async -> Reply? {
        do {
            let reply = try await ask(.link(request))
            problem = nil
            return reply
        } catch {
            problem = error.localizedDescription
            return nil
        }
    }
}
