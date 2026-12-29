import SwiftUI
import SymairaTheme
import SymmediaKit

// MARK: - Title page parts like the Apple TV app (TestFlight feedback build 17)

#if !os(tvOS)
/// The backdrop across the whole width above the page; nothing over it but the bar's buttons.
struct TitleHero: View {
    let path: String

    var body: some View {
        GeometryReader { geo in
            ArtworkView(path: path, kind: .backdrop) { SymairaTokens.raised }
                .frame(width: geo.size.width, height: geo.size.height)
        }
        .aspectRatio(16 / 9, contentMode: .fit)
        .frame(maxHeight: 560 * SymairaMetrics.platformScale)
        .clipped()
        .accessibilityHidden(true)
    }
}
#endif

/// Kind and genres in one line: "Movie · Science fiction · Thriller".
enum TitleFormat {
    static func genreLine(_ detail: TitleDetail) -> String {
        let kind = Format.kindAndYear(detail.title.kind, nil)
        let genres = (detail.facts?.genres ?? []).prefix(3).map(capitalized)
        return ([kind] + genres).joined(separator: " · ")
    }

    /// Wikidata names genres in lower case where the language has no label of its own:
    /// "young adult fiction" reads "Young adult fiction".
    static func capitalized(_ genre: String) -> String {
        genre.prefix(1).uppercased() + genre.dropFirst()
    }

    /// "4K", "HD" or nothing, from the main file's video stream.
    static func quality(_ file: MediaFile?) -> String? {
        guard let height = file?.streams.first(where: { $0.kind == "video" })?.height else { return nil }
        if height >= 2000 { return "4K" }
        return height >= 720 ? "HD" : nil
    }

    static func scoreSource(_ source: String) -> String {
        switch source {
        case "rotten_tomatoes": "Rotten Tomatoes"
        case "metacritic": "Metacritic"
        case "imdb": "IMDb"
        case "tvmaze": "TVmaze"
        default: source
        }
    }

    /// "Rotten Tomatoes 72%" per score, for VoiceOver where the marks sit inside a button.
    static func scoreLabels(_ scores: [Score]) -> [String] {
        scores.map { "\(scoreSource($0.source)) \($0.value)" }
    }

    /// The number without its scale where the mark already says it: "68/100" → "68",
    /// "7.5/10" → "7.5"; percentages stay.
    static func shortScore(_ value: String) -> String {
        if let slash = value.firstIndex(of: "/"), value[value.index(after: slash)...].allSatisfy(\.isNumber) {
            return String(value[..<slash])
        }
        return value
    }

    /// Distinct language names of the file's audio or subtitle streams, in stream order.
    static func languages(_ file: MediaFile?, kind: String) -> [String] {
        var seen: [String] = []
        let streams = (file?.streams ?? []).filter { $0.kind == kind && (kind != "subtitle" || $0.isTextSubtitle) }
        for code in streams.compactMap(\.language) {
            let name = SettingsView.languageName(code) ?? code
            if !seen.contains(name) { seen.append(name) }
        }
        return seen
    }
}

/// The facts below the content: what critics say, cast and crew, information, languages. The
/// Apple TV shows them too (D88). The trailer sits next to Play ([`TrailerButton`], D105).
struct TitleFactsSections: View {
    let detail: TitleDetail
    let mainFile: MediaFile?
    @Environment(\.openURL) private var openURL
    /// The person whose titles are open in a sheet (TestFlight feedback ABcddT7BFrSbirVp6eVVtIs,
    /// AB0bhOufZl8bwn8K6Jm2bYo).
    @State private var person: PersonRef?

    private var facts: TitleFacts { detail.facts ?? TitleFacts() }

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
            if let reception = facts.reception { receptionSection(reception) }
            if !facts.writtenBy.isEmpty { authorsSection }
            if !facts.cast.isEmpty || !facts.directors.isEmpty { castSection }
            informationSection
            languagesSection
        }
        #if os(tvOS)
        // Full screen like the audiobook player: a sheet is a third of the TV's width (#87).
        .fullScreenCover(item: $person) { PersonTitlesSheet(person: $0) }
        #else
        .sheet(item: $person) { PersonTitlesSheet(person: $0) }
        #endif
    }

    private func heading(_ text: String) -> some View {
        Text(text).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3).accessibilityAddTraits(.isHeader)
    }

    // MARK: Reception

    /// What critics said, a few sentences from the Wikipedia article (TestFlight feedback
    /// AAvoZyzW1eUtS8MLUigxqK0), right below the actions so it shows when the page opens. The
    /// source line names the article as CC BY-SA asks; tvOS has no browser for the link.
    private func receptionSection(_ reception: Reception) -> some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            heading(L("WHAT CRITICS SAY"))
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                Text(reception.text).symairaText(.body).foregroundStyle(SymairaTokens.ink)
                    .fixedSize(horizontal: false, vertical: true)
                #if os(tvOS)
                Text(L("From Wikipedia, CC BY-SA")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                #else
                Button { openURL(reception.url) } label: {
                    Text(L("From Wikipedia, CC BY-SA")).symairaText(.caption).underline()
                }
                .buttonStyle(.plain)
                .foregroundStyle(SymairaTokens.ink3)
                .accessibilityHint(L("Opens Wikipedia"))
                #endif
            }
            .tvFactsCard()
        }
    }

    // MARK: Cast and crew

    private var castSection: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            heading(L("CAST AND CREW"))
            ScrollView(.horizontal, showsIndicators: false) {
                LazyHStack(alignment: .top, spacing: SymairaSpacing.medium) {
                    ForEach(Array(facts.cast.enumerated()), id: \.offset) { _, member in
                        personTile(member, role: member.role)
                    }
                    // Older servers name the directors without their Wikidata id.
                    if facts.directedBy.isEmpty {
                        ForEach(facts.directors, id: \.self) { name in
                            personTile(CastMember(name: name), role: L("Director"))
                        }
                    } else {
                        ForEach(Array(facts.directedBy.enumerated()), id: \.offset) { _, member in
                            personTile(member, role: L("Director"))
                        }
                    }
                }
                .padding(.vertical, forDevice(tv: SymairaSpacing.small, other: SymairaSpacing.xSmall))
            }
            .scrollClipDisabled(forDevice(tv: true, other: false))
            #if !os(tvOS)
            .contentMargins(.horizontal, SymairaSpacing.xLarge, for: .scrollContent)
            .padding(.horizontal, -SymairaSpacing.xLarge)
            #endif
            if facts.cast.contains(where: { $0.role == nil }) && !facts.cast.isEmpty {
                Text(L("Roles as far as Wikidata names them.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            }
        }
    }

    // MARK: Authors

    /// A book's authors like the cast of a film: a tap opens their works (TestFlight feedback
    /// AAbw-386GYbnxD3rzScEylg).
    private var authorsSection: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            heading(L("AUTHORS"))
            ScrollView(.horizontal, showsIndicators: false) {
                LazyHStack(alignment: .top, spacing: SymairaSpacing.medium) {
                    ForEach(Array(facts.writtenBy.enumerated()), id: \.offset) { _, member in
                        personTile(member, role: nil)
                    }
                }
                .padding(.vertical, forDevice(tv: SymairaSpacing.small, other: SymairaSpacing.xSmall))
            }
            .scrollClipDisabled(forDevice(tv: true, other: false))
            #if !os(tvOS)
            .contentMargins(.horizontal, SymairaSpacing.xLarge, for: .scrollContent)
            .padding(.horizontal, -SymairaSpacing.xLarge)
            #endif
        }
    }

    /// A person with a Wikidata id opens their titles; one without stays a plain tile.
    @ViewBuilder private func personTile(_ member: CastMember, role: String?) -> some View {
        let tile = PersonTile(name: member.name, role: role, photo: member.photo)
        if let qid = member.qid {
            Button { person = PersonRef(qid: qid, name: member.name) } label: { tile }
                #if os(tvOS)
                .buttonStyle(CardButtonStyle())
                #else
                .buttonStyle(TileButtonStyle())
                .help(String(format: L("Titles with %@"), member.name))
                #endif
                .accessibilityHint(L("Shows the person's titles"))
        } else {
            tile.tvFocusStop()
        }
    }

    // MARK: Information

    private var information: [(String, String)] {
        var rows: [(String, String)] = []
        if let year = detail.title.year { rows.append((L("Released"), String(year))) }
        if detail.title.kind == .movie, let duration = mainFile?.duration { rows.append((L("Duration"), Format.duration(duration))) }
        if detail.title.kind == .series {
            let seasons = Set(detail.episodes.map(\.season)).count
            if seasons > 0 { rows.append((L("Seasons"), String(seasons))) }
        }
        if let age = detail.age { rows.append((L("Rated"), String(format: L("from age %d"), age))) }
        // The author row above names them already.
        if facts.writtenBy.isEmpty, let authors = detail.title.authors, !authors.isEmpty { rows.append((L("Authors"), authors.joined(separator: ", "))) }
        if !facts.genres.isEmpty { rows.append((L("Genres"), facts.genres.prefix(4).map(TitleFormat.capitalized).joined(separator: ", "))) }
        if !facts.directors.isEmpty { rows.append((L("Director"), facts.directors.joined(separator: ", "))) }
        if !facts.studios.isEmpty { rows.append((L("Studio"), facts.studios.joined(separator: ", "))) }
        if !facts.countries.isEmpty { rows.append((L("Countries of Origin"), facts.countries.joined(separator: ", "))) }
        return rows
    }

    @ViewBuilder private var informationSection: some View {
        let rows = information
        if !rows.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                heading(L("INFORMATION"))
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 200 * SymairaMetrics.platformScale), spacing: SymairaSpacing.medium, alignment: .topLeading)],
                          alignment: .leading, spacing: SymairaSpacing.medium) {
                    ForEach(rows, id: \.0) { label, value in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(label).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            Text(value).symairaText(.body).foregroundStyle(SymairaTokens.ink)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityElement(children: .combine)
                    }
                }
                .tvFactsCard()
            }
        }
    }

    // MARK: Languages

    @ViewBuilder private var languagesSection: some View {
        let audio = TitleFormat.languages(mainFile, kind: "audio")
        let subtitles = TitleFormat.languages(mainFile, kind: "subtitle")
        if !audio.isEmpty || !subtitles.isEmpty {
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                heading(L("LANGUAGES"))
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    if !audio.isEmpty {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(L("Audio")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            Text(audio.joined(separator: ", ")).symairaText(.body)
                        }
                        .accessibilityElement(children: .combine)
                    }
                    if !subtitles.isEmpty {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(L("Subtitles")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                            Text(subtitles.joined(separator: ", ")).symairaText(.body)
                        }
                        .accessibilityElement(children: .combine)
                    }
                }
                .tvFactsCard()
            }
        }
    }
}

/// What the other profiles of this server saw and rated (#1, D101), below the own stars and the
/// watchlist. The server sends it only where somebody shares views; guests get none, and a title
/// nobody else touched keeps the section away.
struct HouseholdSection: View {
    let views: [HouseholdView]

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Text(L("Watched on This Server"))
                .symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                .accessibilityAddTraits(.isHeader)
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                ForEach(views, id: \.self) { view in row(view) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .tvFactsCard()
        }
    }

    private func row(_ view: HouseholdView) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: SymairaSpacing.small) {
                Text(view.profile).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink)
                Spacer(minLength: 0)
                if let rating = view.rating { RatingStars(value: rating) }
            }
            if let at = view.watchedAt {
                Text(seenLine(at)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label(view))
    }

    /// The same wording the page uses for the own last view (R16).
    private func seenLine(_ at: Int) -> String {
        String(format: L("Seen on %@"), Format.dateTime(at))
    }

    /// One label for the whole row: who, when and how many stars (A11Y-4).
    private func label(_ view: HouseholdView) -> String {
        var parts = [view.profile]
        if let at = view.watchedAt { parts.append(seenLine(at)) }
        parts.append(view.rating.map(Format.stars) ?? L("Not rated"))
        return parts.joined(separator: ", ")
    }
}

/// A rating as stars only, without the tap targets: what another profile gave (#1, D101). The
/// geometry and the fill maths are `StarRating`'s, so halves look like the own rating's.
struct RatingStars: View {
    let value: Double
    @ScaledMetric(relativeTo: .body) private var scaledSize: CGFloat = 13 * SymairaMetrics.platformScale

    /// At most twice its size, like the own rating's row.
    private var size: CGFloat { min(scaledSize, 26 * SymairaMetrics.platformScale) }

    var body: some View {
        HStack(spacing: 1.5 * SymairaMetrics.platformScale) {
            ForEach(1...5, id: \.self) { n in
                RatingStarView(fill: StarRating.fill(n, value: value))
                    .frame(width: size, height: size)
                    .foregroundStyle(SymairaTokens.selected)
            }
        }
        .accessibilityHidden(true)
    }
}

/// The scores in the bottom corner of a cover in search results and title grids (TestFlight
/// feedback APJBQ8xoiUg4pinZ3N1G4-s), on a dark plate so they read on any poster.
struct CoverScores: View {
    let scores: [Score]
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        if !scores.isEmpty {
            // A corner of a cover has no room for the accessibility sizes: the marks stop growing
            // and wrap inside the cover (#64). The title page shows them in full size, and the
            // card's label names them.
            WrappingRow {
                ForEach(scores, id: \.self) { ScoreMark(score: $0, compact: true) }
            }
            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
            .padding(.horizontal, SymairaSpacing.xSmall)
            .padding(.vertical, 3 * SymairaMetrics.platformScale)
            .background(SymairaTokens.canvas.opacity(0.85),
                        in: dynamicTypeSize.isAccessibilitySize ? AnyShape(RoundedRectangle(cornerRadius: SymairaRadius.control, style: .continuous)) : AnyShape(Capsule()))
            .padding(SymairaSpacing.xSmall)
        }
    }
}

/// A person picked in the cast row.
struct PersonRef: Identifiable, Hashable {
    let qid: String
    let name: String
    var id: String { qid }
}

/// All films and series of a person: what is in the library first, opened with a tap, then the
/// rest to request (TestFlight feedback ABcddT7BFrSbirVp6eVVtIs, AB0bhOufZl8bwn8K6Jm2bYo).
/// Accounts without the right to discover get only the library part from the server.
struct PersonTitlesSheet: View {
    let person: PersonRef
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var state: SymairaPageLoadState<PersonTitles> = .idle

    #if os(tvOS)
    /// The navigation bar of a TV sheet lay over the rows (#87): the heading stands above the
    /// scrolling list, "Done" beside it; Back closes the list as well.
    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            HStack(spacing: SymairaSpacing.large) {
                Text(person.name).symairaText(.title).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
                Button(L("Done")) { dismiss() }.quietButtonStyle()
            }
            .padding(.horizontal, SymairaSpacing.xLarge)
            .focusSection()
            ScrollView { list }
        }
        .padding(.top, SymairaSpacing.medium)
        .background(SymairaTokens.canvas.ignoresSafeArea())
        .task { await load() }
    }
    #else
    var body: some View {
        NavigationStack {
            ScrollView { list }
            .background(SymairaTokens.canvas)
            .navigationTitle(person.name)
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button(L("Done")) { dismiss() } }
            }
        }
        #if os(macOS)
        .frame(minWidth: 560, idealWidth: 640, minHeight: 560, idealHeight: 720)
        #endif
        .task { await load() }
    }
    #endif

    private var list: some View {
        SymairaPageState(state: state, loading: L("Loading the titles…"), retry: { Task { await load() } }) { titles in
            let here = titles.results.filter { $0.titleId != nil }
            let other = titles.results.filter { $0.titleId == nil }
            VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                if titles.results.isEmpty {
                    SymairaPageEmpty(icon: .video, title: L("No Titles Known"), message: L("Wikidata lists no works of this person."))
                }
                if !here.isEmpty {
                    Text(L("IN YOUR LIBRARY")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                    ForEach(here) { hit in libraryRow(hit) }
                }
                if !other.isEmpty {
                    Text(L("NOT HERE YET")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                    ForEach(other) { hit in DiscoverRow(hit: hit) }
                }
            }
        }
        .padding(SymairaSpacing.xLarge)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// A title on the server: cover, name, year and scores; a tap closes the sheet and opens it.
    private func libraryRow(_ hit: DiscoverHit) -> some View {
        Button {
            guard let id = hit.titleId else { return }
            dismiss()
            model.open(titleId: id)
        } label: {
            HStack(alignment: .top, spacing: SymairaSpacing.medium) {
                CoverArt(path: hit.poster, aspect: 2 / 3, icon: hit.kind == .series ? .stack : hit.kind == .book ? .bookmark : .video, slot: nil)
                    .frame(width: 64 * SymairaMetrics.platformScale)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                    Text(hit.name).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink)
                    Text(Format.kindAndYear(hit.kind, hit.year)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    if let scores = hit.scores, !scores.isEmpty { ScoreMarks(scores: scores) }
                }
                Spacer(minLength: 0)
            }
            .padding(SymairaSpacing.medium)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(CardButtonStyle())
        .accessibilityLabel("\(hit.name), \(Format.kindAndYear(hit.kind, hit.year))")
    }

    private func load() async {
        if case .loaded = state {} else { state = .loading }
        do {
            state = .loaded(try await model.call { [qid = person.qid] in try await $0.personTitles(qid: qid) })
        } catch {
            state = .failed(model.message(for: error))
        }
    }
}

/// Review scores as small marks with the number: a colored monogram per source instead of its
/// written name, so all fit into the facts line (TestFlight feedback ALDH6x2a1bkDgphfWT6n35A,
/// APJBQ8xoiUg4pinZ3N1G4-s). The monograms are plain letters, no logos of the services.
struct ScoreMarks: View {
    let scores: [Score]

    var body: some View {
        WrappingRow(spacing: SymairaSpacing.small) {
            ForEach(scores, id: \.self) { ScoreMark(score: $0) }
        }
    }
}

struct ScoreMark: View {
    let score: Score
    /// Tighter spacing, for the corner of a cover.
    var compact = false
    /// Bold small letters that grow with Dynamic Type like the number beside them.
    private static let monogramFont = SymairaFont.font(size: 9 * SymairaMetrics.platformScale, weight: 800, relativeTo: .caption2, family: .text)

    var body: some View {
        let style = Self.style(score.source)
        HStack(spacing: compact ? 3 : SymairaSpacing.xSmall) {
            Text(style.monogram)
                .font(Self.monogramFont)
                .foregroundStyle(style.ink)
                .padding(.horizontal, 3 * SymairaMetrics.platformScale)
                .padding(.vertical, 1.5 * SymairaMetrics.platformScale)
                .background(RoundedRectangle(cornerRadius: 3 * SymairaMetrics.platformScale, style: .continuous).fill(style.fill))
            Text(TitleFormat.shortScore(score.value))
                .font(SymairaTypography.micro)
                .foregroundStyle(SymairaTokens.ink)
                .monospacedDigit()
        }
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(TitleFormat.scoreSource(score.source)) \(score.value)")
    }

    static func style(_ source: String) -> (monogram: String, fill: Color, ink: Color) {
        switch source {
        case "rotten_tomatoes": ("RT", Color(red: 0.98, green: 0.20, blue: 0.04), .white)
        case "metacritic": ("MC", Color(red: 1.0, green: 0.80, blue: 0.20), .black)
        case "imdb": ("IMDb", Color(red: 0.96, green: 0.77, blue: 0.09), .black)
        case "tvmaze": ("TV", Color(red: 0.24, green: 0.58, blue: 0.55), .white)
        default: (String(source.prefix(2)).uppercased(), SymairaTokens.surface, SymairaTokens.ink)
        }
    }
}

/// A round portrait with name and role (Apple TV app's cast row).
struct PersonTile: View {
    let name: String
    let role: String?
    let photo: String?

    private static let size: CGFloat = 84 * SymairaMetrics.platformScale

    var body: some View {
        VStack(spacing: SymairaSpacing.xSmall) {
            ArtworkView(path: photo, kind: .poster) {
                ZStack {
                    SymairaTokens.surface
                    Text(Self.initials(name)).symairaText(.heading).foregroundStyle(SymairaTokens.ink2)
                }
            }
            .frame(width: Self.size, height: Self.size)
            .clipShape(Circle())
            .overlay { Circle().stroke(SymairaTokens.line, lineWidth: 1) }
            Text(name).symairaText(.caption).foregroundStyle(SymairaTokens.ink)
                .lineLimit(2, reservesSpace: true).multilineTextAlignment(.center)
            Text(role ?? " ").symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                .lineLimit(1)
        }
        .frame(width: Self.size + SymairaSpacing.large)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(role.map { "\(name), \($0)" } ?? name)
    }

    static func initials(_ name: String) -> String {
        name.split(separator: " ").prefix(2).compactMap(\.first).map(String.init).joined()
    }
}

/// Short items such as badges side by side, wrapping into the next row instead of making the
/// page wider than the screen (TestFlight feedback APfsw6lFCWOPbxmHn9wHcLk).
struct WrappingRow: Layout {
    var spacing: CGFloat = SymairaSpacing.xSmall

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? .infinity
        return Self.arrange(subviews.map { Self.size($0, width: width) }, width: width, spacing: spacing).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let sizes = subviews.map { Self.size($0, width: bounds.width) }
        let points = Self.arrange(sizes, width: bounds.width, spacing: spacing).points
        for (index, view) in subviews.enumerated() {
            view.place(at: CGPoint(x: bounds.minX + points[index].x, y: bounds.minY + points[index].y),
                       proposal: ProposedViewSize(sizes[index]))
        }
    }

    /// An item's own size; one wider than the row gets the row's width, so it can wrap (#50).
    private static func size(_ view: LayoutSubview, width: CGFloat) -> CGSize {
        let ideal = view.sizeThatFits(.unspecified)
        return ideal.width > width ? view.sizeThatFits(ProposedViewSize(width: width, height: nil)) : ideal
    }

    /// Where each item goes, left to right, a new row when the next one does not fit.
    static func arrange(_ sizes: [CGSize], width: CGFloat, spacing: CGFloat) -> (points: [CGPoint], size: CGSize) {
        var points: [CGPoint] = []
        var x: CGFloat = 0, y: CGFloat = 0, rowHeight: CGFloat = 0, widest: CGFloat = 0
        for size in sizes {
            if x > 0, x + size.width > width {
                x = 0
                y += rowHeight + spacing
                rowHeight = 0
            }
            points.append(CGPoint(x: x, y: y))
            widest = max(widest, x + size.width)
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
        }
        return (points, CGSize(width: widest, height: y + rowHeight))
    }
}

extension View {
    /// tvOS: the remote scrolls only from one focusable view to the next, so text below the last
    /// button needs stops; the focused one gets the cards' focus look. Nothing elsewhere.
    @ViewBuilder func tvFocusStop() -> some View {
        #if os(tvOS)
        modifier(TVFocusStop())
        #else
        self
        #endif
    }

    /// tvOS: a block of facts as one card the remote can stop on; plain text elsewhere.
    @ViewBuilder func tvFactsCard() -> some View {
        #if os(tvOS)
        padding(SymairaSpacing.medium)
            .frame(maxWidth: .infinity, alignment: .leading)
            .symairaCard()
            .tvFocusStop()
        #else
        self
        #endif
    }
}

#if os(tvOS)
/// The focus look of `CardButtonStyle` for a view that is no button: outline, a little larger,
/// a shadow; the system's plain focus effect showed no lift on text.
private struct TVFocusStop: ViewModifier {
    @FocusState private var focused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .overlay {
                RoundedRectangle(cornerRadius: SymairaRadius.card, style: .continuous)
                    .stroke(SymairaTokens.selected, lineWidth: focused ? 1.5 * SymairaMetrics.platformScale : 0)
            }
            .scaleEffect(focused && !reduceMotion ? 1.05 : 1)
            .shadow(color: .black.opacity(focused ? 0.4 : 0), radius: 18, y: 10)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.15), value: focused)
            .focusable()
            .focusEffectDisabled()
            .focused($focused)
    }
}
#endif

/// The trailer next to Play (D105): the video Wikidata names, else the one the server found at
/// TMDB. Without a video iPhone, iPad and Mac search YouTube (D102); the Apple TV's YouTube app
/// opens only a concrete video, never a search, so there the button stays away.
struct TrailerButton: View {
    let kind: TitleKind
    let name: String
    let year: Int?
    let wikidataId: String?
    /// From the facts the page already has.
    let known: Trailer?
    @Environment(AppModel.self) private var model
    @Environment(\.openURL) private var openURL
    @State private var found: Trailer?
    @State private var asked = false

    var body: some View {
        if kind != .book, let url {
            Button { open(url) } label: {
                Label { Text(L("Trailer")) } icon: { Image(symairaIcon: .play) }
            }
            .quietButtonStyle()
            .fixedSize()
            .accessibilityHint(L("Opens YouTube"))
        } else if kind != .book, known == nil, !asked {
            // Asks the server once; the button appears when the answer is there.
            Color.clear.frame(width: 0, height: 0)
                .task(id: wikidataId) { await ask() }
        }
    }

    private var url: URL? {
        if let trailer = known ?? found { return trailer.url }
        #if os(tvOS)
        return nil
        #else
        return asked ? Trailer.searchURL(name: name, year: year) : nil
        #endif
    }

    private func ask() async {
        defer { asked = true }
        guard let wikidataId, !model.isDemo else { return }
        found = try? await model.call { [kind] in try await $0.trailer(kind: kind, wikidataId: wikidataId) }
    }

    private func open(_ url: URL) {
        #if os(tvOS)
        // The YouTube app takes the full watch URL with its own scheme; the short form
        // youtube://watch?v= only opens its home screen (TestFlight feedback AD-C-QHLDo2LM8NoC3AX5Vo).
        var components = URLComponents(url: url, resolvingAgainstBaseURL: false)
        components?.scheme = "youtube"
        guard let url = components?.url else { return }
        openURL(url) { accepted in
            if !accepted { model.notice = L("The trailer needs the YouTube app on this Apple TV.") }
        }
        #else
        openURL(url)
        #endif
    }
}
