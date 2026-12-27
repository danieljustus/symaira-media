import SwiftUI
import SymairaTheme
import SymmediaKit

// MARK: - Per-media area page (D95, issue #76)

/// Dedicated page for one media kind (Movies, Series, Books): filter bar (book format, genres,
/// audience), Continue, owned titles grid, For You, Popular Now, and Requested at the bottom.
struct MediaPage: View {
    let shelf: HomeShelf
    @Environment(AppModel.self) private var model
    @State private var genre: String?
    @State private var audience: AudienceFilter?
    @State private var state: SymairaPageLoadState<AreaPage> = .idle
    @State private var watching: [ContinueItem] = []
    @State private var books: [ContinueBook] = []
    @State private var requests: [WishRequest] = []

    private struct LoadKey: Equatable {
        var shelf: HomeShelf
        var genre: String?
        var audience: AudienceFilter?
        var format: BookFormat?
        var token: Int
    }

    /// Book format the page asks for (D107): the profile's choice, on the Apple TV audiobooks.
    private var format: BookFormat? { shelf == .books ? model.bookFormat : nil }

    /// The format choice people can change: books on a device with a reader.
    private var formatChoice: Binding<BookFormat?>? {
        guard shelf == .books, HomeShelf.deviceReads else { return nil }
        return Binding(get: { model.bookFormat }, set: { model.bookFormat = $0 })
    }

    private var loadKey: LoadKey {
        LoadKey(shelf: shelf, genre: genre, audience: audience, format: format, token: model.reloadToken)
    }

    var body: some View {
        #if os(tvOS)
        VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
            content
        }
        .padding(SymairaSpacing.xLarge)
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: loadKey) {
            await load()
        }
        .onChange(of: model.audiobook.progressRevision) { _, _ in Task { await loadContinue() } }
        #else
        ScrollView {
            VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                header
                content
            }
            .padding(SymairaSpacing.xLarge)
            .frame(maxWidth: 1200 * SymairaMetrics.platformScale, alignment: .topLeading)
            .frame(maxWidth: .infinity, alignment: .top)
        }
        .task(id: loadKey) {
            await load()
        }
        .onChange(of: model.audiobook.progressRevision) { _, _ in Task { await loadContinue() } }
        .onChange(of: model.reading) { _, open in if open == nil { Task { await loadContinue() } } }
        #endif
    }

    #if !os(tvOS)
    private var header: some View {
        HStack(alignment: .firstTextBaseline, spacing: SymairaSpacing.medium) {
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                Text(shelf.label).symairaText(.display).accessibilityAddTraits(.isHeader)
                if case let .loaded(page) = state {
                    Text(String(format: L("%d titles"), page.titles.count))
                        .symairaText(.secondary)
                        .foregroundStyle(SymairaTokens.ink3)
                }
            }
            Spacer()
            #if os(macOS)
            if shelf == .books, model.canAddBooks {
                AddBookButton()
            }
            Button { model.searching = true } label: {
                Label { Text(L("Search")) } icon: { Image(symairaIcon: .search) }
            }
            .quietButtonStyle()
            .keyboardShortcut("f")
            #endif
        }
    }
    #endif

    @ViewBuilder private var content: some View {
        if case let .loaded(page) = state {
            AwayNotice()
            MediaFilterBar(
                genres: page.genres,
                audienceInfo: page.audience,
                selectedGenre: $genre,
                selectedAudience: $audience,
                selectedFormat: formatChoice,
                onSearch: { model.searching = true }
            )
        } else {
            #if os(tvOS)
            HStack {
                Button { model.searching = true } label: {
                    Label { Text(L("Search")) } icon: { Image(symairaIcon: .search) }
                }
                .quietButtonStyle()
            }
            .focusSection()
            #endif
        }

        if genre == nil && audience == nil {
            continueRow
        }

        SymairaPageState(state: state, loading: loadingText, retry: { Task { await load() } }) { page in
            VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                if page.titles.isEmpty {
                    emptyTitles
                } else {
                    VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                        Text(L("IN YOUR LIBRARY"))
                            .symairaText(.sectionLabel)
                            .foregroundStyle(SymairaTokens.ink3)
                        TitleGrid(titles: page.titles)
                        if page.truncated {
                            Text(L("Showing the newest 2000 titles. Use Search to find older ones."))
                                .symairaText(.caption)
                                .foregroundStyle(SymairaTokens.ink3)
                                .tvFocusStop()
                        }
                    }
                }

                if !page.forYou.isEmpty {
                    SuggestionRow(heading: L("FOR YOU"), suggestions: page.forYou)
                }

                if !page.popular.isEmpty {
                    SuggestionRow(heading: L("POPULAR NOW"), suggestions: page.popular)
                }

                requestedSection
            }
        }
    }

    private var loadingText: String {
        switch shelf {
        case .movies: L("Loading movies…")
        case .series: L("Loading series…")
        case .books: HomeShelf.deviceReads ? L("Loading books…") : L("Loading audiobooks…")
        }
    }

    @ViewBuilder private var emptyTitles: some View {
        if genre != nil || audience != nil || formatChoice?.wrappedValue != nil {
            SymairaPageEmpty(
                icon: shelf.icon,
                title: L("Nothing Matches"),
                message: formatChoice?.wrappedValue == nil
                    ? L("No title here matches the chosen genre and audience.")
                    : L("No title here matches the chosen filters.")
            ) {
                Button(L("Show All")) {
                    genre = nil
                    audience = nil
                    if let formatChoice { formatChoice.wrappedValue = nil }
                }
                .quietButtonStyle()
            }
        } else {
            SymairaPageEmpty(
                icon: shelf.icon,
                title: L("No Titles Yet"),
                message: model.canRequest(shelf: shelf)
                    ? L("Add files to your media folder or search to request new titles.")
                    : L("Add files to your media folder on the server.")
            ) {
                if model.canRequest(shelf: shelf) {
                    Button(L("Search")) { model.searching = true }
                        .symairaButtonStyle(.primary)
                }
            }
        }
    }

    private var entries: [ContinueEntry] {
        let filteredWatching: [ContinueItem] = switch shelf {
        case .movies: watching.filter { $0.kind == .movie }
        case .series: watching.filter { $0.kind == .series }
        case .books: []
        }
        let format = format
        return ContinueEntry.merged(
            watching: filteredWatching,
            books: books,
            video: shelf == .movies || shelf == .series,
            shows: { shelf.contains($0) && (format == nil || $0 == format) }
        )
    }

    @ViewBuilder private var continueRow: some View {
        let items = entries
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                Text(L("CONTINUE"))
                    .symairaText(.sectionLabel)
                    .foregroundStyle(SymairaTokens.ink3)
                #if os(tvOS)
                TVContinueShelf(entries: items)
                #else
                Shelf(uneven: true) {
                    ForEach(items) { entry in ContinueTile(entry: entry) }
                }
                #endif
            }
        }
    }

    @ViewBuilder private var requestedSection: some View {
        let open = requests.filter {
            shelf.contains($0) && (format == nil || $0.title.format == nil || $0.title.format == format)
                && $0.wantedState != "available" && $0.state != "rejected"
        }
        if !open.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                Text(L("REQUESTED"))
                    .symairaText(.sectionLabel)
                    .foregroundStyle(SymairaTokens.ink3)
                ForEach(open.prefix(20)) { request in
                    RequestRow(request: request)
                }
            }
        }
    }

    private func load() async {
        if case .loaded = state {} else { state = .loading }
        await loadContinue()
        if model.canRequest(shelf: shelf) || model.canRequest || model.canRequestBooks {
            if let found = try? await model.call({ try await $0.requests() }) { requests = found }
        } else {
            requests = []
        }
        let chosenGenre = genre
        let chosenAudience = audience
        let chosenFormat = format
        let key = shelf.areaKey
        do {
            let page = try await model.call {
                try await $0.area(key, genre: chosenGenre, audience: chosenAudience, format: chosenFormat)
            }
            state = .loaded(page)
        } catch {
            guard !(error is CancellationError) else { return }
            state = model.afterFailure(state, error)
        }
    }

    private func loadContinue() async {
        switch shelf {
        case .movies, .series:
            if let found = try? await model.call({ try await $0.continueWatching() }) { watching = found }
        case .books:
            if let found = try? await model.call({ try await $0.continueBooks() }) { books = found }
        }
    }
}

/// Filter bar for one media page: book format (All Formats, Read, Listen; books only, D107),
/// genre chips with counts and audience filter (Everyone, Kids, Family).
struct MediaFilterBar: View {
    let genres: [GenreCount]
    let audienceInfo: AreaAudience
    @Binding var selectedGenre: String?
    @Binding var selectedAudience: AudienceFilter?
    /// Nil hides the format chips: other areas, and the Apple TV without a reader.
    var selectedFormat: Binding<BookFormat?>? = nil
    var onSearch: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            #if os(tvOS)
            HStack(spacing: SymairaSpacing.medium) {
                Button { onSearch() } label: {
                    Label { Text(L("Search")) } icon: { Image(symairaIcon: .search) }
                }
                .quietButtonStyle()
                audienceChips
            }
            .focusSection()
            if !genres.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    genreRow
                }
                .scrollClipDisabled()
                .focusSection()
            }
            #else
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: SymairaSpacing.small) {
                    if let selectedFormat {
                        formatChips(selectedFormat)
                        Divider().frame(height: 20)
                    }
                    if !genres.isEmpty {
                        genreRow
                        Divider().frame(height: 20)
                    }
                    audienceChips
                }
            }
            #endif
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(L("Filter"))
    }

    private var genreRow: some View {
        HStack(spacing: SymairaSpacing.small) {
            chip(L("All"), selected: selectedGenre == nil, accessibility: L("All genres")) {
                selectedGenre = nil
            }
            ForEach(genres) { item in
                let active = selectedGenre?.caseInsensitiveCompare(item.name) == .orderedSame
                chip(
                    "\(item.name) \(item.count)",
                    selected: active,
                    accessibility: String(format: L("Genre %@, %d titles"), item.name, item.count)
                ) {
                    selectedGenre = active ? nil : item.name
                }
            }
        }
    }

    private func formatChips(_ format: Binding<BookFormat?>) -> some View {
        HStack(spacing: SymairaSpacing.small) {
            chip(L("All Formats"), selected: format.wrappedValue == nil, accessibility: L("Format: All")) {
                format.wrappedValue = nil
            }
            chip(L("Read"), selected: format.wrappedValue == .ebook, accessibility: L("Format: Read")) {
                format.wrappedValue = format.wrappedValue == .ebook ? nil : .ebook
            }
            chip(L("Listen"), selected: format.wrappedValue == .audiobook, accessibility: L("Format: Listen")) {
                format.wrappedValue = format.wrappedValue == .audiobook ? nil : .audiobook
            }
        }
    }

    private var audienceChips: some View {
        HStack(spacing: SymairaSpacing.small) {
            chip(L("Everyone"), selected: selectedAudience == nil, accessibility: L("Audience: Everyone")) {
                selectedAudience = nil
            }
            chip(L("Kids"), selected: selectedAudience == .kids, accessibility: L("Audience: Kids")) {
                selectedAudience = selectedAudience == .kids ? nil : .kids
            }
            if audienceInfo.familyMaxAge != nil {
                chip(L("Family"), selected: selectedAudience == .family, accessibility: L("Audience: Family")) {
                    selectedAudience = selectedAudience == .family ? nil : .family
                }
            }
        }
    }

    private func chip(_ label: String, selected: Bool, accessibility: String, action: @escaping () -> Void) -> some View {
        Button(label, action: action)
            .quietButtonStyle(primary: selected)
            .fixedSize()
            .accessibilityLabel(accessibility)
            .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// Horizontal row of "For You" or "Popular Now" suggestions with an explicit reason per tile.
struct SuggestionRow: View {
    let heading: String
    let suggestions: [AreaSuggestion]
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            Text(heading)
                .symairaText(.sectionLabel)
                .foregroundStyle(SymairaTokens.ink3)
            #if os(tvOS)
            TVPosterShelf(items: suggestions.map { item in
                TVPosterShelf.Item(
                    id: item.titleId,
                    poster: item.poster,
                    name: item.name,
                    caption: Format.suggestionReason(item.reason),
                    icon: item.kind == .series ? .stack : item.kind == .book ? .bookmark : .video,
                    aspect: item.posterAspect.map { CGFloat($0) } ?? 2 / 3,
                    kind: item.kind
                )
            })
            #else
            Shelf {
                ForEach(suggestions) { item in
                    PosterTile(
                        titleId: item.titleId,
                        name: item.name,
                        caption: Format.suggestionReason(item.reason),
                        poster: item.poster,
                        aspect: item.posterAspect.map { CGFloat($0) } ?? 2 / 3,
                        icon: item.kind == .series ? .stack : item.kind == .book ? .bookmark : .video,
                        kind: item.kind
                    )
                }
            }
            #endif
        }
    }
}

/// Full Watchlist page opened by tapping the WATCHLIST heading on Home (D95).
struct WatchlistPage: View {
    var body: some View {
        SymairaPage(title: L("Watchlist"), subtitle: L("Titles you saved for later."), scrolls: PageWidth.scrolls, maxWidth: PageWidth.standard) {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                AwayNotice()
                WatchlistView()
            }
        }
    }
}

extension Format {
    static func suggestionReason(_ reason: TonightReason) -> String {
        switch reason.code {
        case "history":
            if let genre = reason.genre, !genre.isEmpty {
                return String(format: L("Because you watched %@"), genre)
            }
            return L("Based on your history")
        case "popular":
            return L("Popular in your household")
        case "new":
            return L("Newly added")
        default:
            return Self.reason(reason)
        }
    }
}
