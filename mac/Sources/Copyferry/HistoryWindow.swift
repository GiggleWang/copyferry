import AppKit
import CopyferryKit
import SwiftUI

/// The panel with the history. It exists only while it is open.
@MainActor
final class HistoryWindow: NSObject, NSWindowDelegate {
    static let size = CGSize(width: 740, height: 480)
    private let model = HistoryModel()
    private var panel: NSPanel?

    func open(under icon: NSWindow?) {
        if let panel {
            panel.makeKeyAndOrderFront(nil)
            return
        }
        guard let screen = icon?.screen ?? NSScreen.main ?? NSScreen.screens.first else { return }
        let frame = Placement.frame(
            size: Self.size, under: icon?.frame, in: screen.visibleFrame)
        let panel = KeyPanel(
            contentRect: frame, styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered, defer: false)
        panel.title = "剪贴板历史"
        panel.level = .statusBar
        panel.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary, .ignoresCycle]
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.isReleasedWhenClosed = false
        panel.hidesOnDeactivate = false
        panel.contentView = Self.content(model) { [weak self] in self?.close() }
        panel.setFrame(frame, display: false)
        panel.delegate = self
        self.panel = panel
        panel.makeKeyAndOrderFront(nil)
        Task { await model.open() }
    }

    /// The system's own background for menus, with round corners.
    static func content(_ model: HistoryModel, close: @escaping () -> Void) -> NSView {
        let background = NSVisualEffectView()
        background.material = .popover
        background.state = .active
        background.maskImage = roundedMask(radius: 12)
        let view = NSHostingView(rootView: HistoryView(model: model, close: close))
        view.sizingOptions = []
        view.autoresizingMask = [.width, .height]
        background.addSubview(view)
        return background
    }

    private static func roundedMask(radius: CGFloat) -> NSImage {
        let side = 2 * radius + 1
        let image = NSImage(size: NSSize(width: side, height: side), flipped: false) { rect in
            NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius).fill()
            return true
        }
        image.capInsets = NSEdgeInsets(top: radius, left: radius, bottom: radius, right: radius)
        image.resizingMode = .stretch
        return image
    }

    func close() {
        guard let panel else { return }
        self.panel = nil
        panel.delegate = nil
        panel.orderOut(nil)
        panel.contentView = nil
        model.close()
    }

    func windowDidResignKey(_ notification: Notification) {
        close()
    }
}

/// Takes the keyboard without bringing the whole app to the front, so that
/// the previous program is ready for pasting right after.
private final class KeyPanel: NSPanel {
    override var canBecomeKey: Bool { true }

    /// Another program seems to be in front, so people would not expect that
    /// this ends the recording.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.modifierFlags.contains(.command), event.charactersIgnoringModifiers == "q" {
            performClose(nil)
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    override func performClose(_ sender: Any?) {
        (delegate as? HistoryWindow)?.close()
    }
}
