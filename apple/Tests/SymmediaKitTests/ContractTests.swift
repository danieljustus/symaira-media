import Foundation
import Testing
@testable import SymmediaKit

/// The golden answers of `/api/v1` that the Rust test writes into `Fixtures/golden`
/// (`crates/symmedia/src/api_contract.rs`, `make update-api-contract`).
///
/// Server and app live in one repository, so the answers the app decodes are recorded from the
/// in-process server and decoded here with the app's own decoder: a renamed, retyped or removed
/// field fails this test instead of the next TestFlight build. Routes that need a live metadata
/// source (discover, series episodes, people) are not recorded — they never run offline.
@Suite("Golden /api/v1 answers decode")
struct ContractTests {
    struct Golden {
        var name: String
        var method: String
        var path: String
        var status: Int
        /// `nil` for answers without a body (204).
        var body: Data?

        init(_ url: URL) throws {
            name = url.deletingPathExtension().lastPathComponent
            let object = try #require(
                JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any]
            )
            method = try #require(object["method"] as? String)
            path = try #require(object["path"] as? String)
            status = try #require(object["status"] as? Int)
            if let answer = object["body"], !(answer is NSNull) {
                body = try JSONSerialization.data(withJSONObject: answer, options: [.fragmentsAllowed])
            }
        }

        /// The name of the type the app reads from this route.
        var typeName: String {
            switch name {
            case "discovery": "Discovery"
            case "me": "Me"
            case "profiles": "ProfileList"
            case "libraries": "LibrariesAnswer"
            case "titles", "titles_search": "TitlesAnswer"
            case "discover", "discover_unfiltered": "DiscoverAnswer"
            case "title_detail": "TitleDetail"
            case "continue": "ContinueAnswer"
            case "history": "HistoryAnswer"
            case "watchlist": "WatchlistAnswer"
            case "tonight": "Tonight"
            case "history_unmatched": "OpenHistoryAnswer"
            case "areas": "AreaPage"
            case "activity": "Activity"
            case "services": "ServicesAnswer"
            case "foreign_views": "ForeignViewsAnswer"
            case "requests": "RequestsAnswer"
            case "annotations": "AnnotationsAnswer"
            case "reading": "Reading"
            case "history_manual": "ManualViewAnswer"
            case "pair": "PairResult"
            case "stars_put", "review_put": "Empty"
            default: "?"
            }
        }

        /// Decodes the answer into the type the app uses for the route. A new fixture needs its
        /// type here, otherwise the test fails on the unknown name.
        func decodeAsApp() throws {
            switch name {
            case "discovery": _ = try decode(Discovery.self)
            case "me": _ = try decode(Me.self)
            case "profiles": _ = try decode(ProfileList.self)
            case "libraries": _ = try decode(LibrariesAnswer.self)
            case "titles", "titles_search": _ = try decode(TitlesAnswer.self)
            case "discover", "discover_unfiltered": _ = try decode(DiscoverAnswer.self)
            case "title_detail": _ = try decode(TitleDetail.self)
            case "continue": _ = try decode(ContinueAnswer.self)
            case "history": _ = try decode(HistoryAnswer.self)
            case "watchlist": _ = try decode(WatchlistAnswer.self)
            case "tonight": _ = try decode(Tonight.self)
            case "history_unmatched": _ = try decode(OpenHistoryAnswer.self)
            case "areas": _ = try decode(AreaPage.self)
            case "activity": _ = try decode(Activity.self)
            case "services": _ = try decode(ServicesAnswer.self)
            case "foreign_views": _ = try decode(ForeignViewsAnswer.self)
            case "requests": _ = try decode(RequestsAnswer.self)
            case "annotations": _ = try decode(AnnotationsAnswer.self)
            case "reading": _ = try decode(Reading.self)
            case "history_manual": _ = try decode(ManualViewAnswer.self)
            case "pair": _ = try decode(PairResult.self)
            case "stars_put", "review_put": break // 204: no body to decode
            default: Issue.record("no decoding type for golden answer \(name)")
            }
        }

        func decode<T: Decodable>(_ type: T.Type = T.self) throws -> T {
            try APIClient.decoder.decode(type, from: try #require(body))
        }
    }

    // The wrappers the live service uses (`LiveMediaService`); duplicated here on purpose so the
    // test fails when the server renames a key inside them.
    struct LibrariesAnswer: Decodable { var libraries: [LibraryInfo] }
    struct TitlesAnswer: Decodable { var titles: [TitleSummary] }
    struct DiscoverAnswer: Decodable { var results: [DiscoverHit]; var leftOutUnknown: Int? }
    struct ContinueAnswer: Decodable { var items: [ContinueItem]; var books: [ContinueBook]?; var arrived: [Arrival]? }
    struct HistoryAnswer: Decodable { var items: [HistoryItem] }
    struct WatchlistAnswer: Decodable { var items: [WatchlistItem] }
    struct OpenHistoryAnswer: Decodable { var groups: [OpenHistoryGroup] }
    struct ForeignViewsAnswer: Decodable { var items: [ForeignView] }
    struct RequestsAnswer: Decodable { var requests: [WishRequest] }
    struct AnnotationsAnswer: Decodable { var annotations: [BookAnnotation] }
    struct ManualViewAnswer: Decodable { var titleId: Int }
    struct ServicesAnswer: Decodable { var services: [ServiceStatus] }
    struct Empty: Decodable {}

    static func goldens() throws -> [Golden] {
        let urls = Bundle.module.urls(
            forResourcesWithExtension: "json", subdirectory: "Fixtures/golden"
        ) ?? []
        return try urls.sorted { $0.lastPathComponent < $1.lastPathComponent }.map(Golden.init)
    }

    /// Every recorded answer decodes into the type the app uses for it.
    @Test func everyGoldenAnswerDecodes() throws {
        let goldens = try Self.goldens()
        #expect(goldens.count >= 20, "the golden folder is empty or incomplete")
        for golden in goldens {
            #expect(golden.typeName != "?", "no type registered for \(golden.name)")
            try golden.decodeAsApp()
        }
    }

    @Test func discoveryAndPairing() throws {
        let discovery = try Self.golden("discovery").decode(Discovery.self)
        #expect(discovery.serverId.count == 32)
        #expect(discovery.api == ["v1"])
        let pair = try Self.golden("pair")
        #expect(pair.status == 201)
        let result: PairResult = try pair.decode()
        #expect(result.token == "<token>")
        #expect(result.device.platform == "macos")
        #expect(result.me.account.kind == "owner")
        #expect(result.me.permissions.has(.play))
        // Only `GET /me` names the media kinds; pairing leaves them out (older servers never).
        #expect(result.me.mediaKinds == nil)
    }

    @Test func accountAndCatalog() throws {
        let me: Me = try Self.golden("me").decode()
        #expect(me.profileId == 1)
        #expect(me.permissions.canDelete)
        let profiles: ProfileList = try Self.golden("profiles").decode()
        #expect(profiles.active?.name == "Daniel")
        let libraries = try Self.golden("libraries").decode(LibrariesAnswer.self)
        #expect(libraries.libraries.map(\.kind).sorted() == ["book", "movie", "series"])
        let titles = try Self.golden("titles").decode(TitlesAnswer.self)
        #expect(titles.titles.map(\.name) == ["Big Buck Bunny", "Die Verwandlung", "Sintel", "Tears of Steel"])
        let searched = try Self.golden("titles_search").decode(TitlesAnswer.self)
        #expect(searched.titles.map(\.name) == ["Sintel"])
        let detail: TitleDetail = try Self.golden("title_detail").decode()
        #expect(detail.title.wikidataId == "Q282456")
        #expect(detail.title.year == 2008)
        let file = try #require(detail.files.first)
        #expect(file.container == "matroska,webm")
        #expect(file.audioLanguages == ["ger"])
        #expect(file.streams.first?.kind == "video")
        // "Skip Intro" and "Next Episode" (D96).
        #expect(file.intro == MediaMarker(kind: "intro", start: 12, end: 42))
        #expect(file.credits?.start == 560)
    }

    @Test func continueHistoryAndShelves() throws {
        let answer = try Self.golden("continue").decode(ContinueAnswer.self)
        #expect(answer.items.count == 1)
        #expect(answer.items.first?.position == 60)
        #expect(answer.books?.first?.format == .ebook)
        #expect(answer.arrived?.map(\.titleId) == [3], "a wish that came (D120)")
        let history = try Self.golden("history").decode(HistoryAnswer.self)
        #expect(history.items.map(\.titleId) == [2])
        #expect(history.items.first?.sources.contains("manual") == true)
        let watchlist = try Self.golden("watchlist").decode(WatchlistAnswer.self)
        #expect(watchlist.items.map(\.titleId) == [2])
        #expect(watchlist.items.first?.stars == 4)
        let tonight: Tonight = try Self.golden("tonight").decode()
        #expect(tonight.profiles == [1])
        let open = try Self.golden("history_unmatched").decode(OpenHistoryAnswer.self)
        #expect(open.groups.isEmpty)
    }

    @Test func mediaAreasAndActivity() throws {
        let page: AreaPage = try Self.golden("areas").decode()
        #expect(page.area == "movies")
        #expect(page.titles.contains { $0.name == "Big Buck Bunny" })
        let activity: Activity = try Self.golden("activity").decode()
        #expect(activity.storage.map(\.library).sorted() == ["Bücher", "Filme", "Serien"])
        let foreign = try Self.golden("foreign_views").decode(ForeignViewsAnswer.self)
        #expect(foreign.items.isEmpty)
        let requests = try Self.golden("requests").decode(RequestsAnswer.self)
        #expect(requests.requests.map(\.watchNow) == [true, false])
    }

    @Test func booksAndAnnotations() throws {
        let reading: Reading = try Self.golden("reading").decode()
        let progress = try #require(reading.progress.first)
        #expect(progress.format == .ebook)
        #expect(progress.fraction == 0.25)
        let annotations = try Self.golden("annotations").decode(AnnotationsAnswer.self)
        let annotation = try #require(annotations.annotations.first)
        #expect(annotation.kind == .highlight)
        #expect(annotation.color == .yellow)
        #expect(annotation.locator.spine == 0)
        #expect(annotation.quote == "Ein Ungetüm")
    }

    @Test func mutationsWithoutABody() throws {
        let stars = try Self.golden("stars_put")
        #expect(stars.status == 204)
        #expect(stars.body == nil)
        let manual = try Self.golden("history_manual")
        #expect(manual.status == 201)
        #expect(try manual.decode(ManualViewAnswer.self).titleId == 1)
    }

    static func golden(_ name: String) throws -> Golden {
        let goldens = try goldens()
        return try #require(goldens.first { $0.name == name }, "fixture \(name).json is missing")
    }
}
