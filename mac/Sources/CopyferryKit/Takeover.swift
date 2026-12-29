/// Starts the core in the app, in place of the command line's login service.
/// Both use the same history, and only one of them can run.
@MainActor
public struct Takeover {
    public enum Outcome: Equatable, Sendable {
        case started, tookOver
        case failed(String)
    }

    let start: () throws -> Void
    let isAgentInstalled: () -> Bool
    let stopAgent: () async -> Void
    let startAgent: () async -> Void
    let removeAgent: () -> Void
    let wait: () async -> Void

    public init(
        start: @escaping () throws -> Void,
        isAgentInstalled: @escaping () -> Bool,
        stopAgent: @escaping () async -> Void,
        startAgent: @escaping () async -> Void,
        removeAgent: @escaping () -> Void,
        wait: @escaping () async -> Void
    ) {
        self.start = start
        self.isAgentInstalled = isAgentInstalled
        self.stopAgent = stopAgent
        self.startAgent = startAgent
        self.removeAgent = removeAgent
        self.wait = wait
    }

    /// How often to try while the login service is still shutting down.
    private static let rounds = 15

    public func run() async -> Outcome {
        guard isAgentInstalled() else {
            do {
                try start()
                return .started
            } catch {
                return .failed(error.localizedDescription)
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
        await startAgent()
        return .failed(problem)
    }
}
