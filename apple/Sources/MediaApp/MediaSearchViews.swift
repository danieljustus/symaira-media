import SwiftUI
import SymairaTheme
import SymmediaKit

// MARK: - Media search with scope (D63, D66, D95)

/// Search belonging to a media page (or all visible media from Home): one field, scope toggle
/// "My Library" / "Also New" (shown only with wish rights for the kind and outside child
/// profiles). Library hits always stay on top and are never pushed down (D66).
struct MediaSearchPage: View {
    enum Scope: Hashable {
        case library
        case alsoNew
    }

    /// The media area this search was opened from; nil when opened from Home.
    let shelf: HomeShelf?
    @Environment(AppModel.self) private var model
    @State private var query = ""
    @State private var scope: Scope = .library
    @State private var library: SymairaPageLoadState<[TitleSummary]> = .idle
    @State private var hits: SymairaPageLoadState<Discovered> = .idle
    /// What `library` and `hits` answer.
    @State private var asked: SearchRequest?
    /// Chosen by the person; `options` is what the current scope makes of it.
    @State private var chosen = SearchOptions()
    @FocusState private var focused: Bool

    private var canSearchNew: Bool { model.canRequest(shelf: shelf) }

    private var effectiveScope: Scope { canSearchNew ? scope : .library }

    private var booksOnly: Bool { shelf == .books }

    private var optionScope: SearchOptions.Scope { effectiveScope == .alsoNew ? .alsoNew : .library }

    /// Older servers ignore sort orders and filters, so the search then has none (#61).
    private var options: SearchOptions {
        model.hasSearchFilters ? chosen.adapted(to: optionScope, books: booksOnly) : SearchOptions()
    }

    var body: some View {
        SymairaPage(
            title: shelf.map { String(format: L("Search %@"), $0.label) } ?? L("Search"),
            subtitle: canSearchNew
                ? L("Search your library or request titles you do not have yet.")
                : L("Search the titles on this server."),
            scrolls: PageWidth.scrolls,
            maxWidth: PageWidth.standard
        ) {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                TextField(
                    booksOnly ? L("Title or author, for example Kafka") : L("Title, for example Arrival"),
                    text: $query
                )
                .mediaTextField(focus: $focused)
                .frame(maxWidth: 420 * SymairaMetrics.platformScale)
                .accessibilityLabel(L("Search"))

                if canSearchNew {
                    SymairaSegmentedControl(L("Scope"), selection: $scope, options: [
                        (value: Scope.library, label: L("My Library")),
                        (value: Scope.alsoNew, label: L("Also New")),
                    ])
                    .frame(maxWidth: 360 * SymairaMetrics.platformScale)
                }

                if model.hasSearchFilters {
                    SearchOptionsMenu(
                        options: Binding(get: { options }, set: { chosen = $0 }),
                        scope: optionScope, books: booksOnly
                    )
                }

                if query.trimmingCharacters(in: .whitespaces).count < 2 {
                    SymairaPageEmpty(
                        icon: .search,
                        title: effectiveScope == .alsoNew ? L("Search and Request") : L("Search Your Library"),
                        message: booksOnly
                            ? L("Type at least two letters of a title or an author.")
                            : L("Type at least two letters of a title.")
                    )
                } else {
                    AwayNotice()
                    results
                }
            }
        }
        .task(id: SearchRequest(query: query, scope: effectiveScope, shelf: shelf, options: options, token: model.reloadToken)) { await search() }
        .onAppear {
            if model.discoverSeed == nil { focused = true }
        }
        .onChange(of: model.discoverSeed, initial: true) { _, seed in
            guard let seed else { return }
            model.discoverSeed = nil
            if canSearchNew { scope = .alsoNew }
            query = seed.name
        }
        #if os(tvOS)
        .onExitCommand { model.searching = false }
        #endif
    }

    @ViewBuilder private var results: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.large) {
            Text(L("IN YOUR LIBRARY")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
            SymairaPageState(state: library, loading: L("Searching…"), retry: { Task { await search() } }) { titles in
                if titles.isEmpty, options.filters {
                    Text(L("Nothing in the library matches the search and the filters."))
                        .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                } else if titles.isEmpty {
                    Text(L("Nothing in the library matches.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                } else {
                    TitleGrid(titles: titles)
                }
            }
            if effectiveScope == .alsoNew {
                Text(L("NOT HERE YET")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                SymairaPageState(state: hits, loading: L("Searching…"), retry: { Task { await search() } }) { found in
                    let rows = found.hits.filter { DiscoverRow.hasAction($0, shelf: shelf, visibleShelves: model.mediaShelves) }
                    if found.leftOutUnknown > 0 {
                        Text(String(format: L("Not shown because the year or language is unknown: %d"), found.leftOutUnknown))
                            .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                    if rows.isEmpty, options.filters {
                        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                            Text(L("Nothing else found with these filters."))
                                .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            Button(L("Reset Filters")) { chosen = SearchOptions() }
                                .quietButtonStyle()
                        }
                    } else if rows.isEmpty {
                        Text(booksOnly
                             ? L("Nothing found by title or author. In the web, you can request a book by title and author.")
                             : L("Nothing else found. Try the original title or the year."))
                            .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            .tvFocusStop()
                    } else {
                        VStack(spacing: SymairaSpacing.small) {
                            ForEach(rows) { hit in DiscoverRow(hit: hit, shelf: shelf) }
                        }
                    }
                }
            }
        }
    }

    private func search() async {
        let text = query.trimmingCharacters(in: .whitespaces)
        guard text.count >= 2 else { return }
        try? await Task.sleep(for: .milliseconds(250))
        guard !Task.isCancelled else { return }
        // Back from a title the search is the same: what it found stays until the new answer.
        let request = SearchRequest(query: text, scope: effectiveScope, shelf: shelf, options: options)
        let again = request == asked
        asked = request
        if !again { (library, hits) = (.loading, .loading) }
        let targetShelf = shelf
        let visible = model.mediaShelves
        let options = options
        do {
            let found = try await model.call { try await $0.titles(query: text, kind: targetShelf?.titleKind, options: options) }
            guard !Task.isCancelled else { return }
            let filtered = found.filter { title in
                if let targetShelf { return targetShelf.contains(title) }
                return visible.contains { $0.contains(title) }
            }
            library = .loaded(targetShelf == nil ? Self.byKind(filtered, sorted: options.sort, areas: visible) : filtered)
        } catch {
            guard !Task.isCancelled, !(error is CancellationError) else { return }
            library = model.afterFailure(library, error)
        }

        guard effectiveScope == .alsoNew else { return }
        // The server searches films only when no kind is given, so the search from Home asks
        // once per requestable kind (TestFlight feedback AJRkXoywzZeRuF_bdzd8weU).
        let kinds = Self.discoverKinds(shelf: targetShelf, visible: visible) { model.canRequest(shelf: $0) }
        let model = model
        let results = await withTaskGroup(of: (Int, Result<Discovered, Error>).self) { group in
            for (index, kind) in kinds.enumerated() {
                group.addTask {
                    do { return (index, .success(try await model.call { try await $0.discover(query: text, kind: kind, options: options) })) }
                    catch { return (index, .failure(error)) }
                }
            }
            var all: [(Int, Result<Discovered, Error>)] = []
            for await result in group { all.append(result) }
            return all.sorted { $0.0 < $1.0 }.map(\.1)
        }
        guard !Task.isCancelled else { return }
        var found = Discovered(hits: [])
        var failure: Error?
        for result in results {
            switch result {
            case let .success(more):
                found.hits += more.hits.filter { hit in !found.hits.contains { $0.id == hit.id } }
                found.leftOutUnknown += more.leftOutUnknown
            case let .failure(error): failure = failure ?? error
            }
        }
        if let failure, found.hits.isEmpty {
            guard !(failure is CancellationError) else { return }
            hits = model.afterFailure(hits, failure)
        } else {
            hits = .loaded(found)
        }
    }

    /// What one search depends on: a change cancels the running search and starts over, so a
    /// late answer never replaces a newer one.
    private struct SearchRequest: Equatable {
        var query: String
        var scope: Scope
        var shelf: HomeShelf?
        var options: SearchOptions
        /// The pages load again.
        var token = 0
    }

    /// From Home a chosen order applies within each kind, in the areas' order, as "Also New"
    /// asks once per kind; the best matches stay on top across all kinds.
    static func byKind(_ titles: [TitleSummary], sorted: SearchOptions.Sort, areas: [HomeShelf]) -> [TitleSummary] {
        guard sorted != .relevance else { return titles }
        var kinds: [TitleKind] = []
        for area in areas where !kinds.contains(area.titleKind) { kinds.append(area.titleKind) }
        return kinds.flatMap { kind in titles.filter { $0.kind == kind } }
    }

    /// The kinds "Also New" asks the server for: the area's kind, or from Home every visible kind
    /// the profile may request, in the areas' order (books and audiobooks share one search).
    static func discoverKinds(shelf: HomeShelf?, visible: [HomeShelf], canRequest: (HomeShelf) -> Bool) -> [TitleKind] {
        if let shelf { return [shelf.titleKind] }
        var kinds: [TitleKind] = []
        for area in visible where canRequest(area) && !kinds.contains(area.titleKind) {
            kinds.append(area.titleKind)
        }
        return kinds
    }
}

/// A title that is not (fully) here: cover, kind and year or authors, scores and age rating,
/// and what can be done with it (D63: only "Request", no prices, no sources).
struct DiscoverRow: View {
    let hit: DiscoverHit
    var shelf: HomeShelf? = nil
    var onRequested: () -> Void = {}
    @Environment(AppModel.self) private var model
    @State private var working = false
    @State private var done = false
    /// What the server knows of this profile, then what was marked or rated here.
    @State private var marks: OwnMarks
    @State private var failure: String?
    @State private var showsPreview = false

    init(hit: DiscoverHit, shelf: HomeShelf? = nil, onRequested: @escaping () -> Void = {}) {
        self.hit = hit
        self.shelf = shelf
        self.onRequested = onRequested
        _marks = State(initialValue: OwnMarks(hit))
    }

    /// Rows worth showing below the library: films and series not here, works with a format
    /// that is still missing in the active shelf (or any visible shelf).
    static func hasAction(_ hit: DiscoverHit, shelf: HomeShelf?, visibleShelves: [HomeShelf]) -> Bool {
        if let shelf, !shelf.contains(hit) { return false }
        guard hit.kind == .book else { return hit.titleId == nil }
        let allowedFormats: (BookFormat) -> Bool = { format in
            if let shelf { return shelf.contains(format) }
            return visibleShelves.contains { $0.contains(format) }
        }
        let missing = (hit.formats ?? []).contains { allowedFormats($0.format) && $0.status != "present" }
        return hit.titleId == nil || missing
    }

    var body: some View {
        HStack(alignment: .top, spacing: SymairaSpacing.medium) {
            Button(action: openDetails) {
                CoverArt(path: hit.poster, aspect: 2 / 3, icon: icon, slot: nil)
                    .frame(width: 64 * SymairaMetrics.platformScale)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(hit.name)
            .accessibilityHint(L("Shows the title's details"))
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                Button(action: openDetails) {
                    Text(hit.name).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink).multilineTextAlignment(.leading)
                }
                .buttonStyle(.plain)
                .accessibilityHint(L("Shows the title's details"))
                Text(caption).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                if !(hit.scores ?? []).isEmpty || hit.age != nil {
                    HStack(spacing: SymairaSpacing.small) {
                        ScoreMarks(scores: hit.scores ?? [])
                        if let age = hit.age {
                            Text(String(format: L("from age %d"), age)).symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
                        }
                    }
                }
                // Side by side only when the buttons fit: two book formats ("Request E-Book",
                // "Request Audiobook") from Home made the page wider than an iPhone.
                Group {
                    if actionCount > 2 {
                        VStack(alignment: .leading, spacing: SymairaSpacing.small) { actions }
                    } else {
                        ViewThatFits(in: .horizontal) {
                            HStack(spacing: SymairaSpacing.small) { actions }
                            VStack(alignment: .leading, spacing: SymairaSpacing.small) { actions }
                        }
                    }
                }
                .padding(.top, SymairaSpacing.xSmall)
                if hit.titleId == nil, let id = marks.ratedTitle { SeenElsewhereStars(titleId: id, marks: $marks) }
                if hit.kind == .series, let id = hit.tvmazeId, model.me?.permissions.has(.requestSeries) == true {
                    SeriesWishOptions(tvmazeId: id)
                }
                if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(SymairaSpacing.medium)
        .symairaCard()
        .sheet(isPresented: $showsPreview) { DiscoverPreview(hit: hit, shelf: shelf, marks: $marks) }
        // A list loaded again may know more.
        .onChange(of: hit) { _, now in marks = OwnMarks(now) }
    }

    private func openDetails() {
        if let titleId = hit.titleId { model.openTitle = titleId } else { showsPreview = true }
    }

    private var icon: SymairaIcon {
        switch hit.kind {
        case .movie: .video
        case .series: .stack
        case .book: .bookmark
        }
    }

    private var formats: [FormatStatus] {
        (hit.formats ?? []).filter { status in
            if let shelf { return shelf.contains(status.format) }
            return model.mediaShelves.contains { $0.contains(status.format) }
        }
    }

    private var actionCount: Int {
        if hit.kind == .book { return (hit.titleId == nil ? 0 : 1) + formats.count }
        return 1 + (canMarkSeen ? 1 : 0)
    }

    @ViewBuilder private var actions: some View {
        if hit.kind == .book {
            if let titleId = hit.titleId {
                Button(L("Open Title")) { model.openTitle = titleId }.quietButtonStyle().fixedSize()
            }
            ForEach(formats, id: \.format) { format in
                FormatWishButton(book: .init(hit), format: format, onRequested: onRequested)
            }
        } else if let titleId = hit.titleId {
            Button(L("Open Title")) { model.openTitle = titleId }.quietButtonStyle().fixedSize()
        } else if done || hit.status == "requested" || hit.status == "wanted" {
            StateBadge(L("Requested"), tone: .informative)
        } else {
            Button(working ? L("Requesting…") : L("Request")) { Task { await request() } }
                .quietButtonStyle()
                .fixedSize()
                .disabled(working)
        }
        if canMarkSeen { SeenElsewhereButton(hit: hit, title: L("Seen"), marks: $marks, failure: $failure) }
    }

    private var canMarkSeen: Bool { !model.isDemo && hit.canBeSeenElsewhere }

    private var caption: String {
        guard hit.kind == .book else { return Format.kindAndYear(hit.kind, hit.year) }
        return ([(hit.authors ?? []).joined(separator: ", ")] + [hit.year.map(String.init)].compactMap { $0 })
            .filter { !$0.isEmpty }
            .joined(separator: " · ")
    }

    private func request() async {
        working = true
        defer { working = false }
        do {
            _ = try await model.call { [hit] in
                try await $0.request(kind: hit.kind, wikidataId: hit.wikidataId, tvmazeId: hit.tvmazeId, format: nil, note: "")
            }
            done = true
            model.wished()
            onRequested()
        } catch {
            failure = model.message(for: error)
        }
    }
}

extension DiscoverHit {
    /// Films and series that are not here, with the id the server confirms their kind by.
    var canBeSeenElsewhere: Bool {
        guard titleId == nil else { return false }
        switch kind {
        case .movie: return wikidataId != nil
        case .series: return tvmazeId != nil
        case .book: return false
        }
    }
}

/// The profile's marks of a title that is not in the library, as a list and its preview show them.
struct OwnMarks: Equatable {
    /// The server's id of the title, once it knows it.
    var titleId: Int?
    var seen = false
    var stars: Double?
    /// `stars` is the answer, so nothing needs reading from the history.
    var hasStars = false

    /// What a hit came with; nothing from older servers.
    init(_ hit: DiscoverHit) {
        titleId = hit.knownTitleId
        seen = hit.seen == true
        stars = hit.rating
        hasStars = hit.knownTitleId != nil
    }

    /// The title whose stars show: seen, or rated already.
    var ratedTitle: Int? { seen || stars != nil ? titleId : nil }
}

/// Marks a title that is not here as seen elsewhere (R16), then says so. A title already seen
/// only says so, so that no second view is added (#86).
struct SeenElsewhereButton: View {
    let hit: DiscoverHit
    let title: String
    @Binding var marks: OwnMarks
    @Binding var failure: String?
    @Environment(AppModel.self) private var model
    @State private var working = false

    var body: some View {
        if marks.seen {
            StateBadge(L("Seen Elsewhere"), tone: .positive)
        } else {
            Button(title) { Task { await mark() } }
                .quietButtonStyle()
                .fixedSize()
                .disabled(working)
                .accessibilityLabel(L("Mark as Seen Elsewhere"))
        }
    }

    private func mark() async {
        working = true
        defer { working = false }
        do {
            marks.titleId = try await model.call { [hit] in
                try await $0.markSeen(titleId: nil, kind: hit.kind, wikidataId: hit.wikidataId, tvmazeId: hit.tvmazeId)
            }
            marks.seen = true
            failure = nil
        } catch {
            failure = model.message(for: error)
        }
    }
}

/// The profile's stars for a title seen elsewhere (TestFlight feedback AP-7ZqY-uKGUDjM1w2g8QhU):
/// right where it was marked, and in the history. Such a title has no page, so the rating comes
/// with the history.
struct SeenElsewhereStars: View {
    let titleId: Int
    /// The entry in the history when the caller has it; else it is read.
    var known: HistoryItem? = nil
    /// The marks a discover list keeps, shared with its preview.
    var marks: Binding<OwnMarks>? = nil
    @Environment(AppModel.self) private var model
    @State private var stars: Double?
    @State private var loaded = false
    @State private var failure: String?

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
            Text(L("Your rating")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).accessibilityHidden(true)
            StarRating(value: stars, step: 0.5) { next in Task { await rate(next) } }
                .disabled(!loaded)
            if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
        }
        .task(id: Shown(known: known, marks: marks?.wrappedValue)) {
            if let known {
                stars = known.myRating
            } else if let shared = marks?.wrappedValue, shared.hasStars {
                stars = shared.stars
            } else {
                stars = (try? await model.call { try await $0.history() })?.first { $0.titleId == titleId }?.myRating
            }
            loaded = true
        }
    }

    private struct Shown: Equatable {
        var known: HistoryItem?
        var marks: OwnMarks?
    }

    private func rate(_ next: Double?) async {
        do {
            try await model.call { [titleId] in try await $0.setStars(titleId: titleId, stars: next) }
            stars = next
            marks?.wrappedValue.stars = next
            marks?.wrappedValue.hasStars = true
        } catch {
            failure = model.message(for: error)
        }
    }
}

/// Preview of a title not in the library yet: cover, kind, year, scores, request status and facts.
struct DiscoverPreview: View {
    let hit: DiscoverHit
    var shelf: HomeShelf?
    /// Shared with the row, so both say the same.
    @Binding var marks: OwnMarks
    @State private var seenFailure: String?
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var facts: TitleFacts?
    @State private var loaded = false
    @State private var request: WishRequest?
    /// Series: what TVmaze lists, and the episode chosen to watch now.
    @State private var episodes: [SeriesEpisodeChoice]?
    @State private var chosen: SeriesEpisodeChoice?
    @State private var working = false
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                    header
                    if let request { requestCard(request) }
                    // First; what is requested already plays now, too, and stays (D108).
                    if let target = watchNow {
                        WatchNowSection(target: target, title: hit.kind == .series ? L("Watch First Episode") : L("Watch Now"),
                                        pressed: chosen != nil, close: { dismiss() }, ended: { chosen = nil })
                            .id(target)
                    }
                    if request == nil { actions } else { seasons }
                    if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
                    if !model.isDemo, hit.canBeSeenElsewhere { seenElsewhere }
                    if let facts {
                        TitleFactsSections(detail: .preview(hit, facts: facts), mainFile: nil)
                    } else if loaded {
                        Text(L("Wikidata names nothing more about this title.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    } else {
                        ProgressView(L("Loading the title…")).symairaText(.secondary)
                    }
                }
                .padding(SymairaSpacing.xLarge)
                .frame(maxWidth: 820 * SymairaMetrics.platformScale, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .background(SymairaTokens.canvas)
            .navigationTitle(hit.name)
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button(L("Done")) { dismiss() } }
            }
        }
        #if os(macOS)
        .frame(minWidth: 560, idealWidth: 680, minHeight: 560, idealHeight: 760)
        #endif
        .task { await load() }
    }

    private var icon: SymairaIcon {
        switch hit.kind {
        case .movie: .video
        case .series: .stack
        case .book: .bookmark
        }
    }

    private var header: some View {
        // Cover above the name at accessibility sizes: beside it the name breaks inside words (#50).
        let coverAndName = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: SymairaSpacing.large))
            : AnyLayout(HStackLayout(alignment: .top, spacing: SymairaSpacing.large))
        return VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            coverAndName {
                CoverArt(path: hit.poster, aspect: 2 / 3, icon: icon, slot: nil)
                    .frame(width: 140 * SymairaMetrics.platformScale)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    Text(hit.name).symairaText(.title).foregroundStyle(SymairaTokens.ink).accessibilityAddTraits(.isHeader)
                    Text(caption).symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if !(hit.scores ?? []).isEmpty || hit.age != nil {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: SymairaSpacing.small) { scoreMarks }.fixedSize()
                    VStack(alignment: .leading, spacing: SymairaSpacing.small) { scoreMarks }
                }
            }
        }
    }

    @ViewBuilder private var scoreMarks: some View {
        ScoreMarks(scores: hit.scores ?? [])
        if let age = hit.age {
            StateBadge(String(format: L("from age %d"), age), tone: .neutral)
        }
    }

    private var caption: String {
        let base = hit.kind == .book
            ? ([(hit.authors ?? []).joined(separator: ", ")] + [hit.year.map(String.init)].compactMap { $0 }).filter { !$0.isEmpty }.joined(separator: " · ")
            : Format.kindAndYear(hit.kind, hit.year)
        let genres = (facts?.genres ?? []).prefix(3).map(TitleFormat.capitalized)
        return ([base] + genres).joined(separator: " · ")
    }

    private var seenElsewhere: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            SeenElsewhereButton(hit: hit, title: L("Mark as Seen Elsewhere"), marks: $marks, failure: $seenFailure)
            if let id = marks.ratedTitle { SeenElsewhereStars(titleId: id, marks: $marks) }
            if let seenFailure { SymairaNotice(message: seenFailure, tone: .critical, onDismiss: { self.seenFailure = nil }) }
        }
    }

    private func requestCard(_ request: WishRequest) -> some View {
        let stage = Format.requestStage(request)
        return VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            TextActionRow(alignment: .firstTextBaseline, spacing: nil, minimumGap: SymairaSpacing.small) {
                Text(String(format: L("Requested on %@"), Format.dateTime(request.createdAt))).symairaText(.bodyEmphasized)
            } actions: {
                StateBadge(stage.text, tone: stage.tone)
            }
            if let why = Format.requestExplanation(request) {
                Text(why).symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if Format.inShadowMode(request), let url = model.webURL(.acquisition) {
                WebPageButton(title: forDevice(tv: L("Show Address…"), other: L("Open Acquisition…")), url: url)
                    .quietButtonStyle()
            }
        }
        .padding(SymairaSpacing.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .symairaCard()
        .tvFocusStop()
    }

    @ViewBuilder private var actions: some View {
        if hit.kind == .book {
            WrappingRow(spacing: SymairaSpacing.small) {
                ForEach((hit.formats ?? []).filter { status in
                    if let shelf { return shelf.contains(status.format) }
                    return model.mediaShelves.contains { $0.contains(status.format) }
                }, id: \.format) { format in
                    FormatWishButton(book: .init(hit), format: format) { Task { await loadRequest() } }
                }
            }
        } else if hit.kind != .book {
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                HStack(spacing: SymairaSpacing.medium) {
                    if hit.status == "requested" || hit.status == "wanted" {
                        StateBadge(L("Requested"), tone: .informative)
                    } else if (hit.kind == .movie && model.canRequest) || (hit.kind == .series && model.me?.permissions.has(.requestSeries) == true) {
                        Button(working ? L("Requesting…") : L("Request")) { Task { await requestTitle() } }
                            .quietButtonStyle(primary: watchNow == nil)
                            .disabled(working)
                    }
                    // Next to Request, as next to Play on a title page (D105); waits for the
                    // facts so a trailer Wikidata names is not looked up twice.
                    if loaded {
                        TrailerButton(kind: hit.kind, name: hit.name, year: hit.year,
                                      wikidataId: hit.wikidataId, known: facts?.trailer)
                    }
                }
                seasons
            }
        }
    }

    @ViewBuilder private var seasons: some View {
        if hit.kind == .series, let id = hit.tvmazeId, model.me?.permissions.has(.requestSeries) == true {
            SeriesWishOptions(tvmazeId: id, known: episodes, watch: watchNow.map { _ in { chosen = $0 } })
        }
    }

    /// What "Watch Now" (D108) plays, where it is offered: the film, or the chosen or first
    /// episode of the series, not yet here, not waiting for an approval, and this app and server
    /// can do it.
    private var watchNow: WatchNowTarget? {
        guard hit.titleId == nil, hit.status != "requested", request?.state != "proposed" else { return nil }
        switch hit.kind {
        case .movie where model.canWatchNow:
            return hit.wikidataId.map(WatchNowTarget.film)
        case .series where model.canWatchEpisodesNow:
            guard let id = hit.tvmazeId, let episode = chosen ?? episodes?.first(where: { $0.season > 0 }) else { return nil }
            return .episode(tvmazeId: id, season: episode.season, number: episode.number)
        default:
            return nil
        }
    }

    private func load() async {
        async let request: Void = loadRequest()
        if hit.kind == .series, hit.titleId == nil, model.canWatchEpisodesNow, let id = hit.tvmazeId {
            episodes = try? await model.call { try await $0.seriesEpisodes(tvmazeId: id) }
        }
        await request
        if let qid = hit.wikidataId {
            facts = try? await model.call { [kind = hit.kind] in try await $0.discoverFacts(kind: kind, wikidataId: qid) }
        }
        loaded = true
    }

    private func loadRequest() async {
        guard let list = try? await model.call({ try await $0.requests() }) else { return }
        request = list.filter { r in
            (hit.wikidataId != nil && r.title.wikidataId == hit.wikidataId) || (hit.tvmazeId != nil && r.title.tvmazeId == hit.tvmazeId)
        }
        .max { $0.createdAt < $1.createdAt }
    }

    private func requestTitle() async {
        working = true
        defer { working = false }
        do {
            _ = try await model.call { [hit] in
                try await $0.request(kind: hit.kind, wikidataId: hit.wikidataId, tvmazeId: hit.tvmazeId, format: nil, note: "")
            }
            model.wished()
            await loadRequest()
        } catch {
            failure = model.message(for: error)
        }
    }
}

struct SeriesWishOptions: View {
    let tvmazeId: Int
    var known: [SeriesEpisodeChoice]? = nil
    /// Watches an episode now (D108) instead of requesting it, where that is possible.
    var watch: ((SeriesEpisodeChoice) -> Void)? = nil
    @Environment(AppModel.self) private var model
    @State private var shown = false
    @State private var choices: [SeriesEpisodeChoice]?
    @State private var working = false
    @State private var failure: String?
    @State private var submitted = Set<String>()

    var body: some View {
        Button(L("Request Seasons and Episodes")) { shown = true }
            .quietButtonStyle()
            .sheet(isPresented: $shown) {
                NavigationStack {
                    List {
                        if let failure { Text(failure).tvFocusStop() }
                        if let episodes = known ?? choices {
                            if episodes.isEmpty { Text(L("No Episodes Available")).tvFocusStop() }
                            ForEach(Array(Set(episodes.map(\.season))).sorted(), id: \.self) { season in
                                Section(String(format: L("Season %lld"), Int64(season))) {
                                    choice(L("Request Missing Episodes in This Season"), season: season, episode: nil)
                                    ForEach(episodes.filter { $0.season == season }) { episode in
                                        row(episode)
                                    }
                                }
                            }
                        } else if failure == nil {
                            ProgressView(L("Opening…"))
                        }
                    }
                    .navigationTitle(L("Request Seasons and Episodes"))
                    .toolbar { Button(L("Done")) { shown = false } }
                }
                .task {
                    guard known == nil else { return }
                    failure = nil
                    do { choices = try await model.call { [tvmazeId] in try await $0.seriesEpisodes(tvmazeId: tvmazeId) } }
                    catch { if !Task.isCancelled { failure = model.message(for: error) } }
                }
            }
    }

    @ViewBuilder private func row(_ episode: SeriesEpisodeChoice) -> some View {
        let name = Format.episode(season: episode.season, number: episode.number, name: episode.name) ?? String(episode.number)
        let request = choice(name, season: episode.season, episode: episode.number)
        if let watch {
            // Two buttons in one row of a list: each needs a style of its own, or a tap anywhere
            // in the row presses both.
            HStack(spacing: SymairaSpacing.medium) {
                request
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button {
                    shown = false
                    watch(episode)
                } label: {
                    Label { Text(L("Watch Now")) } icon: { Image(symairaIcon: .play) }
                }
                // gui-review: allow ICON-2 the Label's title is the accessibility label
                .labelStyle(.iconOnly)
            }
            #if !os(tvOS)
            .buttonStyle(.borderless)
            #endif
        } else {
            request
        }
    }

    private func choice(_ label: String, season: Int, episode: Int?) -> some View {
        let key = "\(season):\(episode.map(String.init) ?? "*")"
        return Button(submitted.contains(key) ? "\(label) · \(L("Requested"))" : label) {
            Task {
                working = true
                defer { working = false }
                failure = nil
                do {
                    _ = try await model.call { [tvmazeId] in
                        try await $0.requestEpisode(tvmazeId: tvmazeId, season: season, episode: episode)
                    }
                    submitted.insert(key)
                    model.wished()
                } catch { failure = model.message(for: error) }
            }
        }
        .disabled(working || submitted.contains(key))
    }
}

/// Requests one format of a work (D64), or says why it cannot be requested.
struct FormatWishButton: View {
    /// What the wish names: the source's id, or title and authors of a book without one (#47).
    enum Book: Equatable {
        case wikidata(String)
        case named(String, authors: [String])

        init(_ hit: DiscoverHit) {
            self = hit.wikidataId.map(Book.wikidata) ?? .named(hit.name, authors: hit.authors ?? [])
        }
    }

    let book: Book
    let format: FormatStatus
    var onRequested: () -> Void = {}
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var working = false
    @State private var done = false
    @State private var failure: String?

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
            if let status = done ? "requested" : format.status {
                StateBadge("\(Format.bookFormat(format.format)): \(Format.wishStatus(status))", tone: status == "present" ? .positive : .informative)
            } else {
                Button(working ? L("Requesting…") : (format.format == .ebook ? L("Request E-Book") : L("Request Audiobook"))) {
                    Task { await request() }
                }
                .quietButtonStyle()
                .fixedSize(horizontal: !dynamicTypeSize.isAccessibilitySize, vertical: true)
                .disabled(working)
            }
            if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
        }
    }

    private func request() async {
        working = true
        defer { working = false }
        do {
            _ = try await model.call { [book, format] in
                switch book {
                case let .wikidata(qid):
                    try await $0.request(kind: .book, wikidataId: qid, tvmazeId: nil, format: format.format, note: "")
                case let .named(name, authors):
                    try await $0.requestBook(name: name, authors: authors, format: format.format)
                }
            }
            done = true
            model.wished()
            onRequested()
        } catch {
            failure = model.message(for: error)
        }
    }
}
