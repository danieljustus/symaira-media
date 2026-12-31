import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing
import TopShelfKit

/// Server stand-in: answers from fixed values, fails on demand.
final class FakeService: MediaService, @unchecked Sendable {
    var me: Me
    var failure: APIError?
    /// Like URLSession: a cancelled task fails its call.
    var honorsCancellation = false
    private(set) var calls: [String] = []

    init(rights: [String]) {
        me = Me(
            account: AccountInfo(id: 2, name: "Gast", kind: "guest"), profileId: 3,
            permissions: Permissions(rights: rights, maxAge: nil, streamsMax: nil, quotas: [])
        )
    }

    private func record(_ name: String) throws {
        calls.append(name)
        if honorsCancellation { try Task.checkCancellation() }
        if let failure { throw failure }
    }

    /// What `profiles()` answers; a switch moves the active one.
    var profileList = ProfileList(activeProfileId: 3, profiles: [Profile(id: 3, name: "Gast", isChild: false, maxAge: nil, hasPin: false, languages: ["eng", "ger"])])

    func me() async throws -> Me { try record("me"); return me }
    func profiles() async throws -> ProfileList {
        try record("profiles")
        return profileList
    }
    func switchProfile(id: Int, pin: String?, password: String?) async throws {
        try record("switch")
        profileList.activeProfileId = id
    }
    func createProfile(name: String, isChild: Bool, maxAge: Int?) async throws -> Int {
        try record("createProfile")
        let id = (profileList.profiles.map(\.id).max() ?? 0) + 1
        profileList.profiles.append(Profile(id: id, name: name, isChild: isChild, maxAge: maxAge, hasPin: false, languages: []))
        return id
    }
    func titles(query: String?, kind: TitleKind?) async throws -> [TitleSummary] { try record("titles"); return [] }
    var details: [Int: TitleDetail] = [:]
    func title(id: Int) async throws -> TitleDetail {
        try record("title")
        guard let detail = details[id] else { throw APIError.server(status: 404, code: "not_found", message: "") }
        return detail
    }
    var arrivals: [Arrival] = []
    func continuing() async throws -> Continuing {
        Continuing(watching: try await continueWatching(), books: try await continueBooks(), arrived: arrivals)
    }
    var watching: [ContinueItem] = []
    /// Runs while the server is asked for "Continue".
    var beforeContinue: (@MainActor () async -> Void)?
    func continueWatching() async throws -> [ContinueItem] {
        try record("continue")
        await beforeContinue?()
        return watching
    }
    var continued: [ContinueBook] = []
    func continueBooks() async throws -> [ContinueBook] { continued }
    /// Runs before a playback is granted: what happens while the server is asked.
    var beforePlayback: (@MainActor () async -> Void)?
    var decision: PlaybackDecision?
    /// Granted one after another before `decision`, and what the device said it plays each time.
    var decisions: [PlaybackDecision] = []
    private(set) var asked: [DeviceCapabilities] = []
    func startPlayback(fileId: Int, capabilities: DeviceCapabilities, audioLanguage: String?) async throws -> PlaybackDecision {
        try record("playback")
        asked.append(capabilities)
        await beforePlayback?()
        if !decisions.isEmpty { return decisions.removeFirst() }
        guard let decision else { throw APIError.transport("unused") }
        return decision
    }
    func streamURL(for decision: PlaybackDecision) throws -> URL {
        URL(string: decision.url).flatMap { $0.isFileURL ? $0 : nil } ?? URL(string: "http://example.invalid")!
    }
    /// Files the server no longer has.
    var gone: Set<Int> = []
    /// Runs while a place is on its way.
    var beforeFiling: (@MainActor () async -> Void)?
    func saveProgress(fileId: Int, position: Double, duration: Double?) async throws {
        await beforeFiling?()
        try record("progress")
        if gone.contains(fileId) { throw APIError.server(status: 404, code: "not_found", message: "") }
    }
    var reading = Reading(progress: [], offers: [])
    func reading(titleId: Int) async throws -> Reading { try record("place"); return reading }
    /// The bundled book of the demo, and what was filed: "<profile>: <position>", under the
    /// profile in use when the call arrives, like on the server.
    private let books = DemoService()
    private(set) var filed: [String] = []
    func openBook(fileId: Int) async throws -> OpenedBook { try await books.openBook(fileId: fileId) }
    func serverURL(path: String) throws -> URL { try books.serverURL(path: path) }
    func saveReading(titleId: Int, fileId: Int, locator: ReadingLocator, chapter: Int?, fraction: Double, finished: Bool) async throws {
        await beforeFiling?()
        try record("reading")
        filed.append("\(profileList.activeProfileId ?? 0): \(locator.position ?? -1)")
    }
    func stopPlayback(_ playback: String) async throws { try record("stop") }
    /// What `artwork` answers, one after another; then there is no image.
    var pictures: [Result<Data, APIError>] = []
    func artwork(path: String) async throws -> Data {
        try record("artwork")
        guard !pictures.isEmpty else { throw APIError.server(status: 404, code: "not_found", message: "") }
        return try pictures.removeFirst().get()
    }
    func discover(query: String, kind: TitleKind?) async throws -> [DiscoverHit] { try record("discover"); return [] }
    func request(kind: TitleKind, wikidataId: String?, tvmazeId: Int?, format: BookFormat?, note: String) async throws -> WishRequest {
        try record("request"); throw APIError.transport("unused")
    }
    var wishes: [WishRequest] = []
    func requests() async throws -> [WishRequest] { try record("requests"); return wishes }
    func history() async throws -> [HistoryItem] { try record("history"); return [] }
    func watchlist() async throws -> [WatchlistItem] { try record("watchlist"); return [] }
    func setWatchlist(titleId: Int, listed: Bool) async throws { try record("setWatchlist") }
    func setStars(titleId: Int, stars: Double?) async throws { try record("setStars") }
    func setReview(titleId: Int, review: Review) async throws { try record("setReview") }
    func tonight(profileIds: [Int], kind: TitleKind?) async throws -> Tonight {
        try record("tonight"); return Tonight(profiles: [3], maxAge: nil, candidates: [])
    }
    func markSeen(titleId: Int?, kind: TitleKind?, wikidataId: String?, tvmazeId: Int?) async throws -> Int { try record("markSeen"); return titleId ?? 0 }
    func unmarkSeen(titleId: Int) async throws { try record("unmarkSeen") }
    func openHistory() async throws -> [OpenHistoryGroup] { try record("openHistory"); return [] }
    func resolveHistory(key: String, titleId: Int?) async throws { try record("resolve") }
    func deleteAccount() async throws { try record("delete") }
    func signOut() async throws { try record("signout") }
    var serviceStates: [ServiceStatus] = []
    func services() async throws -> [ServiceStatus] { try record("services"); return serviceStates }
    /// A server from before D91: no upload route.
    func uploadBook(file: URL, name: String, progress: @escaping @Sendable (Double) -> Void) async throws -> UploadedBook {
        try record("upload"); throw APIError.server(status: 404, code: "unknown_route", message: "no such API route")
    }
}

/// A flag a `@Sendable` closure reads while the test changes it.
final class LockedFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var stored: Bool
    init(_ value: Bool) { stored = value }
    var value: Bool {
        get { lock.withLock { stored } }
        set { lock.withLock { stored = newValue } }
    }
}

@MainActor
@Suite("App model")
struct AppModelTests {
    static let server = StoredServer(
        url: URL(string: "http://192.168.1.20:8484")!, serverId: "abc", name: "Wohnzimmer",
        token: "smd_test", deviceId: 1, accountName: "Gast"
    )

    func model(_ service: FakeService, stored: StoredServer? = server) -> (AppModel, MemoryCredentialStore) {
        let store = MemoryCredentialStore(stored)
        // Downloads in a folder of the test, never the developer's.
        let offline = FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)")
        return (AppModel(store: store, makeService: { _ in service }, offlineFolder: offline), store)
    }

    @Test func withoutStoredServerTheConnectScreenShows() async {
        let (model, _) = model(FakeService(rights: ["play"]), stored: nil)
        await model.start()
        #expect(model.phase == .disconnected)
    }

    @Test func storedServerConnectsAndLoadsTheProfile() async {
        let (model, _) = model(FakeService(rights: ["play"]))
        await model.start()
        #expect(model.phase == .connected)
        #expect(model.preferredLanguages == ["eng", "ger"])
    }

    /// Away from home the app reaches the same server at the address from outside that the
    /// server named, and back home again (TestFlight feedback ACbb8gJiwCMy25csOhk49QA).
    @Test func awayFromHomeTheAddressFromOutsideIsUsed() async throws {
        let outsideURL = URL(string: "https://media.example.org")!
        let home = FakeService(rights: ["play"])
        let away = FakeService(rights: ["play"])
        home.me.remoteUrl = outsideURL
        away.me.remoteUrl = outsideURL
        let store = MemoryCredentialStore(Self.server)
        let homeAnswers = LockedFlag(true)
        let model = AppModel(
            store: store,
            makeService: { $0.url == outsideURL ? away : home },
            answers: { url, id in id == "abc" && (url == outsideURL || homeAnswers.value) },
            offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)")
        )
        // At home the server names its address from outside; the app keeps it.
        await model.start()
        #expect(!model.outside)
        #expect(try store.load()?.remoteURL == outsideURL)

        // Left home: the failed call is answered from outside, the notice never shows.
        home.failure = .transport("offline")
        homeAnswers.value = false
        let titles = try await model.call { try await $0.titles(query: nil, kind: nil) }
        #expect(titles.isEmpty && model.outside && model.reachable)
        #expect(away.calls.contains("titles"))

        // Back home while the way from outside is down: the next call moves back home.
        home.failure = nil
        homeAnswers.value = true
        away.failure = .transport("tunnel down")
        _ = try await model.call { try await $0.titles(query: nil, kind: nil) }
        #expect(!model.outside)
    }

    /// Nobody has to pull the pages down after the server was away: the app asks now and then
    /// and loads them once it answers, but not in a loop when one request keeps failing.
    @Test func pagesLoadAgainOnceTheServerAnswers() async throws {
        let service = FakeService(rights: ["play"])
        let (model, _) = model(service)
        await model.start()
        model.retryPause = .milliseconds(5)
        let ask = { _ = try? await model.call { try await $0.titles(query: nil, kind: nil) } }
        let before = model.reloadToken
        service.failure = .transport("down")
        await ask()
        try await Task.sleep(for: .milliseconds(60))
        #expect(!model.reachable && model.reloadToken == before)
        service.failure = nil
        for _ in 0..<400 where model.reloadToken == before { try await Task.sleep(for: .milliseconds(5)) }
        #expect(model.reachable && model.reloadToken == before + 1)

        service.failure = .transport("down")
        await ask()
        service.failure = nil
        await ask()
        try await Task.sleep(for: .milliseconds(60))
        #expect(model.reachable && model.reloadToken == before + 1)
    }

    /// Pages stay under a title, the search and the watchlist, so going back loads them again:
    /// something may have been marked, wished or removed meanwhile.
    @Test func goingBackLoadsThePageBelow() async {
        let (model, _) = model(FakeService(rights: ["play"]))
        await model.start()
        var before = model.reloadToken
        func loadedAgain() -> Bool { defer { before = model.reloadToken }; return model.reloadToken > before }
        model.searching = true
        model.openTitle = 1
        model.openTitle = 2
        #expect(!loadedAgain())
        model.openTitle = nil
        #expect(loadedAgain())
        model.searching = false
        #expect(loadedAgain())
        model.showingWatchlist = true
        model.showingWatchlist = false
        #expect(loadedAgain())
        model.openTitle = nil
        #expect(!loadedAgain())
    }

    @Test func pairingFinishesItsFirstLoadWhenTheCallerGoesAway() async {
        // The TV's sign-in view calls didPair from its own task and disappears right after.
        let service = FakeService(rights: ["play"])
        service.honorsCancellation = true
        let (model, store) = model(service, stored: nil)
        await model.start()
        let caller = Task { await model.didPair(Self.server) }
        caller.cancel()
        await caller.value
        #expect(model.phase == .connected)
        #expect(model.me != nil && model.profiles?.activeProfileId == 3)
        #expect((try? store.load()) == Self.server)
    }

    /// A book opened from Finder at launch arrives before the account is loaded: the app waits
    /// for the rights instead of refusing the owner, and an older server says it cannot take
    /// books yet.
    @Test func bookOpenedAtLaunchWaitsForTheAccount() async throws {
        let service = FakeService(rights: ["play", "request.book"])
        service.failure = .transport("starting")
        let (model, _) = model(service)
        await model.start()
        #expect(model.phase == .connected && model.me == nil)
        service.failure = nil
        let book = FileManager.default.temporaryDirectory.appending(path: "launch-\(UUID().uuidString).pdf")
        try Data("%PDF-1.4".utf8).write(to: book)
        defer { try? FileManager.default.removeItem(at: book) }
        model.importBook(url: book)
        for _ in 0..<200 where model.notice == nil { try await Task.sleep(for: .milliseconds(10)) }
        #expect(service.calls.contains("upload"))
        #expect(model.notice == L("Your server cannot take books from the app yet. Update the server."))
    }

    /// An M4B goes up like a book (plan buch-zu-hoerbuch, phase 7); other files never reach the
    /// server, and a server from before says it cannot take audiobooks yet.
    @Test func anAudiobookGoesUpLikeABook() async throws {
        let service = FakeService(rights: ["play", "request.book"])
        let (model, _) = model(service)
        await model.start()
        let notes = FileManager.default.temporaryDirectory.appending(path: "notes-\(UUID().uuidString).txt")
        model.importBook(url: notes)
        #expect(model.notice == L("Only EPUB and PDF books and M4B, M4A or MP3 audiobooks can be opened."))
        #expect(!service.calls.contains("upload"))
        model.notice = nil
        let book = FileManager.default.temporaryDirectory.appending(path: "Hoerbuch-\(UUID().uuidString).m4b")
        try Data("ftypM4B".utf8).write(to: book)
        defer { try? FileManager.default.removeItem(at: book) }
        model.importBook(url: book)
        for _ in 0..<200 where model.notice == nil { try await Task.sleep(for: .milliseconds(10)) }
        #expect(service.calls.contains("upload"))
        let old = APIError.server(status: 422, code: "unsupported_type", message: "only EPUB and PDF can be added")
        #expect(AppModel.importMessage(old, model: model, audio: true) == L("Your server cannot take audiobooks from the app yet. Update the server."))
        #expect(AppModel.importMessage(old, model: model) == L("This file is not a readable EPUB or PDF."))
    }

    /// Destinations follow visible library kinds (D61, D95); Discover is no longer a separate tab.
    @Test func destinationsFollowMediaKindsAndWishRights() async {
        let watcherService = FakeService(rights: ["play"])
        watcherService.me.mediaKinds = ["movie", "book"]
        let (watcher, _) = model(watcherService)
        await watcher.start()
        #expect(watcher.destinations == [.home, .movies, .books, .activity, .downloads])
        #expect(!watcher.canRequest(shelf: .movies))
        let wisherService = FakeService(rights: ["play", "request.movie"])
        wisherService.me.mediaKinds = ["movie", "series"]
        let (wisher, _) = model(wisherService)
        await wisher.start()
        #expect(wisher.destinations == [.home, .movies, .series, .activity, .downloads])
        #expect(wisher.canRequest(shelf: .movies))
        #expect(!wisher.canRequest(shelf: .series))
        let booksService = FakeService(rights: ["play", "request.book"])
        booksService.me.mediaKinds = ["book", "audiobook"]
        let (books, _) = model(booksService)
        await books.start()
        #expect(books.destinations == [.home, .books, .activity, .downloads], "e-books and audiobooks share one area (D107)")
        #expect(books.canRequest(shelf: .books))
    }

    /// Management stays in the web (D34, D92): the app links there only for accounts with the
    /// management right of the page, never in the demo.
    @Test func webLinksOnlyWithAManagementRight() async {
        let (guest, _) = model(FakeService(rights: ["play", "request.movie", "library.delete"]))
        await guest.start()
        #expect(guest.webURL(.manage) == nil && guest.webURL(.libraries) == nil)
        let (owner, _) = model(FakeService(rights: ["play", "library.edit", "users.manage", "server.manage"]))
        await owner.start()
        #expect(owner.webURL(.manage)?.absoluteString == "http://192.168.1.20:8484/manage/accounts")
        #expect(owner.webURL(.libraries)?.absoluteString == "http://192.168.1.20:8484/manage/libraries")
        let (admin, _) = model(FakeService(rights: ["play", "server.manage"]))
        await admin.start()
        #expect(admin.webURL(.manage)?.absoluteString == "http://192.168.1.20:8484/manage/server")
        // Shadow mode is switched on the acquisition page (TestFlight feedback AOkjUBttLV6l1Jr8KGlAmLI).
        #expect(admin.webURL(.acquisition) == nil && guest.webURL(.acquisition) == nil)
        let (buyer, _) = model(FakeService(rights: ["play", "acquisition.manage"]))
        await buyer.start()
        #expect(buyer.webURL(.acquisition)?.absoluteString == "http://192.168.1.20:8484/manage/acquisition")
        let (demo, _) = model(FakeService(rights: ["play", "users.manage"]), stored: nil)
        await demo.start()
        await demo.startDemo()
        #expect(demo.isDemo && demo.webURL(.manage) == nil && demo.webURL(.libraries) == nil)
    }

    /// #35: the fallback to the address from outside says why when a login portal answers there.
    @Test func aPortalAtTheAddressFromOutsideIsNamed() async throws {
        let outsideURL = URL(string: "https://media.example.org")!
        let home = FakeService(rights: ["play"])
        home.me.remoteUrl = outsideURL
        let atHome = LockedFlag(true)
        let model = AppModel(
            store: MemoryCredentialStore(Self.server),
            makeService: { _ in home },
            answers: { url, _ in
                if url == outsideURL { throw APIError.loginWall }
                return atHome.value
            },
            offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)")
        )
        await model.start()
        home.failure = .transport("offline")
        atHome.value = false
        await #expect(throws: APIError.loginWall) { try await model.call { try await $0.titles(query: nil, kind: nil) } }
        #expect(!model.outside && !model.reachable)
        #expect(model.message(for: APIError.loginWall) == AppModel.text(forCode: "login_wall"))
        #expect(model.message(for: APIError.loginWall) != AppModel.text(forCode: "anything_else"))
        #expect(model.notice == nil)
        await model.refreshAccount()
        #expect(model.notice == AppModel.text(forCode: "login_wall"))
    }

    /// #35: a device paired before the portal existed says so at the start, until it is gone.
    @Test func aPortalInFrontOfAPairedServerIsNamedAtTheStart() async {
        let service = FakeService(rights: ["play"])
        service.failure = .loginWall
        let (model, _) = model(service)
        await model.start()
        #expect(model.notice == AppModel.text(forCode: "login_wall"))
        service.failure = nil
        await model.refreshAccount()
        #expect(model.notice == nil && model.me != nil)
        service.failure = .transport("offline")
        await model.refreshAccount()
        #expect(model.notice == nil)
    }

    /// D103: the owner learns with the account which outside service needs a look; nobody else
    /// asks the server for it. Home showed nothing before the model read it (empty view's task).
    @Test func theOwnerGetsTheServicesThatNeedALook() async {
        let ownerService = FakeService(rights: ["play", "server.manage"])
        ownerService.serviceStates = [
            ServiceStatus(id: "tmdb", name: "TMDB", state: "rejected", attention: true),
            ServiceStatus(id: "wikidata", name: "Wikidata", state: "ok", attention: false),
        ]
        let (owner, _) = model(ownerService)
        await owner.start()
        #expect(owner.serviceProblems.map(\.id) == ["tmdb"])
        #expect(owner.webURL(.services)?.absoluteString == "http://192.168.1.20:8484/manage/services")
        let full = ServiceStatus(id: "storage:1", name: "/media/Filme, /media/Serien", state: "low_space", attention: true)
        #expect(!ServerAttentionNotice.message(owner.serviceProblems + [full]).contains("/media"), "folders mean nothing in an app")
        let guestService = FakeService(rights: ["play"])
        let (guest, _) = model(guestService)
        await guest.start()
        #expect(guest.serviceProblems.isEmpty && !guestService.calls.contains("services"))
        #expect(guest.webURL(.services) == nil)
        #expect(owner.noticeCount == 1 && guest.noticeCount == 0, "the number on the Activity tab")
    }

    /// D122: a tapped notice opens the title over the area in use, before and after the app is
    /// connected; a change of the area at the same time would end the page's load.
    @Test func aTitleLinkOpensOverTheAreaInUse() async {
        let (model, _) = model(FakeService(rights: ["play"]))
        model.handle(url: TopShelfLink.title(5).url)
        #expect(model.openTitle == nil, "waits for the connection")
        await model.start()
        #expect(model.openTitle == 5)
        model.openTitle = nil
        model.destination = .movies
        model.searching = true
        model.handle(url: TopShelfLink.title(6).url)
        #expect(model.openTitle == 6 && model.destination == .movies)
    }

    /// D120: who may approve learns how many requests wait, also when the app comes back; nobody
    /// else asks. A server that does not answer changes nothing.
    @Test func openRequestsShowToThoseWhoDecide() async {
        let wish = { (id: Int, state: String) in
            WishRequest(id: id, state: state, title: WishTitle(kind: .movie, name: "A", year: nil), note: "", requestedBy: nil,
                        viaAgent: false, createdAt: 0, decidedBy: nil, decidedAt: nil)
        }
        let service = FakeService(rights: ["play", "approve"])
        service.wishes = [wish(1, "proposed"), wish(2, "executed"), wish(3, "proposed")]
        let (parent, _) = model(service)
        await parent.start()
        #expect(parent.openRequests == 2 && parent.noticeCount == 2)
        #expect(parent.webURL(.requests)?.absoluteString == "http://192.168.1.20:8484/requests")
        service.failure = .transport("offline")
        await parent.becameActive()
        #expect(parent.openRequests == 2, "unknown is not decided")
        service.failure = nil
        service.wishes = [wish(1, "executed")]
        await parent.becameActive()
        #expect(parent.openRequests == 0)
        let guestService = FakeService(rights: ["play", "request.movie"])
        guestService.wishes = [wish(1, "proposed")]
        let (guest, _) = model(guestService)
        await guest.start()
        #expect(guest.openRequests == 0 && guest.webURL(.requests) == nil && !guestService.calls.contains("requests"))
    }

    /// #65: back in front, the notice follows the server without pulling down; accounts without
    /// the right to manage the server ask nothing, and a server that does not answer keeps it.
    @Test func comingBackReadsTheServicesAgain() async {
        let service = FakeService(rights: ["play", "server.manage"])
        let broken = ServiceStatus(id: "usenet", name: "Usenet", state: "error", attention: true)
        service.serviceStates = [broken]
        let (owner, _) = model(service)
        await owner.start()
        #expect(owner.serviceProblems.map(\.id) == ["usenet"])
        service.failure = .transport("offline")
        await owner.becameActive()
        #expect(owner.serviceProblems.map(\.id) == ["usenet"], "unknown is not solved")
        service.failure = nil
        service.serviceStates = [ServiceStatus(id: "usenet", name: "Usenet", state: "ok", attention: false)]
        await owner.becameActive()
        #expect(owner.serviceProblems.isEmpty)
        service.serviceStates = [broken]
        await owner.becameActive()
        #expect(owner.serviceProblems.map(\.id) == ["usenet"])
        let guestService = FakeService(rights: ["play"])
        let (guest, _) = model(guestService)
        await guest.start()
        await guest.becameActive()
        #expect(!guestService.calls.contains("services"))
    }

    /// TestFlight feedback ABuvXg2LO2gxm1MbIdKkQBM: a film watched to the end asks for stars, unless
    /// that is switched off in Settings or it was seen before.
    @Test func aFinishedFilmAsksForStarsUnlessSwitchedOff() async throws {
        let (model, _) = model(FakeService(rights: ["play"]), stored: nil)
        await model.start()
        await model.startDemo()
        let key = AppModel.askForRatingKey
        let before = UserDefaults.standard.object(forKey: key)
        defer { UserDefaults.standard.set(before, forKey: key) }
        let sintel = PlayRequest(titleId: 3, fileId: 3)
        UserDefaults.standard.removeObject(forKey: key)
        await model.finishedPlaying(sintel, watchedBefore: false)
        #expect(model.ratingPrompt == nil, "not watched to the end yet")
        try await model.call { try await $0.saveProgress(fileId: 3, position: 20, duration: 20) }
        UserDefaults.standard.set(false, forKey: key)
        await model.finishedPlaying(sintel, watchedBefore: false)
        #expect(model.ratingPrompt == nil, "switched off")
        UserDefaults.standard.removeObject(forKey: key)
        await model.finishedPlaying(sintel, watchedBefore: true)
        #expect(model.ratingPrompt == nil, "seen again asks nothing")
        await model.finishedPlaying(sintel, watchedBefore: false)
        #expect(model.ratingPrompt?.name == "Sintel" && model.ratingPrompt?.step == 0.5)
    }

    /// Leaving a destination closes its search; Back goes from a title back to the search first.
    @Test func searchClosesWhenDestinationChanges() async {
        let (model, _) = model(FakeService(rights: ["play", "request.movie"]))
        await model.start()
        model.searching = true
        model.open(titleId: 4, episode: 9)
        #expect(model.openTitle == 4 && model.openEpisode == 9 && model.searching)
        model.openTitle = nil
        #expect(model.openEpisode == nil && model.searching)
        model.destination = .activity
        #expect(!model.searching)
    }

    @Test func revokedDeviceForgetsThePairing() async throws {
        let service = FakeService(rights: ["play"])
        let (model, store) = model(service)
        await model.start()
        service.failure = .server(status: 401, code: "unauthenticated", message: "")
        await #expect(throws: APIError.self) { try await model.call { try await $0.continueWatching() } }
        #expect(model.phase == .disconnected)
        #expect(try store.load() == nil)
        #expect(model.notice != nil)
    }

    @Test func unreachableServerIsMarkedAndRecovers() async {
        let service = FakeService(rights: ["play"])
        let (model, _) = model(service)
        await model.start()
        service.failure = .transport("offline")
        _ = try? await model.call { try await $0.titles(query: nil, kind: nil) }
        #expect(!model.reachable)
        #expect(model.phase == .connected, "a network hiccup keeps the pairing")
        service.failure = nil
        _ = try? await model.call { try await $0.titles(query: nil, kind: nil) }
        #expect(model.reachable)
    }

    @Test func signOutAndDeleteClearTheKeychain() async throws {
        let service = FakeService(rights: ["play"])
        let (model, store) = model(service)
        await model.start()
        await model.signOut()
        #expect(service.calls.contains("signout"))
        #expect(try store.load() == nil)
        #expect(model.phase == .disconnected)

        let (other, otherStore) = self.model(service)
        await other.start()
        try await other.deleteAccount()
        #expect(service.calls.contains("delete"))
        #expect(try otherStore.load() == nil)
    }

    @Test func linksArePendingOrRefused() async {
        let (model, _) = model(FakeService(rights: ["play"]), stored: nil)
        await model.start()
        model.handle(url: URL(string: "symmedia://pair?server=http://192.168.1.20:8484&id=abc&code=K7QD-2MXA")!)
        #expect(model.pendingLink == .pair(server: URL(string: "http://192.168.1.20:8484")!, serverId: "abc", code: "K7QD-2MXA"))
        model.handle(url: URL(string: "symmedia://pair?server=ftp://x&code=1")!)
        #expect(model.notice != nil)

        let (connected, _) = self.model(FakeService(rights: ["play"]))
        await connected.start()
        connected.handle(url: URL(string: "symmedia://pair?server=http://h:1&code=AAAA-BBBB")!)
        #expect(connected.pendingLink == nil, "a paired Mac does not pair again from a link")

        // An invitation while connected says so and waits for the sign-out (the sheet lives on
        // the connect screen); it used to vanish without a word.
        connected.notice = nil
        connected.handle(url: URL(string: "symmedia://invite?server=http://h:1&token=abc")!)
        #expect(connected.notice != nil)
        #expect(connected.pendingLink == .invite(server: URL(string: "http://h:1")!, token: "abc"))
        await connected.signOut()
        #expect(connected.phase == .disconnected)
        #expect(connected.notice == nil, "the hint is about the old account and goes with it")
        #expect(connected.pendingLink == .invite(server: URL(string: "http://h:1")!, token: "abc"))
    }

    /// Counts Keychain writes: the demo must leave the store alone.
    final class WatchedStore: CredentialStore, @unchecked Sendable {
        private(set) var writes = 0
        func load() throws -> StoredServer? { nil }
        func save(_ server: StoredServer) throws { writes += 1 }
        func clear() throws { writes += 1 }
    }

    @Test func demoRunsWithoutServerAndLeavesNothingBehind() async throws {
        let store = WatchedStore()
        let live = FakeService(rights: ["play"])
        let model = AppModel(store: store, makeService: { _ in live }, offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)"))
        await model.start()
        await model.startDemo()
        #expect(model.phase == .connected && model.isDemo && model.server == nil)
        #expect(model.destinations == [.home, .movies, .books, .activity], "the demo has movies and books, no series")
        #expect(model.canRequest(shelf: .movies))
        #expect(model.profiles?.profiles.count == 2)
        // "Who's watching?" on the TV has its tiles without a server, and stores no choice (D139).
        let defaults = try #require(UserDefaults(suiteName: "demo-\(UUID().uuidString)"))
        model.defaults = defaults
        #expect(model.everyone.count == 2)
        let pair = try #require(model.groups.first)
        #expect(await model.watch(with: pair).isEmpty)
        #expect(model.watchingCompanionNames.count == 1 && model.recentWatchers == [pair.map(\.companion)])
        #expect(defaults.data(forKey: "recentWatchers") == nil)

        let kids = try #require(model.profiles?.profiles.first { $0.isChild })
        try await model.switchProfile(kids, pin: nil, password: nil)
        #expect(model.destinations == [.home, .movies, .activity], "the child demo profile sees movies only")
        #expect(!model.canRequest(shelf: .movies), "child profile cannot request new titles")

        try await model.deleteAccount()
        #expect(model.phase == .disconnected && !model.isDemo && model.service == nil)
        #expect(store.writes == 0)
        #expect(live.calls.isEmpty, "the demo never called a server")
    }

    /// ⌘1 to ⌘4 change the destination; a title page left open covered the new page.
    @Test func changingTheDestinationClosesTheTitlePage() async {
        let (model, _) = model(FakeService(rights: ["play"]))
        await model.start()
        model.openTitle = 4
        model.destination = .activity
        #expect(model.openTitle == nil)
    }

    @Test func aLinkEndsTheDemo() async {
        let model = AppModel(store: WatchedStore(), makeService: { _ in FakeService(rights: ["play"]) },
                             offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)"))
        await model.start()
        await model.startDemo()
        model.handle(url: URL(string: "symmedia://pair?server=http://h:1&code=AAAA-BBBB")!)
        #expect(model.phase == .disconnected && !model.isDemo)
        #expect(model.pendingLink == .pair(server: URL(string: "http://h:1")!, serverId: nil, code: "AAAA-BBBB"))
    }

    @Test func errorCodesBecomeSentences() {
        #expect(AppModel.text(forCode: "stream_limit_reached").contains("stream"))
        #expect(AppModel.text(forCode: "pairing_code_invalid").contains("code"))
        // The account has the right; only the app does not offer it (#49).
        #expect(AppModel.text(forCode: "device_not_allowed") != AppModel.text(forCode: "forbidden"))
        #expect(AppModel.text(forCode: "something_new") == AppModel.text(forCode: "other"))
    }

    @Test func formatting() {
        #expect(Format.time(65) == "1:05")
        #expect(Format.time(3725) == "1:02:05")
        #expect(Format.duration(20) == "20 s", "a demo clip is not \"0 min\"")
        #expect(Format.duration(5400) == "1 h 30 min")
        #expect(RightsText.lines(for: Permissions(rights: [], maxAge: nil, streamsMax: nil, quotas: [])).count == 1)
    }

    // MARK: Media areas and books (Stufe 2, D61, D68, D95)

    @Test func mediaShelvesFollowVisibleLibraryKinds() {
        #expect(HomeShelf.available(mediaKinds: nil) == [.movies, .series], "older servers: films and series")
        #expect(HomeShelf.available(mediaKinds: ["movie", "book", "audiobook"], reads: false) == [.movies, .books], "the TV's books area holds audiobooks")
        #expect(HomeShelf.available(mediaKinds: ["movie", "book"], reads: false) == [.movies], "no reader on the TV: no e-book area")
        #expect(HomeShelf.shown(mediaKinds: ["book", "audiobook"], order: HomeShelf.allCases, hidden: [], reads: false) == [.books])
        #expect(HomeShelf.shown(mediaKinds: ["movie", "book", "audiobook"], order: HomeShelf.allCases, hidden: []) == [.movies, .books])
        #expect(HomeShelf.shown(mediaKinds: ["audiobook"], order: HomeShelf.allCases, hidden: []) == [.books], "an audiobook library alone brings the books area")
    }

    @Test func mediaAreaOrderAndHidingPerDevice() {
        let kinds = ["movie", "series", "book", "audiobook"]
        // Saved order, new kinds at the end switched on (D68).
        #expect(HomeShelf.shown(mediaKinds: kinds, order: [.books, .movies], hidden: []) == [.books, .movies, .series])
        #expect(HomeShelf.shown(mediaKinds: kinds, order: HomeShelf.allCases, hidden: [.movies, .series]) == [.books])
        // The last media area cannot be hidden.
        #expect(HomeShelf.shown(mediaKinds: kinds, order: HomeShelf.allCases, hidden: Set(HomeShelf.allCases)) == [.movies])
        var prefs = AreaPreferences()
        prefs.move(.books, by: -3)
        #expect(prefs.order == [.books, .movies, .series])
    }

    /// Preferences saved before D107 had a separate audiobooks area: it folds into books, and
    /// hiding only one of the two keeps the other one's format as the books filter.
    @Test func areaPreferencesFromBeforeOneBooksAreaKeepTheirMeaning() throws {
        func decode(_ json: String) throws -> AreaPreferences {
            try JSONDecoder().decode(AreaPreferences.self, from: Data(json.utf8))
        }
        let listener = try decode(#"{"order":["audiobooks","movies","series","books"],"hidden":["books"]}"#)
        #expect(listener.order == [.books, .movies, .series])
        #expect(listener.hidden.isEmpty && listener.bookFormat == .audiobook)
        let reader = try decode(#"{"order":["movies","series","books","audiobooks"],"hidden":["audiobooks","series"]}"#)
        #expect(reader.order == [.movies, .series, .books])
        #expect(reader.hidden == [.series] && reader.bookFormat == .ebook)
        let neither = try decode(#"{"order":["movies"],"hidden":["books","audiobooks"]}"#)
        #expect(neither.order == [.movies, .series, .books] && neither.hidden == [.books] && neither.bookFormat == nil)
        var saved = AreaPreferences()
        saved.bookFormat = .audiobook
        #expect(try decode(String(decoding: JSONEncoder().encode(saved), as: UTF8.self)) == saved)
        // Saved after D107: a hidden books area stays hidden.
        saved.hidden = [.books]
        saved.bookFormat = nil
        #expect(try decode(String(decoding: JSONEncoder().encode(saved), as: UTF8.self)) == saved)
    }

    @Test func shelvesFilterTitles() {
        let film = TitleSummary(id: 1, kind: .movie, name: "Sintel", originalName: nil, year: 2010, fileCount: 1)
        var book = TitleSummary(id: 2, kind: .book, name: "Die Verwandlung", originalName: nil, year: 1915, fileCount: 2)
        book.formats = ["audiobook"]
        #expect(HomeShelf.movies.contains(film) && !HomeShelf.movies.contains(book))
        #expect(HomeShelf.books.contains(book) && !HomeShelf.series.contains(book))
        #expect(HomeShelf.books.contains(.ebook) && HomeShelf.books.contains(.audiobook) && !HomeShelf.movies.contains(.audiobook))
    }

    @Test func destinationsOrderFollowsSavedPreferencesAndDiscoverOpensMediaSearch() async {
        let service = FakeService(rights: ["play", "request.movie"])
        service.me.mediaKinds = ["movie", "book"]
        let (model, _) = model(service)
        model.defaults = UserDefaults(suiteName: "media-shelves-\(UUID().uuidString)")!
        await model.start()
        #expect(model.mediaShelves == [.movies, .books])
        #expect(model.destinations == [.home, .movies, .books, .activity, .downloads])
        var prefs = AreaPreferences()
        prefs.order = [.books, .movies, .series]
        model.setAreaPreferences(prefs, profile: 3)
        #expect(model.mediaShelves == [.books, .movies])
        #expect(model.destinations == [.home, .books, .movies, .activity, .downloads])
        // The books format filter is remembered for the profile on this device (D107).
        #expect(model.bookFormat == nil && model.shows(.ebook) && model.shows(.audiobook))
        model.bookFormat = .audiobook
        #expect(model.bookFormat == .audiobook)
        #expect(model.areaPreferences(profile: 3).bookFormat == .audiobook)
        #expect(model.mediaShelves == [.books, .movies], "the filter keeps the areas")

        // Opening a requested film switches to Movies and opens MediaSearchPage with the seed.
        let wish = WishTitle(kind: .movie, name: "Cosmos Laundromat", year: 2015, wikidataId: "Q20968125", tvmazeId: nil, imdbId: nil)
        model.discover(wish)
        #expect(model.destination == .movies)
        #expect(model.searching)
        #expect(model.discoverSeed == wish)
    }

    /// Builds for external testers follow the App Store's rules, all others ask the system (D142).
    @Test func storeRulesComeFromTheBundle() {
        #expect(AppModel.hasStoreRules(["SymmediaStoreRules": "YES"]))
        #expect(!AppModel.hasStoreRules(["SymmediaStoreRules": "NO"]))
        #expect(!AppModel.hasStoreRules([:]) && !AppModel.hasStoreRules(nil))
    }

    @Test func epubChapterIsTheLastEntryAboveTheReadingLine() {
        let toc = [
            EpubTocItem(title: "Titel", spine: 1, fragment: "a"),
            EpubTocItem(title: "I.", spine: 1, fragment: "b"),
            EpubTocItem(title: "II.", spine: 1, fragment: "c"),
            EpubTocItem(title: "III.", spine: 2, fragment: "d"),
        ]
        let tops = [0: 700.0, 1: 1300, 2: 9900]
        #expect(EpubPosition.chapter(toc: toc, spine: 1, tops: tops, scrollTop: 0) == nil)
        #expect(EpubPosition.chapter(toc: toc, spine: 1, tops: tops, scrollTop: 5000) == 1)
        #expect(EpubPosition.chapter(toc: toc, spine: 1, tops: tops, scrollTop: 9880) == 2)
        #expect(EpubPosition.chapter(toc: toc, spine: 2, tops: [3: 0], scrollTop: 10) == 3)
        #expect(EpubPosition(spine: 1, within: 0.5).fraction(of: 4) == 0.375)
    }
}
