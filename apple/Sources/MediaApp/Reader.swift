import SwiftUI
import SymairaTheme
import SymmediaKit
#if !os(tvOS)
// WebKit and PDFKit do not exist on tvOS; reading is not a TV task (spike S8, D10).
import PDFKit
#endif

/// A book file to read, optionally from a chapter of its contents (D65 offers link there) or
/// from a position another device handed over (Handoff, D91).
public struct ReadRequest: Codable, Hashable, Identifiable, Sendable {
    public var titleId: Int
    public var fileId: Int
    public var chapter: Int?
    public var resume: ReadingLocator?

    public var id: String { "\(titleId)-\(fileId)-\(chapter ?? -1)" }

    public init(titleId: Int, fileId: Int, chapter: Int? = nil, resume: ReadingLocator? = nil) {
        self.titleId = titleId
        self.fileId = fileId
        self.chapter = chapter
        self.resume = resume
    }
}

/// Handoff of the open book between the Mac, iPhone and iPad (D91).
enum ReaderHandoff {
    static let type = "com.symaira.media.reading"

    static func userInfo(request: ReadRequest, server: String?, locator: ReadingLocator?) -> [String: Any] {
        var info: [String: Any] = ["titleId": request.titleId, "fileId": request.fileId]
        if let server { info["server"] = server }
        if let locator, let data = try? JSONEncoder().encode(locator) { info["locator"] = String(decoding: data, as: UTF8.self) }
        return info
    }

    /// The request in a handed-over activity, if it belongs to this server.
    static func request(from info: [AnyHashable: Any]?, server: String?) -> ReadRequest? {
        guard let info, let titleId = info["titleId"] as? Int, let fileId = info["fileId"] as? Int else { return nil }
        if let from = info["server"] as? String, from != server { return nil }
        let locator = (info["locator"] as? String).flatMap { try? JSONDecoder().decode(ReadingLocator.self, from: Data($0.utf8)) }
        return ReadRequest(titleId: titleId, fileId: fileId, resume: locator)
    }
}

extension AppModel {
    /// A book handed over from another device opens at the position it was read there.
    func continueReading(_ activity: NSUserActivity) {
        guard phase == .connected, !isDemo, let request = ReaderHandoff.request(from: activity.userInfo, server: server?.serverId) else { return }
        reading = request
    }
}

#if !os(tvOS)
/// The reader (Stufe 2, R28, D91): EPUB in pages like Apple Books and Kindle, PDF in PDFKit;
/// the page alone until a tap in the middle brings the controls. Position goes to the server
/// every few seconds, when the app goes to the background and when it closes; highlights,
/// notes and bookmarks sync through `ReaderAnnotations`.
struct ReaderView: View {
    let request: ReadRequest
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.colorScheme) private var systemScheme
    #if os(macOS)
    @Environment(\.controlActiveState) private var activeState
    #endif

    @State private var book: OpenedBook?
    @State private var title = ""
    @State private var authors: [String] = []
    @State private var failure: String?
    @State private var epub = EpubController()
    @State private var pdf = PDFReaderController()
    @State private var isPDF = false
    @State private var annotations: ReaderAnnotations?
    @State private var chrome = false
    @State private var panel: ReaderPanel?
    @State private var editing: AnnotationTarget?
    @State private var noteDraft: BookAnnotation?
    @State private var elsewhere: BookProgress?
    /// Server time (seconds) of the newest position this reader knows; a newer one came from
    /// another device.
    @State private var knownAt = 0
    @State private var lastSaved: ReadingLocator?
    /// Off while the profile changes and once the window closes for it.
    @State private var savesPosition = true
    /// Off when neither the server nor the device could say where the book stood. Its first page
    /// is no news then, only a page turned is.
    @State private var knowsPlace = true
    @State private var finished = false
    @State private var scrub: Double?
    @State private var areaSize = CGSize(width: 800, height: 800)
    @State private var safeTop = 0.0
    @State private var safeBottom = 0.0

    @AppStorage("media_reader_font") private var size = 100
    @AppStorage("media_reader_theme") private var themeKey = ReaderTheme.automatic.rawValue
    @AppStorage("media_reader_family") private var familyKey = ReaderFont.original.rawValue
    @AppStorage("media_reader_spacing") private var spacingKey = ReaderSpacing.normal.rawValue
    @AppStorage("media_reader_justify") private var justify = false
    @AppStorage("media_reader_scroll") private var scrolls = false
    @AppStorage("media_reader_color") private var lastColorKey = HighlightColor.yellow.rawValue

    private var theme: ReaderTheme { (ReaderTheme(rawValue: themeKey) ?? .automatic).resolved(systemScheme) }

    private var style: ReaderStyle {
        ReaderStyle(theme: theme, font: ReaderFont(rawValue: familyKey) ?? .original, size: min(max(size, ReaderStyle.sizes.lowerBound), ReaderStyle.sizes.upperBound),
                    spacing: ReaderSpacing(rawValue: spacingKey) ?? .normal, justify: justify, paged: !scrolls)
    }

    private var layout: ReaderLayout {
        #if os(macOS)
        ReaderLayout.make(size: areaSize, safeTop: 0, safeBottom: 0, touch: false, spread: true)
        #else
        ReaderLayout.make(size: areaSize, safeTop: safeTop, safeBottom: safeBottom, touch: true, spread: true)
        #endif
    }

    var body: some View {
        reader
            .environment(\.colorScheme, theme.colorScheme)
            .task { await load() }
            #if os(macOS)
            .closesWithProfile(AppModel.OpenWindow(save: { await save() }, setSaving: { savesPosition = $0 }, close: { dismiss() }))
            #endif
            .onDisappear { Task { await save() } }
            .task(id: book?.token) {
                // Every few seconds while open; the server keeps the newest.
                while !Task.isCancelled, book != nil {
                    try? await Task.sleep(for: .seconds(5))
                    await save()
                }
            }
            .onChange(of: style) { _, new in epub.setStyle(new, layout: layout); pdf.setPaged(new.paged) }
            .onChange(of: layout) { _, new in epub.setStyle(style, layout: new) }
            .onChange(of: annotations?.all) { _, list in paint(list ?? []) }
            .onChange(of: scenePhase) { _, phase in
                if phase == .active { Task { await checkElsewhere() } } else { Task { await save() } }
            }
            #if os(macOS)
            .onChange(of: activeState) { _, state in if state == .key { Task { await checkElsewhere() } } }
            #endif
            .userActivity(ReaderHandoff.type, isActive: book != nil) { activity in
                activity.title = title
                activity.isEligibleForHandoff = true
                activity.addUserInfoEntries(from: ReaderHandoff.userInfo(request: request, server: model.server?.serverId, locator: currentLocator))
                activity.needsSave = true
            }
            .sheet(item: $noteDraft) { draft in
                NoteEditor(annotation: draft) { text in
                    annotations?.save(draft.edited { $0.note = text.isEmpty ? nil : text })
                }
            }
            .sheet(item: Binding(get: { panel == .contents ? panel : nil }, set: { panel = $0 })) { _ in
                ReaderContentsSheet(title: title, authors: authors, contents: contentsEntries, current: currentContentsIndex,
                                    annotations: annotations, finished: finished, chapterTitle: chapterTitle(for:),
                                    open: openContents, go: go(to:), editNote: { noteDraft = $0 }, markRead: markRead)
            }
    }

    // MARK: Layout

    @ViewBuilder private var reader: some View {
        #if os(macOS)
        VStack(spacing: 0) {
            page
            bottomBar
        }
        .background(theme.paper)
        .navigationTitle(title)
        .toolbar { macToolbar }
        #else
        GeometryReader { geometry in
            page
                .ignoresSafeArea()
                .overlay(alignment: .top) { topOverlay }
                .overlay(alignment: .bottom) { bottomOverlay }
                .onAppear { safeTop = geometry.safeAreaInsets.top; safeBottom = geometry.safeAreaInsets.bottom }
                .onChange(of: geometry.safeAreaInsets) { _, insets in safeTop = insets.top; safeBottom = insets.bottom }
        }
        .background(theme.paper.ignoresSafeArea())
        .statusBarHidden(!chrome)
        .persistentSystemOverlays(chrome ? .automatic : .hidden)
        .animation(ReaderMotion.reduced ? nil : .easeInOut(duration: 0.2), value: chrome)
        #endif
    }

    /// The page itself, with the states around it.
    @ViewBuilder private var page: some View {
        ZStack {
            theme.paper
            if let failure {
                VStack(spacing: SymairaSpacing.medium) {
                    SymairaNotice(message: failure, tone: .critical)
                    Button(L("Try Again")) {
                        self.failure = nil
                        Task { await load() }
                    }
                    .symairaButtonStyle(.secondary)
                }
                .frame(maxWidth: 480)
                .padding(SymairaSpacing.large)
            } else if book != nil, isPDF {
                PDFKitView(controller: pdf)
            } else if book != nil {
                EpubWebView(controller: epub)
                    .opacity(epub.isLoading ? 0 : 1)
                    .animation(ReaderMotion.reduced ? nil : .easeOut(duration: 0.12), value: epub.isLoading)
            }
            if failure == nil, book == nil {
                ProgressView(L("Opening the book…")).symairaText(.secondary)
            }
        }
        .onGeometryChange(for: CGSize.self) { $0.size } action: { areaSize = $0 }
        .popover(item: $editing, attachmentAnchor: .rect(.rect(editing?.rect ?? .zero))) { target in
            if let entry = annotations?.annotation(target.id) {
                AnnotationActions(annotation: entry, setColor: { color in
                    lastColorKey = color.rawValue
                    annotations?.save(entry.edited { $0.color = color })
                }, editNote: {
                    editing = nil
                    noteDraft = entry
                }, copy: {
                    Clipboard.copy(entry.quote ?? "")
                    editing = nil
                }, remove: {
                    annotations?.remove(entry.id)
                    editing = nil
                })
                .presentationCompactAdaptation(.popover)
            }
        }
        .overlay(alignment: .top) { elsewhereBanner }
        .overlay(alignment: .bottom) { undoBanner }
    }

    #if os(macOS)
    @ToolbarContentBuilder private var macToolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .navigation) {
            Button { panel = .contents } label: {
                Label { Text(L("Contents and Notes")) } icon: { Image(symairaIcon: .list) }
            }
            .help(L("Contents and Notes"))
            .keyboardShortcut("t", modifiers: [.command, .shift])
        }
        ToolbarItemGroup(placement: .primaryAction) {
            Button { toggleBookmark() } label: {
                Label { Text(isBookmarked ? L("Remove Bookmark") : L("Add Bookmark")) } icon: { Image(symairaIcon: .bookmark) }
            }
            .help(isBookmarked ? L("Remove Bookmark") : L("Add Bookmark"))
            .keyboardShortcut("d", modifiers: .command)
            .disabled(book == nil)
            appearanceButton
        }
    }
    #else
    /// Close, title, contents, appearance and bookmark while the controls show; only the
    /// chapter's name otherwise, like Apple Books.
    @ViewBuilder private var topOverlay: some View {
        if chrome {
            HStack(spacing: SymairaSpacing.small) {
                Button { Task { await save(); model.reading = nil } } label: {
                    Label { Text(L("Close")) } icon: { Image(symairaIcon: .close, size: 16) }.labelStyle(.iconOnly)
                }
                .symairaButtonStyle(.toolbar)
                .buttonBorderShape(.circle)
                .accessibilityLabel(L("Close"))
                Button { panel = .contents } label: {
                    Label { Text(L("Contents and Notes")) } icon: { Image(symairaIcon: .list, size: 16) }.labelStyle(.iconOnly)
                }
                .symairaButtonStyle(.toolbar)
                .buttonBorderShape(.circle)
                .accessibilityLabel(L("Contents and Notes"))
                Spacer(minLength: SymairaSpacing.small)
                Text(title).symairaText(.bodyEmphasized).lineLimit(1).foregroundStyle(SymairaTokens.ink)
                Spacer(minLength: SymairaSpacing.small)
                appearanceButton
                Button { toggleBookmark() } label: {
                    Label { Text(isBookmarked ? L("Remove Bookmark") : L("Add Bookmark")) } icon: { Image(symairaIcon: .bookmark, size: 16) }.labelStyle(.iconOnly)
                }
                .symairaButtonStyle(.toolbar)
                .buttonBorderShape(.circle)
                .accessibilityLabel(isBookmarked ? L("Remove Bookmark") : L("Add Bookmark"))
                .accessibilityAddTraits(isBookmarked ? .isSelected : [])
                .disabled(book == nil)
            }
            .padding(.horizontal, SymairaSpacing.large)
            .padding(.top, SymairaSpacing.xSmall)
            .padding(.bottom, SymairaSpacing.small)
            .background(theme.paper.opacity(0.96).ignoresSafeArea(edges: .top))
            .transition(.move(edge: .top).combined(with: .opacity))
        } else {
            HStack {
                if isBookmarked {
                    Image(symairaIcon: .bookmark, size: 14).foregroundStyle(SymairaTokens.selected).accessibilityLabel(L("Bookmarked Page"))
                }
                Text(currentChapterTitle ?? title).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).lineLimit(1)
            }
            .padding(.top, SymairaSpacing.xSmall)
            .allowsHitTesting(false)
        }
    }

    @ViewBuilder private var bottomOverlay: some View {
        if chrome || reachedEnd {
            VStack(spacing: SymairaSpacing.small) {
                if reachedEnd { endOfBook }
                if chrome { scrubber }
            }
            .padding(.horizontal, SymairaSpacing.large)
            .padding(.vertical, SymairaSpacing.small)
            .background(theme.paper.opacity(0.96).ignoresSafeArea(edges: .bottom))
            .transition(.move(edge: .bottom).combined(with: .opacity))
        } else {
            Text(pageLine).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).monospacedDigit()
                .padding(.bottom, SymairaSpacing.xSmall)
                .allowsHitTesting(false)
        }
    }
    #endif

    #if os(macOS)
    /// The Mac keeps a slim bar: chapter, scrubber over the book, page and share.
    private var bottomBar: some View {
        VStack(spacing: SymairaSpacing.small) {
            if reachedEnd { endOfBook }
            scrubber
        }
        .padding(.horizontal, SymairaSpacing.xLarge)
        .padding(.vertical, SymairaSpacing.small)
        .background(theme.paper)
        .overlay(alignment: .top) { Divider() }
        .background {
            // Arrow keys turn pages wherever the focus is in the window.
            Group {
                Button("") { turn(forward: false) }.keyboardShortcut(.leftArrow, modifiers: [])
                Button("") { turn(forward: true) }.keyboardShortcut(.rightArrow, modifiers: [])
                Button("") { size = min(size + 10, ReaderStyle.sizes.upperBound) }.keyboardShortcut("+", modifiers: .command)
                Button("") { size = max(size - 10, ReaderStyle.sizes.lowerBound) }.keyboardShortcut("-", modifiers: .command)
            }
            .opacity(0)
            .accessibilityHidden(true)
        }
    }
    #endif

    private var appearanceButton: some View {
        Button { panel = .appearance } label: {
            Label { Text(L("Appearance")) } icon: { Text("Aa").symairaText(.bodyEmphasized) }.labelStyle(.iconOnly)
        }
        .symairaButtonStyle(.toolbar)
        .buttonBorderShape(.circle)
        .accessibilityLabel(L("Appearance"))
        .help(L("Appearance"))
        .popover(item: Binding(get: { panel == .appearance ? panel : nil }, set: { panel = $0 })) { _ in
            ReaderAppearancePanel(themeKey: $themeKey, familyKey: $familyKey, size: $size, spacingKey: $spacingKey,
                                  justify: $justify, scrolls: $scrolls, isPDF: isPDF)
                .presentationCompactAdaptation(.sheet)
                .presentationDetents([.medium, .large])
        }
    }

    /// Slider over the whole book with the chapter while dragging, page and share beside it.
    private var scrubber: some View {
        VStack(spacing: SymairaSpacing.xSmall) {
            Slider(value: Binding(get: { scrub ?? fraction }, set: { scrub = $0 }), in: 0...1) { editing in
                guard !editing, let target = scrub else { return }
                if isPDF { pdf.go(page: Int((target * Double(max(pdf.pageCount - 1, 0))).rounded())) } else { epub.go(fraction: target) }
                scrub = nil
            }
            .tint(SymairaTokens.ink)
            .accessibilityLabel(L("Position in the Book"))
            .accessibilityValue(String(format: L("%d percent"), Int((fraction * 100).rounded())))
            HStack {
                Text(scrub.map(chapterTitle(atFraction:)) ?? currentChapterTitle ?? "").lineLimit(1)
                Spacer()
                Text(scrub.map { String(format: L("%d percent"), Int(($0 * 100).rounded())) } ?? pageLine).monospacedDigit()
            }
            .symairaText(.caption)
            .foregroundStyle(SymairaTokens.ink3)
        }
        .disabled(book == nil)
    }

    private var endOfBook: some View {
        HStack(spacing: SymairaSpacing.medium) {
            Text(finished ? L("You finished this book.") : L("End of the book")).symairaText(.bodyEmphasized)
            Spacer()
            if !finished {
                Button(L("Mark as Read"), action: markRead).symairaButtonStyle(.primary)
            }
        }
    }

    @ViewBuilder private var elsewhereBanner: some View {
        if let elsewhere {
            HStack(spacing: SymairaSpacing.medium) {
                Text(String(format: L("Another device is at %d percent."), Int((elsewhere.fraction * 100).rounded())))
                    .symairaText(.body)
                Button(L("Go There")) { jump(to: elsewhere) }.symairaButtonStyle(.secondary).fixedSize()
                Button { self.elsewhere = nil } label: {
                    Label { Text(L("Stay Here")) } icon: { Image(symairaIcon: .close, size: 14) }.labelStyle(.iconOnly)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(L("Stay Here"))
                .help(L("Stay Here"))
            }
            .padding(SymairaSpacing.medium)
            .symairaCard(padding: 0)
            .padding(.top, forDeviceTop)
            .padding(.horizontal, SymairaSpacing.large)
        }
    }

    @ViewBuilder private var undoBanner: some View {
        if let removed = annotations?.removed {
            HStack(spacing: SymairaSpacing.medium) {
                Text(removed.kind == .bookmark ? L("Bookmark removed.") : L("Highlight removed.")).symairaText(.body)
                Button(L("Undo")) { annotations?.undoRemove() }.symairaButtonStyle(.secondary).fixedSize()
            }
            .padding(SymairaSpacing.medium)
            .symairaCard(padding: 0)
            .padding(.bottom, chrome ? 120 : SymairaSpacing.xLarge)
            .task(id: removed.id) {
                try? await Task.sleep(for: .seconds(5))
                annotations?.forgetRemoved()
            }
        }
    }

    private var forDeviceTop: CGFloat {
        #if os(macOS)
        SymairaSpacing.medium
        #else
        chrome ? 64 : SymairaSpacing.xLarge
        #endif
    }

    // MARK: Derived

    private var reachedEnd: Bool { !isPDF && epub.reachedEnd }

    private var fraction: Double { isPDF ? pdf.fraction : epub.fraction }

    private var pageLine: String {
        if isPDF { return pdf.pageCount > 0 ? String(format: L("Page %d of %d"), pdf.page + 1, pdf.pageCount) : "" }
        guard book != nil else { return "" }
        if scrolls { return String(format: L("%d percent"), Int((fraction * 100).rounded())) }
        let left = max(epub.pages - epub.page - 1, 0)
        if left == 0 { return String(format: L("%d percent"), Int((fraction * 100).rounded())) }
        return left == 1 ? L("1 page left in this chapter") : String(format: L("%d pages left in this chapter"), left)
    }

    private var currentChapterTitle: String? {
        ReaderContentsOutline(contentsEntries).heading(for: currentContentsIndex)
    }

    private func chapterTitle(for index: Int?) -> String? {
        guard let index else { return nil }
        return isPDF ? pdf.contents.last { $0.page <= index }?.title : epub.toc[safe: index]?.title
    }

    private func chapterTitle(atFraction share: Double) -> String {
        if isPDF { return String(format: L("Page %d of %d"), Int((share * Double(max(pdf.pageCount - 1, 0))).rounded()) + 1, pdf.pageCount) }
        let place = EpubPosition.locate(fraction: share, sizes: epub.sizes, count: epub.count)
        return epub.toc.last { ($0.spine ?? .max) <= place.spine }?.title ?? ""
    }

    private var isBookmarked: Bool {
        if isPDF { return annotations?.bookmarks.contains { $0.locator.page == pdf.page } ?? false }
        return epub.bookmarked
    }

    private var contentsEntries: [ReaderContentsEntry] {
        if isPDF { return pdf.contents.map { ReaderContentsEntry(id: $0.id, title: $0.title, level: $0.level) } }
        // An entry outside the reading order leads nowhere; ids stay the contents positions.
        return epub.toc.enumerated().filter { $0.element.spine != nil }
            .map { ReaderContentsEntry(id: $0.offset, title: $0.element.title, level: $0.element.level ?? 0) }
    }

    private var currentContentsIndex: Int? {
        isPDF ? pdf.contents.last { $0.page <= pdf.page }?.id : epub.chapter
    }

    private var currentLocator: ReadingLocator? {
        guard book != nil else { return nil }
        if isPDF { return ReadingLocator(page: pdf.page) }
        return ReadingLocator(spine: epub.spine, fraction: (epub.within * 1000).rounded() / 1000, offset: epub.offset)
    }

    // MARK: Actions

    private func turn(forward: Bool) {
        if isPDF { forward ? pdf.next() : pdf.previous() } else { forward ? epub.next() : epub.previous() }
    }

    private func openContents(_ index: Int) {
        panel = nil
        if isPDF { if let entry = pdf.contents.first(where: { $0.id == index }) { pdf.go(page: entry.page) } } else { epub.go(chapter: index) }
    }

    private func go(to entry: BookAnnotation) {
        panel = nil
        if isPDF { if let page = entry.locator.page { pdf.go(page: page) } } else { epub.go(annotation: entry) }
    }

    private func jump(to progress: BookProgress) {
        elsewhere = nil
        knownAt = max(knownAt, progress.updatedAt)
        resume(at: progress.locator, chapter: progress.chapter)
    }

    private func resume(at locator: ReadingLocator?, chapter: Int?) {
        if isPDF {
            pdf.go(page: locator?.page ?? 0)
        } else {
            epub.resume(spine: locator?.spine ?? 0, offset: locator?.offset, within: locator?.fraction ?? 0, floor: chapter)
        }
    }

    private func toggleBookmark() {
        guard let annotations else { return }
        if isPDF {
            if let existing = annotations.bookmarks.first(where: { $0.locator.page == pdf.page }) {
                annotations.remove(existing.id)
            } else {
                annotations.save(BookAnnotation(fileId: request.fileId, kind: .bookmark, locator: AnnotationLocator(page: pdf.page), quote: pdf.chapterTitle))
            }
            return
        }
        if epub.bookmarked {
            // The bookmarks on this page: between its first character and the next page's.
            let here = annotations.bookmarks.filter { $0.locator.spine == epub.spine }
            let target = here.min { abs(($0.locator.offset ?? 0) - (epub.offset ?? 0)) < abs(($1.locator.offset ?? 0) - (epub.offset ?? 0)) }
            if let target { annotations.remove(target.id) }
        } else {
            annotations.save(BookAnnotation(fileId: request.fileId, kind: .bookmark, locator: AnnotationLocator(spine: epub.spine, offset: epub.offset ?? 0),
                                            quote: currentChapterTitle, chapter: epub.chapter))
        }
    }

    private var selectionMenu: [ReaderMenuAction] {
        let color = HighlightColor(rawValue: lastColorKey) ?? .yellow
        return [
            ReaderMenuAction(title: L("Highlight")) { highlight(color: color, note: false) },
            ReaderMenuAction(title: L("Add Note")) { highlight(color: color, note: true) },
        ]
    }

    private func highlight(color: HighlightColor, note: Bool) {
        guard let annotations, let selection = isPDF ? pdf.selection : epub.selection else { return }
        let locator = AnnotationLocator(spine: selection.spine, page: selection.page, start: selection.start, end: selection.end)
        let entry = BookAnnotation(fileId: request.fileId, kind: .highlight, locator: locator, quote: selection.text, color: color,
                                   chapter: isPDF ? nil : epub.chapter)
        annotations.save(entry)
        if isPDF { pdf.clearSelection() } else { epub.clearSelection() }
        if note { noteDraft = entry }
    }

    private func paint(_ list: [BookAnnotation]) {
        if isPDF { pdf.setAnnotations(list) } else { epub.setAnnotations(list) }
    }

    private func markRead() {
        Task {
            await save(finished: true)
            finished = true
        }
    }

    // MARK: Loading

    private func load() async {
        guard book == nil, model.service != nil else { return }
        let store = ReaderAnnotations(titleId: request.titleId, model: model)
        annotations = store
        wire()
        epub.setStyle(style, layout: layout)
        pdf.setPaged(style.paged)
        if await loadDownloaded() == false { await loadFromServer() }
        await store.load()
        paint(store.all)
    }

    /// Taps, highlight taps and the selection menu from the page to this view.
    private func wire() {
        let toggle: @MainActor () -> Void = { chrome.toggle() }
        let open: @MainActor (String, CGRect) -> Void = { id, rect in editing = AnnotationTarget(id: id, rect: rect) }
        epub.onTap = toggle
        pdf.onTap = toggle
        epub.onAnnotation = open
        pdf.onAnnotation = open
        epub.menu = { epub.selection == nil ? [] : selectionMenu }
        pdf.menu = { pdf.selection == nil ? [] : selectionMenu }
    }

    private func loadFromServer() async {
        guard let service = model.service else { return }
        do {
            let opened = try await model.call { [request] in try await $0.openBook(fileId: request.fileId) }
            if let detail = try? await model.call({ [request] in try await $0.title(id: request.titleId) }) {
                title = detail.title.name
                authors = detail.title.authors ?? []
            }
            let reading = try await model.readingState(titleId: request.titleId)
            let saved = reading?.progress(for: .ebook, fileId: request.fileId)
            knownAt = saved?.updatedAt ?? 0
            let cache = BookResourceCache.folder(root: model.bookCache, server: model.server?.serverId, fileId: request.fileId)
            if opened.container == "epub", let info = opened.epub {
                let base = try service.serverURL(path: "/api/v1/book/\(opened.token)/epub/")
                epub.configure(epub: info, base: base, cacheFolder: cache)
                start(saved: saved)
                book = opened
            } else {
                let document = try await pdfDocument(opened: opened, service: service, cache: cache)
                pdf.configure(document: document, page: request.resume?.page ?? (saved?.finished == false ? saved?.locator.page ?? 0 : 0))
                isPDF = true
                book = opened
            }
        } catch {
            failure = (error as? APIError).map { model.message(for: $0) } ?? L("The book could not be opened.")
        }
    }

    /// A PDF from the device's cache when it was opened before, else from the server.
    private func pdfDocument(opened: OpenedBook, service: MediaService, cache: URL?) async throws -> PDFDocument {
        let file = cache?.appending(path: "book.pdf")
        if let file, let document = PDFDocument(url: file) { return document }
        let url = try service.serverURL(path: opened.url)
        let (data, _) = try await URLSession.shared.data(from: url)
        if let file {
            try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? data.write(to: file, options: .atomic)
        }
        guard let document = PDFDocument(data: data) else { throw APIError.decoding("pdf") }
        return document
    }

    /// Where the EPUB opens: a chapter picked on the title page, a handed-over position, the
    /// saved one, or the start.
    private func start(saved: BookProgress?) {
        if let chapter = request.chapter {
            epub.go(chapter: chapter)
        } else if let resume = request.resume {
            epub.resume(spine: resume.spine ?? 0, offset: resume.offset, within: resume.fraction ?? 0, floor: nil)
        } else if let saved, !saved.finished {
            epub.resume(spine: saved.locator.spine ?? 0, offset: saved.locator.offset, within: saved.locator.fraction ?? 0, floor: saved.chapter)
        } else {
            epub.go(spine: 0, to: .start)
        }
        finished = saved?.finished ?? false
    }

    /// A downloaded book opens from this device, with or without the server (R31): an EPUB
    /// from its unpacked folder, a PDF from its file.
    private func loadDownloaded() async -> Bool {
        guard let item = model.downloads.localItem(fileId: request.fileId), let url = model.downloads.localURL(fileId: request.fileId) else { return false }
        title = item.titleName
        authors = item.authors
        let reading = try? await model.readingState(titleId: request.titleId)
        knowsPlace = reading != nil
        let saved = reading?.progress(for: .ebook, fileId: request.fileId)
        knownAt = saved?.updatedAt ?? 0
        if item.container == "epub", let info = item.epub {
            epub.configure(epub: info, base: URL(filePath: url.path, directoryHint: .isDirectory), cacheFolder: nil)
            start(saved: saved)
            book = OpenedBook(token: "local-\(request.fileId)", fileId: request.fileId, titleId: request.titleId, format: .ebook,
                              container: "epub", url: url.path, epub: info)
        } else if let document = PDFDocument(url: url) {
            pdf.configure(document: document, page: request.resume?.page ?? (saved?.finished == false ? saved?.locator.page ?? 0 : 0))
            isPDF = true
            book = OpenedBook(token: "local-\(request.fileId)", fileId: request.fileId, titleId: request.titleId, format: .ebook,
                              container: item.container ?? "pdf", url: url.path, epub: nil)
        } else {
            failure = L("The book could not be opened.")
        }
        return true
    }

    // MARK: Position

    private func save(finished done: Bool = false) async {
        guard savesPosition, book != nil, let locator = currentLocator else { return }
        guard done || locator != lastSaved else { return }
        guard done || knowsPlace || (isPDF ? pdf.page > 0 : epub.spine > 0 || epub.within > 0) else { return }
        let chapter: Int? = isPDF ? nil : (done ? epub.toc.indices.last : epub.chapter)
        let share = done ? 1 : (fraction * 1000).rounded() / 1000
        lastSaved = locator
        let stored = await model.saveReading(titleId: request.titleId, fileId: request.fileId, format: .ebook, locator: locator, chapter: chapter,
                                             fraction: share, finished: done)
        if stored { knownAt = max(knownAt, Int(Date().timeIntervalSince1970)) }
    }

    /// Back in front: when another device read further since, offer to go there (Kindle's
    /// "furthest page read").
    private func checkElsewhere() async {
        guard book != nil, elsewhere == nil else { return }
        guard let progress = try? await model.readingState(titleId: request.titleId)?.progress(for: .ebook, fileId: request.fileId) else { return }
        guard progress.updatedAt > knownAt + 2, !progress.finished, abs(progress.fraction - fraction) > 0.004 else { return }
        elsewhere = progress
    }
}

enum ReaderPanel: Hashable, Identifiable {
    case contents, appearance
    var id: Self { self }
}

/// A highlight tapped on the page, with where it sits for the popover.
struct AnnotationTarget: Identifiable, Hashable {
    var id: String
    var rect: CGRect

    static func == (a: AnnotationTarget, b: AnnotationTarget) -> Bool { a.id == b.id }
    func hash(into hasher: inout Hasher) { hasher.combine(id) }
}

enum Clipboard {
    @MainActor static func copy(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        #endif
    }
}
#endif
