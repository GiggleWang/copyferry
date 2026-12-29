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
    /// Attempts that fail before the agent can be started again.
    var refusals = 0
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
                if self.agentRuns || self.refusals > 0 {
                    self.refusals -= 1
                    return false
                }
                self.log.append("start agent")
                self.agentRuns = true
                return true
            },
            isAgentRunning: { self.agentRuns },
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
        #expect(await m.steps.run() == .failed("磁盘已满", lostService: false))
        #expect(m.agentInstalled && m.agentRuns)
        #expect(m.log == ["stop agent", "start agent"])
    }

    /// launchd refuses while the old one is still shutting down.
    @Test func bringingItBackIsTriedAgain() async {
        let m = Machine()
        (m.agentInstalled, m.agentRuns, m.trouble, m.refusals) = (true, true, "磁盘已满", 4)
        #expect(await m.steps.run() == .failed("磁盘已满", lostService: false))
        #expect(m.agentRuns)
    }

    @Test func aLostServiceIsReported() async {
        let m = Machine()
        (m.agentInstalled, m.agentRuns, m.trouble, m.refusals) = (true, true, "磁盘已满", 999)
        #expect(await m.steps.run() == .failed("磁盘已满", lostService: true))
        #expect(m.agentInstalled)
    }

    @Test func aServiceStartedByHandIsLeftAlone() async {
        let m = Machine()
        m.agentRuns = true
        #expect(await m.steps.run() == .failed("已在运行", lostService: false))
        #expect(m.agentRuns && m.log == ["busy"])
    }

    @Test func givesUpOnAServiceThatDoesNotStop() async {
        let m = Machine()
        (m.agentInstalled, m.agentRuns, m.stoppingWorks) = (true, true, false)
        #expect(await m.steps.run() == .failed("已在运行", lostService: false))
        #expect(m.agentInstalled && m.agentRuns)
    }
}
