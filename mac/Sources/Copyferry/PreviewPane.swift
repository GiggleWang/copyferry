import AppKit
import CopyferryKit
import SwiftUI

/// The selected entry in full, with what is known about it.
struct PreviewPane: View {
    let model: HistoryModel
    let entry: Entry?

    private enum Content {
        case text(String)
        case image(CGImage)
        case missing
    }

    @State private var shown: (id: Int64, content: Content)?

    /// Never what another entry left behind: Return copies this one.
    private var current: Content? {
        shown?.id == entry?.id ? shown?.content : nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Group {
                switch current {
                case .text(let text): FullText(text: text)
                case .image(let image):
                    Image(decorative: image, scale: 2).resizable().scaledToFit()
                        .frame(maxWidth: CGFloat(image.width) / 2)
                        .padding(14)
                case .missing:
                    Text("无法读取内容").foregroundStyle(.secondary)
                case nil: Color.clear
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            if let entry {
                Divider()
                details(entry)
            }
        }
        .task(id: entry?.id) { await load() }
    }

    private func load() async {
        guard let entry else {
            shown = nil
            return
        }
        // Passing by with the arrow keys should not read every large image.
        if shown != nil, entry.kind == .image {
            try? await Task.sleep(for: .milliseconds(60))
        }
        if Task.isCancelled { return }
        let content: Content
        switch await model.content(entry.id) {
        case .text(let text): content = .text(text)
        case .image(let png):
            let image = await Task.detached { Picture.decode(png, maxPixels: 1000) }.value
            content = image.map { .image($0) } ?? .missing
        case nil: content = .missing
        }
        if !Task.isCancelled {
            shown = (entry.id, content)
        }
    }

    private func details(_ entry: Entry) -> some View {
        Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 4) {
            line("来源", entry.source)
            line("时间", Wording.time(entry.date))
            line(
                "大小",
                entry.kind == .image
                    ? "\(Wording.dimensions(entry))，\(Wording.size(entry.bytes))"
                    : Wording.size(entry.bytes))
            line("复制", "\(entry.uses) 次")
        }
        .font(.system(size: 11))
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func line(_ name: String, _ value: String) -> some View {
        GridRow {
            Text(name).foregroundStyle(.secondary)
            Text(value).lineLimit(1)
        }
        .accessibilityElement(children: .combine)
    }
}

/// SwiftUI lays out a whole text before showing it. An entry may have 1 MiB.
private struct FullText: NSViewRepresentable {
    let text: String

    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        scroll.drawsBackground = false
        guard let view = scroll.documentView as? NSTextView else { return scroll }
        view.isEditable = false
        // Selecting would take the keyboard away from the search field.
        view.isSelectable = false
        view.drawsBackground = false
        view.font = .systemFont(ofSize: 13)
        view.textColor = .labelColor
        view.textContainerInset = NSSize(width: 9, height: 12)
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        guard let view = scroll.documentView as? NSTextView, view.string != text else { return }
        view.string = text
        view.scrollToBeginningOfDocument(nil)
    }
}
