import Foundation

/// Credit line of a demo clip (CC BY needs name, work and license).
public struct DemoCredit: Sendable, Hashable, Identifiable {
    public var titleId: Int
    public var work: String
    public var author: String
    public var license: String
    public var licenseURL: URL
    /// Free of rights (the book): named without a copyright sign.
    public var publicDomain = false
    public var id: Int { titleId }
}

/// The fixed content of the demo mode (D39, R45): four open Blender films as 20-second clips in
/// the app, two profiles, open films to request. Wikidata IDs are the real ones; the films have
/// no age rating in Wikidata, so like on a server they stay hidden for the child profile unless
/// they are on the parents' allow list (04a `ratings`), which here holds Big Buck Bunny.
public enum DemoCatalog {
    struct Film {
        var id: Int
        var name: String
        var year: Int
        var wikidataId: String
        var clip: String
        var height: Int
        var credit: DemoCredit
    }

    static let ccBy3 = URL(string: "https://creativecommons.org/licenses/by/3.0/")!
    static let ccBy25 = URL(string: "https://creativecommons.org/licenses/by/2.5/")!
    static let clipLength: Double = 20

    static let films: [Film] = lengthened([
        Film(id: 1, name: "Big Buck Bunny", year: 2008, wikidataId: "Q282456", clip: "big-buck-bunny", height: 720,
             credit: DemoCredit(titleId: 1, work: "Big Buck Bunny", author: "Blender Foundation", license: "CC BY 3.0", licenseURL: ccBy3)),
        Film(id: 2, name: "Elephants Dream", year: 2006, wikidataId: "Q825197", clip: "elephants-dream", height: 360,
             credit: DemoCredit(titleId: 2, work: "Elephants Dream", author: "Blender Foundation", license: "CC BY 2.5", licenseURL: ccBy25)),
        Film(id: 3, name: "Sintel", year: 2010, wikidataId: "Q925587", clip: "sintel", height: 546,
             credit: DemoCredit(titleId: 3, work: "Sintel", author: "Blender Foundation", license: "CC BY 3.0", licenseURL: ccBy3)),
        Film(id: 4, name: "Tears of Steel", year: 2012, wikidataId: "Q1173161", clip: "tears-of-steel", height: 534,
             credit: DemoCredit(titleId: 4, work: "Tears of Steel", author: "Blender Foundation", license: "CC BY 3.0", licenseURL: ccBy3)),
    ])

    /// UI tests only (#64): long names, every badge and score, so the pages prove that they wrap.
    /// A release build has no such mode.
    static let longTexts: Bool = {
        #if DEBUG
        ProcessInfo.processInfo.arguments.contains("--ui-test-long-texts")
        #else
        false
        #endif
    }()

    static let longName = "Sintel und die außergewöhnlich lange Reise zur Weltraumforschungsgesellschaft"

    private static func lengthened(_ films: [Film]) -> [Film] {
        guard longTexts else { return films }
        return films.map { film in
            var copy = film
            if film.id == 3 { copy.name = longName }
            return copy
        }
    }

    static let longScores: [Score]? = longTexts
        ? [Score(source: "imdb", value: "7.5/10"), Score(source: "rotten_tomatoes", value: "100%"), Score(source: "metacritic", value: "88/100")]
        : nil

    /// Facts of the films as Wikidata names them (genre, director, studio, country); no cast and no
    /// trailer: the demo shows nothing it cannot back, and plays offline.
    static func facts(for id: Int) -> TitleFacts? {
        switch id {
        case 1: TitleFacts(genres: ["silent", "animated"], directors: ["Sacha Goedegebure"], studios: ["Blender Institute"], countries: ["Netherlands"])
        case 2: TitleFacts(directors: ["Bassam Kurdali"], studios: ["Blender Foundation"], countries: ["Netherlands"])
        case 3: TitleFacts(genres: ["heroic fantasy"], directors: ["Colin Levy"], studios: ["Blender Foundation"], countries: ["Netherlands"])
        case 4: TitleFacts(genres: ["science fiction", "dystopian", "live-action/animated"], directors: ["Ian Hubert"], studios: ["Blender Foundation"], countries: ["Netherlands"])
        default: nil
        }
    }

    /// Titles the child profile may see although they have no rating (parents' allow list).
    static let allowedForChildren: Set<Int> = [1]

    /// Open films not in the demo library, offered under Discover.
    static let wishable: [(name: String, year: Int, wikidataId: String)] = [
        ("Cosmos Laundromat", 2015, "Q20968125"),
        ("Caminandes: Llamigos", 2016, "Q120197696"),
        ("Agent 327: Operation Barbershop", 2017, "Q35250860"),
        ("Coffee Run", 2020, "Q95909732"),
        ("Sprite Fright", 2021, "Q100999451"),
    ]

    /// The demo work (Stufe 2): Kafka's "Die Verwandlung" (1915), public domain, as an e-book (the
    /// text of Project Gutenberg #22367 without its license frame, three chapters as the unpacked
    /// EPUB a server serves) and as the first 150 s of the LibriVox recording read by Markus
    /// Wachenheim (public domain). The cover is plain type made for the app. Built by
    /// `DemoBook/README.md`.
    enum Book {
        static let id = 10
        static let ebookFile = 101
        static let audiobookFile = 102
        static let name = longTexts ? "Die Verwandlung und andere außergewöhnlich lange Erzählungen" : "Die Verwandlung"
        static let authors = ["Franz Kafka"]
        static let year = 1915
        static let cover = "demo:book/cover.jpg"
        static let token = "demo-book"
        static let audiobookLength: Double = 150
        static let chapters = ["I.", "II.", "III."]
        static let overview = "Als Gregor Samsa eines Morgens aus unruhigen Träumen erwachte, fand er sich in seinem Bett zu einem ungeheueren Ungeziefer verwandelt."
        static let credit = DemoCredit(
            titleId: id, work: "Die Verwandlung", author: "Franz Kafka · LibriVox, gelesen von Markus Wachenheim",
            license: "Public Domain", licenseURL: URL(string: "https://librivox.org/die-verwandlung-von-franz-kafka/")!, publicDomain: true
        )
    }

    public static var credits: [DemoCredit] { films.map(\.credit) + [Book.credit] }

    public static func credit(titleId: Int) -> DemoCredit? {
        titleId == Book.id ? Book.credit : films.first { $0.id == titleId }?.credit
    }

    /// A demo path (`demo:book/<file>`, or the book token's EPUB path) as a file in the app bundle.
    public static func bookURL(path: String) -> URL? {
        let epub = "/api/v1/book/\(Book.token)/epub/"
        let name: String
        if path.hasPrefix(epub) {
            name = String(path.dropFirst(epub.count))
        } else if path.hasPrefix("demo:book/") {
            name = String(path.dropFirst("demo:book/".count))
        } else {
            return nil
        }
        // Found through a file inside: a copied folder is no resource of its own on every platform.
        guard let folder = Bundle.module.url(forResource: "cover", withExtension: "jpg", subdirectory: "DemoBook")?
            .deletingLastPathComponent() else { return nil }
        // The folder itself for the EPUB base, else one file directly in it.
        if name.isEmpty { return folder.appendingPathComponent("", isDirectory: true) }
        guard !name.contains("/"), !name.hasPrefix(".") else { return nil }
        return folder.appendingPathComponent(name)
    }

    /// The clip inside the app bundle.
    public static func clipURL(fileId: Int) -> URL? {
        guard let film = films.first(where: { $0.id == fileId }) else { return nil }
        return Bundle.module.url(forResource: film.clip, withExtension: "mp4", subdirectory: "DemoClips")
    }
}

/// `MediaService` without a server for the demo mode (D39, R45): everything lives in memory and
/// ends with the demo. It holds no URLSession and builds no network URL; streams are files in the
/// app bundle. Wishes stay on this Mac and are never sent anywhere.
public final class DemoService: MediaService, @unchecked Sendable {
    private let lock = NSLock()
    private var activeProfileId = 1
    private var progress: [Int: WatchProgress]
    private var wishes: [WishRequest] = []
    private var playbacks = 0
    /// Per profile id: title id to (last watched, views). Demo history is local only; the App
    /// Store build never shows provider names, so the demo has no provider entries either.
    private var seen: [Int: [Int: (at: Int, views: Int)]]
    /// Per profile id: titles marked "seen elsewhere".
    private var manual: [Int: Set<Int>] = [:]
    private var stars: [Int: [Int: Double]]
    private var reviews: [Int: [Int: Review]] = [:]
    private var listed: [Int: [Int: Int]]
    /// Per profile id: whether the other profile sees what it watched and rated (#1, D101).
    private var shareViews: [Int: Bool]
    /// Reading and listening of the adult profile, per format; the book is not for the child.
    private var books: [BookFormat: BookProgress]

    static let adult = Profile(id: 1, name: "Alex", isChild: false, maxAge: nil, hasPin: false, languages: ["ger", "eng"])
    /// Profile names are data on a server; the demo names the child profile in the app's language.
    static let child = Profile(
        id: 2, name: Locale.preferredLanguages.first?.hasPrefix("de") == true ? "Kinder" : "Kids",
        isChild: true, maxAge: 6, hasPin: false, languages: ["ger", "eng"]
    )

    public init(now: Date = Date()) {
        // Something to continue on Home from the first moment.
        let started = Int(now.timeIntervalSince1970) - 3600
        progress = [3: WatchProgress(fileId: 3, position: 7, duration: DemoCatalog.clipLength, watched: false, updatedAt: started)]
        // Alex has seen two films and wants to see a third; the child profile saw the one film it
        // may see, so the title page shows a household row (#1, D101).
        let day = 86_400
        seen = [Self.adult.id: [2: (started - day, 1), 1: (started - 3 * day, 2)],
                Self.child.id: [1: (started - 2 * day, 3)]]
        stars = [Self.adult.id: [1: 5, 2: 3], Self.child.id: [1: 4]]
        listed = [Self.adult.id: [4: started - 2 * day]]
        shareViews = [Self.adult.id: true, Self.child.id: true]
        // Something to continue reading too.
        books = [.ebook: BookProgress(format: .ebook, fileId: DemoCatalog.Book.ebookFile, locator: ReadingLocator(spine: 0, fraction: 0.4),
                                      chapter: 0, fraction: 0.13, finished: false, updatedAt: started - 600)]
        if DemoCatalog.longTexts {
            // The tallest Continue tile is not the first one: the shelf has to grow with it (#18).
            progress[3]?.updatedAt = started - 1200
            seen[Self.adult.id]?[3] = (started, 2)
            manual[Self.adult.id] = [2, 3]
            stars[Self.adult.id]?[3] = 4.5
            listed[Self.adult.id]?[3] = started
            wishes = [WishRequest(
                id: 1, state: "executed",
                title: WishTitle(kind: .movie, name: DemoCatalog.longName, year: 2010, wikidataId: "Q925587", tvmazeId: nil, imdbId: nil),
                note: "", requestedBy: Self.adult.name, viaAgent: false, createdAt: started, decidedBy: nil, decidedAt: nil,
                wantedState: "monitored"
            )]
        }
    }

    private func locked<T>(_ body: () throws -> T) rethrows -> T {
        try lock.withLock(body)
    }

    private var profile: Profile { activeProfileId == Self.child.id ? Self.child : Self.adult }

    private func visible(_ film: DemoCatalog.Film) -> Bool {
        !profile.isChild || DemoCatalog.allowedForChildren.contains(film.id)
    }

    /// Name, kind and year of a title the active profile may see: a film or the book.
    private func entry(_ id: Int) -> (name: String, kind: TitleKind, year: Int)? {
        if id == DemoCatalog.Book.id { return profile.isChild ? nil : (DemoCatalog.Book.name, .book, DemoCatalog.Book.year) }
        return DemoCatalog.films.first { $0.id == id && visible($0) }.map { ($0.name, .movie, $0.year) }
    }

    private func filmSummary(_ film: DemoCatalog.Film) -> TitleSummary {
        var summary = TitleSummary(id: film.id, kind: .movie, name: film.name, originalName: nil, year: film.year, fileCount: 1)
        summary.scores = DemoCatalog.longScores
        return summary
    }

    private var bookSummary: TitleSummary {
        TitleSummary(id: DemoCatalog.Book.id, kind: .book, name: DemoCatalog.Book.name, originalName: nil, year: DemoCatalog.Book.year,
                     fileCount: 2, authors: DemoCatalog.Book.authors, formats: [BookFormat.ebook.rawValue, BookFormat.audiobook.rawValue],
                     poster: DemoCatalog.Book.cover, posterAspect: 2.0 / 3.0)
    }

    public func me() async throws -> Me {
        locked {
            let child = profile.isChild
            let rights = child ? ["play"] : ["play", "discover", "request.movie", "request.series"]
            return Me(
                account: AccountInfo(id: 1, name: "Demo", kind: "household"), profileId: activeProfileId,
                permissions: Permissions(rights: rights, maxAge: profile.maxAge, streamsMax: 2,
                                         quotas: child ? [] : [Quota(kind: "movie", count: 5, periodDays: 30)]),
                mediaKinds: child ? ["movie"] : ["movie", "book", "audiobook"],
                searchFilters: true, watchedMarks: true
            )
        }
    }

    public func profiles() async throws -> ProfileList {
        locked {
            ProfileList(activeProfileId: activeProfileId, profiles: [profile(Self.adult), profile(Self.child)])
        }
    }

    /// A demo profile with the sharing it has right now.
    private func profile(_ base: Profile) -> Profile {
        var copy = base
        copy.shareViews = shareViews[base.id] ?? false
        return copy
    }

    public func setShareViews(_ share: Bool) async throws {
        locked { shareViews[activeProfileId] = share }
    }

    public func switchProfile(id: Int, pin: String?, password: String?) async throws {
        guard id == Self.adult.id || id == Self.child.id else {
            throw APIError.server(status: 404, code: "not_found", message: "no such profile")
        }
        locked { activeProfileId = id }
    }

    public func titles(query: String?, kind: TitleKind?) async throws -> [TitleSummary] {
        locked {
            let needle = query?.trimmingCharacters(in: .whitespaces).lowercased() ?? ""
            let films = DemoCatalog.films
                .filter { visible($0) && (kind == nil || kind == .movie) }
                .map(filmSummary)
            let book = !profile.isChild && (kind == nil || kind == .book) ? [bookSummary] : []
            return (films + book).filter { needle.isEmpty || $0.name.lowercased().contains(needle) }
        }
    }

    public func titles(query: String?, kind: TitleKind?, options: SearchOptions) async throws -> [TitleSummary] {
        options.demo(try await titles(query: query, kind: kind), name: \.name, year: \.year)
    }

    /// The demo knows no original languages, so that filter leaves every film out and says so.
    public func discover(query: String, kind: TitleKind?, options: SearchOptions) async throws -> Discovered {
        let hits = try await discover(query: query, kind: kind).filter { !options.onlyNew || $0.status == nil }
        let found = options.demo(hits, name: \.name, year: \.year)
        return options.language == nil ? Discovered(hits: found) : Discovered(hits: [], leftOutUnknown: found.count)
    }

    public func title(id: Int) async throws -> TitleDetail {
        try locked {
            if id == DemoCatalog.Book.id { return try bookDetail() }
            guard let film = DemoCatalog.films.first(where: { $0.id == id }), visible(film) else {
                throw APIError.server(status: 404, code: "not_found", message: "no such title")
            }
            var file = MediaFile(
                id: film.id, episodeId: nil, container: "mp4", duration: DemoCatalog.clipLength, relPath: nil,
                streams: [
                    MediaStream(index: 0, kind: "video", codec: "h264", language: nil, channels: nil, width: 1280, height: film.height, default: true),
                    MediaStream(index: 1, kind: "audio", codec: "aac", language: "eng", channels: 2, width: nil, height: nil, default: true),
                ]
            )
            var facts = DemoCatalog.facts(for: film.id)
            if let scores = DemoCatalog.longScores {
                facts?.scores = scores
                file.streams[0].height = 2160
                file.streams.append(MediaStream(index: 2, kind: "subtitle", codec: "subrip", language: "ger", channels: nil, width: nil, height: nil, default: false))
            }
            let title = Title(id: film.id, kind: .movie, name: film.name, originalName: nil, year: film.year,
                              wikidataId: film.wikidataId, imdbId: nil, tvmazeId: nil, fileCount: 1)
            return TitleDetail(title: title, episodes: [], files: [file], progress: progress[film.id].map { [$0] } ?? [], age: DemoCatalog.longTexts ? 12 : nil,
                               stars: whole(stars[activeProfileId]?[film.id]), rating: stars[activeProfileId]?[film.id], starStep: 0.5,
                               review: review(film.id, offered: ["story", "acting", "picture", "sound"]),
                               onWatchlist: listed[activeProfileId]?[film.id] != nil,
                               seenElsewhere: manual[activeProfileId]?.contains(film.id) == true,
                               lastWatchedAt: lastSeen(film.id)?.at, watchedSources: lastSeen(film.id)?.sources,
                               facts: facts, household: householdViews(film.id))
        }
    }

    /// What the other demo profile saw and rated, as the server sends it (#1, D101): only profiles
    /// that share views, the latest first.
    private func householdViews(_ id: Int) -> [HouseholdView]? {
        let views = [Self.adult, Self.child]
            .filter { $0.id != activeProfileId && (shareViews[$0.id] ?? false) }
            .compactMap { other -> HouseholdView? in
                let at = seen[other.id]?[id]?.at
                let rating = stars[other.id]?[id]
                guard at != nil || rating != nil else { return nil }
                return HouseholdView(profile: other.name, watchedAt: at, rating: rating)
            }
            .sorted { ($0.watchedAt ?? 0, $0.profile) > ($1.watchedAt ?? 0, $1.profile) }
        return views.isEmpty ? nil : views
    }

    private func bookDetail() throws -> TitleDetail {
        let b = DemoCatalog.Book.self
        guard !profile.isChild else { throw APIError.server(status: 404, code: "not_found", message: "no such title") }
        let files = [
            MediaFile(id: b.ebookFile, episodeId: nil, container: "epub", duration: nil, relPath: nil, streams: []),
            MediaFile(id: b.audiobookFile, episodeId: nil, container: "m4a", duration: b.audiobookLength, relPath: nil,
                      streams: [MediaStream(index: 0, kind: "audio", codec: "aac", language: "ger", channels: 1, width: nil, height: nil, default: true)]),
        ]
        let ebook = WorkFormat(format: .ebook, files: [b.ebookFile], chapters: b.chapters.enumerated().map {
            FormatChapter(title: $0.element, fileId: b.ebookFile, href: "kapitel-\($0.offset + 1).xhtml")
        })
        // The excerpt holds the beginning of the first chapter.
        let audiobook = WorkFormat(format: .audiobook, files: [b.audiobookFile], duration: b.audiobookLength,
                                   chapters: [FormatChapter(title: b.chapters[0], fileId: b.audiobookFile, start: 0, offset: 0)])
        let title = Title(id: b.id, kind: .book, name: b.name, originalName: nil, year: b.year, wikidataId: nil, imdbId: nil, tvmazeId: nil,
                          fileCount: files.count, authors: b.authors, poster: b.cover, posterAspect: 2.0 / 3.0, overview: b.overview)
        return TitleDetail(title: title, episodes: [], files: files, formats: [ebook, audiobook], progress: [], age: nil,
                           stars: whole(stars[activeProfileId]?[b.id]), rating: stars[activeProfileId]?[b.id], starStep: 0.5,
                           review: review(b.id, offered: ["story", "characters", "style", "narration"]),
                           onWatchlist: listed[activeProfileId]?[b.id] != nil,
                           seenElsewhere: manual[activeProfileId]?.contains(b.id) == true,
                           facts: TitleFacts(writtenBy: b.authors.map { CastMember(name: $0) }))
    }

    public func continueWatching() async throws -> [ContinueItem] {
        locked {
            progress.values
                .filter { !$0.watched && $0.position > 0 }
                .compactMap { p -> ContinueItem? in
                    guard let film = DemoCatalog.films.first(where: { $0.id == p.fileId }), visible(film) else { return nil }
                    return ContinueItem(fileId: p.fileId, position: p.position, duration: p.duration, watched: false,
                                        updatedAt: p.updatedAt, titleId: film.id, title: film.name, kind: .movie,
                                        season: nil, episode: nil, episodeName: nil)
                }
                .sorted { $0.updatedAt > $1.updatedAt }
        }
    }

    public func startPlayback(fileId: Int, capabilities: DeviceCapabilities, audioLanguage: String?) async throws -> PlaybackDecision {
        _ = try await title(id: fileId)
        guard let url = DemoCatalog.clipURL(fileId: fileId) else {
            throw APIError.server(status: 500, code: "file_unreadable", message: "demo clip missing from the app")
        }
        return locked {
            playbacks += 1
            return PlaybackDecision(
                playback: "demo-\(playbacks)", mode: "direct", reason: "demo clip in the app", url: url.absoluteString,
                duration: DemoCatalog.clipLength, audioStream: 1,
                audioTracks: [AudioTrack(index: 1, codec: "aac", language: "eng", channels: 2, title: nil)],
                resume: progress[fileId], remote: false
            )
        }
    }

    public func streamURL(for decision: PlaybackDecision) throws -> URL {
        guard let url = URL(string: decision.url), url.isFileURL else { throw APIError.invalidURL(decision.url) }
        return url
    }

    public func saveProgress(fileId: Int, position: Double, duration: Double?) async throws {
        try await saveProgress(fileId: fileId, position: position, duration: duration, profileIds: nil)
    }

    public func saveProgress(fileId: Int, position: Double, duration: Double?, profileIds: [Int]?) async throws {
        try locked {
            let targets = try validatedTogetherProfiles(profileIds, fileId: fileId)
            let total = duration ?? DemoCatalog.clipLength
            let now = Int(Date().timeIntervalSince1970)
            let watched = position >= total * 0.9
            for pid in targets {
                if watched, (pid == activeProfileId ? progress[fileId]?.watched : nil) != true {
                    let before = seen[pid]?[fileId]?.views ?? 0
                    seen[pid, default: [:]][fileId] = (now, before + 1)
                }
                if pid == activeProfileId {
                    progress[fileId] = WatchProgress(fileId: fileId, position: position, duration: total, watched: watched, updatedAt: now)
                }
            }
        }
    }

    public func setWatched(fileId: Int, _ watched: Bool) async throws {
        try locked {
            try known(fileId)
            progress[fileId] = watched
                ? WatchProgress(fileId: fileId, position: DemoCatalog.clipLength, duration: DemoCatalog.clipLength, watched: true,
                                updatedAt: Int(Date().timeIntervalSince1970))
                : nil
        }
    }

    public func hideContinue(fileId: Int) async throws {
        locked { if progress[fileId]?.watched == false { progress[fileId] = nil } }
    }

    public func startTogether(fileId: Int, profileIds: [Int]) async throws -> TogetherView {
        try locked {
            let targets = try validatedTogetherProfiles(profileIds, fileId: fileId)
            let now = Int(Date().timeIntervalSince1970)
            let all = [Self.adult, Self.child]
            let members = targets.compactMap { id in all.first(where: { $0.id == id }).map { TogetherMember(id: $0.id, name: $0.name) } }
            return TogetherView(id: 1, fileId: fileId, titleId: fileId, hostProfileId: activeProfileId, startedAt: now, profiles: members)
        }
    }

    private func validatedTogetherProfiles(_ requested: [Int]?, fileId: Int) throws -> [Int] {
        guard let requested, !requested.isEmpty else { return [activeProfileId] }
        let all = [Self.adult, Self.child]
        let active = all.first { $0.id == activeProfileId }
        var targets = [activeProfileId]
        for pid in requested {
            guard all.contains(where: { $0.id == pid }) else {
                throw APIError.server(status: 403, code: "forbidden", message: "profile does not belong to this account")
            }
            if active?.isChild == true, pid != activeProfileId {
                throw APIError.server(status: 403, code: "forbidden", message: "a child profile cannot add other profiles")
            }
            if !targets.contains(pid) { targets.append(pid) }
        }
        // If the Kids profile participates, only titles allowed for Kids may play.
        if targets.contains(Self.child.id), !DemoCatalog.allowedForChildren.contains(fileId) {
            throw APIError.server(status: 403, code: "forbidden", message: "this title is above the age limit of one of the watching profiles")
        }
        return targets
    }

    public func stopPlayback(_ playback: String) async throws {}

    public func discover(query: String, kind: TitleKind?) async throws -> [DiscoverHit] {
        // The demo has no books (Stufe 2 decision, D81).
        guard kind != .book else { return [] }
        return locked {
            let needle = query.trimmingCharacters(in: .whitespaces).lowercased()
            let present = DemoCatalog.films.filter(visible).map {
                DiscoverHit(kind: .movie, name: $0.name, year: $0.year, wikidataId: $0.wikidataId, tvmazeId: nil, status: "present", titleId: $0.id)
            }
            let wished = Set(wishes.compactMap(\.title.wikidataId))
            let open = DemoCatalog.wishable.map {
                DiscoverHit(kind: .movie, name: $0.name, year: $0.year, wikidataId: $0.wikidataId, tvmazeId: nil,
                            status: wished.contains($0.wikidataId) ? "requested" : nil, titleId: nil)
            }
            return (present + open).filter { needle.isEmpty || $0.name.lowercased().contains(needle) }
        }
    }

    public func request(kind: TitleKind, wikidataId: String?, tvmazeId: Int?, format: BookFormat?, note: String) async throws -> WishRequest {
        try locked {
            guard !profile.isChild else { throw APIError.server(status: 403, code: "forbidden", message: "child profile") }
            guard let film = DemoCatalog.wishable.first(where: { $0.wikidataId == wikidataId }) else {
                throw APIError.server(status: 404, code: "not_found", message: "not in the demo")
            }
            if wishes.contains(where: { $0.title.wikidataId == wikidataId }) {
                throw APIError.server(status: 409, code: "already_requested", message: "")
            }
            let wish = WishRequest(
                id: wishes.count + 1, state: "proposed",
                title: WishTitle(kind: .movie, name: film.name, year: film.year, wikidataId: film.wikidataId, tvmazeId: nil, imdbId: nil),
                note: note, requestedBy: profile.name, viaAgent: false, createdAt: Int(Date().timeIntervalSince1970),
                decidedBy: nil, decidedAt: nil
            )
            wishes.insert(wish, at: 0)
            return wish
        }
    }

    public func requests() async throws -> [WishRequest] {
        locked { wishes }
    }

    /// A title the active profile may see (film or book), for marks and stars.
    private func known(_ id: Int) throws {
        guard entry(id) != nil else { throw APIError.server(status: 404, code: "not_found", message: "no such title") }
    }

    public func history() async throws -> [HistoryItem] {
        locked {
            (seen[activeProfileId] ?? [:]).compactMap { id, seenEntry -> HistoryItem? in
                guard let item = self.entry(id) else { return nil }
                let entry = seenEntry
                let sources = manual[activeProfileId]?.contains(id) == true
                    ? (entry.views > 0 ? [HistorySource.local, HistorySource.manual] : [HistorySource.manual])
                    : [HistorySource.local]
                return HistoryItem(titleId: id, name: item.name, kind: item.kind, year: item.year, lastWatchedAt: entry.at,
                                   views: max(entry.views, 1), sources: sources, stars: whole(stars[activeProfileId]?[id]), rating: stars[activeProfileId]?[id],
                                   onWatchlist: listed[activeProfileId]?[id] != nil, inLibrary: !(DemoCatalog.longTexts && id == 2))
            }
            .sorted { ($0.lastWatchedAt, $0.titleId) > ($1.lastWatchedAt, $1.titleId) }
        }
    }

    public func watchlist() async throws -> [WatchlistItem] {
        locked {
            (listed[activeProfileId] ?? [:]).compactMap { id, added -> WatchlistItem? in
                guard let item = entry(id) else { return nil }
                return WatchlistItem(titleId: id, name: item.name, kind: item.kind, year: item.year, addedAt: added,
                                     stars: whole(stars[activeProfileId]?[id]), rating: stars[activeProfileId]?[id], inLibrary: true)
            }
            .sorted { ($0.addedAt, $0.titleId) > ($1.addedAt, $1.titleId) }
        }
    }

    public func setWatchlist(titleId: Int, listed on: Bool) async throws {
        try locked {
            try known(titleId)
            if on {
                if listed[activeProfileId]?[titleId] == nil {
                    listed[activeProfileId, default: [:]][titleId] = Int(Date().timeIntervalSince1970)
                }
            } else {
                listed[activeProfileId]?[titleId] = nil
            }
        }
    }

    /// When and where the active profile saw a title, as the title page gets it from the server.
    private func lastSeen(_ id: Int) -> (at: Int, sources: [String])? {
        let marked = manual[activeProfileId]?.contains(id) == true
        guard let entry = seen[activeProfileId]?[id] else { return nil }
        let sources = marked ? (entry.views > 0 ? [HistorySource.local, HistorySource.manual] : [HistorySource.manual]) : [HistorySource.local]
        return (entry.at, sources)
    }

    /// Whole stars as the server sends them for older apps: 3.5 becomes 4.
    private func whole(_ rating: Double?) -> Int? { rating.map { Int($0.rounded()) } }

    public func setStars(titleId: Int, stars value: Double?) async throws {
        try locked {
            try known(titleId)
            if let value {
                // The server's rule: 0.5 to 5 in halves.
                guard (0.5...5).contains(value), (value * 2).rounded() == value * 2 else {
                    throw APIError.server(status: 400, code: "invalid", message: "stars must be 0.5 to 5 in steps of 0.5")
                }
                stars[activeProfileId, default: [:]][titleId] = value
            } else {
                stars[activeProfileId]?[titleId] = nil
            }
        }
    }

    private func review(_ id: Int, offered: [String]) -> Review {
        reviews[activeProfileId]?[id] ?? Review(offered: offered)
    }

    public func setReview(titleId: Int, review: Review) async throws {
        try locked {
            try known(titleId)
            guard review.aspects.values.allSatisfy({ (0.5...5).contains($0) && ($0 * 2).rounded() == $0 * 2 }) else {
                throw APIError.server(status: 400, code: "invalid", message: "stars must be 0.5 to 5 in steps of 0.5")
            }
            reviews[activeProfileId, default: [:]][titleId] = review.isEmpty ? nil : review
        }
    }

    /// The server's rule (R17) on the demo data: visible to every chosen profile, seen by none;
    /// watchlist first, then average stars, then name.
    public func tonight(profileIds: [Int], kind: TitleKind?) async throws -> Tonight {
        try locked {
            let all = [Self.adult, Self.child]
            let ids = profileIds.isEmpty ? [activeProfileId] : profileIds
            let chosen = try ids.map { id in
                guard let p = all.first(where: { $0.id == id }) else {
                    throw APIError.server(status: 404, code: "not_found", message: "no such profile")
                }
                return p
            }
            let childIncluded = chosen.contains { $0.isChild }
            let candidates = DemoCatalog.films
                .filter { _ in kind == nil || kind == .movie }
                .filter { !childIncluded || DemoCatalog.allowedForChildren.contains($0.id) }
                .filter { film in !chosen.contains { seen[$0.id]?[film.id] != nil || progress[film.id]?.watched == true } }
                .map { film -> (TonightCandidate, Int, Double) in
                    let wanting = chosen.filter { listed[$0.id]?[film.id] != nil }.map(\.name)
                    let given = chosen.compactMap { stars[$0.id]?[film.id] }
                    let average = given.isEmpty ? 0 : given.reduce(0, +) / Double(given.count)
                    var reasons: [TonightReason] = []
                    if !wanting.isEmpty { reasons.append(TonightReason(code: "watchlist", profiles: wanting)) }
                    if !given.isEmpty { reasons.append(TonightReason(code: "stars", value: average)) }
                    if reasons.isEmpty { reasons.append(TonightReason(code: "unseen")) }
                    let candidate = TonightCandidate(titleId: film.id, name: film.name, kind: .movie, year: film.year, reasons: reasons)
                    return (candidate, wanting.count, average)
                }
                .sorted { ($1.1, $1.2, $0.0.name) < ($0.1, $0.2, $1.0.name) }
                .map(\.0)
            return Tonight(profiles: chosen.map(\.id), maxAge: chosen.compactMap(\.maxAge).min(), candidates: candidates)
        }
    }

    /// Only titles of the demo library; open films under Discover stay unknown to the demo.
    @discardableResult
    public func markSeen(titleId: Int?, kind: TitleKind?, wikidataId: String?, tvmazeId: Int?) async throws -> Int {
        try locked {
            guard let id = titleId ?? DemoCatalog.films.first(where: { $0.wikidataId == wikidataId })?.id else {
                throw APIError.server(status: 404, code: "title_not_found", message: "not in the demo")
            }
            try known(id)
            manual[activeProfileId, default: []].insert(id)
            if seen[activeProfileId]?[id] == nil {
                seen[activeProfileId, default: [:]][id] = (Int(Date().timeIntervalSince1970), 0)
            }
            return id
        }
    }

    /// The demo's files are part of the app; its rights do not include deleting.
    public func removeTitle(id: Int, scope: RemoveScope, episodeId: Int?) async throws {
        throw APIError.server(status: 403, code: "forbidden", message: "the demo cannot delete")
    }

    public func unmarkSeen(titleId: Int) async throws {
        try locked {
            try known(titleId)
            manual[activeProfileId]?.remove(titleId)
            if seen[activeProfileId]?[titleId]?.views == 0 { seen[activeProfileId]?[titleId] = nil }
        }
    }

    public func openHistory() async throws -> [OpenHistoryGroup] { [] }

    public func resolveHistory(key: String, titleId: Int?) async throws {
        throw APIError.server(status: 404, code: "not_found", message: "the demo has no provider entries")
    }

    /// Ends the demo; nothing is stored anywhere.
    public func deleteAccount() async throws {}

    public func signOut() async throws {}

    // MARK: Books and audiobooks

    public func continueBooks() async throws -> [ContinueBook] {
        locked {
            guard !profile.isChild else { return [] }
            return books.values
                .filter { !$0.finished && $0.fraction > 0 }
                .map { p in
                    ContinueBook(titleId: DemoCatalog.Book.id, title: DemoCatalog.Book.name, authors: DemoCatalog.Book.authors, format: p.format,
                                 fileId: p.fileId, locator: p.locator, chapter: p.chapter, fraction: p.fraction, finished: false,
                                 updatedAt: p.updatedAt, poster: DemoCatalog.Book.cover)
                }
                .sorted { $0.updatedAt > $1.updatedAt }
        }
    }

    public func reading(titleId: Int) async throws -> Reading {
        try locked {
            guard titleId == DemoCatalog.Book.id, !profile.isChild else {
                throw APIError.server(status: 404, code: "not_found", message: "no such title")
            }
            return Reading(progress: BookFormat.allCases.compactMap { books[$0] }, offers: [])
        }
    }

    public func saveReading(titleId: Int, fileId: Int, locator: ReadingLocator, chapter: Int?, fraction: Double, finished: Bool) async throws {
        try locked {
            guard titleId == DemoCatalog.Book.id, !profile.isChild else {
                throw APIError.server(status: 404, code: "not_found", message: "no such title")
            }
            let format: BookFormat = fileId == DemoCatalog.Book.audiobookFile ? .audiobook : .ebook
            books[format] = BookProgress(format: format, fileId: fileId, locator: locator, chapter: chapter, fraction: min(max(fraction, 0), 1),
                                         finished: finished, updatedAt: Int(Date().timeIntervalSince1970))
        }
    }

    public func openBook(fileId: Int) async throws -> OpenedBook {
        let b = DemoCatalog.Book.self
        return try locked {
            guard !profile.isChild else { throw APIError.server(status: 404, code: "not_found", message: "no such file") }
            switch fileId {
            case b.ebookFile:
                let spine = b.chapters.indices.map { i -> EpubSpineItem in
                    let path = "kapitel-\(i + 1).xhtml"
                    return EpubSpineItem(path: path, url: "/api/v1/book/\(b.token)/epub/\(path)")
                }
                let toc = b.chapters.enumerated().map { EpubTocItem(title: $0.element, spine: $0.offset, fragment: "kapitel-\($0.offset + 1)") }
                return OpenedBook(token: b.token, fileId: fileId, titleId: b.id, format: .ebook, container: "epub",
                                  url: "/api/v1/book/\(b.token)/epub/", epub: EpubInfo(spine: spine, toc: toc, language: "de"))
            case b.audiobookFile:
                return OpenedBook(token: b.token, fileId: fileId, titleId: b.id, format: .audiobook, container: "m4a",
                                  url: "demo:book/hoerbuch.m4a", epub: nil)
            default:
                throw APIError.server(status: 404, code: "not_found", message: "no such file")
            }
        }
    }

    /// Demo paths are files in the app bundle; nothing goes to a network.
    public func serverURL(path: String) throws -> URL {
        guard let url = DemoCatalog.bookURL(path: path) else { throw APIError.invalidURL(path) }
        return url
    }

    public func artwork(path: String) async throws -> Data {
        guard let url = DemoCatalog.bookURL(path: path) else { throw APIError.invalidURL(path) }
        return try Data(contentsOf: url)
    }

    public func area(_ area: String, genre: String?, audience: AudienceFilter?, format: BookFormat?) async throws -> AreaPage {
        locked {
            let kidsOnly = audience == .kids || audience == .family || profile.isChild
            let allTitles: [TitleSummary]
            switch area {
            case "movies":
                allTitles = DemoCatalog.films
                    .filter { visible($0) && (!kidsOnly || DemoCatalog.allowedForChildren.contains($0.id)) }
                    .map(filmSummary)
            case "books":
                // The demo work has both formats, so every format filter keeps it.
                allTitles = (!profile.isChild && !kidsOnly) ? [bookSummary] : []
            default:
                allTitles = []
            }
            func capitalize(_ s: String) -> String {
                let t = s.trimmingCharacters(in: .whitespaces)
                guard let first = t.first else { return "" }
                return first.uppercased() + t.dropFirst()
            }
            var counts: [String: (label: String, count: Int)] = [:]
            for t in allTitles {
                let genres = DemoCatalog.facts(for: t.id)?.genres ?? []
                for g in Set(genres.map { $0.lowercased() }) {
                    let existing = counts[g]
                    counts[g] = (existing?.label ?? capitalize(g), (existing?.count ?? 0) + 1)
                }
            }
            let genreList = counts.values
                .sorted { ($0.count, $1.label) > ($1.count, $0.label) }
                .map { GenreCount(name: $0.label, count: $0.count) }
            let filtered: [TitleSummary] = if let genre, !genre.isEmpty {
                allTitles.filter { t in
                    (DemoCatalog.facts(for: t.id)?.genres ?? []).contains { $0.caseInsensitiveCompare(genre) == .orderedSame }
                }
            } else {
                allTitles
            }
            let seenIds = Set((seen[activeProfileId] ?? [:]).keys)
            var affinity: [String: (String, Int)] = [:]
            for id in seenIds.union(Set((listed[activeProfileId] ?? [:]).keys)) {
                for g in DemoCatalog.facts(for: id)?.genres ?? [] {
                    let k = g.lowercased()
                    affinity[k] = (capitalize(g), (affinity[k]?.1 ?? 0) + 1)
                }
            }
            let forYou: [AreaSuggestion] = filtered
                .filter { !seenIds.contains($0.id) }
                .compactMap { t in
                    let genres = DemoCatalog.facts(for: t.id)?.genres ?? []
                    guard let best = genres.compactMap({ affinity[$0.lowercased()] }).max(by: { $0.1 < $1.1 }) else { return nil }
                    return AreaSuggestion(titleId: t.id, name: t.name, kind: t.kind, year: t.year, poster: t.poster, posterAspect: t.posterAspect,
                                          reason: TonightReason(code: "history", value: Double(best.1), genre: best.0))
                }
            let popular: [AreaSuggestion] = filtered
                .filter { !seenIds.contains($0.id) }
                .map { t in
                    AreaSuggestion(titleId: t.id, name: t.name, kind: t.kind, year: t.year, poster: t.poster, posterAspect: t.posterAspect,
                                   reason: TonightReason(code: "new"))
                }
            return AreaPage(
                area: area,
                audience: AreaAudience(kidsMaxAge: 6, familyMaxAge: Self.child.maxAge),
                genres: genreList,
                titles: filtered,
                forYou: forYou,
                popular: popular,
                truncated: false
            )
        }
    }
}
