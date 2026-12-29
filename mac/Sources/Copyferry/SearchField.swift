import AppKit
import SwiftUI

/// A text field that shares the keyboard with the list below it. SwiftUI's own
/// would take arrows and Return away from Chinese input methods.
struct SearchField: NSViewRepresentable {
    @Binding var text: String
    let move: (Int) -> Void
    let submit: () -> Void
    let cancel: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSTextField {
        let field = Field()
        field.placeholderString = "搜索剪贴板历史"
        field.font = .systemFont(ofSize: 17)
        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.cell?.isScrollable = true
        field.cell?.usesSingleLineMode = true
        field.delegate = context.coordinator
        return field
    }

    func updateNSView(_ field: NSTextField, context: Context) {
        context.coordinator.parent = self
        // Leave unfinished input alone.
        let editor = field.currentEditor() as? NSTextView
        if field.stringValue != text, editor?.hasMarkedText() != true {
            field.stringValue = text
        }
    }

    private final class Field: NSTextField {
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            window?.initialFirstResponder = self
            window?.makeFirstResponder(self)
        }
    }

    @MainActor
    final class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: SearchField?

        func controlTextDidChange(_ notification: Notification) {
            guard let field = notification.object as? NSTextField else { return }
            let editor = field.currentEditor() as? NSTextView
            if editor?.hasMarkedText() != true {
                parent?.text = field.stringValue
            }
        }

        /// Input methods see each key first, so these arrive only when no
        /// characters are being composed.
        func control(
            _ control: NSControl, textView: NSTextView, doCommandBy command: Selector
        ) -> Bool {
            switch command {
            case #selector(NSResponder.moveUp): parent?.move(-1)
            case #selector(NSResponder.moveDown): parent?.move(1)
            case #selector(NSResponder.pageUp), #selector(NSResponder.scrollPageUp):
                parent?.move(-10)
            case #selector(NSResponder.pageDown), #selector(NSResponder.scrollPageDown):
                parent?.move(10)
            case #selector(NSResponder.insertNewline): parent?.submit()
            case #selector(NSResponder.cancelOperation): parent?.cancel()
            default: return false
            }
            return true
        }
    }
}
