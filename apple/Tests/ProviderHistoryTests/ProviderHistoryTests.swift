import Foundation
import Testing
@testable import ProviderHistory
import SymmediaKit

// Provider answers are the WatchCore test fixtures (symaira-watch, D77), extended by the fields
// the structured entries need. Real provider answers need Daniel's sign-in on the device (M4 phase 6).

@Sendable func reply(_ request: URLRequest, _ body: String, status: Int = 200, type: String = "application/json") -> (Data, URLResponse) {
    (Data(body.utf8), HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: ["Content-Type": type])!)
}

actor RequestLog {
    var items: [URLRequest] = []
    func append(_ request: URLRequest) { items.append(request) }
}

let netflixPage0 = #"{"jsonGraph":{"aui":{"viewingActivity":{"value":{"viewedItems":[{"seriesTitle":"Serie","seasonDescriptor":"Staffel 2","episodeTitle":"Folge 1","title":"Folge 1","date":1706745600000},{"title":"Film","date":1704067200000}]}}}}}"#
let netflixEmpty = #"{"jsonGraph":{"aui":{"viewingActivity":{"value":{"viewedItems":[]}}}}}"#
let netflixHTML = #"<script>{"userInfo":{"data":{"name":"Synth\x20Profil","userGuid":"GUID1"}}}</script>"#

@Sendable func netflix(_ request: URLRequest) -> (Data, URLResponse) {
    let url = request.url!.absoluteString
    if url.contains("settings/viewed") { return reply(request, netflixHTML, type: "text/html") }
    return reply(request, url.contains("%2C0%2C") || url.contains(",0,") ? netflixPage0 : netflixEmpty)
}

@Suite("Fetcher")
struct FetcherTests {
    @Test func netflixGivesShowSeasonAndEpisodeAndPagesUntilEmpty() async throws {
        let log = RequestLog()
        let result = try await Fetcher.fetch(.netflix) { request in
            await log.append(request)
            return netflix(request)
        }
        #expect(result.entries == [
            ProviderEntry(title: "Serie", kind: "episode", season: 2, episodeTitle: "Folge 1", watchedAt: 1_706_745_600),
            ProviderEntry(title: "Film", kind: "movie", watchedAt: 1_704_067_200),
        ])
        #expect(result.accountId == "GUID1")
        #expect(result.accountLabel == "Synth Profil")
        let all = await log.items
        #expect(all.count == 3)
        #expect(String(decoding: all[1].httpBody ?? Data(), as: UTF8.self).contains("GUID1"))

        // Incremental: page 0 already reaches entries older than `since`, no second page.
        let incremental = RequestLog()
        _ = try await Fetcher.fetch(.netflix, since: Date(timeIntervalSince1970: 1_705_000_000)) { request in
            await incremental.append(request)
            return netflix(request)
        }
        #expect(await incremental.items.count == 2)

        await #expect(throws: FetchError.notSignedIn) {
            try await Fetcher.fetch(.netflix) { reply($0, "<html>login</html>", type: "text/html") }
        }
    }

    @Test func primeGivesEpisodesUnderTheirShowAndRejectsTheSignInPage() async throws {
        let first = #"{"widgets":[{"widgetType":"watch-history","content":{"content":{"nextToken":"T 2","titles":[{"date":"x","titles":[{"title":"Serie","children":[{"title":"Folge 1","time":1706745600000}]}]}]}}}]}"#
        let second = #"{"widgets":[{"widgetType":"watch-history","content":{"content":{"titles":[{"titles":[{"title":"Film","time":1704067200000,"children":[]}]}]}}}]}"#
        let result = try await Fetcher.fetch(.primeVideo) { request in
            let url = request.url!.absoluteString
            if url.contains("getProfiles") { return reply(request, #"{"profiles":[{"id":"P1","name":"Synth","isSelected":true}]}"#) }
            return reply(request, url.contains("T%202") ? second : first)
        }
        #expect(result.entries == [
            ProviderEntry(title: "Serie", kind: "episode", episodeTitle: "Folge 1", watchedAt: 1_706_745_600),
            ProviderEntry(title: "Film", kind: "unknown", watchedAt: 1_704_067_200),
        ])
        #expect(result.accountId == "P1")
        #expect(result.accountLabel == "Synth")
        await #expect(throws: FetchError.notSignedIn) {
            try await Fetcher.fetch(.primeVideo) { reply($0, "<html>", type: "text/html") }
        }
    }

    @Test func crunchyrollAndMubiMapTitlesAndAccounts() async throws {
        let crunchy = try await Fetcher.fetch(.crunchyroll) { request in
            let url = request.url!.absoluteString
            if url.hasSuffix("/auth/v1/token") { return reply(request, #"{"access_token":"T","account_id":"A1"}"#) }
            if url.contains("/profile") { return reply(request, #"{"username":"synth"}"#) }
            #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer T")
            return reply(request, #"{"items":[{"date_played":"2024-02-01T20:00:00Z","panel":{"title":"Der Anfang","episode_metadata":{"series_title":"Synthanime","season_number":1,"episode_number":3}}},{"date_played":"2024-02-01T20:00:00Z","panel":{"title":"Kein Episodenobjekt"}}]}"#)
        }
        #expect(crunchy.entries == [ProviderEntry(title: "Synthanime", kind: "episode", season: 1, episode: 3, episodeTitle: "Der Anfang", watchedAt: 1_706_817_600)])
        #expect(crunchy.accountId == "A1")
        #expect(crunchy.accountLabel == "synth")
        await #expect(throws: FetchError.notSignedIn) {
            try await Fetcher.fetch(.crunchyroll) { reply($0, "{}", status: 400) }
        }

        let page = #"<script id="__NEXT_DATA__">{"Authorization":"Bearer M","country":"DE","user":{"id":17,"name":"Synth"}}</script>"#
        let mubi = try await Fetcher.fetch(.mubi) { request in
            let url = request.url!.absoluteString
            if url.hasPrefix("https://mubi.com") { return reply(request, page, type: "text/html") }
            #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer M")
            return url.hasSuffix("page=1")
                ? reply(request, #"{"view_logs":[{"watched_at":"2024-03-01T21:00:00Z","film":{"title":"Synthfilm"}}],"meta":{"next_page":2}}"#)
                : reply(request, #"{"view_logs":[{"watched_at":"2024-02-01T21:00:00.123Z","film":{"title":"Zweitfilm"}}],"meta":{"next_page":null}}"#)
        }
        #expect(mubi.entries.map(\.title) == ["Synthfilm", "Zweitfilm"])
        #expect(mubi.entries.allSatisfy { $0.kind == "movie" })
        #expect(mubi.accountId == "17")
        await #expect(throws: FetchError.notSignedIn) {
            try await Fetcher.fetch(.mubi) { reply($0, "<html></html>", type: "text/html") }
        }
    }

    /// The server rejects a whole import for one bad entry, so the app drops such rows first.
    @Test func rowsTheServerWouldRejectAreDroppedNeverInvented() throws {
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        let rows = [
            RawViewing(title: "  Gut  ", kind: "movie", ms: 1_700_000_000_000),
            RawViewing(title: " ", kind: "movie", ms: 1_700_000_000_000),
            RawViewing(title: String(repeating: "x", count: 301), kind: "movie", ms: 1_700_000_000_000),
            RawViewing(title: "Alt", kind: "movie", ms: 900_000_000_000),
            RawViewing(title: "Zukunft", kind: "movie", ms: 1_900_000_000_000),
            RawViewing(title: "Ohne Zeit", kind: "movie", ms: nil),
            RawViewing(title: "Serie", kind: "episode", season: 5_000, episode: 2, episodeTitle: " ", ms: 1_700_000_000_000),
        ]
        let entries = try Normalizer.entries(rows, now: now)
        #expect(entries == [
            ProviderEntry(title: "Gut", kind: "movie", watchedAt: 1_700_000_000),
            ProviderEntry(title: "Serie", kind: "episode", season: nil, episode: 2, episodeTitle: nil, watchedAt: 1_700_000_000),
        ])
        #expect(throws: FetchError.unreadableResponse) { try Normalizer.entries([rows[1]], now: now) }
        #expect(throws: FetchError.emptyHistory) { try Normalizer.entries([], now: now) }
        #expect(Normalizer.seasonNumber("Staffel 12") == 12)
        #expect(Normalizer.seasonNumber("Miniserie") == nil)
    }
}

/// Fake server for the upload: answers `POST /api/v1/history/imports` from a closure.
final class FakeServer: URLProtocol, @unchecked Sendable {
    typealias Handler = @Sendable (URLRequest, Data) -> (Int, String)
    nonisolated(unsafe) static var handlers: [String: Handler] = [:]
    nonisolated(unsafe) static var bodies: [String: [Data]] = [:]
    static let lock = NSLock()

    static func client(_ id: String, handler: @escaping Handler) -> APIClient {
        lock.withLock { handlers[id] = handler; bodies[id] = [] }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [FakeServer.self]
        configuration.httpAdditionalHeaders = ["X-Fake": id]
        return APIClient(base: URL(string: "http://server.test")!, token: "smd_test", session: URLSession(configuration: configuration))
    }

    static func received(_ id: String) -> [[String: Any]] {
        lock.withLock { bodies[id] ?? [] }.compactMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        let id = request.value(forHTTPHeaderField: "X-Fake") ?? ""
        var body = request.httpBody ?? Data()
        if body.isEmpty, let stream = request.httpBodyStream {
            stream.open()
            var buffer = [UInt8](repeating: 0, count: 65_536)
            while stream.hasBytesAvailable {
                let n = stream.read(&buffer, maxLength: buffer.count)
                if n <= 0 { break }
                body.append(buffer, count: n)
            }
            stream.close()
        }
        let handler = Self.lock.withLock { () -> Handler? in
            Self.bodies[id, default: []].append(body)
            return Self.handlers[id]
        }
        let (status, text) = handler?(request, body) ?? (500, "{}")
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(text.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

let okReport = #"{"imported":1,"duplicates":0,"matched":1,"pending":0}"#

@MainActor
final class FakeJar: CookieJar {
    var signedIn: Set<Provider>
    var stored: [HTTPCookie] = []
    var removed: [Provider] = []
    init(signedIn: Set<Provider>) { self.signedIn = signedIn }

    func cookies(for provider: Provider) async -> [HTTPCookie] {
        guard signedIn.contains(provider) else { return [] }
        return [HTTPCookie(properties: [.domain: ".\(provider.domains[0])", .path: "/", .name: "session", .value: "synthetic", .secure: "TRUE"])!]
    }
    func store(_ cookies: [HTTPCookie]) async { stored += cookies }
    func remove(_ provider: Provider) async { removed.append(provider) }
}

@Suite("Upload and sync")
@MainActor
struct SyncTests {
    @Test func uploadChunksBelowTheServerLimitAndHashesTheAccount() async throws {
        let entries = (0..<12_000).map { ProviderEntry(title: "Film \($0)", kind: "movie", watchedAt: 1_700_000_000 + $0) }
        let result = FetchResult(provider: .netflix, accountId: "GUID1", accountLabel: "Synth", entries: entries)
        let client = FakeServer.client("chunks") { request, _ in
            #expect(request.url?.path == "/api/v1/history/imports")
            #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer smd_test")
            return (200, #"{"imported":4000,"duplicates":1,"matched":2,"pending":7}"#)
        }
        let report = try await Uploader.upload(result, client: client)
        let bodies = FakeServer.received("chunks")
        #expect(bodies.map { ($0["entries"] as? [Any])?.count } == [5_000, 5_000, 2_000])
        let key = try #require(bodies.first?["account_key"] as? String)
        #expect(key.count == 64 && !key.contains("GUID1"))
        #expect(Set(bodies.compactMap { $0["account_key"] as? String }) == [key])
        #expect(bodies.first?["provider"] as? String == "netflix")
        #expect(bodies.first?["account_label"] as? String == "Synth")
        let first = try #require((bodies.first?["entries"] as? [[String: Any]])?.first)
        #expect(first["watched_at"] as? Int == 1_700_000_000)
        #expect(report == Uploader.Report(imported: 12_000, duplicates: 3, matched: 6, pending: 7))
        #expect(Uploader.accountKey(provider: .netflix, accountId: "GUID1") != Uploader.accountKey(provider: .mubi, accountId: "GUID1"))
    }

    func defaults() -> UserDefaults {
        let name = "provider-tests-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        defaults.removePersistentDomain(forName: name)
        return defaults
    }

    @Test func automaticFetchRunsOnlyWhenDueForTheSameServerProfileAndAccount() async throws {
        let store = defaults()
        let jar = FakeJar(signedIn: [.netflix])
        let sync = ProviderSync(jar: jar, defaults: store) { _, request in netflix(request) }
        let client = FakeServer.client("sync") { _, _ in (200, okReport) }
        let fetched = try await sync.fetch(.netflix)
        _ = try await sync.commit(fetched, client: client, serverId: "S1", profileId: 3, automatic: true, confirmAccountChange: false)
        #expect(FakeServer.received("sync").count == 1)
        #expect(!jar.stored.isEmpty)

        // Remembered across launches, without any session data.
        let reloaded = ProviderSync(jar: jar, defaults: store) { _, request in netflix(request) }
        let link = try #require(reloaded.links[.netflix])
        #expect(link.profileId == 3 && link.automatic && link.accountLabel == "Synth Profil")
        let saved = String(decoding: store.data(forKey: "provider_links") ?? Data(), as: UTF8.self)
        #expect(!saved.contains("GUID1") && !saved.contains("synthetic"))

        // Not due yet, other profile, other server: nothing happens.
        let soon = link.lastFetch.addingTimeInterval(3_600)
        await reloaded.syncDue(client: client, serverId: "S1", profileId: 3, now: soon)
        await reloaded.syncDue(client: client, serverId: "S1", profileId: 4, now: soon.addingTimeInterval(86_400))
        await reloaded.syncDue(client: client, serverId: "S2", profileId: 3, now: soon.addingTimeInterval(86_400))
        #expect(FakeServer.received("sync").count == 1)

        // Due: uploads again, with the incremental overlap.
        let later = link.lastFetch.addingTimeInterval(7 * 3_600)
        await reloaded.syncDue(client: client, serverId: "S1", profileId: 3, now: later)
        #expect(FakeServer.received("sync").count == 2)
        #expect(reloaded.links[.netflix]?.lastFetch == later)
        #expect(reloaded.notes[.netflix] == nil)
    }

    @Test func expiredLoginAndOtherAccountOnlyLeaveANote() async throws {
        let jar = FakeJar(signedIn: [.netflix])
        let otherAccount = netflixHTML.replacingOccurrences(of: "GUID1", with: "GUID2").replacingOccurrences(of: #"Synth\x20Profil"#, with: "Gast")
        nonisolated(unsafe) var html = netflixHTML
        let sync = ProviderSync(jar: jar, defaults: defaults()) { _, request in
            request.url!.absoluteString.contains("settings/viewed") ? reply(request, html, type: "text/html") : netflix(request)
        }
        let client = FakeServer.client("notes") { _, _ in (200, okReport) }
        _ = try await sync.commit(try await sync.fetch(.netflix), client: client, serverId: "S1", profileId: 3, automatic: true, confirmAccountChange: false)
        let due = Date().addingTimeInterval(7 * 3_600)

        html = otherAccount
        await sync.syncDue(client: client, serverId: "S1", profileId: 3, now: due)
        #expect(sync.notes[.netflix] == .otherAccount("Gast"))
        #expect(FakeServer.received("notes").count == 1)

        jar.signedIn = []
        await sync.syncDue(client: client, serverId: "S1", profileId: 3, now: due)
        #expect(sync.notes[.netflix] == .signedOut)
        #expect(FakeServer.received("notes").count == 1)

        // The server refuses another account for this profile: a note, nothing imported (R15).
        jar.signedIn = [.netflix]
        html = netflixHTML
        let refusing = FakeServer.client("refused") { _, _ in
            (409, #"{"error":{"code":"provider_account_changed","message":"confirm"}}"#)
        }
        await sync.syncDue(client: refusing, serverId: "S1", profileId: 3, now: due)
        #expect(sync.notes[.netflix] == .otherAccount(nil))

        await sync.disconnect(.netflix)
        #expect(sync.links[.netflix] == nil)
        #expect(jar.removed == [.netflix])
    }
}

/// Against a real `symmedia serve` (`make apple-integration`); skipped without `SYMMEDIA_TEST_STATE`.
struct ServerState: Decodable {
    var base: URL
    var owner: String
    var password: String

    static let current: ServerState? = {
        guard let path = ProcessInfo.processInfo.environment["SYMMEDIA_TEST_STATE"],
              let data = FileManager.default.contents(atPath: path) else { return nil }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try? decoder.decode(ServerState.self, from: data)
    }()
}

@Suite("Real server", .enabled(if: ServerState.current != nil))
struct ProviderIntegrationTests {
    @Test func importIsIdempotentAndAnotherAccountNeedsConfirmation() async throws {
        let state = try #require(ServerState.current)
        let stored = try await Pairing.pair(
            server: state.base, method: .password(name: state.owner, password: state.password, totp: nil),
            deviceName: "Selbstbau-Test", platform: "ios"
        )
        let client = LiveMediaService(server: stored).client
        let entries = [
            ProviderEntry(title: "Sintel", kind: "movie", watchedAt: 1_700_000_000),
            ProviderEntry(title: "Synthserie ohne Treffer", kind: "episode", season: 1, episode: 2, episodeTitle: "Zwei", watchedAt: 1_700_000_100),
        ]
        let result = FetchResult(provider: .mubi, accountId: "integration-1", accountLabel: "Test", entries: entries)
        let first = try await Uploader.upload(result, client: client)
        #expect(first.imported == 2)
        let again = try await Uploader.upload(result, client: client)
        #expect(again.imported == 0 && again.duplicates == 2)
        let history = try await LiveMediaService(server: stored).history()
        #expect(history.contains { $0.name == "Sintel" && $0.sources.contains("mubi") })

        var other = result
        other.accountId = "integration-2"
        await #expect(throws: APIError.self) { try await Uploader.upload(other, client: client) }
        let confirmed = try await Uploader.upload(other, client: client, confirmAccountChange: true)
        #expect(confirmed.duplicates == 2)
    }
}
