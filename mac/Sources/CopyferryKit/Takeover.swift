/// Starts the core in the app, in place of the command line's login service.
/// Both use the same history, and only one of them can run.
@MainActor
public struct Takeover {
    public enum Outcome: Equatable, Sendable {
        case started, tookOver
        /// `lostService` when the login service could not be brought back.
        case failed(String, lostService: Bool)
    }

    let start: () throws -> Void
    let isAgentInstalled: () -> Bool
    let stopAgent: () async -> Void
    let startAgent: () async -> Bool
    let isAgentRunning: () async -> Bool
    let removeAgent: () -> Void
    let wait: () async -> Void

    public init(
        start: @escaping () throws -> Void,
        isAgentInstalled: @escaping () -> Bool,
        stopAgent: @escaping () async -> Void,
        startAgent: @escaping () async -> Bool,
        isAgentRunning: @escaping () async -> Bool,
        removeAgent: @escaping () -> Void,
        wait: @escaping () async -> Void
    ) {
        self.start = start
        self.isAgentInstalled = isAgentInstalled
        self.stopAgent = stopAgent
        self.startAgent = startAgent
        self.isAgentRunning = isAgentRunning
        self.removeAgent = removeAgent
        self.wait = wait
    }

    /// How often to try something that the old service may still prevent.
    private static let rounds = 15

    public func run() async -> Outcome {
        guard isAgentInstalled() else {
            do {
                try start()
                return .started
            } catch {
                return .failed(error.localizedDescription, lostService: false)
            }
        }
        await stopAgent()
        var problem = ""
        for _ in 0..<Self.rounds {
            do {
                try start()
                removeAgent()
                return .tookOver
            } catch {
                problem = error.localizedDescription
            }
            await wait()
        }
        // launchd refuses while the old one is still shutting down.
        for _ in 0..<Self.rounds {
            if await startAgent() {
                return .failed(problem, lostService: false)
            }
            await wait()
        }
        return .failed(problem, lostService: await !isAgentRunning())
    }
}
