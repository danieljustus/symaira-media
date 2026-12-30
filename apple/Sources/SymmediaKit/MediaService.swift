import Foundation

/// Everything the app's screens need, live from the server or from the demo data (R45). The
/// views only see this protocol, so the demo mode runs the same screens without a network.
public protocol MediaService: Sendable {
    func me() async throws -> Me
    func profiles() async throws -> ProfileList
    /// Whether the other profiles of this server see what the active profile watched and rated
    /// (#1, D101). Older servers have no such setting and reject it.
    func setShareViews(_ share: Bool) async throws
    func switchProfile(id: Int, pin: String?, password: String?) async throws
    /// A new profile of the own account, with `profiles.manage` (D110). Returns its id.
    func createProfile(name: String, isChild: Bool, maxAge: Int?) async throws -> Int
    func titles(query: String?, kind: TitleKind?) async throws -> [TitleSummary]
    func title(id: Int) async throws -> TitleDetail
    func continueWatching() async throws -> [ContinueItem]
    func startPlayback(fileId: Int, capabilities: DeviceCapabilities, audioLanguage: String?) async throws -> PlaybackDecision
    /// Where the player loads the decision's stream from.
    func streamURL(for decision: PlaybackDecision) throws -> URL
    func saveProgress(fileId: Int, position: Double, duration: Double?) async throws
    func stopPlayback(_ playback: String) async throws
    /// Marks a file as watched for the active profile, or as not watched; only for servers that
    /// say so in `Me`.
    func setWatched(fileId: Int, _ watched: Bool) async throws
    /// Takes a film or series out of Continue until something of it plays again.
    func hideContinue(fileId: Int) async throws
    /// Titles not here yet; `kind` `book` finds works, `nil` films (the server's default).
    func discover(query: String, kind: TitleKind?) async throws -> [DiscoverHit]
    /// `titles` and `discover` sorted and filtered (#61); only for servers that say so in `Me`.
    func titles(query: String?, kind: TitleKind?, options: SearchOptions) async throws -> [TitleSummary]
    func discover(query: String, kind: TitleKind?, options: SearchOptions) async throws -> Discovered
    /// A wish for a book no source has an id for: title and authors instead (#47).
    func requestBook(name: String, authors: [String], format: BookFormat) async throws -> WishRequest
    /// A wish; books name the format.
    func request(kind: TitleKind, wikidataId: String?, tvmazeId: Int?, format: BookFormat?, note: String) async throws -> WishRequest
    func requests() async throws -> [WishRequest]
    /// Requests nobody has decided about yet: all of the server for accounts that may approve.
    func openRequests() async throws -> [WishRequest]
    func seriesEpisodes(tvmazeId: Int) async throws -> [SeriesEpisodeChoice]
    func requestEpisode(tvmazeId: Int, season: Int, episode: Int?) async throws -> WishRequest
    /// History of the active profile, newest first (R16).
    func history() async throws -> [HistoryItem]
    func watchlist() async throws -> [WatchlistItem]
    func setWatchlist(titleId: Int, listed: Bool) async throws
    /// 0.5 to 5 stars in halves (whole ones for servers before half stars); `nil` removes them.
    func setStars(titleId: Int, stars: Double?) async throws
    /// Replaces the profile's note and stars per aspect (D129).
    func setReview(titleId: Int, review: Review) async throws
    /// Suggestions none of the chosen profiles has seen (R17); empty means the active profile.
    func tonight(profileIds: [Int], kind: TitleKind?) async throws -> Tonight
    /// "Seen elsewhere" (source `manual`): a known title, or a film by Wikidata id / a series by
    /// TVmaze id that the server fetches from open metadata. Returns the title id.
    @discardableResult
    func markSeen(titleId: Int?, kind: TitleKind?, wikidataId: String?, tvmazeId: Int?) async throws -> Int
    /// Removes the hand-made views of a title.
    func unmarkSeen(titleId: Int) async throws
    /// Provider entries without a title yet.
    func openHistory() async throws -> [OpenHistoryGroup]
    /// Assigns a group to a title, or ignores it when `titleId` is `nil`.
    func resolveHistory(key: String, titleId: Int?) async throws
    /// Moves the files of a title (or of one episode) to the server's trash; needs the right to
    /// delete (`Permissions.canDelete`). `.forget` also clears the active profile's history,
    /// stars, progress, reading position and watchlist entry of it.
    func removeTitle(id: Int, scope: RemoveScope, episodeId: Int?) async throws
    /// Deletes the own account with profiles, history and devices (R54).
    func deleteAccount() async throws
    /// Signs this device out; the server removes the device.
    func signOut() async throws

    // Books and audiobooks (Stufe 2). The demo has none (plan decision); defaults below.
    /// "Weiterlesen" and "Weiterhören" of the active profile.
    func continueBooks() async throws -> [ContinueBook]
    /// Films and episodes plus books and audiobooks started, in one answer: Home needs both and
    /// the server sends them together (`GET /continue`).
    func continuing() async throws -> Continuing
    func reading(titleId: Int) async throws -> Reading
    func saveReading(titleId: Int, fileId: Int, locator: ReadingLocator, chapter: Int?, fraction: Double, finished: Bool) async throws
    /// A token for one book file; for EPUB with reading order and contents.
    func openBook(fileId: Int) async throws -> OpenedBook
    /// Full URL of a server path such as `OpenedBook.url`.
    func serverURL(path: String) throws -> URL
    /// Image bytes of a cover path from `TitleSummary.poster` or `.backdrop`.
    func artwork(path: String) async throws -> Data
    /// Highlights, notes and bookmarks of the active profile in a work, deleted ones included (D91).
    func annotations(titleId: Int) async throws -> [BookAnnotation]
    /// Stores one annotation unless the server has a newer version; returns the server's version.
    func saveAnnotation(titleId: Int, _ annotation: BookAnnotation) async throws -> BookAnnotation
    /// Adds an EPUB or PDF to the server's book library (D91); `progress` gets the share sent.
    func uploadBook(file: URL, name: String, progress: @escaping @Sendable (Double) -> Void) async throws -> UploadedBook
    /// A cover for a book file that has none, as JPEG: the first page of an added PDF.
    func uploadCover(fileId: Int, jpeg: Data) async throws

    /// Wish quotas with what is left, free space of the libraries (activity page).
    func activity() async throws -> Activity
    /// The server's outside services with their state, for the owner (D103); older servers and
    /// other accounts get none.
    func services() async throws -> [ServiceStatus]
    /// A person's films and series, in the library or not (TestFlight feedback ABcddT7B).
    func personTitles(qid: String) async throws -> PersonTitles
    /// Facts of a title not in the library, for its preview (TestFlight feedback
    /// AFu-K1WS6sPFXbid5jze3LI); nil when Wikidata knows nothing or the server is older.
    func discoverFacts(kind: TitleKind, wikidataId: String) async throws -> TitleFacts?
    /// The YouTube trailer the server found for a film or series without one in Wikidata
    /// (D105, via TMDB); nil when none is known or the server is older.
    func trailer(kind: TitleKind, wikidataId: String) async throws -> Trailer?
    /// "Watch Now" (D108): wishes a film or an episode only to watch it right away; the server
    /// fetches what is watched and removes it unless it is kept.
    func watchNow(_ target: WatchNowTarget) async throws -> WatchNowStatus
    func watchNowStatus(id: Int) async throws -> WatchNowStatus
    func keepWatchNow(id: Int) async throws -> WatchNowStatus
    func removeWatchNow(id: Int) async throws
    /// One media area page (`movies`, `series`, `books`) with genres, titles, "For You" and
    /// "Popular" (D95, issue #76); `format` narrows the books area to e-books or audiobooks (D107).
    func area(_ area: String, genre: String?, audience: AudienceFilter?, format: BookFormat?) async throws -> AreaPage

    // Watching together across profiles of one account on one device (issue #77).
    func startPlayback(fileId: Int, capabilities: DeviceCapabilities, audioLanguage: String?, profileIds: [Int]?, watchSessionId: Int?) async throws -> PlaybackDecision
    func saveProgress(fileId: Int, position: Double, duration: Double?, profileIds: [Int]?) async throws
    /// A place kept on the device while the server was away, with the time somebody was there: a
    /// newer one on the server stays.
    func send(_ entry: OfflineWatch) async throws
    func send(_ entry: OfflineReading) async throws
    func startTogether(fileId: Int, profileIds: [Int]) async throws -> TogetherView
    func endTogether(id: Int) async throws
    func currentTogether() async throws -> TogetherView?

    // Multi-device watch sessions (issue #78) and guest visits (issue #79).
    func createWatchSession(fileId: Int, position: Double, duration: Double?) async throws -> WatchSessionResponse
    func joinWatchSession(id: Int?, code: String) async throws -> WatchSession
    func watchSession(id: Int, newCode: Bool) async throws -> WatchSessionResponse
    func updateWatchSession(id: Int, position: Double, duration: Double?, playing: Bool, updatedAt: Int?) async throws -> WatchSession
    func leaveWatchSession(id: Int) async throws
    func guestInvite(sessionId: Int) async throws -> GuestInvite
    func joinWatchSessionAsGuest(id: Int?, code: String) async throws -> WatchSession
    func foreignViews() async throws -> [ForeignView]
    func resumeForeignView(id: Int) async throws -> ForeignViewResume
}

/// What Home shows first: what the active profile started and has not finished, and the wishes
/// that came and wait to be started (D120).
public struct Continuing: Sendable {
    public var watching: [ContinueItem]
    public var books: [ContinueBook]
    public var arrived: [Arrival]

    public init(watching: [ContinueItem], books: [ContinueBook], arrived: [Arrival] = []) {
        self.watching = watching
        self.books = books
        self.arrived = arrived
    }
}

/// What `MediaService.removeTitle` takes away.
public enum RemoveScope: String, Codable, Sendable {
    /// The media files only; history and rating stay.
    case files
    /// The media files and everything the active profile has on the title.
    case forget
}

public extension MediaService {
    /// Services without a server (tests, previews) keep no marks.
    func setWatched(fileId: Int, _ watched: Bool) async throws {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    func hideContinue(fileId: Int) async throws {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    /// Services without a server (tests, previews, the demo) add no profiles.
    func createProfile(name: String, isChild: Bool, maxAge: Int?) async throws -> Int {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    /// Services without a server (tests, previews) cannot delete.
    func removeTitle(id: Int, scope: RemoveScope, episodeId: Int?) async throws {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    /// Nothing to share on a server that has no profiles to share with.
    func setShareViews(_ share: Bool) async throws {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    func seriesEpisodes(tvmazeId: Int) async throws -> [SeriesEpisodeChoice] { [] }
    func requestEpisode(tvmazeId: Int, season: Int, episode: Int?) async throws -> WishRequest {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    func continueBooks() async throws -> [ContinueBook] { [] }
    func openRequests() async throws -> [WishRequest] { try await requests().filter { $0.state == "proposed" } }
    func continuing() async throws -> Continuing {
        Continuing(watching: try await continueWatching(), books: try await continueBooks())
    }
    func reading(titleId: Int) async throws -> Reading { Reading(progress: [], offers: []) }
    func saveReading(titleId: Int, fileId: Int, locator: ReadingLocator, chapter: Int?, fraction: Double, finished: Bool) async throws {}
    func openBook(fileId: Int) async throws -> OpenedBook { throw APIError.server(status: 404, code: "not_found", message: "no books here") }
    func serverURL(path: String) throws -> URL { throw APIError.invalidURL(path) }
    func artwork(path: String) async throws -> Data { throw APIError.invalidURL(path) }
    /// Without a server the reader keeps annotations on the device only.
    func annotations(titleId: Int) async throws -> [BookAnnotation] { [] }
    func saveAnnotation(titleId: Int, _ annotation: BookAnnotation) async throws -> BookAnnotation { annotation }
    func uploadBook(file: URL, name: String, progress: @escaping @Sendable (Double) -> Void) async throws -> UploadedBook {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    func activity() async throws -> Activity { Activity(quotas: [], storage: []) }
    func services() async throws -> [ServiceStatus] { [] }
    func uploadCover(fileId: Int, jpeg: Data) async throws {}
    /// The demo knows no people.
    func personTitles(qid: String) async throws -> PersonTitles {
        throw APIError.server(status: 404, code: "not_found", message: "no people here")
    }
    /// The demo shows nothing it cannot back.
    func discoverFacts(kind: TitleKind, wikidataId: String) async throws -> TitleFacts? { nil }
    func trailer(kind: TitleKind, wikidataId: String) async throws -> Trailer? { nil }
    func titles(query: String?, kind: TitleKind?, options: SearchOptions) async throws -> [TitleSummary] {
        try await titles(query: query, kind: kind)
    }
    func discover(query: String, kind: TitleKind?, options: SearchOptions) async throws -> Discovered {
        Discovered(hits: try await discover(query: query, kind: kind))
    }
    func requestBook(name: String, authors: [String], format: BookFormat) async throws -> WishRequest {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    /// Only a server can fetch something to watch now.
    func watchNow(_ target: WatchNowTarget) async throws -> WatchNowStatus {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    func watchNowStatus(id: Int) async throws -> WatchNowStatus {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
    func keepWatchNow(id: Int) async throws -> WatchNowStatus {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    func removeWatchNow(id: Int) async throws {
        throw APIError.server(status: 403, code: "forbidden", message: "not available here")
    }
    func area(_ area: String, genre: String?, audience: AudienceFilter?, format: BookFormat?) async throws -> AreaPage { .empty(area) }
    func startPlayback(fileId: Int, capabilities: DeviceCapabilities, audioLanguage: String?, profileIds: [Int]?, watchSessionId: Int?) async throws -> PlaybackDecision {
        try await startPlayback(fileId: fileId, capabilities: capabilities, audioLanguage: audioLanguage)
    }
    func saveProgress(fileId: Int, position: Double, duration: Double?, profileIds: [Int]?) async throws {
        try await saveProgress(fileId: fileId, position: position, duration: duration)
    }
    func send(_ entry: OfflineWatch) async throws {
        try await saveProgress(fileId: entry.fileId, position: entry.position, duration: entry.duration, profileIds: entry.profileIds)
    }
    func send(_ entry: OfflineReading) async throws {
        try await saveReading(titleId: entry.titleId, fileId: entry.fileId, locator: entry.locator, chapter: entry.chapter,
                              fraction: entry.fraction, finished: entry.finished)
    }
    func startTogether(fileId: Int, profileIds: [Int]) async throws -> TogetherView {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
    func endTogether(id: Int) async throws {}
    func currentTogether() async throws -> TogetherView? { nil }
    func createWatchSession(fileId: Int, position: Double, duration: Double?) async throws -> WatchSessionResponse {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
    func joinWatchSession(id: Int?, code: String) async throws -> WatchSession {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
    func watchSession(id: Int, newCode: Bool) async throws -> WatchSessionResponse {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
    func updateWatchSession(id: Int, position: Double, duration: Double?, playing: Bool, updatedAt: Int?) async throws -> WatchSession {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
    func leaveWatchSession(id: Int) async throws {}
    func guestInvite(sessionId: Int) async throws -> GuestInvite {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
    func joinWatchSessionAsGuest(id: Int?, code: String) async throws -> WatchSession {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
    func foreignViews() async throws -> [ForeignView] { [] }
    func resumeForeignView(id: Int) async throws -> ForeignViewResume {
        throw APIError.server(status: 404, code: "not_found", message: "not available here")
    }
}

/// `MediaService` against a paired server.
public struct LiveMediaService: MediaService {
    public let client: APIClient

    public init(server: StoredServer, session: URLSession = .shared) {
        client = APIClient(base: server.url, token: server.token, session: session)
    }

    public init(client: APIClient) {
        self.client = client
    }

    public func me() async throws -> Me {
        try await client.get("/api/v1/me")
    }

    public func profiles() async throws -> ProfileList {
        try await client.get("/api/v1/profiles")
    }

    public func setShareViews(_ share: Bool) async throws {
        struct Body: Encodable, Sendable { var shareViews: Bool }
        try await client.send("PATCH", "/api/v1/me", body: Body(shareViews: share))
    }

    public func switchProfile(id: Int, pin: String?, password: String?) async throws {
        struct Body: Encodable, Sendable {
            var pin: String?
            var password: String?
        }
        struct Answer: Decodable { var activeProfileId: Int }
        let _: Answer = try await client.send("POST", "/api/v1/profiles/\(id)/switch", body: Body(pin: pin, password: password))
    }

    public func createProfile(name: String, isChild: Bool, maxAge: Int?) async throws -> Int {
        struct Body: Encodable, Sendable {
            var name: String
            var isChild: Bool
            var maxAge: Int?
        }
        struct Answer: Decodable { var id: Int }
        let answer: Answer = try await client.send("POST", "/api/v1/profiles", body: Body(name: name, isChild: isChild, maxAge: maxAge))
        return answer.id
    }

    public func titles(query: String?, kind: TitleKind?) async throws -> [TitleSummary] {
        try await titles(query: query, kind: kind, options: SearchOptions())
    }

    public func titles(query: String?, kind: TitleKind?, options: SearchOptions) async throws -> [TitleSummary] {
        struct Answer: Decodable { var titles: [TitleSummary] }
        var items: [URLQueryItem] = []
        if let query, !query.isEmpty { items.append(URLQueryItem(name: "q", value: query)) }
        if let kind { items.append(URLQueryItem(name: "kind", value: kind.rawValue)) }
        items += options.libraryQuery
        return try await client.get("/api/v1/titles", query: items, as: Answer.self).titles
    }

    public func title(id: Int) async throws -> TitleDetail {
        try await client.get("/api/v1/titles/\(id)")
    }

    public func continueWatching() async throws -> [ContinueItem] {
        struct Answer: Decodable { var items: [ContinueItem] }
        return try await client.get("/api/v1/continue", as: Answer.self).items
    }

    public func setWatched(fileId: Int, _ watched: Bool) async throws {
        try await client.send(watched ? "PUT" : "DELETE", "/api/v1/files/\(fileId)/watched")
    }

    public func hideContinue(fileId: Int) async throws {
        try await client.send("DELETE", "/api/v1/continue/\(fileId)")
    }

    public func continuing() async throws -> Continuing {
        // Older servers answer without `books` or `arrived`.
        struct Answer: Decodable { var items: [ContinueItem]; var books: [ContinueBook]?; var arrived: [Arrival]? }
        let answer = try await client.get("/api/v1/continue", as: Answer.self)
        return Continuing(watching: answer.items, books: answer.books ?? [], arrived: answer.arrived ?? [])
    }

    public func artwork(path: String) async throws -> Data {
        try await client.data(path)
    }

    public func startPlayback(fileId: Int, capabilities: DeviceCapabilities, audioLanguage: String?) async throws -> PlaybackDecision {
        try await startPlayback(fileId: fileId, capabilities: capabilities, audioLanguage: audioLanguage, profileIds: nil, watchSessionId: nil)
    }

    public func startPlayback(fileId: Int, capabilities: DeviceCapabilities, audioLanguage: String?, profileIds: [Int]?, watchSessionId: Int?) async throws -> PlaybackDecision {
        struct Body: Encodable, Sendable {
            var fileId: Int
            var capabilities: DeviceCapabilities
            var audioLanguage: String?
            var profileIds: [Int]?
            var watchSessionId: Int?
        }
        let ids = profileIds.flatMap { $0.isEmpty ? nil : $0 }
        return try await client.send(
            "POST", "/api/v1/playback",
            body: Body(fileId: fileId, capabilities: capabilities, audioLanguage: audioLanguage, profileIds: ids, watchSessionId: watchSessionId)
        )
    }

    public func streamURL(for decision: PlaybackDecision) throws -> URL {
        try client.url(path: decision.url)
    }

    public func saveProgress(fileId: Int, position: Double, duration: Double?) async throws {
        try await saveProgress(fileId: fileId, position: position, duration: duration, profileIds: nil)
    }

    public func saveProgress(fileId: Int, position: Double, duration: Double?, profileIds: [Int]?) async throws {
        try await put(fileId: fileId, position: position, duration: duration, profileIds: profileIds, at: nil)
    }

    public func send(_ entry: OfflineWatch) async throws {
        try await put(fileId: entry.fileId, position: entry.position, duration: entry.duration, profileIds: entry.profileIds, at: entry.at)
    }

    private func put(fileId: Int, position: Double, duration: Double?, profileIds: [Int]?, at: Date?) async throws {
        struct Body: Encodable, Sendable {
            var fileId: Int
            var position: Double
            var duration: Double?
            var profileIds: [Int]?
            var at: Int?
        }
        let ids = profileIds.flatMap { $0.isEmpty ? nil : $0 }
        let body = Body(fileId: fileId, position: position, duration: duration, profileIds: ids, at: at.map { Int($0.timeIntervalSince1970) })
        try await client.send("PUT", "/api/v1/progress", body: body)
    }

    public func startTogether(fileId: Int, profileIds: [Int]) async throws -> TogetherView {
        struct Body: Encodable, Sendable {
            var fileId: Int
            var profileIds: [Int]
        }
        struct Answer: Decodable { var view: TogetherView }
        let answer: Answer = try await client.send("POST", "/api/v1/together", body: Body(fileId: fileId, profileIds: profileIds))
        return answer.view
    }

    public func endTogether(id: Int) async throws {
        try await client.send("DELETE", "/api/v1/together/\(id)")
    }

    public func currentTogether() async throws -> TogetherView? {
        struct Answer: Decodable { var view: TogetherView? }
        return try await client.get("/api/v1/together/current", as: Answer.self).view
    }

    public func createWatchSession(fileId: Int, position: Double, duration: Double?) async throws -> WatchSessionResponse {
        struct Body: Encodable, Sendable {
            var fileId: Int
            var position: Double
            var duration: Double?
        }
        return try await client.send("POST", "/api/v1/watch-sessions", body: Body(fileId: fileId, position: position, duration: duration))
    }

    public func joinWatchSession(id: Int?, code: String) async throws -> WatchSession {
        struct Body: Encodable, Sendable { var joinCode: String }
        struct Answer: Decodable { var session: WatchSession }
        let key = id.map(String.init) ?? "code"
        let answer: Answer = try await client.send("POST", "/api/v1/watch-sessions/\(key)/join", body: Body(joinCode: code))
        return answer.session
    }

    public func watchSession(id: Int, newCode: Bool) async throws -> WatchSessionResponse {
        let query = newCode ? [URLQueryItem(name: "new_code", value: "true")] : []
        return try await client.get("/api/v1/watch-sessions/\(id)", query: query)
    }

    public func updateWatchSession(id: Int, position: Double, duration: Double?, playing: Bool, updatedAt: Int?) async throws -> WatchSession {
        struct Body: Encodable, Sendable {
            var position: Double
            var duration: Double?
            var playing: Bool
            var updatedAt: Int?
        }
        struct Answer: Decodable { var session: WatchSession }
        let answer: Answer = try await client.send(
            "PUT", "/api/v1/watch-sessions/\(id)",
            body: Body(position: position, duration: duration, playing: playing, updatedAt: updatedAt)
        )
        return answer.session
    }

    public func leaveWatchSession(id: Int) async throws {
        try await client.send("DELETE", "/api/v1/watch-sessions/\(id)")
    }

    public func guestInvite(sessionId: Int) async throws -> GuestInvite {
        try await client.get("/api/v1/watch-sessions/\(sessionId)/invite")
    }

    public func joinWatchSessionAsGuest(id: Int?, code: String) async throws -> WatchSession {
        struct Body: Encodable, Sendable { var joinCode: String }
        struct Answer: Decodable { var session: WatchSession }
        let key = id.map(String.init) ?? "code"
        let answer: Answer = try await client.send("POST", "/api/v1/watch-sessions/\(key)/guests", body: Body(joinCode: code))
        return answer.session
    }

    public func foreignViews() async throws -> [ForeignView] {
        struct Answer: Decodable { var items: [ForeignView] }
        do {
            return try await client.get("/api/v1/foreign-views", as: Answer.self).items
        } catch APIError.server(status: 404, _, _) {
            // Older servers before guest watch sessions know no such route.
            return []
        }
    }

    public func resumeForeignView(id: Int) async throws -> ForeignViewResume {
        try await client.send("POST", "/api/v1/foreign-views/\(id)/resume")
    }

    public func stopPlayback(_ playback: String) async throws {
        try await client.send("DELETE", "/api/v1/playback/\(playback)")
    }

    public func discover(query: String, kind: TitleKind?) async throws -> [DiscoverHit] {
        try await discover(query: query, kind: kind, options: SearchOptions()).hits
    }

    public func discover(query: String, kind: TitleKind?, options: SearchOptions) async throws -> Discovered {
        struct Answer: Decodable { var results: [DiscoverHit]; var leftOutUnknown: Int? }
        var items = [URLQueryItem(name: "q", value: query)]
        if let kind { items.append(URLQueryItem(name: "kind", value: kind.rawValue)) }
        items += options.discoverQuery(kind: kind)
        let answer = try await client.get("/api/v1/discover", query: items, as: Answer.self)
        return Discovered(hits: answer.results, leftOutUnknown: answer.leftOutUnknown ?? 0)
    }

    public func requestBook(name: String, authors: [String], format: BookFormat) async throws -> WishRequest {
        struct Body: Encodable, Sendable {
            var kind = TitleKind.book
            var name: String
            var authors: [String]
            var format: BookFormat
        }
        struct Answer: Decodable { var request: WishRequest }
        let answer: Answer = try await client.send("POST", "/api/v1/wanted", body: Body(name: name, authors: authors, format: format))
        return answer.request
    }

    public func request(kind: TitleKind, wikidataId: String?, tvmazeId: Int?, format: BookFormat?, note: String) async throws -> WishRequest {
        struct Body: Encodable, Sendable {
            var kind: TitleKind
            var wikidataId: String?
            var tvmazeId: Int?
            var format: BookFormat?
            var note: String
        }
        struct Answer: Decodable { var request: WishRequest }
        let answer: Answer = try await client.send(
            "POST", "/api/v1/wanted", body: Body(kind: kind, wikidataId: wikidataId, tvmazeId: tvmazeId, format: format, note: note)
        )
        return answer.request
    }

    public func personTitles(qid: String) async throws -> PersonTitles {
        try await client.get("/api/v1/people/\(qid)/titles", as: PersonTitles.self)
    }

    public func discoverFacts(kind: TitleKind, wikidataId: String) async throws -> TitleFacts? {
        struct Answer: Decodable { var facts: TitleFacts? }
        let items = [URLQueryItem(name: "kind", value: kind.rawValue), URLQueryItem(name: "wikidata_id", value: wikidataId)]
        do {
            return try await client.get("/api/v1/discover/facts", query: items, as: Answer.self).facts
        } catch APIError.server(status: 404, _, _) {
            // Servers before the preview know no such route.
            return nil
        }
    }

    public func trailer(kind: TitleKind, wikidataId: String) async throws -> Trailer? {
        struct Answer: Decodable { var trailer: Trailer? }
        let items = [URLQueryItem(name: "kind", value: kind.rawValue), URLQueryItem(name: "wikidata_id", value: wikidataId)]
        do {
            return try await client.get("/api/v1/trailer", query: items, as: Answer.self).trailer
        } catch APIError.server(status: 404, _, _) {
            // Servers before D105 know no such route.
            return nil
        }
    }

    public func seriesEpisodes(tvmazeId: Int) async throws -> [SeriesEpisodeChoice] {
        struct Answer: Decodable { var episodes: [SeriesEpisodeChoice] }
        return try await client.get("/api/v1/series/\(tvmazeId)/episodes", as: Answer.self).episodes
    }

    public func requestEpisode(tvmazeId: Int, season: Int, episode: Int?) async throws -> WishRequest {
        struct Body: Encodable, Sendable {
            let kind = "series"
            let tvmazeId: Int
            let season: Int
            let episode: Int?
        }
        struct Answer: Decodable { var request: WishRequest }
        let answer: Answer = try await client.send(
            "POST", "/api/v1/wanted", body: Body(tvmazeId: tvmazeId, season: season, episode: episode)
        )
        return answer.request
    }

    public func watchNow(_ target: WatchNowTarget) async throws -> WatchNowStatus {
        struct Body: Encodable, Sendable {
            var wikidataId: String?
            var tvmazeId: Int?
            var season: Int?
            var episode: Int?
        }
        let body = switch target {
        case let .film(id): Body(wikidataId: id)
        case let .episode(series, season, number): Body(tvmazeId: series, season: season, episode: number)
        }
        return try await client.send("POST", "/api/v1/watch-now", body: body)
    }

    public func watchNowStatus(id: Int) async throws -> WatchNowStatus {
        try await client.get("/api/v1/watch-now/\(id)")
    }

    public func keepWatchNow(id: Int) async throws -> WatchNowStatus {
        try await client.send("POST", "/api/v1/watch-now/\(id)/keep", as: WatchNowStatus.self)
    }

    public func removeWatchNow(id: Int) async throws {
        try await client.send("DELETE", "/api/v1/watch-now/\(id)")
    }

    public func requests() async throws -> [WishRequest] {
        struct Answer: Decodable { var requests: [WishRequest] }
        return try await client.get("/api/v1/requests", as: Answer.self).requests
    }

    public func openRequests() async throws -> [WishRequest] {
        struct Answer: Decodable { var requests: [WishRequest] }
        return try await client.get("/api/v1/requests", query: [URLQueryItem(name: "state", value: "proposed")], as: Answer.self).requests
    }

    public func activity() async throws -> Activity {
        try await client.get("/api/v1/activity", as: Activity.self)
    }

    public func services() async throws -> [ServiceStatus] {
        struct Answer: Decodable { var services: [ServiceStatus] }
        return try await client.get("/api/v1/services", as: Answer.self).services
    }

    public func history() async throws -> [HistoryItem] {
        struct Answer: Decodable { var items: [HistoryItem] }
        return try await client.get("/api/v1/history", as: Answer.self).items
    }

    public func watchlist() async throws -> [WatchlistItem] {
        struct Answer: Decodable { var items: [WatchlistItem] }
        return try await client.get("/api/v1/watchlist", as: Answer.self).items
    }

    public func setWatchlist(titleId: Int, listed: Bool) async throws {
        try await client.send(listed ? "PUT" : "DELETE", "/api/v1/watchlist/\(titleId)")
    }

    public func setStars(titleId: Int, stars: Double?) async throws {
        // A whole value encodes as an integer (`4`), which servers before half stars require.
        struct Body: Encodable, Sendable { var stars: Double }
        if let stars {
            try await client.send("PUT", "/api/v1/titles/\(titleId)/stars", body: Body(stars: stars))
        } else {
            try await client.send("DELETE", "/api/v1/titles/\(titleId)/stars")
        }
    }

    public func setReview(titleId: Int, review: Review) async throws {
        struct Body: Encodable, Sendable { var note: String; var aspects: [String: Double] }
        try await client.send("PUT", "/api/v1/titles/\(titleId)/review", body: Body(note: review.note, aspects: review.aspects))
    }

    public func tonight(profileIds: [Int], kind: TitleKind?) async throws -> Tonight {
        var items: [URLQueryItem] = []
        if !profileIds.isEmpty {
            items.append(URLQueryItem(name: "profiles", value: profileIds.map(String.init).joined(separator: ",")))
        }
        if let kind { items.append(URLQueryItem(name: "kind", value: kind.rawValue)) }
        return try await client.get("/api/v1/tonight", query: items)
    }

    public func area(_ area: String, genre: String?, audience: AudienceFilter?, format: BookFormat?) async throws -> AreaPage {
        var items: [URLQueryItem] = []
        if let genre, !genre.isEmpty { items.append(URLQueryItem(name: "genre", value: genre)) }
        if let audience { items.append(URLQueryItem(name: "audience", value: audience.rawValue)) }
        if let format { items.append(URLQueryItem(name: "format", value: format.rawValue)) }
        do {
            return try await client.get("/api/v1/areas/\(area)", query: items)
        } catch APIError.server(status: 404, _, _) {
            // Servers before D95 have no area route; build the title grid from GET /api/v1/titles.
            let kind: TitleKind? = switch area {
            case "movies": .movie
            case "series": .series
            case "books": .book
            default: nil
            }
            let all = try await titles(query: nil, kind: kind)
            let filtered = all.filter { title in format.map { title.formats == nil || title.has($0) } ?? true }
            return AreaPage(area: area, titles: filtered)
        }
    }

    @discardableResult
    public func markSeen(titleId: Int?, kind: TitleKind?, wikidataId: String?, tvmazeId: Int?) async throws -> Int {
        struct Body: Encodable, Sendable {
            var titleId: Int?
            var kind: TitleKind?
            var wikidataId: String?
            var tvmazeId: Int?
        }
        struct Answer: Decodable { var titleId: Int }
        // One id per kind: a series found through a person carries both, and servers up to 0.13.0
        // refuse the pair (TestFlight feedback AP-7ZqY-uKGUDjM1w2g8QhU).
        let body = titleId.map { Body(titleId: $0) }
            ?? Body(kind: kind, wikidataId: kind == .series ? nil : wikidataId, tvmazeId: kind == .series ? tvmazeId : nil)
        let answer: Answer = try await client.send("POST", "/api/v1/history/manual", body: body)
        return answer.titleId
    }

    public func unmarkSeen(titleId: Int) async throws {
        try await client.send("DELETE", "/api/v1/history/manual/\(titleId)")
    }

    public func openHistory() async throws -> [OpenHistoryGroup] {
        struct Answer: Decodable { var groups: [OpenHistoryGroup] }
        return try await client.get("/api/v1/history/unmatched", as: Answer.self).groups
    }

    public func resolveHistory(key: String, titleId: Int?) async throws {
        struct Body: Encodable, Sendable {
            var titleId: Int?
            var ignore: Bool
        }
        let path = "/api/v1/history/unmatched/\(key)/match"
        try await client.send("POST", path, body: Body(titleId: titleId, ignore: titleId == nil))
    }

    public func removeTitle(id: Int, scope: RemoveScope, episodeId: Int?) async throws {
        struct Body: Encodable, Sendable {
            var scope: RemoveScope
            var episodeId: Int?
        }
        try await client.send("POST", "/api/v1/titles/\(id)/remove", body: Body(scope: scope, episodeId: episodeId))
    }

    public func deleteAccount() async throws {
        try await client.send("DELETE", "/api/v1/me")
    }

    public func signOut() async throws {
        try await client.send("POST", "/api/v1/auth/logout")
    }

    public func continueBooks() async throws -> [ContinueBook] {
        // Older servers answer without `books`.
        struct Answer: Decodable { var books: [ContinueBook]? }
        return try await client.get("/api/v1/continue", as: Answer.self).books ?? []
    }

    public func reading(titleId: Int) async throws -> Reading {
        try await client.get("/api/v1/titles/\(titleId)/reading")
    }

    public func saveReading(titleId: Int, fileId: Int, locator: ReadingLocator, chapter: Int?, fraction: Double, finished: Bool) async throws {
        try await put(titleId: titleId, fileId: fileId, locator: locator, chapter: chapter, fraction: fraction, finished: finished, at: nil)
    }

    public func send(_ entry: OfflineReading) async throws {
        try await put(titleId: entry.titleId, fileId: entry.fileId, locator: entry.locator, chapter: entry.chapter,
                      fraction: entry.fraction, finished: entry.finished, at: entry.at)
    }

    private func put(titleId: Int, fileId: Int, locator: ReadingLocator, chapter: Int?, fraction: Double, finished: Bool, at: Date?) async throws {
        struct Body: Encodable, Sendable {
            var fileId: Int
            var locator: ReadingLocator
            var chapter: Int?
            var fraction: Double
            var finished: Bool
            var at: Int?
        }
        let body = Body(fileId: fileId, locator: locator, chapter: chapter, fraction: min(max(fraction, 0), 1), finished: finished,
                        at: at.map { Int($0.timeIntervalSince1970) })
        try await client.send("PUT", "/api/v1/titles/\(titleId)/reading", body: body)
    }

    public func openBook(fileId: Int) async throws -> OpenedBook {
        try await client.send("POST", "/api/v1/files/\(fileId)/open")
    }

    public func serverURL(path: String) throws -> URL {
        try client.url(path: path)
    }

    public func annotations(titleId: Int) async throws -> [BookAnnotation] {
        struct Answer: Decodable { var annotations: [BookAnnotation] }
        return try await client.get("/api/v1/titles/\(titleId)/annotations", as: Answer.self).annotations
    }

    public func saveAnnotation(titleId: Int, _ annotation: BookAnnotation) async throws -> BookAnnotation {
        try await client.send("PUT", "/api/v1/titles/\(titleId)/annotations/\(annotation.id)", body: annotation)
    }

    public func uploadBook(file: URL, name: String, progress: @escaping @Sendable (Double) -> Void) async throws -> UploadedBook {
        let type = switch file.pathExtension.lowercased() {
        case "pdf": "application/pdf"
        case "m4b", "m4a": "audio/mp4"
        case "mp3": "audio/mpeg"
        default: "application/epub+zip"
        }
        return try await client.upload("/api/v1/books", query: [URLQueryItem(name: "name", value: name)], file: file, contentType: type, progress: progress)
    }

    public func uploadCover(fileId: Int, jpeg: Data) async throws {
        try await client.put("/api/v1/books/\(fileId)/cover", data: jpeg, contentType: "image/jpeg")
    }
}
