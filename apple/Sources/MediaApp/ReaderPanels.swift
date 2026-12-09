#if !os(tvOS)
import SwiftUI
import SymairaTheme
import SymmediaKit

/// One line of a book's contents (EPUB navigation or PDF outline).
struct ReaderContentsEntry: Identifiable, Hashable {
    var id: Int
    var title: String
    var level: Int
}

/// The contents as a tree, as in Kindle and Apple Books: sections fold, the list opens as deep
/// as it stays short (a lexicon with 2,000 entries shows its letters, a book with parts shows
/// its chapters), and the branch being read is always open.
struct ReaderContentsOutline {
    let entries: [ReaderContentsEntry]
    /// Position of each entry's parent in `entries`.
    private let parents: [Int?]

    init(_ entries: [ReaderContentsEntry]) {
        self.entries = entries
        var parents: [Int?] = []
        var stack: [Int] = []
        for (i, entry) in entries.enumerated() {
            while let last = stack.last, entries[last].level >= entry.level { stack.removeLast() }
            parents.append(stack.last)
            stack.append(i)
        }
        self.parents = parents
    }

    func hasChildren(_ position: Int) -> Bool {
        position + 1 < entries.count && parents[position + 1] == position
    }

    /// Positions of the entries above one, nearest first.
    func ancestors(_ position: Int) -> [Int] {
        var out: [Int] = []
        var next = parents[position]
        while let p = next {
            out.append(p)
            next = parents[p]
        }
        return out
    }

    /// Ids of the open sections: every level that keeps the list at `budget` lines or fewer,
    /// plus the way to the entry being read.
    func defaultExpanded(current: Int?, budget: Int = 40) -> Set<Int> {
        let depths = Set(entries.map(\.level)).sorted()
        // The deepest level whose lines all fit; its parents open, it stays as it is.
        var shown = depths.first ?? 0
        for level in depths where entries.count(where: { $0.level <= level }) <= budget { shown = level }
        var expanded = Set(entries.enumerated().filter { $0.element.level < shown && hasChildren($0.offset) }.map(\.element.id))
        if let current, let position = entries.firstIndex(where: { $0.id == current }) {
            for p in ancestors(position) { expanded.insert(entries[p].id) }
        }
        return expanded
    }

    /// Positions shown when the sections in `expanded` are open.
    func visible(expanded: Set<Int>) -> [Int] {
        entries.indices.filter { position in ancestors(position).allSatisfy { expanded.contains(entries[$0].id) } }
    }

    /// The heading for the top of the page: the entry being read, or the one above it when that
    /// is deeper than the second level (a date under a chapter shows the chapter).
    func heading(for current: Int?) -> String? {
        guard let current, let position = entries.firstIndex(where: { $0.id == current }) else { return nil }
        let chain = [position] + ancestors(position)
        return entries[chain.first { entries[$0].level <= 1 } ?? chain.last ?? position].title
    }
}

/// Contents, bookmarks and notes in one sheet, as in Apple Books.
struct ReaderContentsSheet: View {
    enum Tab: Hashable { case contents, bookmarks, notes }

    let title: String
    let authors: [String]
    let contents: [ReaderContentsEntry]
    let current: Int?
    let annotations: ReaderAnnotations?
    let finished: Bool
    let chapterTitle: (Int?) -> String?
    let open: (Int) -> Void
    let go: (BookAnnotation) -> Void
    let editNote: (BookAnnotation) -> Void
    let markRead: () -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var tab: Tab = .contents
    @State private var expanded: Set<Int>?

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                SymairaSegmentedControl(L("Show"), selection: $tab, options: [
                    (value: .contents, label: L("Contents")),
                    (value: .bookmarks, label: L("Bookmarks")),
                    (value: .notes, label: L("Notes")),
                ])
                .padding(.horizontal, SymairaSpacing.large)
                .padding(.vertical, SymairaSpacing.small)
                list
            }
            .navigationTitle(title)
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button(L("Done")) { dismiss() }
                }
                ToolbarItem(placement: .primaryAction) {
                    Menu {
                        if !exportText.isEmpty {
                            ShareLink(item: exportText) {
                                Label { Text(L("Share Notes")) } icon: { Image(symairaIcon: .share) }
                            }
                        }
                        Button { markRead(); dismiss() } label: {
                            Label { Text(finished ? L("Read") : L("Mark as Read")) } icon: { Image(symairaIcon: .confirm) }
                        }
                        .disabled(finished)
                    } label: {
                        Label { Text(L("More")) } icon: { Image(symairaIcon: .more) }
                    }
                    .accessibilityLabel(L("More"))
                }
            }
            .symairaControlTier(.page)
        }
        #if os(macOS)
        .frame(minWidth: 440, minHeight: 560)
        #else
        .presentationDetents([.large])
        #endif
    }

    /// A line of the contents: indented by its level, with a disclosure for its section.
    private func contentsRow(_ outline: ReaderContentsOutline, position: Int, open: Set<Int>) -> some View {
        let entry = outline.entries[position]
        let parent = outline.hasChildren(position)
        let isOpen = open.contains(entry.id)
        return HStack(spacing: SymairaSpacing.small) {
            Button { self.open(entry.id) } label: {
                HStack {
                    Text(entry.title)
                        .symairaText(entry.id == current ? .bodyEmphasized : .body)
                        .foregroundStyle(entry.level == 0 || entry.id == current ? SymairaTokens.ink : SymairaTokens.ink2)
                        .multilineTextAlignment(.leading)
                    Spacer(minLength: 0)
                    if entry.id == current {
                        Image(symairaIcon: .bookmark, size: 12).foregroundStyle(SymairaTokens.selected).accessibilityHidden(true)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityAddTraits(entry.id == current ? .isSelected : [])
            if parent {
                Button {
                    var next = open
                    if isOpen { next.remove(entry.id) } else { next.insert(entry.id) }
                    withAnimation(ReaderMotion.reduced ? nil : .easeOut(duration: 0.18)) { expanded = next }
                } label: {
                    Image(symairaIcon: .forward, size: 12)
                        .rotationEffect(.degrees(isOpen ? 90 : 0))
                        .foregroundStyle(SymairaTokens.ink3)
                        .frame(width: 32, height: 32)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(isOpen ? L("Collapse Section") : L("Expand Section"))
                .accessibilityValue(entry.title)
            }
        }
        .padding(.leading, CGFloat(min(entry.level, 4)) * SymairaSpacing.large)
        .id(entry.id)
    }

    @ViewBuilder private var list: some View {
        switch tab {
        case .contents:
            if contents.isEmpty {
                empty(icon: .list, title: L("No Contents"), message: L("This book has no table of contents. Use the slider to move through it."))
            } else {
                let outline = ReaderContentsOutline(contents)
                let unfolded = expanded ?? outline.defaultExpanded(current: current)
                ScrollViewReader { proxy in
                    List(outline.visible(expanded: unfolded), id: \.self) { position in
                        contentsRow(outline, position: position, open: unfolded)
                    }
                    .listStyle(.plain)
                    .onAppear { if let current { proxy.scrollTo(current, anchor: .center) } }
                }
            }
        case .bookmarks:
            let marks = annotations?.bookmarks ?? []
            if marks.isEmpty {
                empty(icon: .bookmark, title: L("No Bookmarks"), message: L("Tap the bookmark button to keep a page."))
            } else {
                List {
                    ForEach(marks) { mark in
                        Button { go(mark) } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(mark.quote ?? chapterTitle(mark.chapter) ?? L("Bookmark")).symairaText(.body)
                                Text(Self.date(mark.createdAt)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .contextMenu {
                            Button(role: .destructive) { annotations?.remove(mark.id) } label: {
                                Label { Text(L("Remove Bookmark")) } icon: { Image(symairaIcon: .delete) }
                            }
                        }
                    }
                    .onDelete { offsets in for index in offsets { annotations?.remove(marks[index].id) } }
                }
                .listStyle(.plain)
            }
        case .notes:
            let notes = annotations?.highlights ?? []
            if notes.isEmpty {
                empty(icon: .note, title: L("No Highlights or Notes"), message: L("Select text on a page and choose Highlight or Add Note."))
            } else {
                List {
                    ForEach(notes) { note in
                        Button { go(note) } label: { NoteRow(annotation: note, chapter: chapterTitle(note.chapter)) }
                            .buttonStyle(.plain)
                            .contextMenu {
                                Button { editNote(note) } label: {
                                    Label { Text(note.hasNote ? L("Edit Note") : L("Add Note")) } icon: { Image(symairaIcon: .edit) }
                                }
                                Button { Clipboard.copy(note.quote ?? "") } label: {
                                    Label { Text(L("Copy")) } icon: { Image(symairaIcon: .copy) }
                                }
                                Button(role: .destructive) { annotations?.remove(note.id) } label: {
                                    Label { Text(L("Remove Highlight")) } icon: { Image(symairaIcon: .delete) }
                                }
                            }
                    }
                    .onDelete { offsets in for index in offsets { annotations?.remove(notes[index].id) } }
                }
                .listStyle(.plain)
            }
        }
    }

    private func empty(icon: SymairaIcon, title: String, message: String) -> some View {
        SymairaPageEmpty(icon: icon, title: title, message: message)
            .padding(SymairaSpacing.xLarge)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
    }

    private var exportText: String {
        let list = annotations?.highlights ?? []
        guard !list.isEmpty else { return "" }
        return AnnotationSync.export(title: title, authors: authors, annotations: list, chapterTitle: chapterTitle)
    }

    static func date(_ millis: Int64) -> String {
        Date(timeIntervalSince1970: Double(millis) / 1000).formatted(date: .abbreviated, time: .shortened)
    }
}

/// A highlight in the list: its colour as a bar, the passage, the note below.
struct NoteRow: View {
    let annotation: BookAnnotation
    let chapter: String?

    var body: some View {
        HStack(alignment: .top, spacing: SymairaSpacing.medium) {
            RoundedRectangle(cornerRadius: 2)
                .fill((annotation.color ?? .yellow).swatch)
                .frame(width: 4)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                if let chapter { Text(chapter).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).lineLimit(1) }
                Text(annotation.quote ?? "").symairaText(.body).foregroundStyle(SymairaTokens.ink2).lineLimit(5)
                if annotation.hasNote, let note = annotation.note {
                    Text(note).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink)
                }
            }
        }
        .padding(.vertical, SymairaSpacing.xSmall)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityLabel([(annotation.color ?? .yellow).label, annotation.quote ?? "", annotation.note ?? ""].filter { !$0.isEmpty }.joined(separator: ", "))
    }
}

/// What can be done with a tapped highlight: colour, note, copy, remove (undoable).
struct AnnotationActions: View {
    let annotation: BookAnnotation
    let setColor: (HighlightColor) -> Void
    let editNote: () -> Void
    let copy: () -> Void
    let remove: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            HStack(spacing: SymairaSpacing.medium) {
                ForEach(HighlightColor.allCases, id: \.self) { color in
                    Button { setColor(color) } label: {
                        Circle()
                            .fill(color.swatch)
                            .frame(width: 28, height: 28)
                            .overlay { Circle().stroke(SymairaTokens.ink, lineWidth: annotation.color == color || (annotation.color == nil && color == .yellow) ? 2 : 0) }
                            .frame(minWidth: 44, minHeight: 44)
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(color.label)
                    .accessibilityAddTraits(annotation.color == color ? .isSelected : [])
                    .help(color.label)
                }
            }
            if annotation.hasNote, let note = annotation.note {
                Text(note).symairaText(.body).foregroundStyle(SymairaTokens.ink2).lineLimit(4).frame(maxWidth: 300, alignment: .leading)
            }
            HStack(spacing: SymairaSpacing.small) {
                Button(annotation.hasNote ? L("Edit Note") : L("Add Note"), action: editNote).symairaButtonStyle(.secondary).fixedSize()
                Button(L("Copy"), action: copy).symairaButtonStyle(.secondary).fixedSize()
                Button(L("Remove"), role: .destructive, action: remove).symairaButtonStyle(.secondary).fixedSize()
            }
        }
        .padding(SymairaSpacing.medium)
        .symairaControlTier(.page)
    }
}

/// Writes or changes the note of a highlight.
struct NoteEditor: View {
    let annotation: BookAnnotation
    let save: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @FocusState private var focused: Bool

    var body: some View {
        NavigationStack {
            Form {
                if let quote = annotation.quote, !quote.isEmpty {
                    Section {
                        Text(quote).symairaText(.body).foregroundStyle(SymairaTokens.ink2).lineLimit(8)
                    }
                }
                Section(L("Note")) {
                    TextEditor(text: $text)
                        .frame(minHeight: 160)
                        .focused($focused)
                        .accessibilityLabel(L("Note"))
                }
            }
            .formStyle(.grouped)
            .symairaControlTier(.workbench)
            .navigationTitle(annotation.hasNote ? L("Edit Note") : L("Add Note"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L("Cancel")) { dismiss() }.symairaButtonStyle(.secondary)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L("Save Note")) {
                        save(text.trimmingCharacters(in: .whitespacesAndNewlines))
                        dismiss()
                    }
                    .symairaButtonStyle(.primary)
                }
            }
            .symairaControlTier(.page)
        }
        .onAppear {
            text = annotation.note ?? ""
            focused = true
        }
        #if os(macOS)
        .frame(minWidth: 420, minHeight: 360)
        #else
        .presentationDetents([.medium, .large])
        #endif
    }
}

/// A theme as a small round page with its name.
private struct ThemeSwatch: View {
    let theme: ReaderTheme
    let selected: Bool

    var body: some View {
        VStack(spacing: SymairaSpacing.xSmall) {
            ZStack {
                paper
                Text("Aa").symairaText(.caption).foregroundStyle(theme == .dark ? ReaderTheme.light.paper : SymairaTokens.ink)
            }
            .frame(width: 40, height: 40)
            .overlay { Circle().stroke(selected ? SymairaTokens.selected : SymairaTokens.ink3, lineWidth: selected ? 2.5 : 1) }
            Text(theme.label).symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
        }
        .frame(minWidth: 52, minHeight: 44)
        .contentShape(Rectangle())
    }

    /// Automatic shows both papers, split.
    @ViewBuilder private var paper: some View {
        if theme == .automatic {
            Circle().fill(ReaderTheme.light.paper)
                .overlay { Circle().trim(from: 0.5, to: 1).fill(ReaderTheme.dark.paper).rotationEffect(.degrees(45)) }
        } else {
            Circle().fill(theme.paper)
        }
    }
}

/// Theme, font, size, spacing and layout of the page ("Aa").
struct ReaderAppearancePanel: View {
    @Binding var themeKey: String
    @Binding var familyKey: String
    @Binding var size: Int
    @Binding var spacingKey: String
    @Binding var justify: Bool
    @Binding var scrolls: Bool
    let isPDF: Bool

    var body: some View {
        Form {
            Section(L("Theme")) {
                HStack(spacing: SymairaSpacing.medium) {
                    ForEach(ReaderTheme.allCases) { theme in
                        Button { themeKey = theme.rawValue } label: { ThemeSwatch(theme: theme, selected: themeKey == theme.rawValue) }
                            .buttonStyle(.plain)
                            .accessibilityLabel(theme.label)
                            .accessibilityAddTraits(themeKey == theme.rawValue ? .isSelected : [])
                    }
                }
            }
            if !isPDF {
                Section(L("Text")) {
                    LabeledContent(L("Size")) {
                        HStack(spacing: SymairaSpacing.small) {
                            Button { size = max(size - 10, ReaderStyle.sizes.lowerBound) } label: { Text("A").symairaText(.caption) }
                                .accessibilityLabel(L("Smaller Text"))
                                .disabled(size <= ReaderStyle.sizes.lowerBound)
                            Text(String(format: L("%d percent"), size)).symairaText(.body).monospacedDigit().frame(minWidth: 56)
                            Button { size = min(size + 10, ReaderStyle.sizes.upperBound) } label: { Text("A").symairaText(.heading) }
                                .accessibilityLabel(L("Larger Text"))
                                .disabled(size >= ReaderStyle.sizes.upperBound)
                        }
                        .buttonStyle(.bordered)
                    }
                    Picker(L("Font"), selection: $familyKey) {
                        ForEach(ReaderFont.allCases) { font in Text(font.label).tag(font.rawValue) }
                    }
                    .pickerStyle(.menu)
                    LabeledContent(L("Line Spacing")) {
                        SymairaSegmentedControl(L("Line Spacing"), selection: $spacingKey, options: ReaderSpacing.allCases.map { (value: $0.rawValue, label: $0.label) })
                            .fixedSize()
                    }
                    .symairaFormRowControl()
                    Toggle(L("Justify Text"), isOn: $justify).tint(SymairaTokens.selected)
                }
            }
            Section {
                LabeledContent(L("Layout")) {
                    SymairaSegmentedControl(L("Layout"), selection: $scrolls, options: [(value: false, label: L("Pages")), (value: true, label: L("Scrolling"))])
                        .fixedSize()
                }
                .symairaFormRowControl()
            } footer: {
                Text(L("Pages turn with a tap at the edge, a swipe or the arrow keys."))
                    .symairaText(.caption)
                    .foregroundStyle(SymairaTokens.ink3)
            }
        }
        .formStyle(.grouped)
        .symairaControlTier(.workbench)
        #if os(macOS)
        .frame(width: 400)
        .fixedSize(horizontal: false, vertical: true)
        #endif
    }
}
#endif
