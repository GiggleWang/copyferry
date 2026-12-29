#if FAKE
    import AppKit
    import CopyferryKit
    import SwiftUI

    /// Test builds never touch the real clipboard, history or login items.
    ///   Copyferry                   runs with made-up entries
    ///   Copyferry --render <dir>    draws every window into image files, and quits
    ///   Copyferry --measure         prints memory and opening times, and quits
    @MainActor
    enum Fake {
        private static let dir = URL(filePath: "/tmp/copyferry-fake-\(getpid())")

        static func start(items: [Any] = samples) async -> Takeover.Outcome {
            do {
                try? FileManager.default.removeItem(at: dir)
                try FileManager.default.createDirectory(
                    at: dir, withIntermediateDirectories: true,
                    attributes: [.posixPermissions: 0o700])
                try Core.shared.startFake(dir: dir, items: items)
                return .started
            } catch {
                return .failed(error.localizedDescription, lostService: false)
            }
        }

        static func takesOver() -> Bool {
            let arguments = CommandLine.arguments
            if arguments.contains("--measure") {
                Task {
                    await measure()
                    Core.shared.stop()
                    try? FileManager.default.removeItem(at: dir)
                    NSApp.terminate(nil)
                }
                return true
            }
            guard let i = arguments.firstIndex(of: "--render"), i + 1 < arguments.count else {
                return false
            }
            Task {
                await render(to: URL(filePath: arguments[i + 1]))
                Core.shared.stop()
                try? FileManager.default.removeItem(at: dir)
                NSApp.terminate(nil)
            }
            return true
        }

        private static func render(to out: URL) async {
            try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
            for (look, name) in [(NSAppearance.Name.aqua, "light"), (.darkAqua, "dark")] {
                NSApp.appearance = NSAppearance(named: look)
                _ = await start()
                await history("history-\(name)", out) { _ in }
                await history("image-\(name)", out) { model in
                    model.selection = model.entries.first { $0.kind == .image }?.id
                }
                let settings = SettingsWindow.content()
                settings.preferredContentSize = NSSize(width: 480, height: 940)
                await window("settings-\(name)", out, settings)
                for paired in [false, true] {
                    let link = SettingsWindow.content(link: Self.link(paired: paired))
                    link.preferredContentSize = NSSize(width: 480, height: 1340)
                    await window("devices-\(paired ? "paired" : "unpaired")-\(name)", out, link)
                }
                Core.shared.stop()
            }
            NSApp.appearance = NSAppearance(named: .aqua)
            _ = await start()
            await history("search", out) { $0.query = "copy" }
            await history("nothing-found", out) { $0.query = "没有这个" }
            await history("deleting", out) { await $0.clickDelete($0.entries[2].id) }
            await history("failure", out) { _ = await $0.copy(99) }
            await history("long-text", out) { model in
                model.selection = model.entries.first { $0.kind == .text && $0.bytes > 10_000 }?.id
            }
            await keyboard(out)
            let controller = StatusController()
            try? await Task.sleep(for: .milliseconds(300))
            let menu = NSMenu()
            controller.menuNeedsUpdate(menu)
            let lines = menu.items.map { item in
                item.isSeparatorItem
                    ? "---" : item.title + (item.image == nil ? "" : "  [\(item.image!.size)]")
            }
            try? lines.joined(separator: "\n").write(
                to: out.appending(path: "menu.txt"), atomically: true, encoding: .utf8)
            Core.shared.stop()
            _ = await start(items: [])
            await history("empty", out) { _ in }
            let (alert, _) = Welcome.alert(replacesService: true)
            alert.layout()
            draw(alert.window.contentView!, out.appending(path: "welcome.png"))
        }

        private static func history(
            _ name: String, _ out: URL, prepare: (HistoryModel) async -> Void
        ) async {
            let model = HistoryModel()
            await model.open()
            await prepare(model)
            let controller = NSViewController()
            controller.view = HistoryWindow.content(model) {}
            controller.view.frame.size = HistoryWindow.size
            await window(name, out, controller)
            model.close()
        }

        /// The channel as it would be with another computer.
        private static func link(paired: Bool) -> LinkModel {
            let json = """
                {"op":"status","data":{"version":"1","device":"mac","clipboard":null,
                "paused_until":null,"notice":null,
                "stats":{"entries":0,"pinned":0,"text_bytes":0,"image_bytes":0},
                "link":{"peer":\(paired ? peer : "null"),"active":\(paired ? active : "null"),
                "lines":[],"trouble":\(paired ? "null" : "\"对方取消了配对\""),
                "settings":{"line":"auto","addresses":["10.0.0.7"],
                "public_server":"default","on":true,"text":true,"images":false,"stream":false},
                "stream":"ready"}}}
                """
            return LinkModel { _ in
                try JSONDecoder().decode(Reply.self, from: Data(json.utf8))
            }
        }

        private static let peer =
            #"{"id":"x","name":"yixiao-intel","addresses":["100.64.0.1:47650","10.88.0.1:47650"]}"#
        private static let active = #"{"line":"tailscale","relayed":false,"rtt_ms":5}"#

        /// A full history: 460 texts and 40 screenshots.
        private static func measure() async {
            func report(_ what: String) {
                var info = task_vm_info_data_t()
                var count = mach_msg_type_number_t(MemoryLayout.size(ofValue: info) / 4)
                _ = withUnsafeMutablePointer(to: &info) {
                    $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                        task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
                    }
                }
                print("\(what): \(info.phys_footprint / 1_000_000) MB")
            }
            // Prepared by another start, so that it does not count here.
            let colors: [NSColor] = [.systemRed, .systemBlue, .systemGreen, .systemPink]
            if !CommandLine.arguments.contains("--prepared") {
                var items: [Any] = []
                for i in 0..<500 {
                    if i % 12 == 0 && i < 480 {
                        items.append(picture(2560 - i, 1440, colors[i % 4]))
                    } else {
                        items.append("entry \(i) " + String(repeating: "x", count: 300))
                    }
                }
                _ = await start(items: items)
                Core.shared.stop()
                let again = Process()
                again.executableURL = Bundle.main.executableURL
                again.arguments = ["--measure", "--prepared", dir.path]
                try? again.run()
                again.waitUntilExit()
                return
            }
            do {
                try Core.shared.startFake(
                    dir: URL(filePath: CommandLine.arguments.last!), items: [])
            } catch {
                print(error.localizedDescription)
                return
            }
            let controller = StatusController()
            try? await Task.sleep(for: .seconds(1))
            report("started")
            for round in 1...10 {
                let model = HistoryModel()
                let started = ContinuousClock.now
                let window = NSWindow(
                    contentRect: NSRect(
                        origin: NSPoint(x: -20000, y: -20000), size: HistoryWindow.size),
                    styleMask: [.borderless], backing: .buffered, defer: false)
                window.isReleasedWhenClosed = false
                window.contentView = HistoryWindow.content(model) {}
                window.contentView?.frame.size = HistoryWindow.size
                window.orderFrontRegardless()
                await model.open()
                window.displayIfNeeded()
                let time = started.duration(to: .now)
                for _ in 0..<50 {
                    window.firstResponder?.doCommand(by: #selector(NSResponder.pageDown(_:)))
                    try? await Task.sleep(for: .milliseconds(20))
                }
                try? await Task.sleep(for: .milliseconds(300))
                if round == 1 || round == 10 {
                    report("round \(round), \(model.entries.count) entries, opened in \(time), open")
                }
                window.orderOut(nil)
                window.contentView = nil
                model.close()
                try? await Task.sleep(for: .milliseconds(200))
                if round == 1 || round == 10 { report("round \(round), closed") }
            }
            try? await Task.sleep(for: .seconds(5))
            report("five seconds later")
            withExtendedLifetime(controller) {}
        }

        /// Presses keys in a window that nobody sees, and notes the effects.
        private static func keyboard(_ out: URL) async {
            let model = HistoryModel()
            var closed = 0
            let started = ContinuousClock.now
            let window = NSWindow(
                contentRect: NSRect(origin: NSPoint(x: -20000, y: -20000), size: HistoryWindow.size),
                styleMask: [.borderless], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = HistoryWindow.content(model) { closed += 1 }
            window.contentView?.frame.size = HistoryWindow.size
            window.orderFrontRegardless()
            await model.open()
            window.displayIfNeeded()
            var log = ["open: \(started.duration(to: .now))"]
            func note(_ key: String) async {
                try? await Task.sleep(for: .milliseconds(150))
                let place = model.entries.firstIndex { $0.id == model.selection } ?? -1
                log.append(
                    "\(key): query=\(model.query) entries=\(model.entries.count) selected=\(place) closed=\(closed)"
                )
            }
            func press(_ characters: String, _ code: UInt16) {
                let event = NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: characters,
                    charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code)!
                window.sendEvent(event)
            }
            await note("start")
            press("\u{F701}", 125)
            await note("down")
            press("\u{F701}", 125)
            press("\u{F700}", 126)
            press("\u{F701}", 125)
            await note("down up down")
            press("c", 8)
            press("o", 31)
            press("p", 35)
            await note("c o p")
            press("\r", 36)
            await note("return")
            press("\u{1B}", 53)
            await note("escape")
            // Composing Chinese: neither searched nor interrupted.
            if let editor = window.firstResponder as? NSTextView {
                editor.setMarkedText(
                    "ni", selectedRange: NSRange(location: 2, length: 0),
                    replacementRange: NSRange(location: NSNotFound, length: 0))
                await note("composing")
                editor.insertText(
                    "二楼", replacementRange: NSRange(location: 0, length: editor.string.utf16.count))
                await note("composed")
            } else {
                log.append("the search field has no keyboard focus")
            }
            window.orderOut(nil)
            window.contentView = nil
            model.close()
            try? log.joined(separator: "\n").write(
                to: out.appending(path: "keys.txt"), atomically: true, encoding: .utf8)
        }

        /// Far outside of every screen, so it does not disturb anyone.
        private static func window(_ name: String, _ out: URL, _ content: NSViewController) async {
            let window = NSWindow(contentViewController: content)
            window.styleMask = [.borderless]
            window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
            window.orderFrontRegardless()
            try? await Task.sleep(for: .milliseconds(500))
            draw(window.contentView!, out.appending(path: name + ".png"))
            window.orderOut(nil)
        }

        private static func draw(_ view: NSView, _ file: URL) {
            view.layoutSubtreeIfNeeded()
            guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
            view.effectiveAppearance.performAsCurrentDrawingAppearance {
                NSGraphicsContext.saveGraphicsState()
                NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
                NSColor.windowBackgroundColor.setFill()
                view.bounds.fill()
                NSGraphicsContext.restoreGraphicsState()
                view.cacheDisplay(in: view.bounds, to: bitmap)
            }
            try? bitmap.representation(using: .png, properties: [:])?.write(to: file)
        }

        private static var samples: [Any] {
            [
                "scripts/mac.sh release",
                picture(640, 400, .systemTeal),
                String(repeating: "很长的文字，用来检查换行、滚动和占用。\n", count: 3000),
                "https://github.com/GiggleWang/copyferry",
                "👨‍👩‍👧 表情和 العربية 混排",
                "   ",
                "func menuTitle(_ e: Entry, limit: Int = 40) -> String {\n    e.preview\n}",
                picture(300, 1200, .systemIndigo),
                "明天下午三点在二楼会议室开会，记得带上打印好的合同和上次讨论的修改意见，另外请提前十分钟到",
                "copyferry list -n 20",
                picture(2560, 1440, .systemOrange),
                "10.88.0.1",
            ]
        }

        private static func picture(_ width: Int, _ height: Int, _ color: NSColor) -> Data {
            let rep = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height, bitsPerSample: 8,
                samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                bytesPerRow: 0, bitsPerPixel: 0)!
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
            let area = NSRect(x: 0, y: 0, width: width, height: height)
            NSGradient(starting: color, ending: .white)?.draw(in: area, angle: 60)
            NSGraphicsContext.restoreGraphicsState()
            return rep.representation(using: .png, properties: [:])!
        }
    }
#endif
