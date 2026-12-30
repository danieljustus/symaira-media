import Foundation
import Testing
@testable import SymmediaKit

/// Answers requests from a closure and records them; one stub per test via a header id.
final class StubProtocol: URLProtocol, @unchecked Sendable {
    typealias Handler = @Sendable (URLRequest) -> (Int, Data)
    nonisolated(unsafe) static var handlers: [String: Handler] = [:]
    nonisolated(unsafe) static var seen: [String: [URLRequest]] = [:]
    static let lock = NSLock()

    static func session(_ id: String, handler: @escaping Handler) -> URLSession {
        lock.withLock {
            handlers[id] = handler
            seen[id] = []
        }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [StubProtocol.self]
        configuration.httpAdditionalHeaders = ["X-Stub": id]
        return URLSession(configuration: configuration)
    }

    static func requests(_ id: String) -> [URLRequest] { lock.withLock { seen[id] ?? [] } }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let id = request.value(forHTTPHeaderField: "X-Stub") ?? ""
        var recorded = request
        if recorded.httpBody == nil, let stream = request.httpBodyStream {
            stream.open()
            var data = Data()
            var buffer = [UInt8](repeating: 0, count: 4096)
            while stream.hasBytesAvailable {
                let n = stream.read(&buffer, maxLength: buffer.count)
                if n <= 0 { break }
                data.append(buffer, count: n)
            }
            stream.close()
            recorded.httpBody = data
        }
        let handler = Self.lock.withLock { () -> Handler? in
            Self.seen[id, default: []].append(recorded)
            return Self.handlers[id]
        }
        let (status, body) = handler?(recorded) ?? (500, Data())
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

/// Counts calls across the stub's threads.
final class Counter: @unchecked Sendable {
    private var value = 0
    private let lock = NSLock()
    func next() -> Int { lock.withLock { defer { value += 1 }; return value } }
}

func json(_ object: Any) -> Data {
    try! JSONSerialization.data(withJSONObject: object)
}

@Suite("Client and pairing")
struct ClientTests {
    let server = URL(string: "http://192.168.1.10:8484")!

    @Test func requestsCarryTokenMethodAndSnakeCaseBody() async throws {
        let session = StubProtocol.session("body") { _ in (204, Data()) }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_x", session: session))
        try await service.saveProgress(fileId: 7, position: 12.5, duration: 60)
        let request = try #require(StubProtocol.requests("body").first)
        #expect(request.httpMethod == "PUT")
        #expect(request.url?.absoluteString == "http://192.168.1.10:8484/api/v1/progress")
        #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer smd_x")
        let body = try #require(try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any])
        #expect(body["file_id"] as? Int == 7)
        #expect(body["position"] as? Double == 12.5)
    }

    /// What was watched and read offline tells when, so the server can keep a newer place; what is
    /// saved right away does not.
    @Test func offlinePlacesCarryTheirTime() async throws {
        let session = StubProtocol.session("offline-places") { _ in (204, Data()) }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_x", session: session))
        let at = Date(timeIntervalSince1970: 1_700_000_000.7)
        try await service.send(OfflineWatch(profileId: 1, fileId: 10, position: 42, duration: 100, at: at, synced: false))
        try await service.send(OfflineReading(profileId: 1, titleId: 5, fileId: 50, format: .ebook, locator: ReadingLocator(spine: 2), chapter: 1,
                                              fraction: 0.4, finished: false, at: at, synced: false))
        try await service.saveProgress(fileId: 10, position: 43, duration: 100)
        let sent = try StubProtocol.requests("offline-places").map {
            try #require(try JSONSerialization.jsonObject(with: $0.httpBody ?? Data()) as? [String: Any])
        }
        #expect(sent.map { $0["at"] as? Int } == [1_700_000_000, 1_700_000_000, nil])
        #expect(sent[1]["fraction"] as? Double == 0.4)
    }

    @Test func seriesSelectionFetchesEpisodesAndRequestsTheExactScope() async throws {
        let session = StubProtocol.session("series-scope") { req in
            if req.httpMethod == "GET" {
                return (200, json(["episodes": [["season": 2, "number": 3, "name": "Third"]]]))
            }
            guard let data = req.httpBody,
                  let body = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else {
                return (400, Data())
            }
            return (201, json(["request": [
                "id": 1, "state": "proposed", "note": "", "via_agent": false, "created_at": 1,
                "title": ["kind": "series", "name": "Series", "scope": ["season": 2, "episode": body["episode"] ?? NSNull()]]
            ]]))
        }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_x", session: session))
        let episodes = try await service.seriesEpisodes(tvmazeId: 42)
        let episode = try #require(episodes.first)
        let single = try await service.requestEpisode(tvmazeId: 42, season: episode.season, episode: episode.number)
        let season = try await service.requestEpisode(tvmazeId: 42, season: episode.season, episode: nil)
        #expect(single.title.scope?.episode == 3)
        #expect(season.title.scope?.season == 2)
        #expect(season.title.scope?.episode == nil)
        let requests = StubProtocol.requests("series-scope")
        #expect(requests.map { $0.url?.path } == ["/api/v1/series/42/episodes", "/api/v1/wanted", "/api/v1/wanted"])
        let chosen = try #require(requests.first { $0.httpMethod == "POST" }?.httpBody)
        let sent = try #require(try JSONSerialization.jsonObject(with: chosen) as? [String: Any])
        #expect(sent["tvmaze_id"] as? Int == 42)
        #expect(sent["season"] as? Int == 2)
        #expect(sent["episode"] as? Int == 3)
    }

    @Test func watchNowNamesAFilmOrOneEpisode() async throws {
        let session = StubProtocol.session("watch-now") { _ in
            (201, json(["wanted_id": 7, "state": "searching", "kept": false]))
        }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_x", session: session))
        let status = try await service.watchNow(.film(wikidataId: "Q1"))
        #expect(status.wantedId == 7 && !status.settled)
        _ = try await service.watchNow(.episode(tvmazeId: 42, season: 2, number: 3))
        let sent = try StubProtocol.requests("watch-now").map {
            try #require(try JSONSerialization.jsonObject(with: $0.httpBody ?? Data()) as? [String: AnyHashable])
        }
        #expect(sent == [["wikidata_id": "Q1"], ["tvmaze_id": 42, "season": 2, "episode": 3]])
    }

    @Test func removingATitleSendsScopeAndEpisodeAndOnlyAccountsWithTheRightMayTry() async throws {
        let session = StubProtocol.session("remove") { _ in
            (200, json(["command_id": 5, "state": "executed", "trashed": [1], "bytes": 4]))
        }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_x", session: session))
        try await service.removeTitle(id: 12, scope: .forget, episodeId: 3)
        try await service.removeTitle(id: 12, scope: .files, episodeId: nil)
        let requests = StubProtocol.requests("remove")
        #expect(requests.count == 2)
        #expect(requests[0].httpMethod == "POST")
        #expect(requests[0].url?.absoluteString == "http://192.168.1.10:8484/api/v1/titles/12/remove")
        let first = try #require(try JSONSerialization.jsonObject(with: requests[0].httpBody ?? Data()) as? [String: Any])
        #expect(first["scope"] as? String == "forget")
        #expect(first["episode_id"] as? Int == 3)
        let second = try #require(try JSONSerialization.jsonObject(with: requests[1].httpBody ?? Data()) as? [String: Any])
        #expect(second["scope"] as? String == "files")
        #expect(second["episode_id"] == nil)

        let delete = Permissions(rights: ["play", "library.delete"], maxAge: nil, streamsMax: nil, quotas: [])
        let watch = Permissions(rights: ["play"], maxAge: nil, streamsMax: nil, quotas: [])
        #expect(delete.canDelete)
        #expect(!watch.canDelete)
        // The demo has no files of its own to delete.
        await #expect(throws: APIError.self) { try await DemoService().removeTitle(id: 1, scope: .files, episodeId: nil) }
    }

    @Test func serverErrorsKeepTheirCode() async throws {
        let session = StubProtocol.session("error") { _ in
            (401, json(["error": ["code": "unauthenticated", "message": "sign in", "details": [:]]]))
        }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_old", session: session))
        do {
            _ = try await service.me()
            Issue.record("expected an error")
        } catch let error as APIError {
            #expect(error == .server(status: 401, code: "unauthenticated", message: "sign in"))
            #expect(error.isSignedOut)
        }
    }

    @Test func leavingAChildProfileNeedsThePinOrThePassword() {
        let adult = Profile(id: 1, name: "Daniel", isChild: false, maxAge: nil, hasPin: true, languages: [])
        let open = Profile(id: 2, name: "Ida", isChild: false, maxAge: nil, hasPin: false, languages: [])
        let child = Profile(id: 3, name: "Ada", isChild: true, maxAge: 6, hasPin: false, languages: [])
        let all = [adult, open, child]
        // The server's rule (D22): only leaving a child profile is locked.
        #expect(ProfileList(activeProfileId: 3, profiles: all).unlock(for: adult) == .pin)
        #expect(ProfileList(activeProfileId: 3, profiles: all).unlock(for: open) == .password)
        #expect(ProfileList(activeProfileId: 1, profiles: all).unlock(for: open) == .none)
        #expect(ProfileList(activeProfileId: 1, profiles: all).unlock(for: child) == .none)
        #expect(ProfileList(activeProfileId: 2, profiles: all).unlock(for: adult) == .none)
    }

    @Test func deviceLoginAsksWaitsAndPicksUpOnce() async throws {
        // Replays the real answers: discovery, request, pending, approved, then gone.
        let raw = { @Sendable (name: String) -> (Int, Data) in
            let fixture = try! Fixture(name)
            return (fixture.status, fixture.body)
        }
        let pairAnswer = try #require(try JSONSerialization.jsonObject(with: Fixture("pair").body) as? [String: Any])
        var me = try #require(pairAnswer["me"] as? [String: Any])
        me["remote_url"] = "https://media.example.org"
        let named = json(me)
        let polls = Counter()
        let session = StubProtocol.session("device-login") { request in
            switch request.url?.path {
            case "/api/v1/discovery": return raw("discovery")
            // The approval names no address from outside, so it is asked for (#37).
            case "/api/v1/me": return (200, named)
            case "/api/v1/auth/device-requests": return raw("device_request")
            default:
                return raw(["device_request_pending", "device_request_approved", "device_request_gone"][min(polls.next(), 2)])
            }
        }
        let (request, info) = try await DeviceLogin.start(
            server: server, deviceName: "Wohnzimmer", platform: "tvos", session: session
        )
        #expect(request.code.count == 9 && request.interval == 3 && request.expiresIn == 600)
        #expect(request.verificationUrlComplete?.hasSuffix("/link?code=\(request.code)") == true)
        #expect(try await DeviceLogin.poll(server: server, info: info, request: request, session: session) == .pending)
        guard case let .approved(stored) = try await DeviceLogin.poll(server: server, info: info, request: request, session: session) else {
            Issue.record("expected approval"); return
        }
        #expect(stored.token.hasPrefix("smd_") && stored.accountName == "Daniel" && stored.serverId == info.serverId)
        #expect(stored.remoteURL == URL(string: "https://media.example.org"))
        #expect(try await DeviceLogin.poll(server: server, info: info, request: request, session: session) == .expired)
        let seen = StubProtocol.requests("device-login")
        let ask = try #require(seen.first { $0.httpMethod == "POST" })
        let body = try #require(try JSONSerialization.jsonObject(with: ask.httpBody ?? Data()) as? [String: Any])
        #expect(body["platform"] as? String == "tvos" && body["device_name"] as? String == "Wohnzimmer")
        // The secret travels in the header, never in the address.
        let poll = try #require(seen.last)
        #expect(poll.value(forHTTPHeaderField: DeviceLogin.secretHeader) == request.secret)
        #expect(poll.url?.absoluteString == "http://192.168.1.10:8484/api/v1/auth/device-requests/\(request.id)")
    }

    @Test func aSupersededRequestIsACancellationNotAnOutage() async throws {
        // Typing in a search cancels the older request; that must not mark the server unreachable.
        let session = StubProtocol.session("cancel") { _ in
            Thread.sleep(forTimeInterval: 2)
            return (200, json([:]))
        }
        let service = LiveMediaService(client: APIClient(base: server, token: "t", session: session))
        let task = Task { try await service.me() }
        try await Task.sleep(for: .milliseconds(200))
        task.cancel()
        do {
            _ = try await task.value
            Issue.record("expected a cancellation")
        } catch {
            #expect(error is CancellationError, "got \(error)")
        }
    }

    @Test func queryAndStreamURLs() async throws {
        let session = StubProtocol.session("query") { _ in (200, json(["titles": []])) }
        let service = LiveMediaService(client: APIClient(base: server, token: "t", session: session))
        _ = try await service.titles(query: "Bunny & Co", kind: .movie)
        let url = try #require(StubProtocol.requests("query").first?.url)
        #expect(url.absoluteString == "http://192.168.1.10:8484/api/v1/titles?q=Bunny%20%26%20Co&kind=movie")
        let decision: PlaybackDecision = try Fixture("playback_hls").decode()
        #expect(try service.streamURL(for: decision).absoluteString
            == "http://192.168.1.10:8484/api/v1/stream/<playback_hls-token>/master.m3u8".replacingOccurrences(of: "<", with: "%3C").replacingOccurrences(of: ">", with: "%3E"))
    }

    @Test func pairingChecksTheServerIdentity() async throws {
        let discovery = try Fixture("discovery").body
        let paired = try Fixture("pair").body
        let session = StubProtocol.session("pair") { request in
            request.url?.path == "/api/v1/discovery" ? (200, discovery) : (201, paired)
        }
        let info: Discovery = try APIClient.decoder.decode(Discovery.self, from: discovery)
        let stored = try await Pairing.pair(
            server: server, method: .code("abcd-efgh"), deviceName: "MacBook", platform: "macos",
            expectedServerId: info.serverId, session: session
        )
        #expect(stored.serverId == info.serverId)
        #expect(stored.token == "smd_<device-token>")
        #expect(stored.accountName == "Daniel")
        let body = try #require(StubProtocol.requests("pair").last { $0.httpMethod == "POST" }?.httpBody)
        let sent = try #require(try JSONSerialization.jsonObject(with: body) as? [String: Any])
        #expect(sent["code"] as? String == "abcd-efgh")
        #expect(sent["device_name"] as? String == "MacBook")
        #expect(sent["password"] == nil)

        await #expect(throws: PairingError.serverMismatch(expected: "other", found: info.serverId)) {
            _ = try await Pairing.pair(server: server, method: .code("x"), deviceName: "M", platform: "macos",
                                       expectedServerId: "other", session: session)
        }
    }

    /// #37: a device paired from outside knows the address from the first start.
    @Test func pairingKeepsTheAddressFromOutside() async throws {
        let discovery = try Fixture("discovery").body
        let paired = try Fixture("pair").body
        let answer = try #require(try JSONSerialization.jsonObject(with: paired) as? [String: Any])
        var me = try #require(answer["me"] as? [String: Any])
        me["remote_url"] = "https://media.example.org"
        let named = json(me)
        let session = StubProtocol.session("pair-remote") { request in
            switch request.url?.path {
            case "/api/v1/discovery": (200, discovery)
            case "/api/v1/me": (200, named)
            default: (201, paired)
            }
        }
        let stored = try await Pairing.pair(
            server: server, method: .code("x"), deviceName: "M", platform: "ios", session: session
        )
        #expect(stored.remoteURL == URL(string: "https://media.example.org"))
        let asked = try #require(StubProtocol.requests("pair-remote").last)
        #expect(asked.url?.path == "/api/v1/me")
        #expect(asked.value(forHTTPHeaderField: "Authorization") == "Bearer \(stored.token)")

        // The pairing answer names it already: no second question.
        var complete = answer
        complete["me"] = me
        let both = json(complete)
        let short = StubProtocol.session("pair-remote-named") { request in
            request.url?.path == "/api/v1/discovery" ? (200, discovery) : (201, both)
        }
        let direct = try await Pairing.pair(
            server: server, method: .code("x"), deviceName: "M", platform: "ios", session: short
        )
        #expect(direct.remoteURL == stored.remoteURL)
        #expect(StubProtocol.requests("pair-remote-named").count == 2)

        // A failing `/me` does not fail the pairing.
        let broken = StubProtocol.session("pair-remote-broken") { request in
            switch request.url?.path {
            case "/api/v1/discovery": (200, discovery)
            case "/api/v1/me": (500, Data())
            default: (201, paired)
            }
        }
        let plain = try await Pairing.pair(
            server: server, method: .code("x"), deviceName: "M", platform: "ios", session: broken
        )
        #expect(plain.remoteURL == nil && plain.token == stored.token)
    }

    @Test func linksFromTheWeb() throws {
        let pair = try #require(AppLink(url: URL(string: "symmedia://pair?server=http%3A//192.168.1.10%3A8484&id=abc&code=ABCDEFGH")!))
        #expect(pair == .pair(server: server, serverId: "abc", code: "ABCDEFGH"))
        let invite = try #require(AppLink(url: URL(string: "symmedia://invite?server=https%3A//media.example.org&token=0f3a")!))
        #expect(invite == .invite(server: URL(string: "https://media.example.org")!, token: "0f3a"))
        for bad in [
            "symmedia://pair?server=file%3A///etc&code=A",
            "symmedia://pair?server=http%3A//user%3Apw@host&code=A",
            "symmedia://pair?server=http%3A//host/path&code=A",
            "symmedia://invite?server=http%3A//host&token=..%2Fadmin",
            "symmedia://other?server=http%3A//host",
            "https://pair?server=http%3A//host&code=A"
        ] {
            #expect(AppLink(url: URL(string: bad)!) == nil, "\(bad)")
        }
    }

    @Test func typedAddresses() {
        #expect(AppLink.typedServerURL("192.168.1.10")?.absoluteString == "http://192.168.1.10:8484")
        #expect(AppLink.typedServerURL("192.168.1.10:9000")?.absoluteString == "http://192.168.1.10:9000")
        #expect(AppLink.typedServerURL("https://media.example.org")?.absoluteString == "https://media.example.org")
        #expect(AppLink.typedServerURL("mac-mini.local")?.absoluteString == "http://mac-mini.local:8484")
        #expect(AppLink.typedServerURL("ftp://x") == nil)
    }

    /// #42: a name without scheme is mostly a proxy with a certificate, so https comes first.
    @Test func typedAddressCandidates() {
        func urls(_ text: String) -> [String] { AppLink.typedServerURLs(text).map(\.absoluteString) }
        #expect(urls("media.example.org") == ["https://media.example.org", "http://media.example.org:8484"])
        #expect(urls("media.example.org:8443") == ["https://media.example.org:8443", "http://media.example.org:8443"])
        #expect(urls(" media.example.org/ ") == ["https://media.example.org", "http://media.example.org:8484"])
        #expect(urls("192.168.1.10") == ["http://192.168.1.10:8484"])
        #expect(urls("100.98.17.59:8484") == ["http://100.98.17.59:8484"])
        #expect(urls("mac-mini.local") == ["http://mac-mini.local:8484"])
        #expect(urls("localhost:9000") == ["http://localhost:9000"])
        #expect(urls("http://media.example.org:8443") == ["http://media.example.org:8443"])
        #expect(urls("media.example.org/path").isEmpty)
        #expect(urls("").isEmpty)
    }

    @Test func credentialStoreRoundTrip() throws {
        let store = MemoryCredentialStore()
        #expect(try store.load() == nil)
        let server = StoredServer(url: server, serverId: "id", name: "Wohnzimmer", token: "smd_t", deviceId: 3, accountName: "Daniel")
        try store.save(server)
        #expect(try store.load() == server)
        try store.clear()
        #expect(try store.load() == nil)
    }

    /// #43: the search says so when nothing shows up, without ending. No browsing here.
    @Test @MainActor func aSearchWithoutAFindSaysSoAfterAWhile() async throws {
        let browser = ServerBrowser()
        #expect(!browser.nothingFound)
        browser.wait(.milliseconds(1))
        for _ in 0..<500 where !browser.nothingFound { try await Task.sleep(for: .milliseconds(10)) }
        #expect(browser.nothingFound)
        browser.stop()
        #expect(!browser.nothingFound)
    }

    @Test func bonjourEndpointsBecomeHTTPURLs() {
        #expect(ServerBrowser.httpURL(.hostPort(host: "192.168.1.159", port: 8484))?.absoluteString == "http://192.168.1.159:8484")
        #expect(ServerBrowser.httpURL(.hostPort(host: "fe80::1%en0", port: 8484))?.absoluteString == "http://[fe80::1%25en0]:8484")
        #expect(ServerBrowser.httpURL(.hostPort(host: "2001:db8::5", port: 8484))?.absoluteString == "http://[2001:db8::5]:8484")
        #expect(ServerBrowser.httpURL(.service(name: "x", type: "_symmedia._tcp", domain: "local.", interface: nil)) == nil)
    }
    /// TestFlight feedback AFu-K1WS6sPFXbid5jze3LI: a Discover preview asks for the facts by
    /// Wikidata id; a server before the preview answers 404 and the preview shows none.
    @Test func discoverFactsAskByWikidataIdAndOlderServersGiveNone() async throws {
        let session = StubProtocol.session("discover-facts") { request in
            request.url?.query?.contains("Q2") == true
                ? (404, json(["error": ["code": "unknown_route", "message": "no such API route"]]))
                : (200, json(["facts": ["genres": ["drama"], "scores": [], "cast": [], "directors": [], "studios": [], "countries": []]]))
        }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_x", session: session))
        let facts = try await service.discoverFacts(kind: .movie, wikidataId: "Q1")
        #expect(facts?.genres == ["drama"])
        #expect(try await service.discoverFacts(kind: .movie, wikidataId: "Q2") == nil)
        let first = StubProtocol.requests("discover-facts")[0]
        #expect(first.url?.path == "/api/v1/discover/facts")
        #expect(first.url?.query == "kind=movie&wikidata_id=Q1")
    }

    @Test func historyCallsUseTheServerPaths() async throws {
        let session = StubProtocol.session("history") { request in
            switch request.url?.path {
            case "/api/v1/tonight": (200, json(["profiles": [1, 2], "max_age": 6, "candidates": []]))
            default: (204, Data())
            }
        }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_x", session: session))
        _ = try await service.tonight(profileIds: [1, 2], kind: .movie)
        try await service.setStars(titleId: 5, stars: 3)
        try await service.setStars(titleId: 5, stars: nil)
        try await service.setStars(titleId: 5, stars: 3.5)
        try await service.setReview(titleId: 5, review: Review(note: "Laut", aspects: ["sound": 4.5], offered: ["sound"]))
        try await service.setWatchlist(titleId: 5, listed: true)
        try await service.setWatchlist(titleId: 5, listed: false)
        try await service.resolveHistory(key: "abc", titleId: 9)
        try await service.resolveHistory(key: "abc", titleId: nil)
        let requests = StubProtocol.requests("history")
        #expect(requests.map { "\($0.httpMethod ?? "") \($0.url?.path ?? "")" } == [
            "GET /api/v1/tonight",
            "PUT /api/v1/titles/5/stars", "DELETE /api/v1/titles/5/stars", "PUT /api/v1/titles/5/stars",
            "PUT /api/v1/titles/5/review",
            "PUT /api/v1/watchlist/5", "DELETE /api/v1/watchlist/5",
            "POST /api/v1/history/unmatched/abc/match", "POST /api/v1/history/unmatched/abc/match",
        ])
        #expect(requests[0].url?.query == "profiles=1,2&kind=movie")
        func body(_ i: Int) throws -> [String: Any] {
            try JSONSerialization.jsonObject(with: requests[i].httpBody ?? Data()) as? [String: Any] ?? [:]
        }
        // A whole rating goes as an integer, which servers before half stars require.
        #expect(String(decoding: requests[1].httpBody ?? Data(), as: UTF8.self) == #"{"stars":3}"#)
        #expect(try body(3)["stars"] as? Double == 3.5)
        #expect(try body(4)["note"] as? String == "Laut" && body(4)["aspects"] as? [String: Double] == ["sound": 4.5])
        #expect(try body(4)["offered"] == nil, "what the server offers does not go back")
        #expect(try body(7)["title_id"] as? Int == 9)
        #expect(try body(7)["ignore"] as? Bool == false)
        #expect(try body(8)["title_id"] == nil)
        #expect(try body(8)["ignore"] as? Bool == true)
    }

    @Test func seenElsewhereSendsATitleOrAnOpenId() async throws {
        let session = StubProtocol.session("manual") { request in
            request.httpMethod == "POST" ? (201, json(["title_id": 12])) : (204, Data())
        }
        let service = LiveMediaService(client: APIClient(base: server, token: "smd_x", session: session))
        #expect(try await service.markSeen(titleId: 3, kind: .movie, wikidataId: "Q1", tvmazeId: nil) == 12)
        #expect(try await service.markSeen(titleId: nil, kind: .series, wikidataId: nil, tvmazeId: 82) == 12)
        try await service.unmarkSeen(titleId: 3)
        #expect(try await service.markSeen(titleId: nil, kind: .series, wikidataId: "Q1", tvmazeId: 82) == 12)
        let requests = StubProtocol.requests("manual")
        func body(_ i: Int) throws -> [String: Any] {
            try JSONSerialization.jsonObject(with: requests[i].httpBody ?? Data()) as? [String: Any] ?? [:]
        }
        #expect(try body(0).keys.sorted() == ["title_id"], "a known title sends only its id")
        #expect(try body(1)["kind"] as? String == "series")
        #expect(try body(1)["tvmaze_id"] as? Int == 82)
        #expect(requests[2].httpMethod == "DELETE")
        #expect(requests[2].url?.path == "/api/v1/history/manual/3")
        #expect(try body(3).keys.sorted() == ["kind", "tvmaze_id"], "a server refuses a series with two ids")
    }
}
