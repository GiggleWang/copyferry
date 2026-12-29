import Foundation
import Testing

@testable import CopyferryKit

/// Records what a takeover does instead of touching the real login service.
@MainActor
private final class Machine {
    var agentInstalled = false
    var agentRuns = false
    var stoppingWorks = true
    /// Rounds that the agent needs to let go of the history after it was stopped.
    var lingers = 0
    /// Why our own core can't start, apart from the agent.
    var trouble: String?
    var log: [String] = []

    var steps: Takeover {
        Takeover(
            start: {
                if self.agentRuns || self.lingers > 0 {
                    self.log.append("busy")
                    throw CoreError(message: "已在运行")
                }
                if let trouble = self.trouble { throw CoreError(message: trouble) }
                self.log.append("start")
            },
            isAgentInstalled: { self.agentInstalled },
            stopAgent: {
                self.log.append("stop agent")
                if self.stoppingWorks { self.agentRuns = false }
            },
            startAgent: {
                self.log.append("start agent")
                self.agentRuns = true
            },
            removeAgent: {
                self.log.append("remove agent")
                self.agentInstalled = false
            },
            wait: { self.lingers = max(0, self.lingers - 1) }
        )
    }
}

@MainActor
struct TakeoverTests {
    @Test func nothingToTakeOver() async {
        let m = Machine()
        #expect(await m.steps.run() == .started)
        #expect(m.log == ["start"])
    }

    @Test func theLoginServiceIsReplaced() async {
        let m = Machine()
        (m.agentInstalled, m.agentRuns, m.lingers) = (true, true, 2)
        #expect(await m.steps.run() == .tookOver)
        #expect(m.log == ["stop agent", "busy", "busy", "start", "remove agent"])
    }

    /// Otherwise both would start at the next login.
    @Test func aStoppedLoginServiceIsRemovedToo() async {
        let m = Machine()
        m.agentInstalled = true
        #expect(await m.steps.run() == .tookOver)
        #expect(!m.agentInstalled)
    }

    @Test func aFailureBringsTheLoginServiceBack() async {
        let m = Machine()
        (m.agentInstalled, m.agentRuns, m.trouble) = (true, true, "磁盘已满")
        #expect(await m.steps.run() == .failed("磁盘已满"))
        #expect(m.agentInstalled && m.agentRuns)
        #expect(m.log == ["stop agent", "start agent"])
    }

    @Test func aServiceStartedByHandIsLeftAlone() async {
        let m = Machine()
        m.agentRuns = true
        #expect(await m.steps.run() == .failed("已在运行"))
        #expect(m.agentRuns && m.log == ["busy"])
    }

    @Test func givesUpOnAServiceThatDoesNotStop() async {
        let m = Machine()
        (m.agentInstalled, m.agentRuns, m.stoppingWorks) = (true, true, false)
        #expect(await m.steps.run() == .failed("已在运行"))
        #expect(m.agentInstalled && m.agentRuns)
    }
}
