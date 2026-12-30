#if os(tvOS)
import SwiftUI
import SymairaTheme
import SymmediaKit

/// Apple TV (M5): tabs at the top (tvOS default), one navigation stack per tab, settings as the
/// last tab, playback full screen. Focus and the remote replace touch and pointer (Q05).
struct Workspace: View {
    @Environment(AppModel.self) private var model

    /// Tabs of the TV: the app destinations plus settings.
    enum TVTab: Hashable {
        case destination(AppModel.Destination)
        case settings
    }

    @State private var tab: TVTab = .destination(.home)

    var body: some View {
        @Bindable var model = model
        TabView(selection: $tab) {
            ForEach(model.destinations, id: \.self) { destination in
                Tab(value: TVTab.destination(destination)) {
                    NavigationStack { TVTabContent(destination: destination, active: tab == .destination(destination)) }
                } label: {
                    // tvOS has no badges on tabs: the bell stands for what waits in Activity (D137).
                    let waits = destination == .activity && model.noticeCount > 0
                    Label { Text(destination.label) } icon: { Image(symairaIcon: waits ? .notification : destination.icon) }
                        .accessibilityHint(waits ? NoticesSection.count(model.noticeCount) : "")
                }
            }
            Tab(value: TVTab.settings) {
                NavigationStack { SettingsView() }
            } label: {
                Label { Text(L("Settings")) } icon: { Image(symairaIcon: .settings) }
            }
        }
        // No tint: a focused button shows the system's white, like the custom focus styles below,
        // so the remote's focus has one look everywhere.
        .onChange(of: tab) { _, new in
            if case let .destination(destination) = new { model.destination = destination }
        }
        .onChange(of: model.destination) { _, new in tab = .destination(new) }
        // Full screen like the video player: a sheet is as wide as the cover and cut the rest off.
        .fullScreenCover(isPresented: $model.showsAudiobook) { AudiobookPlayerView() }
        .fullScreenCover(item: $model.playing) { request in
            PlayerWindow(request: request)
        }
        .sheet(item: $model.ratingPrompt) { RatingSheet(prompt: $0) }
        .sheet(isPresented: $model.showingJoinWatch) { JoinWatchSessionSheet() }
        .modifier(RemovalConfirmation())
    }
}

/// One tab: its page, and the title page on top. The page stays alive underneath, so filter,
/// scroll position and the focused tile are still there when Menu closes the title (as in the
/// Apple TV app). Home has the topography behind its shelves (TV-1, D89); it rests while the
/// title page covers Home or another tab is shown.
struct TVTabContent: View {
    let destination: AppModel.Destination
    /// The tab is the one on screen.
    let active: Bool
    @Environment(AppModel.self) private var model
    @State private var topography = SymairaTopoModel()
    /// The whole watchlist has just closed: until the remote is back on its heading, Home stands
    /// still. A focus that is lost falls on the top button first, which would scroll the page up.
    @State private var watchlistClosing = false

    var body: some View {
        let isHere = model.destination == destination
        let title = isHere ? model.openTitle : nil
        let showsSearch = isHere && model.searching
        let showsWatchlist = isHere && !showsSearch && destination == .home && model.showingWatchlist
        let showsOverlay = title != nil || showsSearch || showsWatchlist
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            if let notice = model.notice {
                SymairaNotice(message: notice, tone: .warning, onDismiss: { model.notice = nil })
            }
            ZStack(alignment: .topLeading) {
                ScrollView {
                    page
                }
                .symairaTopography(destination == .home ? topography : nil, animationEnabled: active && !showsOverlay)
                .covered(showsOverlay)
                // Also while the list is up, so that it holds in the very update that closes it.
                .scrollDisabled(showsWatchlist || watchlistClosing)
                .onChange(of: showsWatchlist) { _, shown in
                    watchlistClosing = !shown
                    guard !shown else { return }
                    Task { @MainActor in
                        try? await Task.sleep(for: .milliseconds(500))
                        watchlistClosing = false
                    }
                }
                Group {
                    if showsSearch {
                        ScrollView { MediaSearchPage(shelf: destination.shelf).id(destination) }
                    } else if showsWatchlist {
                        ScrollView { WatchlistPage() }
                            .onExitCommand { model.showingWatchlist = false }
                    }
                }
                .covered(title != nil)
                if let title { TitlePage(titleId: title).id(title) }
            }
            .id(model.profileRevision)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(SymairaTokens.canvas.ignoresSafeArea())
    }

    @ViewBuilder private var page: some View {
        switch destination {
        case .home: HomePage()
        case .movies: MediaPage(shelf: .movies)
        case .series: MediaPage(shelf: .series)
        case .books: MediaPage(shelf: .books)
        case .activity: ActivityPage()
        case .downloads: EmptyView()
        }
    }
}

// MARK: - Tiles for the remote

/// Sizes of the TV's poster walls and shelves, like the Apple TV app: posters 2:3, shelves 16:9.
enum TVTile {
    static let posterMinimum: CGFloat = 230
    /// Posters in a shelf: a fixed width, a little larger than in the wall.
    static let posterWidth: CGFloat = 250
    static let shelfWidth: CGFloat = 500
    /// Room around a tile for the lift of the focused image.
    static let spacing: CGFloat = SymairaSpacing.xLarge
    static let radius: CGFloat = 12
}

/// A library title as a lockup: the poster takes the system focus (lift, light, motion), the
/// name sits below. Without cover art the placeholder shows the name on the tile itself.
struct TVPosterLockup: View {
    let poster: String?
    let name: String
    let caption: String
    let icon: SymairaIcon
    /// The cover's shape; square audiobooks stand on the bottom of the 2:3 slot.
    let aspect: CGFloat
    /// Scores in the cover's corner, in title grids like on iPhone and iPad (D88).
    var scores: [Score] = []

    init(poster: String?, name: String, caption: String, icon: SymairaIcon, aspect: CGFloat = 2 / 3, scores: [Score] = []) {
        self.poster = poster
        self.name = name
        self.caption = caption
        self.icon = icon
        self.aspect = aspect
        self.scores = scores
    }

    init(title: TitleSummary) {
        self.init(poster: title.poster, name: title.name, caption: Format.summary(title), icon: Format.icon(title),
                  aspect: Format.coverAspect(title), scores: title.scores ?? [])
    }

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Color.clear
                .aspectRatio(2 / 3, contentMode: .fit)
                .overlay(alignment: .bottom) {
                    ArtworkView(path: poster, kind: .poster) {
                        ArtworkPlaceholder(icon: icon)
                    }
                    .aspectRatio(aspect, contentMode: .fit)
                    .clipShape(RoundedRectangle(cornerRadius: TVTile.radius, style: .continuous))
                    .overlay(alignment: .bottomLeading) { CoverScores(scores: scores) }
                    .hoverEffect(.highlight)
                }
            VStack(alignment: .leading, spacing: 2) {
                // Two lines with the room kept: German titles are long, and the rows stay even.
                Text(name).symairaText(.secondary).foregroundStyle(SymairaTokens.ink)
                    .lineLimit(2, reservesSpace: true).multilineTextAlignment(.leading)
                Text(caption).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).lineLimit(1)
            }
        }
        // Poster and name as one card over Home's topography: one zone per tile keeps a full
        // screen of shelves inside the field's budget of protected zones (MOTION-2).
        .topoProtected(hill: true)
    }
}

/// A shelf of posters ("What shall we watch tonight?"): one press opens the title page.
struct TVPosterShelf: View {
    struct Item: Identifiable {
        let id: Int
        let poster: String?
        let name: String
        let caption: String
        let icon: SymairaIcon
        var aspect: CGFloat = 2 / 3
        var kind: TitleKind? = nil
        var scores: [Score] = []
    }

    let items: [Item]
    @Environment(AppModel.self) private var model
    @FocusState private var focus: Int?
    @State private var opened: Int?

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(alignment: .top, spacing: TVTile.spacing) {
                ForEach(items) { item in
                    Button { opened = item.id; model.openTitle = item.id } label: {
                        TVPosterLockup(poster: item.poster, name: item.name, caption: item.caption, icon: item.icon, aspect: item.aspect, scores: item.scores)
                            .frame(width: TVTile.posterWidth)
                    }
                    .buttonStyle(.borderless)
                    .focused($focus, equals: item.id)
                    .accessibilityLabel("\(item.name), \(item.caption)")
                    .contextMenu { TitleMenuItems(titleId: item.id, kind: item.kind, name: item.name) }
                }
            }
            .padding(.vertical, SymairaSpacing.large)
        }
        .scrollClipDisabled()
        .restoresFocus(to: $focus, opened: opened)
    }
}

extension TVPosterShelf.Item {
    /// A library title in a shelf of Home (newest, watchlist): authors or the year below.
    init(title: TitleSummary) {
        let caption = title.authors.flatMap { $0.isEmpty ? nil : $0.joined(separator: ", ") }
            ?? title.year.map(String.init) ?? Format.kindAndYear(title.kind, nil)
        self.init(id: title.id, poster: title.poster, name: title.name, caption: caption,
                  icon: Format.icon(title), aspect: Format.coverAspect(title), kind: title.kind)
    }
}

extension View {
    /// Back from the title page, the remote is on the tile that opened it again.
    func restoresFocus(to focus: FocusState<Int?>.Binding, opened: Int?) -> some View {
        modifier(RestoreFocus(focus: focus, opened: opened))
    }
}

private struct RestoreFocus: ViewModifier {
    let focus: FocusState<Int?>.Binding
    let opened: Int?
    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        content.onChange(of: model.openTitle) { _, new in
            guard new == nil, let opened else { return }
            // The page becomes focusable again in this update; set the focus in the next one.
            Task { @MainActor in focus.wrappedValue = opened }
        }
    }
}

/// "Continue" as one shelf (as on iPhone and iPad): films and episodes as wide stills with the
/// progress on the picture, audiobooks as square covers of the same height; one press goes on,
/// a long press offers the title page.
struct TVContinueShelf: View {
    let entries: [ContinueEntry]
    @Environment(AppModel.self) private var model

    private static let height = TVTile.shelfWidth * 9 / 16

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(alignment: .top, spacing: TVTile.spacing) {
                ForEach(entries) { entry in
                    Button { entry.resume(model) } label: {
                        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                            picture(entry)
                                .overlay(alignment: .bottom) {
                                    if let fraction = entry.fraction {
                                        ProgressView(value: fraction)
                                            .tint(SymairaTokens.selected)
                                            .padding(.horizontal, SymairaSpacing.medium)
                                            .padding(.vertical, SymairaSpacing.small)
                                            .background(SymairaTokens.surface.opacity(0.7))
                                    }
                                }
                                .frame(width: width(entry), height: Self.height)
                                .clipShape(RoundedRectangle(cornerRadius: TVTile.radius, style: .continuous))
                                .hoverEffect(.highlight)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(entry.name).symairaText(.secondary).foregroundStyle(SymairaTokens.ink).lineLimit(1)
                                Text(entry.caption).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).lineLimit(1)
                            }
                            .frame(width: max(width(entry), TVTile.posterWidth), alignment: .leading)
                        }
                        .topoProtected(hill: true)
                    }
                    .buttonStyle(.borderless)
                    .accessibilityLabel(entry.spoken)
                    .contextMenu { ContinueMenuItems(entry: entry) }
                }
            }
            .padding(.vertical, SymairaSpacing.large)
        }
        // The focused tile grows past the row; the scroll view must not cut it off.
        .scrollClipDisabled()
    }

    @ViewBuilder private func picture(_ entry: ContinueEntry) -> some View {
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

    private func width(_ entry: ContinueEntry) -> CGFloat {
        switch entry {
        case .video: TVTile.shelfWidth
        case let .book(book): book.format == .audiobook ? Self.height : Self.height * 2 / 3
        }
    }
}

/// The title page's backdrop on the whole screen under one flat scrim of the canvas, so text
/// and buttons stay readable (flat roles, MOTION-4: no gradient over the page). Home has the
/// topography instead (D89).
struct TVBackdrop: View {
    let path: String?

    var body: some View {
        if path != nil {
            ArtworkView(path: path, kind: .backdrop) { SymairaTokens.canvas }
                .overlay { SymairaTokens.canvas.opacity(0.62) }
                .animation(.easeOut(duration: 0.3), value: path)
                .ignoresSafeArea()
                .accessibilityHidden(true)
        }
    }
}

/// A selectable title in a row of large titles (areas): text while resting, a pill under focus.
struct TVTitleButtonStyle: ButtonStyle {
    let selected: Bool

    func makeBody(configuration: Configuration) -> some View {
        TitleBody(configuration: configuration, selected: selected)
    }

    private struct TitleBody: View {
        let configuration: Configuration
        let selected: Bool
        @Environment(\.isFocused) private var focused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .foregroundStyle(focused ? SymairaTokens.canvas : selected ? SymairaTokens.ink : SymairaTokens.ink3)
                .padding(.horizontal, SymairaSpacing.medium)
                .padding(.vertical, SymairaSpacing.xSmall)
                .background(focused ? SymairaTokens.ink : .clear, in: Capsule())
                .scaleEffect(focused && !reduceMotion ? 1.06 : 1)
                .shadow(color: .black.opacity(focused ? 0.35 : 0), radius: 12, y: 6)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.15), value: focused)
        }
    }
}

/// An icon that is a button (stars): a filled circle under focus, sized so neighbours stay visible.
struct TVIconButtonStyle: ButtonStyle {
    let on: Bool

    func makeBody(configuration: Configuration) -> some View {
        IconBody(configuration: configuration, on: on)
    }

    private struct IconBody: View {
        let configuration: Configuration
        let on: Bool
        @Environment(\.isFocused) private var focused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .foregroundStyle(focused ? SymairaTokens.canvas : on ? SymairaTokens.selected : SymairaTokens.ink3)
                .padding(SymairaSpacing.xSmall)
                // The filled star shows the rating; a tinted plate under it looked odd
                // (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA), so only focus gets one.
                .background(focused ? SymairaTokens.ink : .clear, in: Circle())
                .scaleEffect(focused && !reduceMotion ? 1.1 : 1)
                .shadow(color: .black.opacity(focused ? 0.35 : 0), radius: 10, y: 5)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.15), value: focused)
        }
    }
}
#endif
