import AVFoundation
import Foundation
@testable import SymmediaKit
import Testing

/// Counts every request URLSession would make in this process.
final class NetworkRecorder: URLProtocol, @unchecked Sendable {
    nonisolated(unsafe) static var requests: [URL] = []
    static let lock = NSLock()

    override class func canInit(with request: URLRequest) -> Bool {
        lock.withLock { requests.append(request.url ?? URL(string: "about:blank")!) }
        return false
    }
}

@Suite("Demo service", .serialized)
struct DemoServiceTests {
    static let caps = DeviceCapabilities(containers: ["mp4"], video: ["h264"], audio: ["aac"], hls: true, hdr: false)

    /// Library, title, playback with progress, profile switch and a wish: no request leaves the
    /// process (plan phase 6: the demo path opens no network connection).
    @Test func theWholeDemoPathMakesNoNetworkRequest() async throws {
        URLProtocol.registerClass(NetworkRecorder.self)
        defer { URLProtocol.unregisterClass(NetworkRecorder.self) }
        NetworkRecorder.lock.withLock { NetworkRecorder.requests = [] }

        let demo = DemoService()
        _ = try await demo.me()
        #expect(try await demo.titles(query: nil, kind: nil).count == 5)
        let detail = try await demo.title(id: 4)
        let decision = try await demo.startPlayback(fileId: detail.files[0].id, capabilities: Self.caps, audioLanguage: "eng")
        let url = try demo.streamURL(for: decision)
        #expect(url.isFileURL)
        #expect(FileManager.default.fileExists(atPath: url.path))
        try await demo.saveProgress(fileId: 4, position: 12, duration: 20)
        try await demo.stopPlayback(decision.playback)
        #expect(try await demo.continueWatching().map(\.titleId).contains(4))
        let hits = try await demo.discover(query: "cosmos", kind: nil)
        _ = try await demo.request(kind: .movie, wikidataId: hits[0].wikidataId, tvmazeId: nil, format: nil, note: "")
        // The book: read a chapter document and the audiobook file, both inside the app.
        let opened = try await demo.openBook(fileId: DemoCatalog.Book.ebookFile)
        let chapter = try demo.serverURL(path: try #require(opened.epub?.spine.first?.url))
        _ = try Data(contentsOf: chapter)
        let audio = try demo.serverURL(path: try await demo.openBook(fileId: DemoCatalog.Book.audiobookFile).url)
        #expect(audio.isFileURL)
        _ = try await demo.artwork(path: DemoCatalog.Book.cover)
        try await demo.switchProfile(id: 2, pin: nil, password: nil)
        _ = try await demo.titles(query: nil, kind: nil)
        try await demo.signOut()

        // Control: the recorder sees a real URLSession request (it declines, the task fails).
        _ = try? await URLSession.shared.data(from: URL(string: "http://127.0.0.1:9/control")!)
        // `make apple-integration` runs the real-server suite at the same time; its requests are
        // not the demo's.
        let server = ServerState.current?.base
        let seen = NetworkRecorder.lock.withLock { NetworkRecorder.requests }
            .filter { server == nil || $0.host() != server?.host() || $0.port != server?.port }
        #expect(seen.map(\.absoluteString) == ["http://127.0.0.1:9/control"])
    }

    /// Size and length of the clips in the app (plan: clip size documented).
    @Test func clipsAreShortAndSmall() async throws {
        var total = 0
        for film in DemoCatalog.films {
            let url = try #require(DemoCatalog.clipURL(fileId: film.id))
            total += try #require(try url.resourceValues(forKeys: [.fileSizeKey]).fileSize)
            let duration = try await AVURLAsset(url: url).load(.duration).seconds
            #expect(abs(duration - DemoCatalog.clipLength) < 0.1, "\(film.clip): \(duration) s")
        }
        #expect(total < 12_000_000, "\(total) bytes")
    }

    @Test func everyClipHasACreativeCommonsCredit() {
        #expect(DemoCatalog.credits.count == DemoCatalog.films.count + 1)
        for credit in DemoCatalog.credits where !credit.publicDomain {
            #expect(credit.license.hasPrefix("CC BY"))
            #expect(credit.licenseURL.host() == "creativecommons.org")
            #expect(credit.author == "Blender Foundation")
        }
        #expect(DemoCatalog.credit(titleId: DemoCatalog.Book.id)?.publicDomain == true)
    }

    /// Stufe 2 in the demo: one work as e-book and audiobook, files in the app, reading and
    /// listening continue on Home; the child profile has no books.
    @Test func theBookReadsAndPlaysFromTheAppAndContinues() async throws {
        let demo = DemoService()
        #expect(try await demo.me().mediaKinds == ["movie", "book", "audiobook"])
        let book = try #require(try await demo.titles(query: nil, kind: .book).first)
        #expect(book.has(.ebook) && book.has(.audiobook))
        let detail = try await demo.title(id: book.id)
        #expect(detail.formats?.map(\.format) == [.ebook, .audiobook])
        #expect(detail.formats?.first?.chapters.map(\.title) == ["I.", "II.", "III."])

        let opened = try await demo.openBook(fileId: DemoCatalog.Book.ebookFile)
        let spine = try #require(opened.epub?.spine)
        #expect(spine.count == 3)
        for item in spine {
            let text = try String(contentsOf: try demo.serverURL(path: item.url), encoding: .utf8)
            #expect(text.contains("<p>"))
        }
        #expect(try String(contentsOf: try demo.serverURL(path: spine[0].url), encoding: .utf8).contains("Gregor Samsa"))
        #expect(try demo.serverURL(path: opened.url).hasDirectoryPath, "the EPUB base is the folder")
        #expect(throws: APIError.self) { try demo.serverURL(path: "/api/v1/book/demo-book/epub/../DemoClips/sintel.mp4") }

        let audio = try demo.serverURL(path: try await demo.openBook(fileId: DemoCatalog.Book.audiobookFile).url)
        let length = try await AVURLAsset(url: audio).load(.duration).seconds
        #expect(abs(length - DemoCatalog.Book.audiobookLength) < 0.5, "\(length) s")
        #expect(try audio.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0 < 1_500_000)

        // Reading is already started; listening joins after the first save.
        #expect(try await demo.continueBooks().map(\.format) == [.ebook])
        try await demo.saveReading(titleId: book.id, fileId: DemoCatalog.Book.audiobookFile, locator: ReadingLocator(position: 30),
                                   chapter: 0, fraction: 0.2, finished: false)
        #expect(try await demo.continueBooks().first?.format == .audiobook)
        #expect(try await demo.reading(titleId: book.id).progress(for: .audiobook)?.locator.position == 30)
        try await demo.setStars(titleId: book.id, stars: 4)
        #expect(try await demo.title(id: book.id).stars == 4)

        try await demo.switchProfile(id: 2, pin: nil, password: nil)
        #expect(try await demo.titles(query: nil, kind: .book).isEmpty)
        #expect(try await demo.continueBooks().isEmpty)
        await #expect(throws: APIError.self) { try await demo.title(id: book.id) }
    }

    /// What the other profile of the demo saw and rated (#1, D101): the title page shows it, the
    /// sharing switch sets it per profile, and a title nobody else touched keeps the row away.
    @Test func householdRowAndSharingFollowTheServerRules() async throws {
        let demo = DemoService()
        // The child profile saw and rated the one film it may see.
        let detail = try await demo.title(id: 1)
        let views = try #require(detail.household)
        #expect(views.map(\.profile) == [DemoService.child.name])
        #expect(views[0].rating == 4)
        #expect(views[0].watchedAt != nil)
        #expect(try await demo.title(id: 4).household == nil, "nobody else touched it")

        // Sharing is per profile: Alex shows nothing to the child once the switch is off.
        #expect(try await demo.profiles().active?.shareViews == true)
        try await demo.setShareViews(false)
        #expect(try await demo.profiles().active?.shareViews == false)
        try await demo.switchProfile(id: DemoService.child.id, pin: nil, password: nil)
        #expect(try await demo.title(id: 1).household == nil)
        #expect(try await demo.profiles().active?.shareViews == true, "the child keeps its own setting")
        try await demo.switchProfile(id: DemoService.adult.id, pin: nil, password: nil)
        try await demo.setShareViews(true)
        #expect(try await demo.title(id: 1).household?.map(\.profile) == [DemoService.child.name])
    }

    /// Unrated titles stay hidden for the child profile unless allowed (R14); no wishes there.
    @Test func childProfileSeesOnlyTheAllowListAndCannotRequest() async throws {
        let demo = DemoService()
        try await demo.switchProfile(id: 2, pin: nil, password: nil)
        #expect(try await demo.titles(query: nil, kind: nil).map(\.name) == ["Big Buck Bunny"])
        await #expect(throws: APIError.server(status: 404, code: "not_found", message: "no such title")) {
            try await demo.title(id: 3)
        }
        #expect(try await demo.continueWatching().isEmpty, "Sintel is not for the child profile")
        let me = try await demo.me()
        #expect(!me.permissions.canRequest)
        #expect(me.permissions.maxAge == 6)
        await #expect(throws: APIError.self) {
            try await demo.request(kind: .movie, wikidataId: "Q20968125", tvmazeId: nil, format: nil, note: "")
        }
    }

    @Test func wishesStayLocalAndAreNotRepeated() async throws {
        let demo = DemoService()
        let hit = try #require(try await demo.discover(query: "sprite", kind: nil).first)
        #expect(hit.titleId == nil && hit.status == nil)
        let wish = try await demo.request(kind: .movie, wikidataId: hit.wikidataId, tvmazeId: nil, format: nil, note: "")
        #expect(wish.state == "proposed" && wish.requestedBy == "Alex")
        #expect(try await demo.requests() == [wish])
        #expect(try await demo.discover(query: "sprite", kind: nil).first?.status == "requested")
        await #expect(throws: APIError.server(status: 409, code: "already_requested", message: "")) {
            try await demo.request(kind: .movie, wikidataId: hit.wikidataId, tvmazeId: nil, format: nil, note: "")
        }
        // Titles of the library show up with a link instead of "Request".
        #expect(try await demo.discover(query: "sintel", kind: nil).first?.titleId == 3)
    }

    @Test func progressResumesAndEndsAsWatched() async throws {
        let demo = DemoService()
        #expect(try await demo.continueWatching().map(\.titleId) == [3], "Home is not empty at the start")
        let first = try await demo.startPlayback(fileId: 3, capabilities: Self.caps, audioLanguage: nil)
        #expect(first.resumePosition == 7)
        try await demo.saveProgress(fileId: 3, position: 20, duration: 20)
        #expect(try await demo.continueWatching().isEmpty)
        #expect(try await demo.title(id: 3).progress.first?.watched == true)
    }

    /// Marks by hand and an entry taken out of Continue, as on a server.
    @Test func watchedMarksAndContinueFollowTheServerRules() async throws {
        let demo = DemoService()
        #expect(try await demo.me().watchedMarks == true)
        try await demo.hideContinue(fileId: 3)
        #expect(try await demo.continueWatching().isEmpty)
        try await demo.setWatched(fileId: 4, true)
        #expect(try await demo.title(id: 4).progress.first?.watched == true)
        try await demo.hideContinue(fileId: 4)
        #expect(try await demo.title(id: 4).progress.first?.watched == true, "only started films leave Continue")
        try await demo.setWatched(fileId: 4, false)
        #expect(try await demo.title(id: 4).progress.isEmpty)
        await #expect(throws: APIError.self) { try await demo.setWatched(fileId: 99, true) }
    }
    /// M4 phase 5: the demo follows the server's rules for history, stars, watchlist and tonight.
    @Test func historyStarsWatchlistAndTonightFollowTheServerRules() async throws {
        let demo = DemoService()
        #expect(try await demo.history().map(\.name) == ["Elephants Dream", "Big Buck Bunny"])
        // The title page knows when it was seen and where (TestFlight feedback AO_exM8RmSwZXl3K7kuTlt0).
        let seen = try await demo.title(id: 2)
        #expect(seen.lastWatchedAt == (try await demo.history().first?.lastWatchedAt))
        #expect(seen.watchedSources == [HistorySource.local])
        #expect(try await demo.title(id: 4).lastWatchedAt == nil)
        #expect(try await demo.history().allSatisfy { $0.sources == [HistorySource.local] }, "no provider names in the demo")
        #expect(try await demo.openHistory().isEmpty)
        #expect(try await demo.watchlist().map(\.name) == ["Tears of Steel"])

        // Watchlist before stars before name; seen titles stay out.
        var tonight = try await demo.tonight(profileIds: [], kind: nil)
        #expect(tonight.candidates.map(\.name) == ["Tears of Steel", "Sintel"])

        try await demo.setStars(titleId: 3, stars: 5)
        #expect(try await demo.title(id: 3).stars == 5)
        await #expect(throws: APIError.self) { try await demo.setStars(titleId: 3, stars: 6) }
        // Half stars (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA), whole ones rounded for old apps.
        try await demo.setStars(titleId: 3, stars: 3.5)
        let half = try await demo.title(id: 3)
        #expect((half.myRating, half.stars, half.starStep) == (3.5, 4, 0.5))
        await #expect(throws: APIError.self) { try await demo.setStars(titleId: 3, stars: 3.7) }
        await #expect(throws: APIError.self) { try await demo.setStars(titleId: 3, stars: 0) }
        try await demo.setStars(titleId: 3, stars: nil)
        #expect(try await demo.title(id: 3).stars == nil)
        // The impression (D129) belongs to the profile, and an empty one leaves nothing.
        var review = try #require(try await demo.title(id: 3).review)
        #expect(review.isEmpty && review.offered == ["story", "acting", "picture", "sound"])
        review.note = "Laut"
        review.aspects["sound"] = 4.5
        try await demo.setReview(titleId: 3, review: review)
        #expect(try await demo.title(id: 3).review == review)
        try await demo.setReview(titleId: 3, review: Review(offered: []))
        #expect(try await demo.title(id: 3).review?.isEmpty == true)

        // Watching Sintel to the end is one view and takes it off tonight's list.
        try await demo.saveProgress(fileId: 3, position: 20, duration: 20)
        try await demo.saveProgress(fileId: 3, position: 20, duration: 20)
        #expect(try await demo.history().first?.name == "Sintel")
        #expect(try await demo.history().first?.views == 1)
        tonight = try await demo.tonight(profileIds: [], kind: nil)
        #expect(tonight.candidates.map(\.name) == ["Tears of Steel"])

        try await demo.setWatchlist(titleId: 4, listed: false)
        #expect(try await demo.watchlist().isEmpty)
        #expect(try await demo.title(id: 4).onWatchlist == false)

        // With the child profile only the allow list counts, and the strictest age wins.
        tonight = try await demo.tonight(profileIds: [1, 2], kind: nil)
        #expect(tonight.maxAge == 6)
        #expect(tonight.candidates.isEmpty, "Big Buck Bunny is allowed but Alex has seen it")
        await #expect(throws: APIError.self) { try await demo.tonight(profileIds: [99], kind: nil) }

        // Seen elsewhere: a demo film counts as seen and leaves tonight's list; undo restores it.
        try await demo.switchProfile(id: 1, pin: nil, password: nil)
        try await demo.markSeen(titleId: 4, kind: nil, wikidataId: nil, tvmazeId: nil)
        #expect(try await demo.title(id: 4).seenElsewhere == true)
        #expect(try await demo.history().first { $0.titleId == 4 }?.sources == [HistorySource.manual])
        #expect(try await demo.tonight(profileIds: [], kind: nil).candidates.isEmpty)
        try await demo.unmarkSeen(titleId: 4)
        #expect(try await demo.history().contains { $0.titleId == 4 } == false)
        await #expect(throws: APIError.self) { try await demo.markSeen(titleId: nil, kind: .movie, wikidataId: "Q20968125", tvmazeId: nil) }
    }
}
