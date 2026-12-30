import SwiftUI
import SymairaTheme
import SymmediaKit

// History, watchlist, stars and "What shall we watch tonight?" (M4 phase 5, R16, R17).

// MARK: - Stars and watchlist on the title page

struct MarksRow: View {
    let titleId: Int
    /// "Seen elsewhere" is watch history (R16); reading progress covers books.
    let watchable: Bool
    /// Halves where the server takes them (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA).
    let step: Double
    private let name: String
    /// None from servers before D129.
    private let review: Review?
    /// What the server says, at first and whenever the page loads again.
    private let loaded: Marks
    @Environment(AppModel.self) private var model
    @State private var marks: Marks
    @State private var failure: String?

    private struct Marks: Equatable {
        var stars: Double?
        var listed: Bool
        var elsewhere: Bool
        /// When the profile last saw it and where; nil when unseen or from an older server.
        var seenAt: Int?
        var sources: [String]
    }

    init(detail: TitleDetail) {
        titleId = detail.title.id
        watchable = detail.title.kind != .book
        step = detail.starStep == 0.5 ? 0.5 : 1
        name = detail.title.name
        review = detail.review
        loaded = Marks(stars: detail.myRating, listed: detail.onWatchlist ?? false, elsewhere: detail.seenElsewhere ?? false,
                       seenAt: detail.lastWatchedAt, sources: detail.watchedSources ?? [])
        _marks = State(initialValue: loaded)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            // Side by side when there is room, else the watchlist button goes below (iPhone).
            ViewThatFits(in: .horizontal) {
                HStack(spacing: SymairaSpacing.medium) {
                    starRow
                    Spacer(minLength: 0)
                    elsewhereButton.fixedSize()
                    listButton.fixedSize()
                }
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    starRow
                    HStack(spacing: SymairaSpacing.small) {
                        listButton
                        elsewhereButton
                    }
                }
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    starRow
                    listButton
                    elsewhereButton
                }
            }
            if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
            if let review { ReviewSection(titleId: titleId, name: name, step: step, loaded: review) }
        }
        .onChange(of: loaded) { _, now in marks = now }
    }

    private var starRow: some View {
        StarRating(value: marks.stars, step: step) { next in Task { await rate(next) } }
    }

    private var listButton: some View {
        Button { Task { await toggleList() } } label: {
            Label { Text(marks.listed ? L("On the Watchlist") : L("Add to Watchlist")) } icon: { Image(symairaIcon: .bookmark) }
        }
        .quietButtonStyle()
        .accessibilityAddTraits(marks.listed ? .isSelected : [])
    }

    /// For services without a fetchable history (Disney+, cinema): counts as seen (R16). Once the
    /// profile saw the title here or at a provider, the date takes the button's place (TestFlight
    /// feedback AO_exM8RmSwZXl3K7kuTlt0); a hand-made mark keeps its button to undo it.
    @ViewBuilder private var elsewhereButton: some View {
        if watchable, let seenAt = marks.seenAt, marks.sources.contains(where: { $0 != HistorySource.manual }) {
            SymairaStatusLabel(Format.seenLine(at: seenAt, sources: marks.sources), tone: .positive)
        } else if watchable {
            Button { Task { await toggleElsewhere() } } label: {
                Label {
                    Text(marks.elsewhere ? marks.seenAt.map { String(format: L("Seen Elsewhere on %@"), Format.dateTime($0)) } ?? L("Seen Elsewhere")
                                   : L("Mark as Seen Elsewhere"))
                } icon: { Image(symairaIcon: .confirm) }
            }
            .quietButtonStyle()
            .accessibilityAddTraits(marks.elsewhere ? .isSelected : [])
            .accessibilityHint(L("For services without a fetchable history, such as Disney+ or the cinema."))
            .help(L("For services without a fetchable history, such as Disney+ or the cinema."))
        }
    }

    private func toggleElsewhere() async {
        let next = !marks.elsewhere
        do {
            if next {
                _ = try await model.call { [titleId] in try await $0.markSeen(titleId: titleId, kind: nil, wikidataId: nil, tvmazeId: nil) }
            } else {
                try await model.call { [titleId] in try await $0.unmarkSeen(titleId: titleId) }
            }
            marks.elsewhere = next
            if next {
                if marks.seenAt == nil { marks.seenAt = Int(Date().timeIntervalSince1970) }
                marks.sources.append(HistorySource.manual)
            } else {
                marks.sources.removeAll { $0 == HistorySource.manual }
                if marks.sources.isEmpty { marks.seenAt = nil }
            }
        } catch {
            failure = model.message(for: error)
        }
    }

    private func rate(_ next: Double?) async {
        do {
            try await model.call { [titleId] in try await $0.setStars(titleId: titleId, stars: next) }
            marks.stars = next
        } catch {
            failure = model.message(for: error)
        }
    }

    private func toggleList() async {
        let next = !marks.listed
        do {
            try await model.call { [titleId] in try await $0.setWatchlist(titleId: titleId, listed: next) }
            marks.listed = next
        } catch {
            failure = model.message(for: error)
        }
    }
}

/// The profile's rating as stars filled as far as it goes, halves included (TestFlight feedback
/// AGhj9WxFsw0i-28WPFZnaWA): on iPhone, iPad and Mac the left half of a star gives a half, the
/// right half a whole one; on the TV pressing a star again takes half a star off. Choosing the
/// current rating again removes it. VoiceOver adjusts the whole row in steps.
struct StarRating: View {
    let value: Double?
    /// 0.5, or 1 for servers before half stars.
    let step: Double
    /// What the stars are for, for VoiceOver.
    var label = L("Your rating")
    let choose: (Double?) -> Void

    /// Grows with the text (A11Y-4), at most to twice its size so five stars still fit an
    /// iPhone row at the largest accessibility size.
    @ScaledMetric(relativeTo: .body) private var scaledSize: CGFloat = 26 * SymairaMetrics.platformScale
    private var size: CGFloat { min(scaledSize, 52 * SymairaMetrics.platformScale) }

    var body: some View {
        HStack(spacing: forDevice(tv: SymairaSpacing.small, other: SymairaSpacing.xSmall)) {
            ForEach(1...5, id: \.self) { n in star(n) }
        }
        #if !os(tvOS)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label)
        .accessibilityValue(value.map(Format.stars) ?? L("Not rated"))
        .accessibilityAdjustableAction { direction in
            let current = value ?? 0
            switch direction {
            case .increment: choose(min(current + step, 5))
            case .decrement: choose(current - step >= step ? current - step : nil)
            @unknown default: break
            }
        }
        #else
        .accessibilityElement(children: .contain)
        .accessibilityLabel(label)
        #endif
    }

    /// How much of star `n` is filled: 0, 0.5 or 1.
    static func fill(_ n: Int, value: Double?) -> Double {
        min(max((value ?? 0) - Double(n - 1), 0), 1)
    }

    /// The value a choice of `target` gives: the current one again clears the rating.
    func next(_ target: Double) -> Double? { target == value ? nil : target }

    @ViewBuilder private func star(_ n: Int) -> some View {
        let fill = Self.fill(n, value: value)
        let shape = RatingStarView(fill: fill)
            .frame(width: size, height: size)
        #if os(tvOS)
        // The remote has no halves: a star sets its whole value, pressing it again goes half a
        // star down, then the rating goes.
        Button { choose(tvNext(n)) } label: { shape }
            .buttonStyle(TVIconButtonStyle(on: fill > 0))
            .accessibilityLabel(Format.stars(Double(n)))
            .accessibilityValue(value.map(Format.stars) ?? L("Not rated"))
        #else
        shape
            .foregroundStyle(fill > 0 ? SymairaTokens.selected : SymairaTokens.ink3)
            .overlay {
                HStack(spacing: 0) {
                    half(step == 0.5 ? Double(n) - 0.5 : Double(n))
                    half(Double(n))
                }
            }
        #endif
    }

    #if os(tvOS)
    private func tvNext(_ n: Int) -> Double? {
        let whole = Double(n)
        if value == whole { return step == 0.5 ? whole - 0.5 : nil }
        if value == whole - 0.5 { return nil }
        return whole
    }
    #else
    private func half(_ target: Double) -> some View {
        Button { choose(next(target)) } label: {
            Color.clear.contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(target == value ? L("Tap again to remove the rating") : Format.stars(target))
    }
    #endif
}

/// One star, filled from the left as far as `fill` goes, with the outline of the Symaira star.
/// ponytail: SymairaIcon has only the outlined `favorite`, so the filled and half star are drawn
/// here from its geometry; once CoreKit ships them, use Image(symairaIcon:) instead.
struct RatingStarView: View {
    let fill: Double

    var body: some View {
        GeometryReader { geo in
            let side = min(geo.size.width, geo.size.height)
            ZStack {
                RatingStarShape()
                    .fill(.foreground)
                    .mask(alignment: .leading) {
                        Rectangle().frame(width: geo.size.width * fill)
                    }
                RatingStarShape()
                    .stroke(.foreground, style: StrokeStyle(lineWidth: side / 12, lineCap: .round, lineJoin: .round))
            }
        }
        .accessibilityHidden(true)
    }
}

/// The outline of SymairaIcon `favorite` (24 by 24 box), scaled into the frame.
struct RatingStarShape: Shape {
    func path(in rect: CGRect) -> Path {
        let scale = min(rect.width, rect.height) / 24
        let origin = CGPoint(x: rect.midX - 12 * scale, y: rect.midY - 12 * scale)
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: origin.x + x * scale, y: origin.y + y * scale) }
        var path = Path()
        path.move(to: p(11.1, 3.9))
        path.addCurve(to: p(12, 3.336), control1: p(11.267, 3.555), control2: p(11.617, 3.336))
        path.addCurve(to: p(12.9, 3.9), control1: p(12.383, 3.336), control2: p(12.733, 3.555))
        path.addLine(to: p(15, 8.2))
        path.addLine(to: p(19.7, 8.9))
        path.addCurve(to: p(20.535, 9.561), control1: p(20.082, 8.942), control2: p(20.407, 9.199))
        path.addCurve(to: p(20.3, 10.6), control1: p(20.663, 9.924), control2: p(20.571, 10.328))
        path.addLine(to: p(16.9, 13.9))
        path.addLine(to: p(17.7, 18.6))
        path.addCurve(to: p(17.265, 19.572), control1: p(17.754, 18.981), control2: p(17.584, 19.358))
        path.addCurve(to: p(16.2, 19.6), control1: p(16.945, 19.785), control2: p(16.531, 19.796))
        path.addLine(to: p(12, 17.4))
        path.addLine(to: p(7.8, 19.6))
        path.addCurve(to: p(6.735, 19.572), control1: p(7.469, 19.796), control2: p(7.055, 19.785))
        path.addCurve(to: p(6.3, 18.6), control1: p(6.416, 19.358), control2: p(6.246, 18.981))
        path.addLine(to: p(7.1, 13.9))
        path.addLine(to: p(3.7, 10.6))
        path.addCurve(to: p(3.465, 9.561), control1: p(3.429, 10.328), control2: p(3.337, 9.924))
        path.addCurve(to: p(4.3, 8.9), control1: p(3.593, 9.199), control2: p(3.918, 8.942))
        path.addLine(to: p(9, 8.2))
        path.closeSubpath()
        return path
    }
}

/// Asked after a film ended (TestFlight feedback ABuvXg2LO2gxm1MbIdKkQBM): stars for it and,
/// with the delete right, one tap to free its space on the server. The files go to the server's
/// trash (ADR 0004); history and rating stay.
struct RatingSheet: View {
    let prompt: AppModel.RatingPrompt
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var rating: Double?
    @State private var working = false
    @State private var removed = false
    @State private var failure: String?
    #if os(tvOS)
    @FocusState private var doneFocused: Bool
    #endif

    init(prompt: AppModel.RatingPrompt) {
        self.prompt = prompt
        _rating = State(initialValue: prompt.rating)
    }

    #if os(tvOS)
    /// The navigation bar of a TV sheet cut the title off; it stands in the page, "Done" below.
    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
            Text(prompt.name).symairaText(.title).fixedSize(horizontal: false, vertical: true)
            questions
            Button(L("Done")) { dismiss() }.quietButtonStyle().focused($doneFocused)
        }
        .padding(SymairaSpacing.xLarge)
        .frame(width: 900, alignment: .leading)
        // The button is gone once the film is: on the first star, where the focus went, the next
        // press would have changed the rating.
        .onChange(of: removed) { _, _ in doneFocused = true }
    }
    #else
    var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                questions
                Spacer(minLength: 0)
            }
            .padding(SymairaSpacing.xLarge)
            .frame(maxWidth: .infinity, alignment: .topLeading)
            .background(SymairaTokens.canvas)
            .navigationTitle(prompt.name)
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button(L("Done")) { dismiss() } }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, idealWidth: 460, minHeight: 280)
        #elseif os(iOS)
        .presentationDetents([.medium, .large])
        #endif
    }
    #endif

    @ViewBuilder private var questions: some View {
        Text(L("How did you like the film?")).symairaText(.heading).accessibilityAddTraits(.isHeader)
        StarRating(value: rating, step: prompt.step) { next in Task { await rate(next) } }
        if let review = prompt.review {
            ReviewSection(titleId: prompt.titleId, name: prompt.name, step: prompt.step, loaded: review, showsReview: false)
        }
        if model.canDelete { removal }
        if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
    }

    @ViewBuilder private var removal: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            if removed {
                SymairaStatusLabel(L("Removed from the server"), tone: .positive)
            } else {
                Button(working ? L("Removing…") : L("Remove from Server")) { Task { await remove() } }
                    .quietButtonStyle()
                    .disabled(working)
            }
            Text(L("The files go to the server's trash. The title stays in your history with your rating."))
                .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func rate(_ next: Double?) async {
        do {
            try await model.call { [titleId = prompt.titleId] in try await $0.setStars(titleId: titleId, stars: next) }
            rating = next
            model.reload()
        } catch {
            failure = model.message(for: error)
        }
    }

    /// One tap, as asked for: the trash on the server is the way back.
    private func remove() async {
        working = true
        defer { working = false }
        do {
            try await model.call { [titleId = prompt.titleId] in try await $0.removeTitle(id: titleId, scope: .files, episodeId: nil) }
            removed = true
            if model.openTitle == prompt.titleId { model.openTitle = nil }
            model.reload()
        } catch {
            failure = model.message(for: error)
        }
    }
}

// MARK: - Watchlist and history in the library

struct WatchlistView: View {
    @Environment(AppModel.self) private var model
    @State private var state: SymairaPageLoadState<[WatchlistItem]> = .idle
    @State private var failure: String?
    #if os(tvOS)
    /// The list covers Home, whose heading had the focus: without this the remote lands on the
    /// tab bar, where Menu leaves the app instead of going back (#76, D125).
    @FocusState private var focus: Int?
    @State private var entered = false
    @State private var opened: Int?
    #endif

    var body: some View {
        if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
        SymairaPageState(state: state, loading: L("Loading the watchlist…"), retry: { Task { await load() } }) { items in
            if items.isEmpty {
                SymairaPageEmpty(icon: .bookmark, title: L("The Watchlist Is Empty"), message: L("Put a title on the watchlist from its page."))
            } else {
                VStack(spacing: SymairaSpacing.small) {
                    ForEach(items) { item in
                        MarkedTitleRow(titleId: item.titleId, name: item.name, meta: Format.kindAndYear(item.kind, item.year),
                                       badges: badges(item), inLibrary: item.inLibrary, remove: { Task { await remove(item) } })
                        #if os(tvOS)
                            .focused($focus, equals: item.titleId)
                        #endif
                    }
                }
                #if os(tvOS)
                .onAppear {
                    guard !entered else { return }
                    entered = true
                    // The rows can take the focus in the next update.
                    Task { @MainActor in focus = items.first?.titleId }
                }
                #endif
            }
        }
        .task(id: model.reloadToken) { await load() }
        #if os(tvOS)
        .onChange(of: model.openTitle) { _, new in if let new { opened = new } }
        .restoresFocus(to: $focus, opened: opened)
        #endif
    }

    private func badges(_ item: WatchlistItem) -> [(String, SymairaTone)] {
        var list: [(String, SymairaTone)] = []
        if let rating = item.myRating { list.append((Format.stars(rating), .neutral)) }
        if !item.inLibrary { list.append((L("Not in the Library"), .warning)) }
        return list
    }

    private func load() async {
        if case .loaded = state {} else { state = .loading }
        do {
            state = .loaded(try await model.call { try await $0.watchlist() })
        } catch {
            state = model.afterFailure(state, error)
        }
    }

    private func remove(_ item: WatchlistItem) async {
        do {
            try await model.call { try await $0.setWatchlist(titleId: item.titleId, listed: false) }
            failure = nil
            await load()
        } catch {
            failure = model.message(for: error)
        }
    }
}

struct HistoryView: View {
    @Environment(AppModel.self) private var model
    @State private var state: SymairaPageLoadState<[HistoryItem]> = .idle
    @State private var open: [OpenHistoryGroup] = []
    @State private var assigning: OpenHistoryGroup?
    @State private var failure: String?

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.large) {
            if !open.isEmpty {
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    Text(L("NOT MATCHED YET")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                    Text(L("These entries come from a provider. Pick the title they belong to, or ignore them."))
                        .symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
                    if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
                    ForEach(open) { group in OpenGroupRow(group: group, assign: { assigning = group }, ignore: { Task { await ignore(group) } }) }
                }
            }
            SymairaPageState(state: state, loading: L("Loading the history…"), retry: { Task { await load() } }) { items in
                if items.isEmpty {
                    SymairaPageEmpty(icon: .history, title: L("Nothing Finished Yet"), message: L("Titles appear here once you have watched, read or heard them to the end."))
                } else {
                    // A timeline: one heading per day, the latest first (TestFlight feedback build 17).
                    VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                        Text(L("HISTORY")).symairaText(.title).foregroundStyle(SymairaTokens.ink).accessibilityAddTraits(.isHeader)
                        ForEach(Format.days(items), id: \.day) { group in
                            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                                Text(group.label).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                                ForEach(group.items) { item in
                                    MarkedTitleRow(titleId: item.titleId, name: item.name, meta: meta(item), badges: badges(item), inLibrary: item.inLibrary,
                                                   seen: item, cover: (item.poster, item.kind == .series ? .stack : item.kind == .book ? .bookmark : .video))
                                }
                            }
                        }
                    }
                }
            }
        }
        .task(id: model.reloadToken) { await load() }
        .sheet(item: $assigning) { group in
            AssignSheet(group: group) { assigning = nil; Task { await load() } }
        }
    }

    private func meta(_ item: HistoryItem) -> String {
        let time = Date(timeIntervalSince1970: TimeInterval(item.lastWatchedAt)).formatted(date: .omitted, time: .shortened)
        var parts = [Format.finished(item), Format.kindAndYear(item.kind, item.year), time]
        if item.views > 1 { parts.append(String(format: L("%d times"), item.views)) }
        return parts.joined(separator: " · ")
    }

    private func badges(_ item: HistoryItem) -> [(String, SymairaTone)] {
        var list = item.sources.map { source -> (String, SymairaTone) in
            if source == HistorySource.together, let host = item.hostLabel, !host.isEmpty {
                return (String(format: L("At %@"), host), .informative)
            }
            return (Format.source(source), .informative)
        }
        // Outside the library the row has the stars themselves.
        if item.inLibrary, let rating = item.myRating { list.append((Format.stars(rating), .neutral)) }
        if item.onWatchlist { list.append((L("On the Watchlist"), .neutral)) }
        if !item.inLibrary { list.append((L("Not in the Library"), .warning)) }
        return list
    }

    private func load() async {
        if case .loaded = state {} else { state = .loading }
        do {
            state = .loaded(try await model.call { try await $0.history() })
            open = (try? await model.call { try await $0.openHistory() }) ?? []
        } catch {
            state = model.afterFailure(state, error)
        }
    }

    private func ignore(_ group: OpenHistoryGroup) async {
        do {
            try await model.call { try await $0.resolveHistory(key: group.key, titleId: nil) }
            open.removeAll { $0.key == group.key }
        } catch {
            failure = model.message(for: error)
        }
    }
}

/// A title in the watchlist, history or tonight list; tapping opens the title page. Titles
/// outside the library have no title page, so their row is plain text with the stars of what was
/// `seen` (and with `remove`, if given).
struct MarkedTitleRow: View {
    let titleId: Int
    let name: String
    let meta: String
    let badges: [(String, SymairaTone)]
    var inLibrary = true
    /// The entry of the history the row stands for.
    var seen: HistoryItem? = nil
    var remove: (() -> Void)?
    /// A small cover in front of the text; nil shows none (lists without art).
    var cover: (path: String?, icon: SymairaIcon)? = nil
    @Environment(AppModel.self) private var model

    var body: some View {
        if inLibrary {
            Button { model.openTitle = titleId } label: {
                text.frame(maxWidth: .infinity, alignment: .leading)
                    .padding(SymairaSpacing.medium)
                    .contentShape(Rectangle())
            }
            .buttonStyle(CardButtonStyle())
            .accessibilityLabel("\(name), \(meta)")
            .contextMenu { TitleMenuItems(titleId: titleId, name: name) }
        } else {
            TextActionRow(minimumGap: 0) { text } actions: {
                if let remove { Button(L("Remove"), action: remove).quietButtonStyle() }
            }
            .padding(SymairaSpacing.medium)
            .symairaCard()
        }
    }

    private var text: some View {
        HStack(spacing: SymairaSpacing.medium) {
            if let cover {
                CoverArt(path: cover.path, aspect: 2 / 3, icon: cover.icon, slot: nil)
                    .frame(width: 48 * SymairaMetrics.platformScale)
                    .accessibilityHidden(true)
            }
            details
        }
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
            Text(name).symairaText(.heading).multilineTextAlignment(.leading)
            Text(meta).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            if !badges.isEmpty {
                WrappingRow {
                    ForEach(badges.indices, id: \.self) { i in StateBadge(badges[i].0, tone: badges[i].1) }
                }
            }
            if !inLibrary, let seen { SeenElsewhereStars(titleId: titleId, known: seen) }
        }
    }
}

struct OpenGroupRow: View {
    let group: OpenHistoryGroup
    let assign: () -> Void
    let ignore: () -> Void

    var body: some View {
        // The buttons beside the text when there is room, else below it (iPhone).
        ViewThatFits(in: .horizontal) {
            HStack(spacing: SymairaSpacing.medium) {
                label
                Spacer(minLength: 0)
                buttons
            }
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                label
                WrappingRow(spacing: SymairaSpacing.small) { buttons }
            }
        }
        .padding(SymairaSpacing.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .symairaCard()
    }

    private var label: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
            Text(group.label).symairaText(.bodyEmphasized)
            Text(meta).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            if group.state == "pending" {
                StateBadge(L("Looking it up"), tone: .informative)
            }
        }
    }

    @ViewBuilder private var buttons: some View {
        Button(L("Match"), action: assign).quietButtonStyle()
        Button(L("Ignore"), action: ignore).quietButtonStyle()
    }

    private var meta: String {
        var parts = group.sources.map(Format.source)
        if group.kind == "series" { parts.append(group.entries == 1 ? L("1 episode") : String(format: L("%d episodes"), group.entries)) }
        parts.append(Format.date(group.lastWatchedAt))
        return parts.joined(separator: " · ")
    }
}

/// Picks the library title a provider group belongs to.
struct AssignSheet: View {
    let group: OpenHistoryGroup
    let done: () -> Void
    @Environment(AppModel.self) private var model
    @State private var query: String
    @State private var results: [TitleSummary] = []
    /// The name found nothing, so `results` holds every title of the kind.
    @State private var showsAll = false
    @State private var failure: String?

    init(group: OpenHistoryGroup, done: @escaping () -> Void) {
        self.group = group
        self.done = done
        _query = State(initialValue: group.label)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            Text(String(format: L("Which title is “%@”?"), group.label)).symairaText(.heading)
            TextField(L("Title in your library"), text: $query)
                .textFieldStyle(.symaira)
                .autocorrectionDisabled()
                .accessibilityLabel(L("Search"))
            if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
            ScrollView {
                VStack(spacing: SymairaSpacing.small) {
                    if showsAll {
                        Text(L("Nothing matches the name. All titles of this kind:")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                    ForEach(results) { title in
                        Button { Task { await pick(title) } } label: {
                            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                                Text(title.name).symairaText(.bodyEmphasized)
                                Text(Format.kindAndYear(title.kind, title.year)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(SymairaSpacing.medium)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(CardButtonStyle())
                    }
                }
            }
            HStack {
                Spacer()
                Button(L("Cancel"), action: done).quietButtonStyle().shortcut(.cancelAction)
            }
        }
        .padding(SymairaSpacing.xLarge)
        .frame(minWidth: 320 * SymairaMetrics.platformScale, idealWidth: 460 * SymairaMetrics.platformScale, minHeight: 360 * SymairaMetrics.platformScale)
        .background(SymairaTokens.canvas)
        .task(id: query) { await search() }
    }

    private var kind: TitleKind? {
        switch group.kind {
        case "movie": .movie
        case "series": .series
        default: nil
        }
    }

    private func search() async {
        let text = query.trimmingCharacters(in: .whitespaces)
        try? await Task.sleep(for: .milliseconds(250))
        guard !Task.isCancelled else { return }
        let found = (try? await model.call { [kind] in try await $0.titles(query: text.count >= 2 ? text : nil, kind: kind) }) ?? []
        guard !Task.isCancelled else { return }
        showsAll = found.isEmpty
        results = found.isEmpty ? (try? await model.call { [kind] in try await $0.titles(query: nil, kind: kind) }) ?? [] : found
    }

    private func pick(_ title: TitleSummary) async {
        do {
            try await model.call { [group] in try await $0.resolveHistory(key: group.key, titleId: title.id) }
            done()
        } catch {
            failure = model.message(for: error)
        }
    }
}

// MARK: - What shall we watch tonight? (R17)

struct TonightSection: View {
    /// Titles with a row of their own above this one, and those in the rows below: on Home a title
    /// stands in one row (D127).
    var above: Set<Int> = []
    var below: Set<Int> = []
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var chosen: Set<Int> = []
    @State private var state: SymairaPageLoadState<Tonight> = .idle

    private struct Key: Equatable {
        var chosen: Set<Int>
        var token: Int
    }

    /// At most a shelf of candidates. Whoever picks who is watching gets the whole answer; else
    /// what Home shows elsewhere stays out. A small library keeps what stands in the rows below.
    static func shown(_ candidates: [TonightCandidate], asked: Bool, above: Set<Int>, below: Set<Int>) -> [TonightCandidate] {
        let rest = asked ? candidates : candidates.filter { !above.contains($0.titleId) }
        let fresh = asked ? rest : rest.filter { !below.contains($0.titleId) }
        return Array((fresh.count >= 6 ? fresh : rest).prefix(12))
    }

    private func shown(_ tonight: Tonight) -> [TonightCandidate] {
        Self.shown(tonight.candidates, asked: !chosen.isEmpty, above: above, below: below)
    }

    /// Everything to suggest stands in the rows above: no second row of the same.
    private var repeats: Bool {
        guard case let .loaded(tonight) = state else { return false }
        return !tonight.candidates.isEmpty && shown(tonight).isEmpty
    }

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            if !repeats { content }
        }
        .task(id: Key(chosen: selection, token: model.reloadToken)) { await load() }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            // The protections only act over the TV's topography on Home (TV-1, D89).
            Text(L("WHAT SHALL WE WATCH TONIGHT?")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3).topoProtected()
            #if !os(tvOS)
            // The TV asked everyone already, and Home names them (D139).
            if let profiles = model.profiles?.profiles, profiles.count > 1 {
                Text(L("Who is watching?")).symairaText(.caption).foregroundStyle(SymairaTokens.ink2).topoProtected()
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: SymairaSpacing.small) {
                        ForEach(profiles) { profile in
                            let on = selection.contains(profile.id)
                            Button(profile.name) { toggle(profile.id) }
                                .quietButtonStyle(primary: on)
                                .accessibilityAddTraits(on ? .isSelected : [])
                        }
                    }
                    .topoProtected()
                }
            }
            #endif
            SymairaPageState(state: state, loading: L("Finding something for you…"), retry: { Task { await load() } }) { tonight in
                if tonight.candidates.isEmpty {
                    Text(L("Everything in the library has been seen or is not allowed for one of you."))
                        .symairaText(.caption).foregroundStyle(SymairaTokens.ink3).topoProtected()
                } else {
                    #if os(tvOS)
                    TVPosterShelf(items: shown(tonight).map { c in
                        TVPosterShelf.Item(id: c.titleId, poster: c.poster, name: c.name, caption: Format.why(c),
                                           icon: c.kind == .series ? .stack : .video, kind: c.kind, scores: c.scores ?? [])
                    })
                    #else
                    // Posters in a row with the first reason under the name (TV app).
                    // Name and reason in full in a wider column at accessibility sizes (#18).
                    let large = dynamicTypeSize.isAccessibilitySize
                    Shelf {
                        ForEach(shown(tonight)) { c in
                            let caption = Format.why(c)
                            Button { model.openTitle = c.titleId } label: {
                                VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                                    CoverArt(path: c.poster, aspect: 2 / 3, icon: c.kind == .series ? .stack : .video, slot: nil)
                                        .overlay(alignment: .bottomLeading) { CoverScores(scores: c.scores ?? []) }
                                        .frame(width: ShelfTile.cover)
                                        .padding(.bottom, SymairaSpacing.xSmall)
                                    Text(c.name).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink).lineLimit(large ? nil : 1)
                                    Text(caption).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                                        .lineLimit(large ? 20 : 2, reservesSpace: !large)
                                }
                                .multilineTextAlignment(.leading)
                                .frame(width: large ? ShelfTile.wide : ShelfTile.cover, alignment: .leading)
                                .fixedSize(horizontal: false, vertical: large)
                            }
                            .buttonStyle(TileButtonStyle())
                            .accessibilityElement(children: .ignore)
                            .accessibilityLabel("\(c.name), \(Format.kindAndYear(c.kind, c.year)), \(c.reasons.map(Format.reason).joined(separator: ", "))")
                            .accessibilityAddTraits(.isButton)
                            .contextMenu { TitleMenuItems(titleId: c.titleId, kind: c.kind, name: c.name) }
                        }
                    }
                    #endif
                }
            }
            .topoProtectedUnlessLoaded(state)
        }
    }

    /// Nobody picked yet: who is watching right now, else the active profile.
    private var selection: Set<Int> {
        if !chosen.isEmpty { return chosen }
        if !model.watchingProfileIds.isEmpty { return Set(model.watchingProfileIds) }
        return model.profiles?.activeProfileId.map { [$0] } ?? []
    }

    private func toggle(_ id: Int) {
        var next = selection
        if next.contains(id) { next.remove(id) } else { next.insert(id) }
        // At least one person watches.
        if !next.isEmpty { chosen = next }
    }

    private func load() async {
        if case .loaded = state {} else { state = .loading }
        do {
            let ids = selection.sorted()
            state = .loaded(try await model.call { try await $0.tonight(profileIds: ids, kind: nil) })
        } catch {
            state = model.afterFailure(state, error)
        }
    }
}

extension Format {
    /// "4 von 5 Sternen", "3,5 von 5 Sternen".
    static func stars(_ value: Double) -> String {
        String(format: L("%@ of 5 stars"), value.formatted(.number.precision(.fractionLength(0...1))))
    }

    /// "Watched", "Read", "Heard"; seen elsewhere and guest visits say so.
    static func finished(_ item: HistoryItem) -> String {
        if item.sources == [HistorySource.manual] { return L("Seen Elsewhere") }
        if item.sources == [HistorySource.together] {
            return item.hostLabel.map { String(format: L("Watched at %@"), $0) } ?? L("Watched together")
        }
        guard item.kind == .book else { return L("Watched") }
        let formats = Set(item.formats ?? [])
        if formats == [BookFormat.audiobook.rawValue] { return L("Heard") }
        if formats.contains(BookFormat.audiobook.rawValue) { return L("Read or Heard") }
        return L("Read")
    }

    /// History grouped by calendar day, the latest day first: "Today", "Yesterday", a date.
    static func days(_ items: [HistoryItem], now: Date = .now, calendar: Calendar = .current) -> [(day: Date, label: String, items: [HistoryItem])] {
        let groups = Dictionary(grouping: items) { calendar.startOfDay(for: Date(timeIntervalSince1970: TimeInterval($0.lastWatchedAt))) }
        return groups.keys.sorted(by: >).map { day in
            let label: String
            if calendar.isDate(day, inSameDayAs: now) {
                label = L("TODAY")
            } else if let yesterday = calendar.date(byAdding: .day, value: -1, to: now), calendar.isDate(day, inSameDayAs: yesterday) {
                label = L("YESTERDAY")
            } else {
                label = day.formatted(date: .complete, time: .omitted).uppercased()
            }
            return (day, label, groups[day]!.sorted { $0.lastWatchedAt > $1.lastWatchedAt })
        }
    }

    /// "4. Dez. 2026, 15:20"
    static func dateTime(_ timestamp: Int) -> String {
        Date(timeIntervalSince1970: TimeInterval(timestamp)).formatted(date: .abbreviated, time: .shortened)
    }

    /// "Gesehen am 4. Dez. 2026, 15:20", with the providers it was seen at: "· Netflix".
    static func seenLine(at timestamp: Int, sources: [String]) -> String {
        let providers = sources.filter { $0 != HistorySource.local && $0 != HistorySource.manual }.map(source)
        return ([String(format: L("Seen on %@"), dateTime(timestamp))] + providers).joined(separator: " · ")
    }

    static func date(_ timestamp: Int) -> String {
        Date(timeIntervalSince1970: TimeInterval(timestamp)).formatted(date: .abbreviated, time: .omitted)
    }

    /// Provider names stay as the providers write them; the own library is translated.
    static func source(_ source: String) -> String {
        switch source {
        case HistorySource.local: L("Library")
        case HistorySource.manual: L("Elsewhere")
        case HistorySource.together: L("Watched together")
        case "netflix": "Netflix"
        case "prime_video": "Prime Video"
        case "crunchyroll": "Crunchyroll"
        case "mubi": "MUBI"
        default: source
        }
    }

    /// The line under a suggested title: the reason that tells it from its neighbours. New or
    /// unseen is every one of them, so there kind and year say more.
    static func why(_ candidate: TonightCandidate) -> String {
        candidate.reasons.first { !["new", "unseen"].contains($0.code) }.map(reason) ?? kindAndYear(candidate.kind, candidate.year)
    }

    static func reason(_ reason: TonightReason) -> String {
        switch reason.code {
        case "history": reason.genre ?? L("Based on your history")
        case "watchlist": String(format: L("On the watchlist of %@"), (reason.profiles ?? []).joined(separator: ", "))
        case "stars": String(format: L("Rated %@ of 5"), (reason.value ?? 0).formatted(.number.precision(.fractionLength(1))))
        case "new": L("New in the library")
        default: L("Nobody has seen it yet")
        }
    }
}
