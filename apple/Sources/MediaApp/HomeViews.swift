import SwiftUI
import SymairaTheme
import SymmediaKit

// MARK: - Home on iPhone, iPad and Mac (TestFlight feedback build 17)

/// One media kind: its own destination in sidebar/tabs and its shelf logic (D95). Books hold
/// e-books and audiobooks as formats of one work (D64, D107); the Apple TV has no reader, so
/// there the area shows audiobooks only and says so.
public enum HomeShelf: String, CaseIterable, Codable, Hashable, Sendable {
    case movies, series, books

    var label: String {
        switch self {
        case .movies: L("Movies")
        case .series: L("Series")
        case .books: Self.deviceReads ? L("Books") : L("Audiobooks")
        }
    }

    var icon: SymairaIcon {
        switch self {
        case .movies: .video
        case .series: .stack
        case .books: Self.deviceReads ? .bookmark : .audio
        }
    }

    func contains(_ title: TitleSummary) -> Bool {
        switch self {
        case .movies: title.kind == .movie
        case .series: title.kind == .series
        case .books: title.kind == .book && (Self.deviceReads || title.has(.audiobook))
        }
    }

    /// Newest first: what came last is what people look for (Apple TV app "Recently Added").
    static func newest(_ titles: [TitleSummary]) -> [TitleSummary] {
        titles.sorted { ($0.addedAt ?? 0, $0.id) > ($1.addedAt ?? 0, $1.id) }
    }

    /// The wishes that came (D120) as titles, in the server's order: the latest first.
    static func arrived(_ arrivals: [Arrival], in titles: [TitleSummary]) -> [TitleSummary] {
        let byId = Dictionary(titles.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return arrivals.compactMap { byId[$0.titleId] }
    }
}

/// Something started: a film or episode to resume, a book to read on, an audiobook to hear on.
enum ContinueEntry: Identifiable {
    case video(ContinueItem)
    case book(ContinueBook)

    /// Films, episodes, books and audiobooks started and not finished, the latest first; the
    /// caller says which media its page shows (iPhone, iPad and Mac: the profile's areas; TV:
    /// the area bar).
    static func merged(watching: [ContinueItem], books: [ContinueBook], video: Bool, shows: (BookFormat) -> Bool) -> [ContinueEntry] {
        let watch = video ? watching.map(ContinueEntry.video) : []
        let read = books.filter { shows($0.format) }.map(ContinueEntry.book)
        return (watch + read).sorted { $0.updatedAt > $1.updatedAt }
    }

    var id: String {
        switch self {
        case let .video(item): "v\(item.fileId)"
        case let .book(book): "b\(book.id)"
        }
    }

    var updatedAt: Int {
        switch self {
        case let .video(item): item.updatedAt
        case let .book(book): book.updatedAt
        }
    }

    var name: String {
        switch self {
        case let .video(item): item.title
        case let .book(book): book.title
        }
    }

    var fraction: Double? {
        switch self {
        case let .video(item): item.fraction
        case let .book(book): book.fraction
        }
    }

    var caption: String {
        switch self {
        case let .video(item):
            let resume = item.upNext == true ? L("Next Episode") : String(format: L("Resume at %@"), Format.time(item.position))
            return Format.episode(season: item.season, number: item.episode, name: item.episodeName).map { "\($0) · \(resume)" } ?? resume
        case let .book(book):
            return book.authors.isEmpty ? String(format: L("%d percent done"), Int(book.fraction * 100)) : book.authors.joined(separator: ", ")
        }
    }

    /// What VoiceOver reads for the tile, each part once: name, position, action (#18). A video
    /// caption names the time or "Next Episode" already; a book's caption names the authors, so
    /// the position of the bar on the picture comes on its own.
    var spoken: String {
        switch self {
        case .video:
            return "\(name), \(caption)"
        case let .book(book):
            let position = book.authors.isEmpty ? [] : [String(format: L("%d percent done"), Int(book.fraction * 100))]
            return ([name, caption] + position + [actionLabel]).joined(separator: ", ")
        }
    }

    var actionLabel: String {
        switch self {
        case let .video(item): item.upNext == true ? L("Play") : L("Resume")
        case let .book(book): book.format == .audiobook ? L("Continue Listening") : L("Continue Reading")
        }
    }

    /// Plays on, reads on or listens on.
    @MainActor func resume(_ model: AppModel) {
        switch self {
        case let .video(item):
            model.playing = PlayRequest(titleId: item.titleId, fileId: item.fileId, profileIds: model.watchingProfileIds)
        case let .book(book):
            switch book.format {
            case .ebook:
                if let file = book.fileId { model.reading = ReadRequest(titleId: book.titleId, fileId: file) }
            case .audiobook:
                model.listen(titleId: book.titleId)
            }
        }
    }
}

/// The long-press entries of a continue tile: go on, then what every title offers.
struct ContinueMenuItems: View {
    let entry: ContinueEntry
    @Environment(AppModel.self) private var model

    var body: some View {
        Button(entry.actionLabel) { entry.resume(model) }
        switch entry {
        case let .video(item):
            if model.canMarkWatched {
                WatchedMenuItem(fileId: item.fileId, watched: false)
                Button(L("Remove from Continue")) { Task { await model.hideContinue(fileId: item.fileId) } }
            }
            TitleMenuItems(titleId: item.titleId, kind: item.kind, episodeId: item.episodeId, name: item.title)
        case let .book(book):
            TitleMenuItems(titleId: book.titleId, kind: .book, name: book.title)
        }
    }
}

/// "Mark as Watched" or its opposite in a long-press menu, for what was seen elsewhere or needs
/// to be seen again; other profiles keep their state.
struct WatchedMenuItem: View {
    let fileId: Int
    let watched: Bool
    @Environment(AppModel.self) private var model

    var body: some View {
        Button(watched ? L("Mark as Unwatched") : L("Mark as Watched")) {
            Task { await model.setWatched(fileId: fileId, !watched) }
        }
    }
}

extension View {
    /// Loading and error states of a section stay readable over the TV's topography; loaded
    /// content protects its own texts and cards (MOTION-2). Inert without a topography.
    func topoProtectedUnlessLoaded<Value>(_ state: SymairaPageLoadState<Value>) -> some View {
        background {
            if case .loaded = state {} else { Color.clear.topoProtected() }
        }
    }
}

#if !os(tvOS)
/// Home (D95): quieter overview with Continue, Tonight, Watchlist and one mixed Newly Added row.
/// Each media kind has its own page in the sidebar / tab bar.
struct HomeFeed: View {
    @Environment(AppModel.self) private var model
    @State private var state: SymairaPageLoadState<[TitleSummary]> = .idle
    @State private var watching: [ContinueItem] = []
    @State private var books: [ContinueBook] = []
    @State private var watchlist: [WatchlistItem] = []
    @State private var arrived: [Arrival] = []

    private var showsVideo: Bool {
        model.mediaShelves.contains(.movies) || model.mediaShelves.contains(.series)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                HStack(alignment: .firstTextBaseline) {
                    Text(L("Home")).symairaText(.display).accessibilityAddTraits(.isHeader)
                    Spacer()
                    #if os(macOS)
                    if !model.isDemo {
                        Button { model.showingJoinWatch = true } label: {
                            Label { Text(L("Join")) } icon: { Image(symairaIcon: .team) }
                        }
                        .quietButtonStyle()
                        .help(L("Join Watch Session"))
                    }
                    Button { model.searching = true } label: {
                        Label { Text(L("Search")) } icon: { Image(symairaIcon: .search) }
                    }
                    .quietButtonStyle()
                    .keyboardShortcut("f")
                    #endif
                }
                if case .loaded = state { AwayNotice() }
                continueRow
                if case let .loaded(titles) = state { arrivedShelf(HomeShelf.arrived(arrived, in: visible(titles))) }
                // Without a server Tonight fails too; one notice with its retry is enough
                // (TestFlight feedback ACbb8gJiwCMy25csOhk49QA).
                if case .failed = state {} else if showsVideo { TonightSection(above: above, below: below) }
                watchlistShelf
                SymairaPageState(state: state, loading: L("Loading the library…"), retry: { Task { await load() } }) { _ in
                    let recent = recent
                    if recent.isEmpty && watching.isEmpty && books.isEmpty && arrived.isEmpty {
                        NoTitlesYet()
                    } else if !recent.isEmpty {
                        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                            Text(L("NEWLY ADDED")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                            Shelf {
                                ForEach(recent) { title in tile(title) }
                            }
                        }
                    }
                }
            }
            .padding(SymairaSpacing.xLarge)
            .frame(maxWidth: 1200 * SymairaMetrics.platformScale, alignment: .topLeading)
            .frame(maxWidth: .infinity, alignment: .top)
        }
        .task(id: model.reloadToken) { await load() }
        .onChange(of: model.audiobook.progressRevision) { _, _ in Task { await loadContinue() } }
        .onChange(of: model.reading) { _, open in if open == nil { Task { await loadContinue() } } }
    }

    /// What the rows around "What shall we watch tonight?" show.
    private var above: Set<Int> { Set(watching.map(\.titleId) + arrived.map(\.titleId)) }
    private var below: Set<Int> { Set(watchlist.map(\.titleId) + recent.map(\.id)) }

    /// A wish that came has its own row above, once per page is enough.
    private var recent: [TitleSummary] {
        guard case let .loaded(titles) = state else { return [] }
        return Array(HomeShelf.newest(visible(titles)).filter { title in !arrived.contains { $0.titleId == title.id } }.prefix(10))
    }

    /// Titles of the profile's media areas.
    private func visible(_ titles: [TitleSummary]) -> [TitleSummary] {
        titles.filter { title in model.mediaShelves.contains { $0.contains(title) } }
    }

    private func tile(_ title: TitleSummary) -> some View {
        PosterTile(titleId: title.id, name: title.name, caption: tileCaption(title), poster: title.poster,
                   aspect: Format.coverAspect(title), icon: Format.icon(title), kind: title.kind)
    }

    /// Wishes that came and nobody started yet (D120).
    @ViewBuilder private func arrivedShelf(_ titles: [TitleSummary]) -> some View {
        if !titles.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                Text(L("YOUR REQUESTS ARE HERE")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                    .accessibilityAddTraits(.isHeader)
                Shelf { ForEach(titles) { title in tile(title) } }
            }
        }
    }

    private func tileCaption(_ title: TitleSummary) -> String {
        if let authors = title.authors, !authors.isEmpty { return authors.joined(separator: ", ") }
        return title.year.map(String.init) ?? Format.kindAndYear(title.kind, nil)
    }

    // MARK: Continue

    /// Films, episodes, books and audiobooks started and not finished, the latest first.
    private var entries: [ContinueEntry] {
        ContinueEntry.merged(watching: watching, books: books, video: showsVideo, shows: { model.shows($0) })
    }

    @ViewBuilder private var continueRow: some View {
        let entries = entries
        if !entries.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                Text(L("CONTINUE")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                Shelf(uneven: true) {
                    ForEach(entries) { entry in ContinueTile(entry: entry) }
                }
            }
        }
    }

    @ViewBuilder private var watchlistShelf: some View {
        let items = watchlist.filter(\.inLibrary)
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                Button { model.showingWatchlist = true } label: {
                    HStack(spacing: SymairaSpacing.xSmall) {
                        Text(L("WATCHLIST")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                        Image(symairaIcon: .forward).foregroundStyle(SymairaTokens.ink3)
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(L("Open Watchlist"))
                Shelf {
                    ForEach(items) { item in
                        PosterTile(titleId: item.titleId, name: item.name, caption: Format.kindAndYear(item.kind, item.year),
                                   poster: item.poster, aspect: 2 / 3, icon: item.kind == .series ? .stack : .video)
                    }
                }
            }
        }
    }

    // MARK: Loading

    private func load() async {
        if case .loaded = state {} else { state = .loading }
        await loadContinue()
        if let found = try? await model.call({ try await $0.watchlist() }) { watchlist = found }
        do {
            let titles = try await model.call { try await $0.titles(query: nil, kind: nil) }
            state = .loaded(titles)
        } catch {
            state = model.afterFailure(state, error)
        }
    }

    /// Without an answer the rows stay: an empty one would say there is nothing to go on with.
    private func loadContinue() async {
        guard let found = try? await model.call({ try await $0.continuing() }) else { return }
        books = found.books
        watching = found.watching
        arrived = found.arrived
        model.sawArrivals(found.arrived)
    }
}

/// A tile of the continue row: stills 16:9, covers in their own shape, all as tall as a still,
/// the progress on the picture; one tap goes on.
struct ContinueTile: View {
    let entry: ContinueEntry
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    private static let height = ShelfTile.wide * 9 / 16

    var body: some View {
        Button(action: resume) {
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                picture
                    .frame(width: width, height: Self.height)
                    .overlay(alignment: .bottom) {
                        if let fraction {
                            ProgressView(value: fraction)
                                .tint(SymairaTokens.selected)
                                .padding(.horizontal, SymairaSpacing.small)
                                .padding(.vertical, SymairaSpacing.xSmall)
                                .background(SymairaTokens.surface.opacity(0.75))
                                // Else the button says "13 %" after the label that names the position (#18).
                                .accessibilityHidden(true)
                        }
                    }
                    .clipShape(RoundedRectangle(cornerRadius: SymairaRadius.control, style: .continuous))
                Text(name).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 2)
                Text(caption).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).lineLimit(nil)
            }
            .multilineTextAlignment(.leading)
            // At accessibility sizes the text gets a still's width under a narrow cover too, so
            // names and authors break between words (#18).
            .frame(width: max(width, dynamicTypeSize.isAccessibilitySize ? ShelfTile.wide : ShelfTile.cover), alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
        }
        .buttonStyle(TileButtonStyle())
        .accessibilityLabel(entry.spoken)
        .contextMenu { menu }
    }

    @ViewBuilder private var picture: some View {
        switch entry {
        case let .video(item):
            ArtworkView(path: item.backdrop ?? item.poster, kind: .still) {
                ArtworkPlaceholder(icon: item.kind == .series ? .stack : .video)
            }
        case let .book(book):
            CoverArt(path: book.poster, aspect: book.format == .audiobook ? 1 : 2 / 3,
                     icon: book.format == .audiobook ? .audio : .bookmark, radius: 0, slot: nil)
        }
    }

    private var width: CGFloat {
        switch entry {
        case .video: ShelfTile.wide
        case let .book(book): book.format == .audiobook ? Self.height : Self.height * 2 / 3
        }
    }

    private var name: String { entry.name }
    private var fraction: Double? { entry.fraction }
    private var caption: String { entry.caption }

    @ViewBuilder private var menu: some View { ContinueMenuItems(entry: entry) }

    private func resume() { entry.resume(model) }
}

/// A cover with name and one caption line; tap opens the title, a long press offers more.
struct PosterTile: View {
    let titleId: Int
    let name: String
    let caption: String
    let poster: String?
    let aspect: CGFloat
    let icon: SymairaIcon
    var kind: TitleKind? = nil
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        // The whole text in a wider column at accessibility sizes, like the Continue tiles (#18).
        let large = dynamicTypeSize.isAccessibilitySize
        Button { model.open(titleId: titleId) } label: {
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                // Square audiobook covers stand on the bottom of the 2:3 slot, so names line up.
                CoverArt(path: poster, aspect: aspect, icon: icon, slot: 2 / 3)
                    .frame(width: ShelfTile.cover)
                    .padding(.bottom, SymairaSpacing.xSmall)
                Text(name).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink).lineLimit(large ? nil : 1)
                Text(caption).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).lineLimit(large ? nil : 1)
            }
            .multilineTextAlignment(.leading)
            .frame(width: large ? ShelfTile.wide : ShelfTile.cover, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
        }
        .buttonStyle(TileButtonStyle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(name), \(caption)")
        .accessibilityAddTraits(.isButton)
        .contextMenu { TitleMenuItems(titleId: titleId, kind: kind, name: name) }
    }
}
#endif

/// The long-press entries every title shares: open it, for an episode the episode or the series;
/// with the delete right also delete from the disk or remove completely (TestFlight feedback
/// build 17, D85). The confirmation sits on the workspace (`RemovalConfirmation`).
struct TitleMenuItems: View {
    let titleId: Int
    var kind: TitleKind? = nil
    var episodeId: Int? = nil
    var name: String? = nil
    @Environment(AppModel.self) private var model

    var body: some View {
        if let episodeId, kind == .series {
            Button(L("Go to Episode")) { model.open(titleId: titleId, episode: episodeId) }
            Button(L("Go to Series")) { model.open(titleId: titleId) }
        } else {
            Button(L("Open Title")) { model.open(titleId: titleId) }
        }
        if model.canDelete {
            Divider()
            if let episodeId, kind == .series {
                remove(L("Delete Episode from Disk"), episode: episodeId, scope: .files)
                remove(L("Delete Series from Disk"), scope: .files)
                remove(L("Remove Series Completely"), scope: .forget)
            } else {
                remove(L("Delete from Disk"), scope: .files)
                remove(L("Remove Completely"), scope: .forget)
            }
        }
    }

    private func remove(_ label: String, episode: Int? = nil, scope: RemoveScope) -> some View {
        Button(role: .destructive) {
            model.pendingRemoval = .init(titleId: titleId, name: name, episodeId: episode, scope: scope)
        } label: {
            Label { Text(label) } icon: { Image(symairaIcon: .delete) }
        }
    }
}

/// Asks before a removal from a long press runs; says what goes and what stays (D85).
struct RemovalConfirmation: ViewModifier {
    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        let removal = model.pendingRemoval
        content.confirmationDialog(
            removal.map(Self.title) ?? "",
            isPresented: Binding(get: { model.pendingRemoval != nil }, set: { if !$0 { model.pendingRemoval = nil } }),
            titleVisibility: .visible,
            presenting: removal
        ) { removal in
            Button(removal.scope == .forget ? L("Remove Completely") : L("Delete"), role: .destructive) {
                Task { await model.remove(removal) }
            }
            Button(L("Cancel"), role: .cancel) {}
        } message: { removal in
            Text(removal.scope == .forget
                 ? L("The files go to the server's trash. Your history, rating, progress and watchlist entry of this profile are deleted; other profiles keep theirs.")
                 : L("The files go to the server's trash. The title stays in your history with your rating."))
        }
    }

    static func title(_ removal: AppModel.Removal) -> String {
        let name = removal.name ?? L("this title")
        if removal.episodeId != nil { return String(format: L("Delete this episode of “%@” from the disk?"), name) }
        return removal.scope == .forget
            ? String(format: L("Remove “%@” completely?"), name)
            : String(format: L("Delete “%@” from the disk?"), name)
    }
}

/// Tells those who may approve that requests wait (D120); deciding stays in the web (D34), the
/// Apple TV shows its address.
struct OpenRequestsNotice: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        if model.openRequests > 0 {
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                SymairaNotice(message: Self.message(model.openRequests), tone: .informative)
                if let url = model.webURL(.requests) {
                    WebPageButton(title: forDevice(tv: L("Show Address…"), other: L("Decide in the Browser")), url: url)
                        .quietButtonStyle()
                }
            }
        }
    }

    static func message(_ count: Int) -> String {
        count == 1 ? L("1 request waits for your decision.") : String(format: L("%d requests wait for your decision."), count)
    }
}

/// Above what a page still shows while the server does not answer, so nobody takes it for news.
struct AwayNotice: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        if !model.reachable, !model.isDemo {
            SymairaNotice(message: L("The server is not answering. This is what was loaded last; the app keeps trying."), tone: .warning)
        }
    }
}

extension AppModel {
    /// What a page shows when loading it failed: what it has while the server is away (under
    /// `AwayNotice`), else the reason with a retry.
    func afterFailure<Content>(_ state: SymairaPageLoadState<Content>, _ error: Error) -> SymairaPageLoadState<Content> {
        if case .loaded = state, !reachable { return state }
        return .failed(message(for: error))
    }
}

/// What waits for somebody to do something, first in Activity (D137, TestFlight feedback
/// AGeXz9L9i_Umn9OUJGnHFkg): Home stays with the titles, the tab carries the number.
struct NoticesSection: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        if model.noticeCount > 0 {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                Text(L("NOTICES")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                ServerAttentionNotice()
                OpenRequestsNotice()
            }
            #if os(tvOS)
            .focusSection()
            #endif
        }
    }

    static func count(_ count: Int) -> String {
        count == 1 ? L("1 notice") : String(format: L("%d notices"), count)
    }
}

/// Tells the owner when an outside service of the server needs a look (D103): a missing
/// or refused key costs covers. Keys are entered in the web (Services), never in the app; the
/// Apple TV has no browser, so it only names the page.
struct ServerAttentionNotice: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openURL) private var openURL

    var body: some View {
        // The model reads the problems with the account (start, profile switch, reload).
        let problems = model.serviceProblems
        if !problems.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                // The remote scrolls up to it only when it can stop there.
                SymairaNotice(message: Self.message(problems), tone: .warning).tvFocusStop()
                #if !os(tvOS)
                if let url = model.webURL(.services) {
                    Button(L("Open Services in the Browser")) { openURL(url) }
                        .quietButtonStyle()
                }
                #endif
            }
        }
    }

    /// One sentence naming each service and what is wrong with it; a full drive goes by that
    /// alone, its name is the list of the server's folders.
    static func message(_ problems: [ServiceStatus]) -> String {
        let named = problems.map { $0.state == "low_space" ? state($0.state) : "\($0.name): \(state($0.state))" }.joined(separator: "; ")
        return String(format: L("The server needs a look (%@). Details and keys are in the web under Services."), named)
    }

    static func state(_ state: String) -> String {
        switch state {
        case "missing_key": L("no key, some movies have no cover")
        case "rejected": L("key refused")
        case "unreachable": L("unreachable")
        case "low_space": L("storage almost full, downloads wait")
        default: L("last call failed")
        }
    }
}
