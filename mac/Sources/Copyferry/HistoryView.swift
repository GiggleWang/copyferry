import AppKit
import CopyferryKit
import SwiftUI

struct HistoryView: View {
    @Bindable var model: HistoryModel
    let close: () -> Void
    /// Counts key presses, because only those should scroll the list.
    @State private var moves = 0
    @State private var mouse = Mouse()

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                SearchField(
                    text: $model.query,
                    move: { step in
                        model.moveSelection(step)
                        moves += 1
                    },
                    submit: { Task { if await model.copySelected() { close() } } },
                    cancel: close)
            }
            .padding(.horizontal, 16)
            .frame(height: 48)
            Divider()
            if model.entries.isEmpty {
                nothing.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                HStack(spacing: 0) {
                    list.frame(width: 320)
                    Divider()
                    PreviewPane(model: model, entry: selected)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            Divider()
            footer
        }
    }

    private var selected: Entry? {
        model.entries.first { $0.id == model.selection }
    }

    private var list: some View {
        ScrollViewReader { scroller in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(model.entries) { entry in
                        Row(
                            entry: entry, isSelected: entry.id == model.selection, model: model
                        )
                        .contentShape(.rect)
                        .onTapGesture { copy(entry.id) }
                        .onContinuousHover { phase in
                            // Scrolling moves rows under a resting mouse. Ignore that.
                            if case .active = phase, mouse.hasMoved() {
                                model.selection = entry.id
                            }
                        }
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(label(entry))
                        .accessibilityAddTraits(
                            entry.id == model.selection ? [.isButton, .isSelected] : .isButton
                        )
                        .accessibilityAction { copy(entry.id) }
                        .accessibilityAction(named: entry.pinned ? "取消置顶" : "置顶") {
                            Task { await model.togglePin(entry.id) }
                        }
                        .accessibilityAction(named: "删除") {
                            Task { await model.delete(entry.id) }
                        }
                    }
                }
                .padding(6)
            }
            .onChange(of: moves) {
                if let selection = model.selection { scroller.scrollTo(selection) }
            }
            .onChange(of: model.query) {
                if let first = model.entries.first { scroller.scrollTo(first.id) }
            }
        }
    }

    private func label(_ entry: Entry) -> String {
        (entry.pinned ? "已置顶，" : "") + Wording.menuTitle(entry, limit: 200) + "，"
            + Wording.time(entry.date)
    }

    private func copy(_ id: Int64) {
        Task { if await model.copy(id) { close() } }
    }

    @ViewBuilder private var nothing: some View {
        if model.problem != nil || !model.isLoaded {
            Color.clear
        } else if model.query.isEmpty {
            ContentUnavailableView(
                "还没有记录", systemImage: "list.clipboard",
                description: Text("复制文字或图片后，会显示在这里。"))
        } else {
            ContentUnavailableView(
                "没有找到", systemImage: "magnifyingglass",
                description: Text("搜索只匹配文字内容，不包括图片。"))
        }
    }

    private var footer: some View {
        HStack(spacing: 14) {
            if let problem = model.problem {
                Label(problem, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
                    .lineLimit(1)
                    .help(problem)
            } else {
                Text("↑↓ 选择")
                Text("回车 复制")
                Text("esc 关闭")
            }
            Spacer()
            if !model.entries.isEmpty {
                Text("\(model.entries.count) 条").monospacedDigit()
            }
        }
        .font(.system(size: 11))
        .foregroundStyle(.secondary)
        .padding(.horizontal, 16)
        .frame(height: 28)
    }
}

/// An object, because a change must not draw the list again.
private final class Mouse {
    private var place = NSEvent.mouseLocation

    func hasMoved() -> Bool {
        defer { place = NSEvent.mouseLocation }
        return place != NSEvent.mouseLocation
    }
}

private struct Row: View {
    let entry: Entry
    let isSelected: Bool
    let model: HistoryModel
    @State private var image: CGImage?

    var body: some View {
        HStack(spacing: 8) {
            if entry.kind == .image {
                Thumbnail(image: image).frame(width: 64, height: 44)
                Text(Wording.dimensions(entry)).lineLimit(1)
            } else {
                Text(Wording.menuTitle(entry, limit: 200)).lineLimit(1)
            }
            Spacer(minLength: 0)
            if isSelected {
                button(
                    entry.pinned ? "pin.slash" : "pin", entry.pinned ? "取消置顶" : "置顶"
                ) { await model.togglePin(entry.id) }
                if model.confirming == entry.id {
                    Button {
                        Task { await model.clickDelete(entry.id) }
                    } label: {
                        Text("确认删除").font(.system(size: 11, weight: .medium))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 7).frame(height: 20)
                            .background(.red, in: .rect(cornerRadius: 5))
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                } else {
                    button("trash", "删除") { await model.clickDelete(entry.id) }
                }
            } else if entry.pinned {
                Image(systemName: "pin.fill").font(.system(size: 10)).foregroundStyle(.secondary)
            } else {
                Text(Wording.time(entry.date))
                    .font(.system(size: 11)).monospacedDigit().foregroundStyle(.secondary)
                    .lineLimit(1).fixedSize()
            }
        }
        .font(.system(size: 13))
        .foregroundStyle(isSelected ? AnyShapeStyle(.white) : AnyShapeStyle(.primary))
        .padding(.horizontal, 10)
        .frame(height: entry.kind == .image ? 56 : 30)
        .background(
            isSelected ? Color(nsColor: .selectedContentBackgroundColor) : .clear,
            in: .rect(cornerRadius: 6)
        )
        .task(id: entry.id) {
            guard entry.kind == .image, image == nil,
                let png = await model.thumbnail(entry.id)
            else { return }
            image = Picture.decode(png, maxPixels: 128)
        }
    }

    private func button(
        _ symbol: String, _ name: String, act: @escaping () async -> Void
    ) -> some View {
        Button {
            Task { await act() }
        } label: {
            Image(systemName: symbol).font(.system(size: 12)).frame(width: 22, height: 22)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .help(name)
    }
}

private struct Thumbnail: View {
    let image: CGImage?

    var body: some View {
        if let image {
            Image(decorative: image, scale: 2).resizable().scaledToFit()
                .clipShape(.rect(cornerRadius: 3))
        } else {
            RoundedRectangle(cornerRadius: 3).fill(.quaternary)
        }
    }
}
