import SwiftUI
import SymairaTheme
import SymmediaKit

/// The window: connect screen until paired, then the workspace with Home, Library, Search and
/// (with a wish right) Discover (SHELL-1, D62 adapted to the Mac sidebar).
public struct MainView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase

    public init() {}

    public var body: some View {
        @Bindable var model = model
        Group {
            switch model.phase {
            case .starting:
                ProgressView(L("Opening…"))
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case .disconnected:
                #if os(tvOS)
                TVConnectView()
                #else
                ConnectView()
                #endif
            case .connected:
                #if os(tvOS)
                if model.choosesProfile { ProfileChooser() } else { Workspace() }
                #else
                Workspace()
                #endif
            }
        }
        .font(SymairaTypography.body)
        .foregroundStyle(SymairaTokens.ink)
        .background(SymairaTokens.canvas)
        #if os(tvOS)
        // One more person's account on this TV (D109), from "Who's watching?" or Settings.
        .fullScreenCover(isPresented: $model.addingAccount) {
            TVConnectView(adding: true).environment(model)
        }
        #else
        // Once after pairing an account with several profiles (D110).
        .sheet(isPresented: Binding(get: { model.phase == .connected && model.choosesProfile },
                                    set: { if !$0 { model.choosesProfile = false } })) {
            WhoUsesThisDevice().environment(model)
        }
        #endif
        .task { await model.start() }
        .onOpenURL { model.handle(url: $0) }
        #if os(iOS)
        .onAppear { ArrivalNotices.shared.open = { model.handle(url: $0) } }
        #endif
        #if !os(tvOS)
        .onContinueUserActivity(ReaderHandoff.type) { model.continueReading($0) }
        #endif
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { Task { await model.becameActive() } }
            #if os(iOS)
            if phase == .background, !model.isDemo { ArrivalNotices.shared.schedule() }
            #endif
        }
        .onChange(of: model.phase) { _, phase in
            if phase == .connected { Task { await model.becameActive() } }
        }
    }
}

extension View {
    /// For a page with another one on top. It stays alive but out of sight, reach and VoiceOver, so
    /// going back finds it as it was: scrolled, filtered and searched (as in the Apple TV app).
    func covered(_ covered: Bool) -> some View {
        opacity(covered ? 0 : 1).disabled(covered).accessibilityHidden(covered)
    }
}

#if os(macOS)
struct Workspace: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openSettings) private var openSettings
    @Environment(\.openWindow) private var openWindow
    @State private var sidebar = SymairaSidebarState()

    var body: some View {
        @Bindable var model = model
        SymairaWorkspace(
            sidebar: $sidebar,
            navigation: { showsLabel in Sidebar(showsLabel: showsLabel) },
            content: {
                VStack(spacing: 0) {
                    if let notice = model.notice {
                        SymairaNotice(message: notice, tone: .warning, onDismiss: { model.notice = nil })
                            .padding([.horizontal, .top], SymairaSpacing.xLarge)
                    }
                    if model.importing != nil {
                        BookImportBanner().padding([.horizontal, .top], SymairaSpacing.xLarge)
                    }
                    ZStack(alignment: .topLeading) {
                        let below = model.searching || (model.destination == .home && model.showingWatchlist)
                        page.covered(below || model.openTitle != nil)
                        Group {
                            if model.searching {
                                MediaSearchPage(shelf: model.destination.shelf).id(model.destination)
                            } else if below {
                                WatchlistPage()
                            }
                        }
                        .covered(model.openTitle != nil)
                        if let title = model.openTitle { TitlePage(titleId: title).id(title) }
                    }
                    .id(model.profileRevision)
                }
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    if model.audiobook.item != nil {
                        AudiobookMiniPlayer()
                            .background(.bar)
                            .overlay(alignment: .top) { Divider() }
                    }
                }
            }
        )
        .tint(SymairaTokens.selected)
        .modifier(RemovalConfirmation())
        // Books dropped on the window or picked with ⌘O go to the library and open (D91).
        .bookOpening()
        .navigationTitle(model.destination.label)
        .navigationSubtitle(model.isDemo ? L("Demo without a server") : model.server?.name ?? "")
        .toolbar { SymairaWorkspaceToolbar(sidebar: $sidebar) { openSettings() } }
        // Back sits in the window's toolbar as the system's glass chevron, like the App Store
        // and Finder (TestFlight feedback APOVprF03cRps5m6TsJMUB8), not as a button in the page.
        .toolbar {
            if model.openTitle != nil || model.searching || (model.destination == .home && model.showingWatchlist) {
                ToolbarItem(placement: .navigation) {
                    Button { back() } label: {
                        Label { Text(L("Back")) } icon: { Image(symairaIcon: .back) }
                    }
                    .help(L("Back"))
                    .accessibilityLabel(L("Back"))
                    .shortcut(.back)
                }
            }
        }
        // Every page asks for playback through the model; on the Mac it opens a player window.
        .onChange(of: model.playing) { _, request in
            guard let request else { return }
            openWindow(value: request)
            model.playing = nil
        }
        .onChange(of: model.reading) { _, request in
            guard let request else { return }
            openWindow(value: request)
            model.reading = nil
        }
        .sheet(item: $model.ratingPrompt) { RatingSheet(prompt: $0) }
        .sheet(isPresented: $model.showingJoinWatch) { JoinWatchSessionSheet() }
        .sheet(isPresented: $model.showsAudiobook) {
            AudiobookPlayerView()
                .frame(minWidth: 520, minHeight: 560)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) { Button(L("Done")) { model.showsAudiobook = false } }
                }
        }
    }

    /// Back from a title to the search/watchlist/page it came from, then to the destination.
    private func back() {
        if model.openTitle != nil {
            model.openTitle = nil
        } else if model.searching {
            model.searching = false
        } else {
            model.showingWatchlist = false
        }
    }

    @ViewBuilder private var page: some View {
        switch model.destination {
        case .home: HomePage()
        case .movies: MediaPage(shelf: .movies)
        case .series: MediaPage(shelf: .series)
        case .books: MediaPage(shelf: .books)
        case .activity: ActivityPage()
        case .downloads: DownloadsPage()
        }
    }
}

struct Sidebar: View {
    let showsLabel: Bool
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(alignment: showsLabel ? .leading : .center, spacing: SymairaSpacing.xSmall) {
            ForEach(model.destinations, id: \.self) { destination in
                SymairaNavigationButton(
                    destination.label, icon: destination.icon,
                    isSelected: model.destination == destination && model.openTitle == nil && !model.searching && !model.showingWatchlist,
                    showsLabel: showsLabel
                ) {
                    model.openTitle = nil
                    model.searching = false
                    model.showingWatchlist = false
                    model.destination = destination
                }
                .overlay(alignment: showsLabel ? .trailing : .topTrailing) {
                    if destination == .activity, model.noticeCount > 0 {
                        SymairaStatusDot(tone: .warning, accessibilityLabel: NoticesSection.count(model.noticeCount))
                            .padding(SymairaSpacing.small)
                            .allowsHitTesting(false)
                    }
                }
            }
            Spacer()
            if showsLabel {
                SymairaStatusLabel(status.text, tone: status.tone)
                    .help(model.server?.url.absoluteString ?? "")
            } else {
                SymairaStatusDot(tone: status.tone, accessibilityLabel: status.text)
            }
        }
        .padding(SymairaSpacing.medium)
    }

    private var status: (text: String, tone: SymairaTone) {
        guard model.reachable else { return (L("Server unreachable"), .critical) }
        let profile = model.profiles?.active?.name
        if model.isDemo { return (profile.map { "\(L("Demo")) · \($0)" } ?? L("Demo"), .informative) }
        let server = model.server?.name ?? ""
        return (profile.map { "\(server) · \($0)" } ?? server, .positive)
    }
}

#elseif os(iOS)
/// iPhone and iPad (IOS-1): native tabs, a sidebar on iPad (`sidebarAdaptable`), one navigation
/// stack per tab; settings in a sheet, playback full screen.
struct Workspace: View {
    @Environment(AppModel.self) private var model
    @State private var showsSettings = false

    var body: some View {
        @Bindable var model = model
        // Tapping the active tab again goes back to its first page, as everywhere on iOS.
        TabView(selection: Binding(get: { model.destination }, set: { new in
            if new == model.destination {
                model.openTitle = nil
                model.searching = false
                model.showingWatchlist = false
                model.showingDownloads = false
            }
            model.destination = new
        })) {
            ForEach(model.destinations, id: \.self) { destination in
                Tab(value: destination) {
                    NavigationStack {
                        VStack(spacing: 0) {
                            if let notice = model.notice {
                                SymairaNotice(message: notice, tone: .warning, onDismiss: { model.notice = nil })
                                    .padding([.horizontal, .top], SymairaSpacing.large)
                            }
                            if model.importing != nil {
                                BookImportBanner().padding([.horizontal, .top], SymairaSpacing.large)
                            }
                            ZStack(alignment: .topLeading) {
                                let title = model.destination == destination ? model.openTitle : nil
                                let above = overlay(destination)
                                page(destination).covered(above != nil || title != nil)
                                Group {
                                    switch above {
                                    case .search: MediaSearchPage(shelf: destination.shelf).id(destination)
                                    case .watchlist: WatchlistPage()
                                    case .downloads: DownloadsPage()
                                    case nil: EmptyView()
                                    }
                                }
                                .covered(title != nil)
                                if let title { TitlePage(titleId: title).id(title) }
                            }
                            .id(model.profileRevision)
                        }
                        // Pull down to sync with the server; reaches every scroll view of the tab.
                        .refreshable { await model.refresh() }
                        .gesture(BackSwipe(isEnabled: goesBack(destination), action: back))
                        .background(SymairaTokens.canvas)
                        .toolbar {
                            if goesBack(destination) {
                                ToolbarItem(placement: .topBarLeading) {
                                    Button { back() } label: {
                                        Label { Text(L("Back")) } icon: { Image(symairaIcon: .back) }
                                    }
                                    .accessibilityLabel(L("Back"))
                                }
                            }
                            if (destination == .home || destination.shelf != nil),
                               model.openTitle == nil, !model.searching, !model.showingWatchlist {
                                if destination == .home, !model.isDemo {
                                    ToolbarItem(placement: .topBarTrailing) {
                                        Button { model.showingJoinWatch = true } label: {
                                            Image(symairaIcon: .team).accessibilityLabel(L("Join Watch Session"))
                                        }
                                    }
                                }
                                ToolbarItem(placement: .topBarTrailing) {
                                    Button { model.searching = true } label: {
                                        Image(symairaIcon: .search).accessibilityLabel(L("Search"))
                                    }
                                }
                                if model.canAddBooks, destination == .books || (destination == .home && model.mediaShelves.contains(.books)) {
                                    ToolbarItem(placement: .topBarTrailing) { AddBookButton() }
                                }
                            }
                            ToolbarItem(placement: .topBarTrailing) {
                                Button { showsSettings = true } label: {
                                    Image(symairaIcon: .settings).accessibilityLabel(L("Settings"))
                                }
                            }
                        }
                    }
                } label: {
                    Label { Text(destination.label) } icon: { Image(symairaIcon: destination.icon) }
                }
                .badge(destination == .activity ? model.noticeCount : 0)
            }
        }
        .tabViewStyle(.sidebarAdaptable)
        .modifier(MiniPlayerAccessory())
        .modifier(RemovalConfirmation())
        .bookOpening()
        .tint(SymairaTokens.selected)
        // A tapped notice opens its title (D122), also when Settings was left open.
        .onChange(of: model.openTitle) { _, title in if title != nil { showsSettings = false } }
        .sheet(isPresented: $showsSettings) {
            NavigationStack {
                SettingsView()
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) {
                            Button(L("Done")) { showsSettings = false }
                        }
                    }
            }
        }
        .fullScreenCover(item: $model.reading) { request in
            // The reader brings its own controls; the page alone until a tap (D91).
            ReaderView(request: request).id(request)
        }
        .sheet(isPresented: $model.showsAudiobook) {
            NavigationStack {
                AudiobookPlayerView()
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) { Button(L("Done")) { model.showsAudiobook = false } }
                    }
            }
            .presentationDetents([.large])
        }
        .fullScreenCover(item: $model.playing) { request in
            // AVKit's player brings its own close button (TestFlight feedback build 15).
            PlayerWindow(request: request)
        }
        .sheet(item: $model.ratingPrompt) { RatingSheet(prompt: $0) }
        .sheet(isPresented: $model.showingJoinWatch) { JoinWatchSessionSheet() }
    }

    /// What lies above the page of a tab and below a title.
    private enum Overlay { case search, watchlist, downloads }

    private func overlay(_ destination: AppModel.Destination) -> Overlay? {
        guard model.destination == destination else { return nil }
        if model.searching { return .search }
        if destination == .home, model.showingWatchlist { return .watchlist }
        return destination == .activity && model.showingDownloads ? .downloads : nil
    }

    private func goesBack(_ destination: AppModel.Destination) -> Bool {
        model.destination == destination
            && (model.openTitle != nil || model.searching || model.showingWatchlist || model.showingDownloads)
    }

    /// Back from a title to the search/watchlist/downloads overlay, then back to the tab.
    private func back() {
        if model.openTitle != nil {
            model.openTitle = nil
        } else if model.searching {
            model.searching = false
        } else if model.showingWatchlist {
            model.showingWatchlist = false
        } else {
            model.showingDownloads = false
        }
    }

    @ViewBuilder private func page(_ destination: AppModel.Destination) -> some View {
        switch destination {
        case .home: HomePage()
        case .movies: MediaPage(shelf: .movies)
        case .series: MediaPage(shelf: .series)
        case .books: MediaPage(shelf: .books)
        case .activity: ActivityPage()
        case .downloads: DownloadsPage()
        }
    }
}

/// The swipe from the left edge that goes back in every app. The system's own recognizer: only a
/// touch that starts at the edge counts, and the pages scroll there as everywhere.
private struct BackSwipe: UIGestureRecognizerRepresentable {
    let isEnabled: Bool
    let action: () -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    func makeUIGestureRecognizer(context: Context) -> UIScreenEdgePanGestureRecognizer {
        let swipe = UIScreenEdgePanGestureRecognizer()
        swipe.edges = .left
        swipe.delegate = context.coordinator
        return swipe
    }

    func updateUIGestureRecognizer(_ swipe: UIScreenEdgePanGestureRecognizer, context: Context) {
        swipe.isEnabled = isEnabled
    }

    func handleUIGestureRecognizerAction(_ swipe: UIScreenEdgePanGestureRecognizer, context: Context) {
        if swipe.state == .ended, swipe.translation(in: swipe.view).x > 60 { action() }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        /// A row that scrolls sideways waits until it is clear that this is no swipe back.
        func gestureRecognizer(_ swipe: UIGestureRecognizer, shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool {
            other is UIPanGestureRecognizer
        }
    }
}

/// The mini-player above the tab bar (D62): `tabViewBottomAccessory` from iOS 26, a bar above
/// the tabs before.
struct MiniPlayerAccessory: ViewModifier {
    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        if #available(iOS 26, *) {
            if model.audiobook.item != nil {
                content.tabViewBottomAccessory { AudiobookMiniPlayer() }
            } else {
                content
            }
        } else {
            content.safeAreaInset(edge: .bottom, spacing: 0) {
                if model.audiobook.item != nil {
                    AudiobookMiniPlayer().background(.bar)
                }
            }
        }
    }
}
#endif

extension AppModel.Destination {
    var icon: SymairaIcon {
        switch self {
        case .home: .home
        case .movies: .video
        case .series: .stack
        case .books: HomeShelf.books.icon
        case .activity: .time
        case .downloads: .download
        }
    }
}

// MARK: - Home

struct HomePage: View {
    #if os(tvOS)
    @Environment(AppModel.self) private var model
    @State private var state: SymairaPageLoadState<[ContinueItem]> = .idle
    @State private var books: [ContinueBook] = []
    @State private var watchlist: [WatchlistItem] = []
    @State private var arrivals: [Arrival] = []
    @State private var titles: [TitleSummary] = []
    @State private var titlesLoaded = false
    /// What the server suggests for tonight, for the Home Screen; the page here asks for itself.
    @State private var suggested: [Int] = []
    @FocusState private var onWatchlistHeading: Bool

    private var showsVideo: Bool {
        model.mediaShelves.contains(.movies) || model.mediaShelves.contains(.series)
    }

    /// The TV starts with the calmer shelves over the topography (TV-1, D89, D95): Continue,
    /// Tonight, Watchlist and one mixed Newly Added row; each media kind has its own tab.
    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
            HStack(spacing: SymairaSpacing.medium) {
                // Who watches, and the way to change it without a restart (D139).
                if model.allProfileCount > 1 {
                    Button { model.choosesProfile = true } label: {
                        Label { Text(model.watcherNames) } icon: { Image(symairaIcon: model.watchingCompanionNames.isEmpty ? .user : .team) }
                    }
                    .quietButtonStyle()
                    .accessibilityLabel(String(format: L("Watching: %@"), model.watcherNames))
                    .accessibilityHint(L("Changes who is watching"))
                    .topoProtected()
                }
                Spacer()
                if !model.isDemo {
                    Button { model.showingJoinWatch = true } label: {
                        Label { Text(L("Join Watch Session")) } icon: { Image(symairaIcon: .team) }
                    }
                    .quietButtonStyle()
                    .topoProtected()
                }
                // Search across all media from Home, as on iPhone and the Mac (TestFlight
                // feedback AJRkXoywzZeRuF_bdzd8weU, D88).
                Button { model.searching = true } label: {
                    Label { Text(L("Search")) } icon: { Image(symairaIcon: .search) }
                }
                .quietButtonStyle()
                .topoProtected()
            }
            .focusSection()
            if case .loaded = state { AwayNotice().topoProtected() }
            SymairaPageState(state: state, loading: L("Loading what you watched…"), retry: { Task { await load() } }) { watching in
                let entries = ContinueEntry.merged(watching: watching, books: books, video: showsVideo, shows: { model.shows($0) })
                if !entries.isEmpty {
                    VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                        Text(L("CONTINUE")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3).topoProtected()
                        TVContinueShelf(entries: entries)
                    }
                    // Down from Search must reach even a single left-aligned Continue tile.
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .focusSection()
                } else if titlesLoaded && recent.isEmpty {
                    NoTitlesYet()
                        .topoProtected()
                }
            }
            .topoProtectedUnlessLoaded(state)
            // Wishes that came and nobody started yet (D120).
            shelf(L("YOUR REQUESTS ARE HERE"), titles: arrived)
            // Without a server Tonight fails too; one notice is enough (as on iPhone, D88).
            if case .failed = state {} else if showsVideo {
                TonightSection(above: Set(arrivals.map(\.titleId) + going), below: Set(watchlist.map(\.titleId) + unwished.map(\.id)))
            }
            if !onWatchlist.isEmpty {
                VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                    Button { model.showingWatchlist = true } label: {
                        HStack(spacing: SymairaSpacing.xSmall) {
                            Text(L("WATCHLIST")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                            Image(symairaIcon: .forward).foregroundStyle(SymairaTokens.ink3)
                        }
                    }
                    .buttonStyle(TVTitleButtonStyle(selected: false))
                    .focused($onWatchlistHeading)
                    .accessibilityLabel(L("Open Watchlist"))
                    .topoProtected()
                    // Down from any column of the row above stops on the heading (#76).
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .focusSection()
                    TVPosterShelf(items: onWatchlist.map(TVPosterShelf.Item.init(title:)))
                }
            }
            shelf(L("NEWLY ADDED"), titles: unwished)
        }
        .padding(SymairaSpacing.xLarge)
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: model.reloadToken) { await load() }
        .onChange(of: model.audiobook.progressRevision) { _, _ in Task { await loadContinue() } }
        // Back from the whole list, the remote is on its heading again (D125).
        .onChange(of: model.showingWatchlist) { _, shown in
            guard !shown, model.destination == .home else { return }
            // The page becomes focusable again in this update; set the focus in the next one.
            Task { @MainActor in onWatchlistHeading = true }
        }
    }

    @ViewBuilder private func shelf(_ heading: String, titles: [TitleSummary]) -> some View {
        if !titles.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                Text(heading).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3).topoProtected()
                TVPosterShelf(items: titles.map(TVPosterShelf.Item.init(title:)))
            }
        }
    }

    /// Titles visible across the profile's media tabs.
    private var visible: [TitleSummary] {
        titles.filter { title in model.mediaShelves.contains { $0.contains(title) } }
    }

    private var newest: [TitleSummary] { HomeShelf.newest(visible) }

    /// The Home Screen of the TV shows all that is new, wished or not.
    private var recent: [TitleSummary] { Array(newest.prefix(10)) }

    private var arrived: [TitleSummary] { HomeShelf.arrived(arrivals, in: visible) }

    /// A wish that came has its own row above, once per page is enough.
    private var unwished: [TitleSummary] { Array(newest.filter { title in !arrived.contains(title) }.prefix(10)) }

    /// Titles in the Continue row.
    private var going: [Int] {
        if case let .loaded(watching) = state { watching.map(\.titleId) } else { [] }
    }

    /// Watchlist entries in the library, in the watchlist's order.
    private var onWatchlist: [TitleSummary] { visible(watchlist.map(\.titleId)) }

    private func visible(_ ids: [Int]) -> [TitleSummary] {
        let byId = Dictionary(visible.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return ids.compactMap { byId[$0] }
    }

    /// Continue first, so the first screen is there fast; the shelves follow, loaded together.
    private func load() async {
        await loadContinue()
        async let listed = model.call { try await $0.watchlist() }
        async let all = model.call { try await $0.titles(query: nil, kind: nil) }
        async let tonight = model.call { try await $0.tonight(profileIds: [], kind: nil) }
        if let listed = try? await listed { watchlist = listed }
        if let all = try? await all {
            titles = all
            titlesLoaded = true
        }
        if let tonight = try? await tonight { suggested = tonight.candidates.map(\.titleId) }
        publishTopShelf()
    }

    /// The rows above the app on the Home Screen; their images download in the background, the
    /// shelves here never wait for them.
    private func publishTopShelf() {
        guard case let .loaded(watching) = state else { return }
        let rows = TopShelfRows.all(watching: showsVideo ? watching : [], watchlist: onWatchlist, suggested: visible(suggested), recent: recent)
        TopShelfPublisher.schedule(rows, model: model)
    }

    private func loadContinue() async {
        if case .loaded = state {} else { state = .loading }
        do {
            let found = try await model.call { try await $0.continuing() }
            books = found.books
            arrivals = found.arrived
            state = .loaded(found.watching)
            // On a later change (audiobook progress); the first load publishes once all rows are in.
            if titlesLoaded { publishTopShelf() }
        } catch {
            state = model.afterFailure(state, error)
        }
    }
    #else
    var body: some View { HomeFeed() }
    #endif
}

#if !os(tvOS)
/// A row of tiles that scrolls sideways: the shelves of the TV and Books apps on iPhone, iPad
/// and Mac, instead of one card per line that leaves a wide window empty.
struct Shelf<Content: View>: View {
    /// Tiles of different heights at every text size (names with one or two lines).
    var uneven = false
    @ViewBuilder let content: Content
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            // A lazy row is as tall as its first tile and cuts a taller one after it (#18), so
            // tiles that differ are all laid out.
            // ponytail: loads every cover of the row; cap the watchlist shelf if it gets long.
            Group {
                if uneven || dynamicTypeSize.isAccessibilitySize {
                    HStack(alignment: .top, spacing: SymairaSpacing.medium) { content }
                } else {
                    LazyHStack(alignment: .top, spacing: SymairaSpacing.medium) { content }
                }
            }
            .padding(.vertical, SymairaSpacing.xSmall)
        }
        // The row runs into the page margin, so a cut tile at the edge shows there is more;
        // the first tile still lines up with the heading.
        .contentMargins(.horizontal, SymairaSpacing.xLarge, for: .scrollContent)
        .padding(.horizontal, -SymairaSpacing.xLarge)
    }
}

enum ShelfTile {
    /// A 16:9 still (continue watching).
    static let wide: CGFloat = 260 * SymairaMetrics.platformScale
    /// A cover (books, posters).
    static let cover: CGFloat = 132 * SymairaMetrics.platformScale
}

/// A tile that is a button: dims while pressed, lights up under the pointer (POINTER-1).
struct TileButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        TileBody(configuration: configuration)
    }

    private struct TileBody: View {
        let configuration: Configuration
        @State private var hovered = false

        var body: some View {
            configuration.label
                .contentShape(Rectangle())
                .opacity(configuration.isPressed ? 0.7 : 1)
                .brightness(hovered ? 0.05 : 0)
                .hovering { hovered = $0 }
        }
    }
}

#endif

// MARK: - Title grid

/// Posters with title and year; a placeholder with the kind's symbol where the server has none.
struct TitleGrid: View {
    let titles: [TitleSummary]
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    #if os(tvOS)
    @FocusState private var focus: Int?
    @State private var opened: Int?
    #endif

    var body: some View {
        #if os(tvOS)
        LazyVGrid(columns: [GridItem(.adaptive(minimum: TVTile.posterMinimum), spacing: TVTile.spacing, alignment: .top)], spacing: TVTile.spacing) {
            ForEach(titles) { title in
                Button { opened = title.id; model.openTitle = title.id } label: { TVPosterLockup(title: title) }
                    .buttonStyle(.borderless)
                    .focused($focus, equals: title.id)
                    .accessibilityLabel(([title.name, Format.summary(title)] + TitleFormat.scoreLabels(title.scores ?? [])).joined(separator: ", "))
                    .contextMenu {
                        TitleMenuItems(titleId: title.id, kind: title.kind, name: title.name)
                    }
            }
        }
        .restoresFocus(to: $focus, opened: opened)
        #else
        // Names in full at accessibility sizes, two even lines otherwise (#18).
        let large = dynamicTypeSize.isAccessibilitySize
        // Two columns on an iPhone, more on iPad and Mac (Apple Books, TV app).
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 150 * SymairaMetrics.platformScale), spacing: SymairaSpacing.medium, alignment: .top)], spacing: SymairaSpacing.medium) {
            ForEach(titles) { title in
                Button { model.openTitle = title.id } label: {
                    VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                        CoverArt(path: title.poster, aspect: Format.coverAspect(title), icon: Format.icon(title))
                            .overlay(alignment: .bottomLeading) { CoverScores(scores: title.scores ?? []) }
                            .padding(.bottom, SymairaSpacing.xSmall)
                        Text(title.name).symairaText(.heading).lineLimit(large ? 20 : 2, reservesSpace: !large).multilineTextAlignment(.leading)
                        if let authors = title.authors, !authors.isEmpty {
                            Text(authors.joined(separator: ", ")).symairaText(.secondary).foregroundStyle(SymairaTokens.ink2).lineLimit(large ? nil : 1)
                        }
                        Text(Format.summary(title)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                    .frame(maxWidth: .infinity, alignment: .topLeading)
                    // As tall as its text, whatever height the row offers (#18).
                    .fixedSize(horizontal: false, vertical: large)
                    .padding(SymairaSpacing.small)
                    .contentShape(Rectangle())
                }
                .buttonStyle(CardButtonStyle())
                .accessibilityLabel(([title.name, Format.summary(title)] + TitleFormat.scoreLabels(title.scores ?? [])).joined(separator: ", "))
                .contextMenu {
                    TitleMenuItems(titleId: title.id, kind: title.kind, name: title.name)
                }
            }
        }
        #endif
    }
}

/// A card that is a button: hover and press feedback for `.plain`-like card links (POINTER-1).
struct CardButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        CardBody(configuration: configuration)
    }

    private struct CardBody: View {
        let configuration: Configuration
        @State private var hovered = false
        /// The remote's focus on tvOS; a custom style gets no system focus effect there (Q05).
        @Environment(\.isFocused) private var focused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            let active = hovered || focused || configuration.isPressed
            configuration.label
                .symairaCard(padding: 0)
                .overlay {
                    RoundedRectangle(cornerRadius: SymairaRadius.card, style: .continuous)
                        .stroke(SymairaTokens.selected, lineWidth: active ? 1.5 * SymairaMetrics.platformScale : 0)
                }
                #if os(tvOS)
                .scaleEffect(focused && !reduceMotion ? 1.05 : 1)
                .shadow(color: .black.opacity(focused ? 0.4 : 0), radius: 18, y: 10)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.15), value: focused)
                #endif
                .hovering { hovered = $0 }
        }
    }
}

// MARK: - Title page

struct TitlePage: View {
    let titleId: Int
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var state: SymairaPageLoadState<TitleDetail> = .idle
    /// tvOS: the remote starts on Play, not on the area bar above (Q05).
    @FocusState private var playFocused: Bool

    var body: some View {
        page
            .task(id: model.reloadToken) { await load() }
            #if os(tvOS)
            .background { TVBackdrop(path: detail?.title.backdrop) }
            .onExitCommand { model.openTitle = nil }
            #endif
    }

    #if os(tvOS)
    /// The TV's product page: the backdrop fills the screen, logo or name, facts, the overview
    /// and the actions sit low on the first screen; episodes and versions follow below.
    private var page: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                if let detail {
                    TitleLogo(path: detail.title.logo, name: detail.title.name)
                    // Like iPhone and iPad: kind and genres, then one line of facts (D88).
                    Text(detail.title.kind == .book ? subtitle ?? "" : TitleFormat.genreLine(detail))
                        .symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
                    factsLine(detail)
                    overview(detail)
                }
                HStack(spacing: SymairaSpacing.medium) { actions }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .focusSection()
                SymairaPageState(state: state, loading: L("Loading the title…"), retry: { Task { await load() } }) { detail in
                    VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                        AwayNotice()
                        content(detail)
                        TitleFactsSections(detail: detail, mainFile: mainFile ?? detail.files.first)
                    }
                }
                .focusSection()
            }
            // The backdrop shows above the text on the first screen.
            .padding(.top, 150 * SymairaMetrics.platformScale)
            .padding(.horizontal, SymairaSpacing.xLarge)
            .padding(.bottom, SymairaSpacing.section)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .scrollClipDisabled()
    }
    #else
    /// iPhone, iPad and Mac like the Apple TV app (TestFlight feedback build 17): the backdrop
    /// across the whole width, then logo or name, kind and genres, Play, the overview with the
    /// facts line, marks, episodes or formats, trailer, ratings, cast, information, languages.
    private var page: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if let backdrop = detail?.title.backdrop { TitleHero(path: backdrop) }
                    VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                        SymairaPageState(state: state, loading: L("Loading the title…"), retry: { Task { await load() } }) { detail in
                            VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                                AwayNotice()
                                header(detail)
                                content(detail)
                                TitleFactsSections(detail: detail, mainFile: mainFile ?? detail.files.first)
                            }
                        }
                    }
                    .padding(SymairaSpacing.xLarge)
                    .frame(maxWidth: 960 * SymairaMetrics.platformScale, alignment: .leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            #if os(iOS)
            // The backdrop runs under the bar; its glass buttons float over it (TV app).
            .ignoresSafeArea(edges: detail?.title.backdrop == nil ? [] : .top)
            #endif
            .task(id: ScrollTarget(episode: model.openEpisode, loaded: detail != nil)) {
                guard let episode = model.openEpisode, detail != nil else { return }
                try? await Task.sleep(for: .milliseconds(300))
                withAnimation { proxy.scrollTo(EpisodeList.rowId(episode), anchor: .center) }
            }
        }
    }

    private struct ScrollTarget: Equatable {
        var episode: Int?
        var loaded: Bool
    }

    /// Logo or name, kind and genres, the play button, the overview and one line of facts; a
    /// book without a backdrop shows its cover beside it.
    @ViewBuilder private func header(_ detail: TitleDetail) -> some View {
        let title = detail.title
        let formats = Set((detail.formats ?? []).map(\.format))
        let square = title.kind == .book && formats.contains(.audiobook) && !formats.contains(.ebook)
        // Beside the cover the largest text sizes leave no room for a word (#64).
        let headerLayout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: SymairaSpacing.large))
            : AnyLayout(HStackLayout(alignment: .top, spacing: SymairaSpacing.large))
        headerLayout {
            if title.backdrop == nil, title.poster != nil || title.kind == .book {
                CoverArt(path: title.poster, aspect: title.posterAspect.map { min(max($0, 0.5), 1.5) } ?? (square ? 1 : 2 / 3),
                         icon: title.kind == .book ? (square ? .audio : .bookmark) : title.kind == .series ? .stack : .video, slot: nil)
                    .frame(width: (square ? 150 : 120) * SymairaMetrics.platformScale)
                    .accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                TitleLogo(path: title.logo, name: title.name)
                // Films and series name kind and genres (TV app); books their formats and authors.
                Text(title.kind == .book ? subtitle ?? "" : TitleFormat.genreLine(detail)).symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
                // Play and download stack at accessibility sizes, so neither label is cut (#99);
                // otherwise what does not fit beside them goes below: "Play Again", "Download" and
                // "Trailer" are wider than an iPhone in German.
                let actionLayout = dynamicTypeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: SymairaSpacing.small))
                    : AnyLayout(WrappingRow(spacing: SymairaSpacing.medium))
                actionLayout { actions }
                overviewWithMore(detail)
                factsLine(detail)
            }
        }
    }

    @State private var overviewExpanded = false

    @ViewBuilder private func overviewWithMore(_ detail: TitleDetail) -> some View {
        if let overview = detail.title.overview, !overview.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                Text(overview)
                    .symairaText(.body)
                    .foregroundStyle(SymairaTokens.ink2)
                    .lineLimit(overviewExpanded ? nil : 4)
                    .frame(maxWidth: 640 * SymairaMetrics.platformScale, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
                if overview.count > 220 {
                    Button(overviewExpanded ? L("Less") : L("More")) { withAnimation { overviewExpanded.toggle() } }
                        .buttonStyle(.plain)
                        .symairaText(.bodyEmphasized)
                        .foregroundStyle(SymairaTokens.selected)
                }
            }
        }
    }

    #endif

    /// Year, length, every review score as a small mark, the age, picture quality, subtitles
    /// (TV app's facts row). The scores sit here instead of in a section further down, so they
    /// show as soon as the page opens (TestFlight feedback ALDH6x2a1bkDgphfWT6n35A,
    /// APJBQ8xoiUg4pinZ3N1G4-s).
    @ViewBuilder private func factsLine(_ detail: TitleDetail) -> some View {
        let file = mainFile ?? detail.files.first
        let scores = detail.facts?.scores ?? []
        // A book names its year in the line above already (TestFlight feedback AAbw-386GYbnxD3rzScEylg).
        let texts = [detail.title.kind == .book ? nil : detail.title.year.map(String.init),
                     detail.title.kind == .movie ? file?.duration.map(Format.duration) : nil].compactMap { $0 }
        let badges = [detail.age.map { String(format: L("from age %d"), $0) }, TitleFormat.quality(file),
                      (file?.streams.contains(where: \.isTextSubtitle) ?? false) ? L("Subtitles") : nil].compactMap { $0 }
        if !texts.isEmpty || !scores.isEmpty || !badges.isEmpty {
            let text = Text(texts.joined(separator: " · ")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            // Wraps in the last variant, which is taken when nothing fits (#64); the others keep
            // their ideal size, which is one row.
            let badgeRow = WrappingRow(spacing: SymairaSpacing.small) { ForEach(badges, id: \.self) { StateBadge($0, tone: .neutral) } }
            ViewThatFits(in: .horizontal) {
                HStack(spacing: SymairaSpacing.small) {
                    if !texts.isEmpty { text }
                    if !scores.isEmpty { ScoreMarks(scores: scores) }
                    badgeRow
                }
                .fixedSize()
                VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                    HStack(spacing: SymairaSpacing.small) {
                        if !texts.isEmpty { text }
                        if !scores.isEmpty { ScoreMarks(scores: scores) }
                    }
                    badgeRow
                }
                .fixedSize()
                VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                    if !texts.isEmpty { text }
                    if !scores.isEmpty { ScoreMarks(scores: scores) }
                    badgeRow
                }
            }
        }
    }

    @ViewBuilder private var actions: some View {
        if let file = mainFile {
            Button(playLabel(file)) { play(file) }
                .symairaButtonStyle(.primary)
                .shortcut(.defaultAction)
                .focused($playFocused)
                #if os(tvOS)
                .task(id: file.id) { playFocused = true }
                #endif
            #if !os(tvOS)
            // Films: the file to take along (R31); series download per episode and season below.
            if let detail, detail.title.kind == .movie, detail.files.count == 1 {
                VideoDownloadButton(detail: detail, file: file)
            }
            #endif
        }
        // Right next to Play, so it shows when the page opens (D105).
        if let detail {
            TrailerButton(kind: detail.title.kind, name: detail.title.name, year: detail.title.year,
                          wikidataId: detail.title.wikidataId, known: detail.facts?.trailer)
                .id(detail.title.id)
        }
    }

    @ViewBuilder private func overview(_ detail: TitleDetail) -> some View {
        if let overview = detail.title.overview, !overview.isEmpty {
            Text(overview)
                .symairaText(.body)
                .foregroundStyle(SymairaTokens.ink2)
                .lineLimit(forDevice(tv: 4, other: nil))
                .frame(maxWidth: 560 * SymairaMetrics.platformScale, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    @ViewBuilder private func content(_ detail: TitleDetail) -> some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.large) {
            // Older servers send no marks; then the row stays away.
            if detail.onWatchlist != nil {
                MarksRow(detail: detail).id(detail.title.id)
            }
            // What the other profiles of this server saw and rated (#1, D101); absent for guests,
            // from older servers and where nobody shares.
            if let household = detail.household, !household.isEmpty {
                HouseholdSection(views: household)
            }
            // Fetched only to watch it (D108): keep it or remove it now.
            if let wish = detail.watchNowId, model.canWatchNow {
                WatchNowKeepCard(wantedId: wish) { removed in
                    if removed { model.openTitle = nil }
                    model.reload()
                }
                .id(wish)
            }
            if detail.files.isEmpty {
                SymairaPageEmpty(icon: .video, title: L("No File to Play"), message: L("This title has no playable file on the server right now."))
            } else if detail.title.kind == .book {
                BookFormatsSection(detail: detail)
                if model.isDemo, let credit = DemoCatalog.credit(titleId: detail.title.id) { DemoCreditRow(credit: credit) }
                if let qid = detail.title.wikidataId,
                   let wish = detail.wishFormats?.filter({ model.shows($0.format) }),
                   !wish.isEmpty {
                    VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                        Text(L("MORE FORMATS")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                        WrappingRow(spacing: SymairaSpacing.small) {
                            ForEach(wish, id: \.format) { format in FormatWishButton(book: .wikidata(qid), format: format) }
                        }
                    }
                }
            } else if detail.title.kind == .series {
                EpisodeList(detail: detail, play: play)
                if let id = detail.title.tvmazeId, model.me?.permissions.has(.requestSeries) == true {
                    let missing = EpisodeList.missing(detail)
                    if !missing.isEmpty {
                        SeriesWishOptions(tvmazeId: id, known: missing.map {
                            SeriesEpisodeChoice(season: $0.season, number: $0.number, name: $0.name)
                        })
                    }
                }
            } else if model.isDemo, let credit = DemoCatalog.credit(titleId: detail.title.id) {
                DemoCreditRow(credit: credit)
            } else if detail.files.count > 1 {
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    Text(L("VERSIONS")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                    ForEach(detail.files) { file in
                        FileRow(label: Format.fileLabel(file), progress: detail.progress(for: file), play: { play(file) }, download: (detail, file))
                    }
                }
            }
        }
    }

    private var detail: TitleDetail? { if case let .loaded(d) = state { d } else { nil } }

    private var heading: String { detail?.title.name ?? " " }

    private var subtitle: String? {
        guard let detail else { return nil }
        var parts = [Format.kindAndYear(detail.title.kind, detail.title.year)]
        // A book names its formats: an audiobook is no "Buch" (D64).
        if detail.title.kind == .book, let formats = detail.formats, !formats.isEmpty {
            let names = [BookFormat.ebook, .audiobook].filter { f in formats.contains { $0.format == f } }
                .map { $0 == .ebook ? L("E-Book") : L("Audiobook") }.joined(separator: ", ")
            parts[0] = detail.title.year.map { "\(names) · \($0)" } ?? names
        }
        // Wikidata's names are whole ("J. R. R. Tolkien"); the files often carry only the surname.
        let authors = detail.facts.map { $0.writtenBy.map(\.name) }.flatMap { $0.isEmpty ? nil : $0 } ?? detail.title.authors ?? []
        if !authors.isEmpty { parts.append(authors.joined(separator: ", ")) }
        if let age = detail.age { parts.append(String(format: L("from age %d"), age)) }
        if let duration = detail.files.first?.duration, detail.title.kind == .movie { parts.append(Format.duration(duration)) }
        return parts.joined(separator: " · ")
    }

    /// Movies: the first file; series: the episode the server says is next, from older servers
    /// the one to continue, else the first one.
    private var mainFile: MediaFile? { detail.flatMap(Self.mainFile) }

    static func mainFile(_ detail: TitleDetail) -> MediaFile? {
        guard !detail.files.isEmpty, detail.title.kind != .book else { return nil }
        if detail.title.kind == .movie { return detail.files.first }
        if let next = detail.files.first(where: { $0.id == detail.upNext }) { return next }
        let started = detail.files.first { file in
            detail.progress(for: file).map { !$0.watched && $0.position > 0 } ?? false
        }
        return started ?? EpisodeList.ordered(detail).first?.file
    }

    private func playLabel(_ file: MediaFile) -> String { detail.map { Self.playLabel($0, file) } ?? L("Play") }

    static func playLabel(_ detail: TitleDetail, _ file: MediaFile) -> String {
        let progress = detail.progress(for: file)
        let started = progress.map { !$0.watched && $0.position >= 10 } ?? false
        // A series names the episode: which one is next is what people come for.
        if let episode = detail.episodes.first(where: { $0.id == file.episodeId }), progress?.watched != true,
           let name = Format.episode(season: episode.season, number: episode.number, name: nil) {
            return String(format: started ? L("Resume %@") : L("Play %@"), name)
        }
        if let progress, started {
            return String(format: L("Resume at %@"), Format.time(progress.position))
        }
        // Seen here before: play it again (TestFlight feedback AO_exM8RmSwZXl3K7kuTlt0).
        let seenHere = detail.title.kind == .movie && detail.watchedSources?.contains(HistorySource.local) == true
        return progress?.watched == true || seenHere ? L("Play Again") : L("Play")
    }

    private func play(_ file: MediaFile) {
        model.playing = PlayRequest(titleId: titleId, fileId: file.id, profileIds: model.watchingProfileIds)
    }

    private func load() async {
        if detail == nil { state = .loading }
        do {
            state = .loaded(try await model.call { [titleId] in try await $0.title(id: titleId) })
        } catch {
            state = model.afterFailure(state, error)
        }
    }
}

/// Name, author and license of a demo clip (CC BY), with a link to the license.
struct DemoCreditRow: View {
    let credit: DemoCredit

    var body: some View {
        HStack(spacing: SymairaSpacing.small) {
            Text(credit.publicDomain ? String(format: L("%@ · %@"), credit.work, credit.author)
                 : String(format: L("Demo clip of %@ · © %@"), credit.work, credit.author))
                .symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
            Link(credit.license, destination: credit.licenseURL).symairaText(.caption)
        }
    }
}

struct EpisodeList: View {
    let detail: TitleDetail
    let play: (MediaFile) -> Void
    @Environment(AppModel.self) private var model

    /// Scroll id of an episode's row ("Go to Episode").
    static func rowId(_ episode: Int) -> String { "episode-\(episode)" }

    struct Entry: Identifiable {
        var episode: Episode?
        var file: MediaFile
        var id: Int { file.id }
    }

    static func ordered(_ detail: TitleDetail) -> [Entry] {
        let episodes = Dictionary(uniqueKeysWithValues: detail.episodes.map { ($0.id, $0) })
        return detail.files
            .map { Entry(episode: $0.episodeId.flatMap { episodes[$0] }, file: $0) }
            .sorted { ($0.episode?.season ?? .max, $0.episode?.number ?? .max) < ($1.episode?.season ?? .max, $1.episode?.number ?? .max) }
    }

    /// Episodes the server knows but has no file for.
    static func missing(_ detail: TitleDetail) -> [Episode] {
        let present = Set(detail.files.compactMap(\.episodeId))
        return detail.episodes.filter { !present.contains($0.id) }
    }

    /// A season's rows in episode order: files to play and episodes still missing on the server
    /// (TestFlight feedback AGRPDvk3fHUQNeyPoMpAPR8).
    enum Row: Identifiable {
        case file(Entry)
        case missing(Episode)

        var id: String {
            switch self {
            case let .file(entry): "file-\(entry.file.id)"
            case let .missing(episode): "episode-\(episode.id)"
            }
        }

        var number: Int {
            switch self {
            case let .file(entry): entry.episode?.number ?? .max
            case let .missing(episode): episode.number
            }
        }
    }

    /// Seasons with a file or a missing episode.
    static func seasons(_ detail: TitleDetail) -> [Int] {
        Array(Set(ordered(detail).compactMap { $0.episode?.season } + missing(detail).map(\.season))).sorted()
    }

    static func rows(_ detail: TitleDetail, season: Int) -> [Row] {
        let rows = ordered(detail).filter { $0.episode?.season == season }.map(Row.file)
            + missing(detail).filter { $0.season == season }.map(Row.missing)
        // Stable: versions of one episode keep their order.
        return rows.enumerated().sorted { ($0.element.number, $0.offset) < ($1.element.number, $1.offset) }.map(\.element)
    }

    var body: some View {
        let entries = Self.ordered(detail)
        let seasons = Self.seasons(detail)
        // Only accounts that may request series get the button; the mark shows for everyone.
        let requestId = model.me?.permissions.has(.requestSeries) == true ? detail.title.tvmazeId : nil
        VStack(alignment: .leading, spacing: SymairaSpacing.large) {
            ForEach(seasons, id: \.self) { season in
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    HStack(spacing: SymairaSpacing.medium) {
                        Text(String(format: L("SEASON %d"), season)).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                        #if !os(tvOS)
                        Spacer()
                        SeasonDownloadButton(detail: detail, files: entries.filter { $0.episode?.season == season }.map(\.file))
                        #endif
                    }
                    ForEach(Self.rows(detail, season: season)) { row in
                        switch row {
                        case let .file(entry):
                            FileRow(label: Format.episode(season: entry.episode?.season, number: entry.episode?.number, name: entry.episode?.name) ?? Format.fileLabel(entry.file),
                                    progress: detail.progress(for: entry.file), play: { play(entry.file) },
                                    highlighted: entry.episode != nil && entry.episode?.id == model.openEpisode, download: (detail, entry.file),
                                    score: entry.episode?.score)
                                .id(Self.rowId(entry.episode?.id ?? -entry.file.id))
                            if let wish = entry.episode?.watchNowId, model.canWatchEpisodesNow {
                                WatchNowKeepCard(wantedId: wish, episode: true) { _ in model.reload() }.id(wish)
                            }
                        case let .missing(episode):
                            MissingEpisodeRow(episode: episode, tvmazeId: requestId, highlighted: episode.id == model.openEpisode)
                                .id(Self.rowId(episode.id))
                        }
                    }
                }
            }
            let loose = entries.filter { $0.episode == nil }
            if !loose.isEmpty {
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    Text(L("OTHER FILES")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                    ForEach(loose) { entry in
                        FileRow(label: Format.fileLabel(entry.file), progress: detail.progress(for: entry.file), play: { play(entry.file) },
                                download: (detail, entry.file))
                    }
                }
            }
        }
    }
}

/// Text beside its badges and buttons. At accessibility text sizes the text stands above them:
/// badges and buttons keep their width, so beside them the text column shrinks to letters (#50).
struct TextActionRow<Content: View, Actions: View>: View {
    var alignment: VerticalAlignment = .center
    var spacing: CGFloat? = SymairaSpacing.medium
    var minimumGap: CGFloat? = nil
    @ViewBuilder let text: Content
    @ViewBuilder let actions: Actions
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                text
                WrappingRow(spacing: SymairaSpacing.medium) { actions }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            HStack(alignment: alignment, spacing: spacing) {
                text
                Spacer(minLength: minimumGap)
                actions
            }
        }
    }
}

/// A state as a badge that wraps at accessibility text sizes: `SymairaBadge` keeps one line, so a
/// long state would be wider than its card there (#50).
struct StateBadge: View {
    let text: String
    let tone: SymairaTone
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.colorScheme) private var colorScheme

    init(_ text: String, tone: SymairaTone) {
        self.text = text
        self.tone = tone
    }

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            let color = tone.foreground(for: colorScheme)
            Text(text)
                .font(SymairaTypography.label)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, SymairaSpacing.small)
                .padding(.vertical, SymairaSpacing.xSmall)
                .foregroundStyle(color)
                .background(color.opacity(0.15), in: RoundedRectangle(cornerRadius: SymairaRadius.control, style: .continuous))
        } else {
            SymairaBadge(text, tone: tone)
        }
    }
}

struct FileRow: View {
    let label: String
    let progress: WatchProgress?
    let play: () -> Void
    /// The episode a long press went to.
    var highlighted = false
    /// Title and file for the download control (R31); none on the TV.
    var download: (detail: TitleDetail, file: MediaFile)?
    /// The episode's TVmaze score, shown with the same mark as the title's.
    var score: Double?
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        // The score goes below the name too, so the name keeps the row's width (#50).
        let nameLayout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: SymairaSpacing.xSmall))
            : AnyLayout(HStackLayout(spacing: SymairaSpacing.small))
        TextActionRow {
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                nameLayout {
                    Text(label).symairaText(.body)
                    if let score { ScoreMark(score: Score(source: "tvmaze", value: String(format: "%.1f/10", score))) }
                }
                if let progress, progress.watched {
                    SymairaStatusLabel(L("Watched"), tone: .positive)
                } else if let progress, let duration = progress.duration, duration > 0, progress.position > 0 {
                    ProgressView(value: min(progress.position / duration, 1))
                        .tint(SymairaTokens.selected)
                        .frame(maxWidth: 240 * SymairaMetrics.platformScale)
                        .accessibilityLabel(String(format: L("%d percent watched"), Int(progress.position / duration * 100)))
                }
            }
        } actions: {
            // Symbols instead of words that the iPhone cut to "Abspi…" (TestFlight feedback
            // AGRPDvk3fHUQNeyPoMpAPR8); the words stay as accessibility labels.
            #if !os(tvOS)
            // gui-review: allow ICON-2 the Label's title is the accessibility label
            if let download { VideoDownloadButton(detail: download.detail, file: download.file).labelStyle(.iconOnly) }
            #endif
            Button(action: play) {
                Label { Text(L("Play")) } icon: { Image(symairaIcon: .play) }
            }
            // gui-review: allow ICON-2 the Label's title is the accessibility label
            .labelStyle(.iconOnly)
            .quietButtonStyle()
        }
        .padding(SymairaSpacing.medium)
        .symairaCard()
        .overlay {
            RoundedRectangle(cornerRadius: SymairaRadius.card, style: .continuous)
                .stroke(SymairaTokens.selected, lineWidth: highlighted ? 2 : 0)
        }
        .contextMenu {
            Button(L("Play"), action: play)
            if let file = download?.file, model.canMarkWatched {
                WatchedMenuItem(fileId: file.id, watched: progress?.watched == true)
            }
        }
    }
}

/// An episode the server has no file for: marked as such and, for accounts that may request
/// series, watched right away (D108) or requested onto the server with one press (TestFlight
/// feedback AGRPDvk3fHUQNeyPoMpAPR8).
struct MissingEpisodeRow: View {
    let episode: Episode
    /// The series' TVmaze id when the account may request it; `nil` hides the button.
    let tvmazeId: Int?
    var highlighted = false
    @Environment(AppModel.self) private var model
    @State private var working = false
    @State private var requested = false
    @State private var watching = false
    @State private var failure: String?

    var body: some View {
        // Without a button the remote still has to reach the row (D88).
        if let tvmazeId {
            row
            if watching {
                WatchNowSection(target: .episode(tvmazeId: tvmazeId, season: episode.season, number: episode.number),
                                pressed: true, ended: { watching = false })
            }
        } else {
            row.tvFocusStop()
        }
    }

    private static var today: String { Date.now.formatted(.iso8601.year().month().day()) }

    private var row: some View {
        TextActionRow {
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                Text(Format.episode(season: episode.season, number: episode.number, name: episode.name) ?? String(episode.number))
                    .symairaText(.body)
                    .foregroundStyle(SymairaTokens.ink2)
                SymairaStatusLabel(requested ? L("Requested") : L("Not on the Server"), tone: requested ? .informative : .neutral)
                if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
            }
        } actions: {
            if let tvmazeId {
                // Both stay after a press: a button that vanished or turned disabled would throw
                // the remote's focus back to the top of the page (D88).
                if model.canWatchEpisodesNow, episode.aired(by: Self.today) {
                    Button { watching = true } label: {
                        Label { Text(L("Watch Now")) } icon: { Image(symairaIcon: .play) }
                    }
                    // gui-review: allow ICON-2 the Label's title is the accessibility label
                    .labelStyle(.iconOnly)
                    .quietButtonStyle()
                    #if !os(tvOS)
                    .disabled(watching)
                    #endif
                }
                Button {
                    guard !working, !requested else { return }
                    Task { await request(tvmazeId) }
                } label: {
                    Label { Text(requested ? L("Requested") : L("Load onto the Server")) }
                        icon: { Image(symairaIcon: requested ? .confirm : .server) }
                }
                // gui-review: allow ICON-2 the Label's title is the accessibility label
                .labelStyle(.iconOnly)
                .quietButtonStyle()
                #if !os(tvOS)
                .disabled(working || requested)
                #endif
                .accessibilityHint(requested ? "" : L("Requests the episode so the server fetches it."))
            }
        }
        .padding(SymairaSpacing.medium)
        .symairaCard()
        .overlay {
            RoundedRectangle(cornerRadius: SymairaRadius.card, style: .continuous)
                .stroke(SymairaTokens.selected, lineWidth: highlighted ? 2 : 0)
        }
    }

    private func request(_ tvmazeId: Int) async {
        working = true
        defer { working = false }
        failure = nil
        do {
            _ = try await model.call { [episode] in
                try await $0.requestEpisode(tvmazeId: tvmazeId, season: episode.season, episode: episode.number)
            }
            requested = true
            model.wished()
        } catch let APIError.server(_, code, _) where code == "already_wanted" || code == "already_requested" {
            requested = true
        } catch {
            failure = model.message(for: error)
        }
    }
}

// MARK: - Formatting

enum Format {
    static func time(_ seconds: Double) -> String {
        let total = Int(seconds.rounded(.down))
        let (h, m, s) = (total / 3600, total % 3600 / 60, total % 60)
        return h > 0 ? String(format: "%d:%02d:%02d", h, m, s) : String(format: "%d:%02d", m, s)
    }

    static func duration(_ seconds: Double) -> String {
        if seconds < 59.5 { return String(format: L("%d s"), Int(seconds.rounded())) }
        let minutes = Int((seconds / 60).rounded())
        return minutes >= 60 ? String(format: L("%d h %d min"), minutes / 60, minutes % 60) : String(format: L("%d min"), minutes)
    }

    static func kindAndYear(_ kind: TitleKind, _ year: Int?) -> String {
        let name = switch kind {
        case .movie: L("Movie")
        // One title: "Serie"; the filter's "Series" stays plural.
        case .series: L("TV Show")
        case .book: L("Book")
        }
        return year.map { "\(name) · \($0)" } ?? name
    }

    /// Kind and year; books name their formats instead of the kind (D64).
    static func summary(_ title: TitleSummary) -> String {
        guard title.kind == .book, let formats = title.formats, !formats.isEmpty else { return kindAndYear(title.kind, title.year) }
        let names = [BookFormat.ebook, .audiobook].filter(title.has).map { $0 == .ebook ? L("E-Book") : L("Audiobook") }
        return ([title.year.map(String.init)].compactMap { $0 } + names).joined(separator: " · ")
    }

    static func icon(_ title: TitleSummary) -> SymairaIcon {
        switch title.kind {
        case .movie: .video
        case .series: .stack
        case .book: title.has(.ebook) ? .bookmark : .audio
        }
    }

    static func episode(season: Int?, number: Int?, name: String?) -> String? {
        guard let season, let number else { return name }
        let code = String(format: L("S%dE%d"), season, number)
        return name.map { "\(code) · \($0)" } ?? code
    }

    static func fileLabel(_ file: MediaFile) -> String {
        let video = file.streams.first { $0.kind == "video" }
        let size = video.flatMap { v in v.height.map { "\($0)p" } }
        return [file.container.uppercased(), size, file.duration.map(duration)].compactMap { $0 }.joined(separator: " · ")
    }

    static func bookFormat(_ format: BookFormat) -> String {
        format == .ebook ? L("E-Book") : L("Audiobook")
    }

    /// Why a format cannot be requested (D64).
    static func wishStatus(_ status: String) -> String {
        switch status {
        case "present": L("Here")
        case "wanted": L("Wished")
        default: L("Requested")
        }
    }

    /// Kind and year of a wish; book wishes name their format.
    static func wishMeta(_ title: WishTitle) -> String {
        if let scope = title.scope {
            let season = String(format: "S%02d", scope.season)
            return kindAndYear(title.kind, title.year) + " · " + season + (scope.episode.map { String(format: "E%02d", $0) } ?? "")
        }
        guard title.kind == .book, let format = title.format else { return kindAndYear(title.kind, title.year) }
        return ([bookFormat(format)] + [title.year.map(String.init)].compactMap { $0 }).joined(separator: " · ")
    }

    static func requestState(_ state: String) -> (text: String, tone: SymairaTone) {
        switch state {
        case "proposed": (L("Waiting for approval"), .informative)
        case "executed": (L("Accepted"), .positive)
        case "rejected": (L("Declined"), .neutral)
        case "failed": (L("Failed"), .critical)
        default: (state, .neutral)
        }
    }
}
