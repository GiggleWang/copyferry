import CopyferryKit
import Foundation

/// The service that `copyferry autostart on` sets up. See crates/cli/src/autostart.rs.
private enum LoginService {
    static let label = "io.github.gigglewang.copyferry"
    static let file = URL.libraryDirectory.appending(path: "LaunchAgents/\(label).plist")
    static let domain = "gui/\(getuid())"

    static func launchctl(_ arguments: String...) async {
        let tool = Process()
        tool.executableURL = URL(filePath: "/bin/launchctl")
        tool.arguments = arguments
        tool.standardOutput = FileHandle.nullDevice
        tool.standardError = FileHandle.nullDevice
        await withCheckedContinuation { done in
            tool.terminationHandler = { _ in done.resume() }
            do {
                try tool.run()
            } catch {
                tool.terminationHandler = nil
                done.resume()
            }
        }
    }
}

extension Takeover {
    static var system: Takeover {
        Takeover(
            start: { try Core.shared.start() },
            isAgentInstalled: {
                // With a directory of its own, this app has nothing to do with it.
                ProcessInfo.processInfo.environment["COPYFERRY_DIR"] == nil
                    && FileManager.default.fileExists(atPath: LoginService.file.path)
            },
            stopAgent: {
                await LoginService.launchctl(
                    "bootout", "\(LoginService.domain)/\(LoginService.label)")
            },
            startAgent: {
                await LoginService.launchctl(
                    "bootstrap", LoginService.domain, LoginService.file.path)
            },
            removeAgent: { try? FileManager.default.removeItem(at: LoginService.file) },
            wait: { try? await Task.sleep(for: .milliseconds(200)) }
        )
    }
}
