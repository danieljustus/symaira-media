import Foundation
import Testing
@testable import SymmediaKit

/// Decodes the answers recorded from a real server (`tests/apple/record_fixtures.py`).
struct Fixture {
    let status: Int
    let body: Data

    init(_ name: String) throws {
        let url = try #require(Bundle.module.url(forResource: name, withExtension: "json", subdirectory: "Fixtures"))
        let object = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        status = try #require(object["status"] as? Int)
        body = try JSONSerialization.data(withJSONObject: object["body"] ?? NSNull(), options: [.fragmentsAllowed])
    }

    func decode<T: Decodable>(_ type: T.Type = T.self) throws -> T {
        try APIClient.decoder.decode(T.self, from: body)
    }
}

@Suite("Real server answers decode")
struct FixtureTests {
    /// Episode scores (TVmaze, 0 to 10); older servers send none.
    @Test func episodeScores() throws {
        let json = Data(#"""
        [{"id": 1, "season": 1, "number": 1, "name": "Pilot", "airdate": null, "score": 8.3},
         {"id": 2, "season": 1, "number": 2, "name": null, "airdate": null, "score": null},
         {"id": 3, "season": 1, "number": 3, "name": null, "airdate": null}]
        """#.utf8)
        let episodes = try APIClient.decoder.decode([Episode].self, from: json)
        #expect(episodes.map(\.score) == [8.3, nil, nil])
    }

    @Test func discovery() throws {
        let fixture = try Fixture("discovery")
        let info: Discovery = try fixture.decode()
        #expect(fixture.status == 200)
        #expect(info.pairing)
        #expect(info.serverId.count == 32)
        #expect(info.api == ["v1"])
    }

    @Test func pairing() throws {
        let fixture = try Fixture("pair")
        #expect(fixture.status == 201)
        let result: PairResult = try fixture.decode()
        #expect(result.token.hasPrefix("smd_"))
        #expect(result.device.platform == "macos")
        #expect(result.me.account.kind == "owner")
        #expect(!result.me.canDeleteAccount)
        #expect(result.me.permissions.has(.play))
        #expect(result.me.permissions.canRequest)
    }

    @Test func profilesAndTitles() throws {
        let profiles: ProfileList = try Fixture("profiles").decode()
        #expect(profiles.active?.name == "Daniel")
        #expect(profiles.active?.languages == ["ger", "eng"])
        struct Titles: Decodable { var titles: [TitleSummary] }
        let titles = try Fixture("titles").decode(Titles.self).titles
        #expect(titles.map(\.name) == ["Big Buck Bunny", "Die Verwandlung", "Elephants Dream", "Sintel", "Tears of Steel"])
        #expect(titles.filter { $0.kind == .movie }.allSatisfy { $0.fileCount == 1 && $0.formats == nil })
        let book = try #require(titles.first { $0.kind == .book })
        #expect(book.authors == ["Franz Kafka"] && book.has(.ebook) && book.has(.audiobook))
        let search = try Fixture("titles_search").decode(Titles.self).titles
        #expect(search.map(\.name) == ["Sintel"])
    }

    @Test func titleDetail() throws {
        let detail: TitleDetail = try Fixture("title_detail").decode()
        #expect(detail.title.wikidataId == "Q282456")
        #expect(detail.title.year == 2008)
        let file = try #require(detail.files.first)
        #expect(file.audioLanguages == ["ger", "eng"])
        #expect(file.streams.first?.kind == "video")
        #expect(detail.progress(for: file) == nil)
        // Nobody shared a view of it here yet, so the page has no household row (#1, D101).
        #expect(detail.household == nil)
    }

    /// What the other profiles of this server saw and rated (#1, D101) and the per-profile sharing
    /// flag of `GET /api/v1/profiles`. Both are absent from older servers, which must not break.
    @Test func householdViewsAndTheSharingFlag() throws {
        struct Answer: Decodable { var household: [HouseholdView]? }
        let json = Data(#"""
        {"household": [{"profile": "Sam", "watched_at": 1765000000, "rating": 4.5},
                       {"profile": "Robin", "watched_at": null, "rating": 3},
                       {"profile": "Kim", "watched_at": null, "rating": null}]}
        """#.utf8)
        let views = try #require(try APIClient.decoder.decode(Answer.self, from: json).household)
        #expect(views.map(\.profile) == ["Sam", "Robin", "Kim"])
        #expect(views[0].watchedAt == 1_765_000_000 && views[0].rating == 4.5)
        #expect(views[1].watchedAt == nil && views[1].rating == 3)
        #expect(views[2].watchedAt == nil && views[2].rating == nil)
        // Guests, a server where nobody shares, and older servers send no key at all.
        #expect(try APIClient.decoder.decode(Answer.self, from: Data("{}".utf8)).household == nil)
        #expect(try APIClient.decoder.decode(Answer.self, from: Data(#"{"household": []}"#.utf8)).household == [])

        // Older servers send no `share_views`; the setting then stays away in Settings.
        #expect(try Fixture("profiles").decode(ProfileList.self).active?.shareViews == nil)
        let shared = Data(#"""
        {"active_profile_id": 1, "profiles": [{"id": 1, "name": "Sam", "is_child": false, "max_age": null,
                                               "has_pin": false, "languages": [], "share_views": true}]}
        """#.utf8)
        #expect(try APIClient.decoder.decode(ProfileList.self, from: shared).active?.shareViews == true)
    }

    @Test func playbackDecisions() throws {
        let hls: PlaybackDecision = try Fixture("playback_hls").decode()
        #expect(hls.mode == "remux")
        #expect(hls.reason == "container_matroska")
        #expect(hls.url.hasSuffix("/master.m3u8"))
        #expect(hls.audioTracks.map(\.language) == ["ger", "eng"])
        #expect(hls.resume == nil)
        #expect(hls.audioLanguage == "ger")
        let direct: PlaybackDecision = try Fixture("playback_direct").decode()
        #expect(direct.mode == "direct")
        #expect(direct.url.hasSuffix("/file"))
        // Second start of the same file after progress, with English asked for.
        let resumed: PlaybackDecision = try Fixture("playback_resume").decode()
        #expect(resumed.resumePosition == 21.5)
        #expect(resumed.resume?.watched == false)
        #expect(resumed.audioLanguage == "eng")
    }

    @Test func continueAndWishes() throws {
        struct Items: Decodable { var items: [ContinueItem] }
        let item = try #require(try Fixture("continue").decode(Items.self).items.first)
        #expect(item.title == "Big Buck Bunny")
        #expect(item.fraction.map { abs($0 - 21.5 / 60) < 0.0001 } == true)
        struct Hits: Decodable { var results: [DiscoverHit] }
        let hit = try #require(try Fixture("discover").decode(Hits.self).results.first)
        #expect(hit.wikidataId == "Q20968125")
        struct Posted: Decodable { var request: WishRequest }
        let posted = try Fixture("wanted_post").decode(Posted.self).request
        #expect(posted.title.name == "Cosmos Laundromat")
        #expect(posted.state == "executed")
        struct Requests: Decodable { var requests: [WishRequest] }
        #expect(try Fixture("requests").decode(Requests.self).requests.count == 1)
    }

    @Test func invitation() throws {
        let info: InvitationInfo = try Fixture("invitation").decode()
        #expect(info.kind == "guest")
        #expect(info.adminVisibility.watchHistory == "only_with_your_consent")
        #expect(info.permissions.quotas.contains(Quota(kind: "movie", count: 5, periodDays: 7)))
    }

    @Test func errorsCarryTheServerCode() throws {
        for (name, status, code) in [
            ("device_not_allowed", 403, "device_not_allowed"),
            ("unauthenticated", 401, "unauthenticated"),
            ("pair_error_code", 401, "pairing_code_invalid")
        ] {
            let fixture = try Fixture(name)
            #expect(fixture.status == status)
            let envelope = try fixture.decode(ErrorEnvelope.self)
            #expect(envelope.error.code == code)
        }
    }
    /// M4 phase 5: history, watchlist, tonight and open provider entries as a real server sends them.
    @Test func historyWatchlistAndTonight() throws {
        struct History: Decodable { var items: [HistoryItem] }
        let history = try Fixture("history").decode(History.self).items
        #expect(history.map(\.name) == ["Sintel", "Elephants Dream", "Big Buck Bunny"])
        #expect(history.map(\.sources) == [[HistorySource.local], ["netflix"], [HistorySource.manual]])
        #expect(history.allSatisfy { $0.inLibrary && $0.views == 1 })
        #expect(try Fixture("history_manual").status == 201)

        struct Watchlist: Decodable { var items: [WatchlistItem] }
        let watchlist = try Fixture("watchlist").decode(Watchlist.self).items
        #expect(watchlist.map(\.name) == ["Tears of Steel"])

        let tonight: Tonight = try Fixture("tonight").decode()
        #expect(tonight.candidates.map(\.name) == ["Tears of Steel"], "seen locally, at a provider or elsewhere stays out")
        #expect(tonight.candidates[0].reasons.first == TonightReason(code: "watchlist", profiles: ["Daniel"]))

        struct Open: Decodable { var groups: [OpenHistoryGroup] }
        let open = try Fixture("history_unmatched").decode(Open.self).groups
        #expect(open.map(\.kind) == ["series", "movie"])
        #expect(open[0].entries == 2)
        #expect(open.allSatisfy { $0.key.count == 24 && $0.sources == ["netflix"] })
        #expect(try Fixture("history_ignore").status == 204)
    }

    @Test func titleDetailCarriesTheMarks() throws {
        let marked: TitleDetail = try Fixture("title_detail_marked").decode()
        #expect(marked.stars == 4)
        #expect(marked.onWatchlist == false)
        let before: TitleDetail = try Fixture("title_detail").decode()
        #expect(before.stars == nil)
        #expect(before.onWatchlist == false)
    }

    // MARK: Books and audiobooks (Stufe 2)

    @Test func meNamesTheVisibleMediaKinds() throws {
        let me: Me = try Fixture("me").decode()
        #expect(me.mediaKinds == ["movie", "series", "book", "audiobook"])
        // The owner's management rights reach the app, which links to the web for them (D92).
        #expect(me.permissions.has(.usersManage) && me.permissions.has(.serverManage) && me.permissions.has(.libraryEdit))
        let paired: PairResult = try Fixture("pair").decode()
        #expect(paired.me.mediaKinds == nil, "only GET /me sends them")
        // Devices never read library paths (D34).
        #expect(try Fixture("libraries_device").status == 403)
    }

    @Test func bookWorkWithTwoFormats() throws {
        let detail: TitleDetail = try Fixture("book_detail").decode()
        #expect(detail.title.kind == .book)
        #expect(detail.title.authors == ["Franz Kafka"])
        #expect(detail.files.first { $0.container == "epub" }?.duration == nil)
        let formats = try #require(detail.formats)
        let ebook = try #require(formats.first { $0.format == .ebook })
        let audio = try #require(formats.first { $0.format == .audiobook })
        #expect(ebook.chapters.map(\.title).prefix(4) == ["DIE VERWANDLUNG", "I.", "II.", "III."])
        #expect(!ebook.isProtected)
        #expect(audio.duration == 12)
        #expect(audio.chapters.map(\.offset) == [0, 4, 8])
        #expect(audio.chapter(at: 5) == 1)
        #expect(audio.file(at: 9).index == 0 && audio.file(at: 9).within == 9)
        struct Titles: Decodable { var titles: [TitleSummary] }
        #expect(try Fixture("titles_books").decode(Titles.self).titles.map(\.name) == ["Die Verwandlung"])
    }

    @Test func openedBooksCarryTheirToken() throws {
        let epub: OpenedBook = try Fixture("book_open_epub").decode()
        #expect(epub.container == "epub" && epub.format == .ebook)
        let info = try #require(epub.epub)
        #expect(info.language == "de")
        #expect(info.spine.allSatisfy { $0.url.hasPrefix("/api/v1/book/\(epub.token)/epub/") })
        #expect(info.toc.first { $0.title == "II." }?.spine == 1)
        #expect(epub.url == "/api/v1/book/\(epub.token)/file")
        // Sizes let progress follow the amount of text (D91).
        #expect(info.spine.allSatisfy { ($0.size ?? 0) > 0 })
        let audio: OpenedBook = try Fixture("book_open_audio").decode()
        #expect(audio.format == .audiobook && audio.epub == nil)
    }

    @Test func bookWishesNameTheFormat() throws {
        struct Hits: Decodable { var results: [DiscoverHit] }
        let hits = try Fixture("discover_books").decode(Hits.self).results
        let kafka = try #require(hits.first { $0.authors == ["Franz Kafka"] })
        #expect(kafka.kind == .book && kafka.titleId != nil)
        #expect(kafka.formats == [FormatStatus(format: .ebook, status: "present"), FormatStatus(format: .audiobook, status: "present")])
        let free = try #require(hits.first { $0.titleId == nil })
        #expect(free.formats?.allSatisfy { $0.status == nil } == true)
        struct Posted: Decodable { var request: WishRequest }
        let fixture = try Fixture("wanted_book_post")
        #expect(fixture.status == 201)
        let wish = try fixture.decode(Posted.self).request.title
        #expect(wish.kind == .book && wish.format == .ebook && wish.authors == free.authors)
        let me: Me = try Fixture("me").decode()
        #expect(me.permissions.canRequestBooks)
    }

    @Test func readingProgressAndOffer() throws {
        #expect(try Fixture("reading_put").status == 204)
        let reading: Reading = try Fixture("reading").decode()
        let mine = try #require(reading.progress(for: .ebook))
        #expect(mine.chapter == 2 && mine.locator == ReadingLocator(spine: 1, fraction: 0.5))
        #expect(reading.offers == [ReadingOffer(format: .audiobook, fileId: 2, chapter: 1, title: "II.", from: .ebook)])
        struct Continue: Decodable { var items: [ContinueItem]; var books: [ContinueBook] }
        let cont = try Fixture("continue_books").decode(Continue.self)
        #expect(cont.books.map(\.title) == ["Die Verwandlung"])
        #expect(cont.books.first?.format == .ebook && cont.books.first?.fraction == 0.375)
        #expect(cont.items.count == 1, "films stay in their own list")
    }

    @Test func annotationsSyncWithTheNewerVersion() throws {
        let saved: BookAnnotation = try Fixture("annotation_put").decode()
        #expect(saved.kind == .highlight && saved.color == .green && saved.note == "Fixture-Notiz")
        #expect(saved.locator == AnnotationLocator(spine: 1, start: 10, end: 42))
        // An older version from another device loses; the answer is the stored winner.
        let older: BookAnnotation = try Fixture("annotation_put_older").decode()
        #expect(older == saved)
        struct List: Decodable { var annotations: [BookAnnotation] }
        let list = try Fixture("annotations").decode(List.self).annotations
        #expect(list.count == 2)
        let mark = try #require(list.first { $0.kind == .bookmark })
        #expect(mark.deleted && mark.locator.offset == 0 && mark.locator.spine == 2)
        // Merged into a device that still has the bookmark: the tombstone wins, nothing to send.
        var local = mark
        local.deleted = false
        local.updatedAt = mark.updatedAt - 1_000
        let (merged, push) = AnnotationSync.merge(local: [local], server: list)
        #expect(merged.first { $0.id == mark.id }?.deleted == true && push.isEmpty)
    }

    @Test func addingBooksOpensTheWork() throws {
        let existing = try Fixture("book_upload_existing")
        #expect(existing.status == 201)
        let again: UploadedBook = try existing.decode()
        #expect(again.existing && again.fileId == 1)
        let pdf: UploadedBook = try Fixture("book_upload_pdf").decode()
        #expect(!pdf.existing && pdf.titleId != again.titleId)
        let rejected = try Fixture("book_upload_rejected")
        #expect(rejected.status == 422)
        struct Envelope: Decodable { struct E: Decodable { var code: String }; var error: E }
        #expect(try rejected.decode(Envelope.self).error.code == "not_a_pdf")
    }
}
