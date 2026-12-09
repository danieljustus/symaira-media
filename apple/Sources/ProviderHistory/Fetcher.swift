import Foundation

// Provider history for the self-build app only (ADR 0005, 0007, D42). Taken over from WatchCore
// (symaira-watch, D77): the same undocumented provider endpoints, now returning the structured
// entries `POST /api/v1/history/imports` expects. The App Store app never links this package.

/// Providers whose own viewing history the app can read; raw values are the server's ids.
public enum Provider: String, CaseIterable, Identifiable, Sendable, Codable {
    case netflix
    case primeVideo = "prime_video"
    case crunchyroll
    case mubi

    public var id: String { rawValue }

    /// Brand names stay untranslated.
    public var name: String {
        switch self {
        case .netflix: "Netflix"
        case .primeVideo: "Prime Video"
        case .crunchyroll: "Crunchyroll"
        case .mubi: "MUBI"
        }
    }

    /// Sign-in entry point shown in the app's web view.
    public var startURL: URL {
        switch self {
        case .netflix: URL(string: "https://www.netflix.com/settings/viewed/")!
        case .primeVideo: URL(string: "https://www.amazon.de/gp/video/settings/watch-history")!
        case .crunchyroll: URL(string: "https://www.crunchyroll.com/de/history")!
        case .mubi: URL(string: "https://mubi.com/de/login")!
        }
    }

    /// Registrable domains whose website data belongs to this connection.
    public var domains: [String] {
        switch self {
        case .netflix: ["netflix.com"]
        case .primeVideo: ["amazon.de", "amazon.com", "primevideo.com", "media-amazon.com", "ssl-images-amazon.com"]
        case .crunchyroll: ["crunchyroll.com"]
        case .mubi: ["mubi.com"]
        }
    }

    public func owns(_ url: URL?) -> Bool {
        guard let host = url?.host()?.lowercased() else { return false }
        return domains.contains { host == $0 || host.hasSuffix("." + $0) }
    }

    public func owns(cookie: HTTPCookie) -> Bool {
        let domain = cookie.domain.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "."))
        return domains.contains { domain == $0 || domain.hasSuffix("." + $0) }
    }
}

public enum FetchError: Error, Equatable, Sendable {
    /// No session or an expired one: the person signs in again (R15).
    case notSignedIn
    /// The provider answered with something unexpected; nothing is imported.
    case unreadableResponse
    /// Signed in, but the profile has no history.
    case emptyHistory
}

/// One viewing as the server takes it (`provider_history::Entry`).
public struct ProviderEntry: Equatable, Sendable, Codable {
    /// Film title or, for an episode, the show title.
    public var title: String
    /// `movie`, `episode` or `unknown`.
    public var kind: String
    public var season: Int?
    public var episode: Int?
    public var episodeTitle: String?
    /// Unix seconds.
    public var watchedAt: Int

    public init(title: String, kind: String, season: Int? = nil, episode: Int? = nil, episodeTitle: String? = nil, watchedAt: Int) {
        self.title = title
        self.kind = kind
        self.season = season
        self.episode = episode
        self.episodeTitle = episodeTitle
        self.watchedAt = watchedAt
    }
}

/// What one fetch returns. `accountId` identifies the provider account and profile; it is hashed
/// before it leaves the device and never shown.
public struct FetchResult: Equatable, Sendable {
    public var provider: Provider
    public var accountId: String
    public var accountLabel: String?
    public var entries: [ProviderEntry]

    public var oldest: Date? { entries.map(\.watchedAt).min().map { Date(timeIntervalSince1970: TimeInterval($0)) } }
    public var newest: Date? { entries.map(\.watchedAt).max().map { Date(timeIntervalSince1970: TimeInterval($0)) } }
}

/// A provider row before the server's rules are applied.
struct RawViewing: Equatable, Sendable {
    var title: String?
    var kind: String
    var season: Int? = nil
    var episode: Int? = nil
    var episodeTitle: String? = nil
    var ms: Double?
}

enum Normalizer {
    /// Same limits as `provider_history::validate`, so one odd row never rejects a whole import.
    static let earliest = 946_684_800
    static let maxText = 300

    static func entries(_ items: [RawViewing], now: Date = Date()) throws -> [ProviderEntry] {
        let latest = Int(now.timeIntervalSince1970) + 86_400
        let entries = items.compactMap { item -> ProviderEntry? in
            guard let title = clean(item.title), let ms = item.ms, ms.isFinite else { return nil }
            let seconds = Int(ms / 1_000)
            guard (earliest...latest).contains(seconds) else { return nil }
            return ProviderEntry(
                title: title, kind: item.kind,
                season: item.season.flatMap { (0...1_000).contains($0) ? $0 : nil },
                episode: item.episode.flatMap { (0...100_000).contains($0) ? $0 : nil },
                episodeTitle: clean(item.episodeTitle),
                watchedAt: seconds
            )
        }
        guard !entries.isEmpty else { throw items.isEmpty ? FetchError.emptyHistory : FetchError.unreadableResponse }
        return entries
    }

    static func clean(_ text: String?) -> String? {
        guard let text = text?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty, text.count <= maxText else { return nil }
        return text
    }

    /// "Staffel 2", "Season 2", "Teil 3" → 2 or 3; "Miniserie" → nil.
    static func seasonNumber(_ descriptor: String?) -> Int? {
        guard let descriptor, let match = descriptor.firstMatch(of: /(\d+)/) else { return nil }
        return Int(match.1)
    }
}

/// Reads a provider's own viewing-history endpoints with the person's session cookies.
/// Endpoints are undocumented provider internals (same paths as trakt-tools and
/// universal-trakt-scrobbler); a changed endpoint ends in `unreadableResponse`, never in guesses.
public enum Fetcher {
    public typealias Send = @Sendable (URLRequest) async throws -> (Data, URLResponse)
    public static let userAgent = "Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1"
    static let maxPages = 2_000
    static let maxItems = 100_000

    /// Ephemeral session holding only the given cookies; rotated cookies can be read back from its storage.
    public static func session(cookies: [HTTPCookie]) -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpAdditionalHeaders = ["User-Agent": userAgent]
        configuration.timeoutIntervalForRequest = 20
        cookies.forEach { configuration.httpCookieStorage?.setCookie($0) }
        return URLSession(configuration: configuration)
    }

    /// `since` stops paging once a page reaches entries older than it; nil fetches everything.
    public static func fetch(_ provider: Provider, since: Date? = nil, now: Date = Date(), send: Send) async throws -> FetchResult {
        let sinceMs = since.map { $0.timeIntervalSince1970 * 1_000 } ?? 0
        let (items, account, label) = switch provider {
        case .netflix: try await netflix(sinceMs: sinceMs, send: send)
        case .primeVideo: try await prime(sinceMs: sinceMs, send: send)
        case .crunchyroll: try await crunchyroll(sinceMs: sinceMs, send: send)
        case .mubi: try await mubi(sinceMs: sinceMs, send: send)
        }
        return FetchResult(
            provider: provider, accountId: account, accountLabel: label.flatMap(Normalizer.clean).map { String($0.prefix(60)) },
            entries: try Normalizer.entries(items, now: now)
        )
    }

    // MARK: Netflix

    private struct NetflixPage: Decodable {
        struct Graph: Decodable { var aui: AUI }
        struct AUI: Decodable { var viewingActivity: Activity? }
        struct Activity: Decodable { var value: Value? }
        struct Value: Decodable { var viewedItems: [Item]? }
        struct Item: Decodable {
            var title: String?; var seriesTitle: String?; var seasonDescriptor: String?
            var episodeTitle: String?; var date: Double?
        }
        var jsonGraph: Graph
    }

    private static func netflix(sinceMs: Double, send: Send) async throws -> ([RawViewing], String, String?) {
        let html = String(decoding: try await get(URL(string: "https://www.netflix.com/settings/viewed/")!, send: send).0, as: UTF8.self)
        // The profile guid: one Netflix profile is one history.
        guard let guid = firstMatch(#""userInfo":\{"data":\{[^}]*"userGuid":"(.*?)""#, in: html) else {
            throw FetchError.notSignedIn
        }
        let name = firstMatch(#""userInfo":\{"data":\{"name":"(.*?)""#, in: html).map(decodeJSEscapes)
        let param = String(decoding: try JSONEncoder().encode(["guid": guid]), as: UTF8.self)
        var items: [RawViewing] = []
        for page in 0..<maxPages {
            let callPath = #"["aui","viewingActivity",\#(page),50]"#
            var components = URLComponents(string: "https://www.netflix.com/api/aui/pathEvaluator/web/%5E2.0.0")!
            components.queryItems = [.init(name: "method", value: "call"), .init(name: "callPath", value: callPath),
                                     .init(name: "falcor_server", value: "0.1.0")]
            var request = URLRequest(url: components.url!)
            request.httpMethod = "POST"
            request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
            request.setValue(#"{"path":"/nq/aui/endpoint/%5E1.0.0-web/pathEvaluator","control_tag":"auinqweb"}"#,
                             forHTTPHeaderField: "x-netflix.request.routing")
            request.httpBody = Data(("param=" + formEncode(param)).utf8)
            guard let decoded = try await checked(request, send: send).0.decoded(NetflixPage.self) else {
                throw FetchError.unreadableResponse
            }
            let viewed = decoded.jsonGraph.aui.viewingActivity?.value?.viewedItems ?? []
            if viewed.isEmpty { break }
            items += viewed.map { item in
                guard let series = item.seriesTitle else { return RawViewing(title: item.title, kind: "movie", ms: item.date) }
                return RawViewing(title: series, kind: "episode", season: Normalizer.seasonNumber(item.seasonDescriptor),
                                  episodeTitle: item.episodeTitle ?? item.title, ms: item.date)
            }
            if viewed.contains(where: { ($0.date ?? 0) < sinceMs }) || items.count >= maxItems { break }
        }
        return (items, guid, name)
    }

    // MARK: Prime Video

    private struct PrimeItem: Decodable { var title: String?; var imageAlt: String?; var time: Double?; var children: [PrimeItem]? }
    private struct PrimePage: Decodable {
        struct Widget: Decodable { var widgetType: String?; var content: Outer? }
        struct Outer: Decodable { var content: Inner? }
        struct Inner: Decodable { var titles: [Day]?; var nextToken: String? }
        struct Day: Decodable { var titles: [PrimeItem]? }
        var widgets: [Widget]?
    }
    private struct PrimeProfiles: Decodable {
        struct Profile: Decodable { var id: String?; var name: String?; var isSelected: Bool? }
        var profiles: [Profile]?
    }

    private static func prime(sinceMs: Double, send: Send) async throws -> ([RawViewing], String, String?) {
        let api = "https://www.amazon.de/gp/video/api/"
        let profile = try? await get(URL(string: api + "getProfiles")!, send: send)
            .0.decoded(PrimeProfiles.self)?.profiles?.first { $0.isSelected == true }
        var items: [RawViewing] = []
        var token: String?
        func walk(_ list: [PrimeItem], parent: String?) {
            for item in list {
                let name = item.title ?? item.imageAlt
                if let children = item.children, !children.isEmpty { walk(children, parent: name); continue }
                if let parent {
                    items.append(RawViewing(title: parent, kind: "episode", episodeTitle: name, ms: item.time))
                } else {
                    items.append(RawViewing(title: name, kind: "unknown", ms: item.time))
                }
            }
        }
        for _ in 0..<maxPages {
            let args = String(decoding: try JSONEncoder().encode(token.map { ["nextToken": $0] } ?? [:]), as: UTF8.self)
            var components = URLComponents(string: api + "getWatchHistorySettingsPage")!
            components.queryItems = [.init(name: "widgetArgs", value: args)]
            let (data, response) = try await get(components.url!, send: send)
            // Signed-out sessions are redirected to an HTML sign-in page.
            guard response.value(forHTTPHeaderField: "Content-Type")?.contains("json") == true else {
                throw FetchError.notSignedIn
            }
            guard let page = data.decoded(PrimePage.self) else { throw FetchError.unreadableResponse }
            guard let inner = page.widgets?.first(where: { $0.widgetType == "watch-history" })?.content?.content,
                  let days = inner.titles else { break }
            let before = items.count
            for day in days { walk(day.titles ?? [], parent: nil) }
            if items[before...].contains(where: { ($0.ms ?? 0) < sinceMs }) || items.count >= maxItems { break }
            guard let next = inner.nextToken, !next.isEmpty else { break }
            token = next
        }
        // ponytail: without a profile id the account key falls back to the profile name; a renamed
        // Prime profile then asks once to confirm the account change. Upgrade: a stable id field
        // once a real getProfiles answer is recorded.
        return (items, profile?.id ?? profile?.name ?? "prime_video", profile?.name)
    }

    // MARK: Crunchyroll

    private struct CrunchyrollToken: Decodable { var access_token: String; var account_id: String }
    private struct CrunchyrollProfile: Decodable { var username: String? }
    private struct CrunchyrollPage: Decodable {
        struct Item: Decodable { var date_played: String?; var panel: Panel? }
        struct Panel: Decodable { var title: String?; var episode_metadata: Episode? }
        struct Episode: Decodable { var series_title: String?; var season_number: Int?; var episode_number: Int? }
        var items: [Item]?
        var next_page: String?
    }
    /// Public web-client id used by crunchyroll.com itself to exchange the `etp_rt` session cookie.
    private static let crunchyrollClient = "bm9haWhkZXZtXzZpeWcwYThsMHE6"
    /// Shown by Crunchyroll as the device in its new-device notice.
    private static let crunchyrollDevice = "1f0c3d2a-6a8e-4b8e-9d55-2f4b7c9e8a11"

    private static func crunchyroll(sinceMs: Double, send: Send) async throws -> ([RawViewing], String, String?) {
        let host = "https://www.crunchyroll.com"
        var tokenRequest = URLRequest(url: URL(string: host + "/auth/v1/token")!)
        tokenRequest.httpMethod = "POST"
        tokenRequest.setValue("Basic " + crunchyrollClient, forHTTPHeaderField: "Authorization")
        tokenRequest.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        tokenRequest.httpBody = Data("device_id=\(crunchyrollDevice)&device_type=Symaira%20Media&grant_type=etp_rt_cookie".utf8)
        // A missing or expired `etp_rt` cookie is answered with 400/401.
        let (tokenData, tokenResponse) = try await send(tokenRequest)
        guard (tokenResponse as? HTTPURLResponse)?.statusCode == 200,
              let token = tokenData.decoded(CrunchyrollToken.self) else { throw FetchError.notSignedIn }
        func authorized(_ url: URL) -> URLRequest {
            var request = URLRequest(url: url)
            request.setValue("Bearer " + token.access_token, forHTTPHeaderField: "Authorization")
            return request
        }
        let profile = try? await checked(authorized(URL(string: host + "/accounts/v1/me/profile")!), send: send)
            .0.decoded(CrunchyrollProfile.self)?.username
        var items: [RawViewing] = []
        var next: String? = "/content/v1/watch-history/\(token.account_id)?locale=de-DE&page=1&page_size=100"
        for _ in 0..<maxPages {
            guard let path = next, let url = URL(string: host + path) else { break }
            guard let page = try await checked(authorized(url), send: send).0.decoded(CrunchyrollPage.self) else {
                throw FetchError.unreadableResponse
            }
            let before = items.count
            for item in page.items ?? [] {
                guard let panel = item.panel, let episode = panel.episode_metadata else { continue }
                items.append(RawViewing(title: episode.series_title, kind: "episode", season: episode.season_number,
                                        episode: episode.episode_number, episodeTitle: panel.title,
                                        ms: isoMilliseconds(item.date_played)))
            }
            if items[before...].contains(where: { ($0.ms ?? 0) < sinceMs }) || items.count >= maxItems { break }
            next = page.next_page
        }
        return (items, token.account_id, profile)
    }

    // MARK: MUBI

    private struct MubiPage: Decodable {
        struct Log: Decodable { var watched_at: String?; var film: Film? }
        struct Film: Decodable { var title: String? }
        struct Meta: Decodable { var next_page: Int? }
        var view_logs: [Log]?
        var meta: Meta?
    }

    private static func mubi(sinceMs: Double, send: Send) async throws -> ([RawViewing], String, String?) {
        let html = String(decoding: try await get(URL(string: "https://mubi.com/de")!, send: send).0, as: UTF8.self)
        guard let auth = firstMatch(#"id="__NEXT_DATA__".*?"Authorization":"(Bearer .*?)""#, in: html) else {
            throw FetchError.notSignedIn
        }
        let country = firstMatch(#"id="__NEXT_DATA__".*?"country":"(\w*?)""#, in: html) ?? "DE"
        let user = firstMatch(#"id="__NEXT_DATA__".*?"user":\{"id":(\d+)"#, in: html)
        let profile = firstMatch(#"id="__NEXT_DATA__".*?"user":\{.*?"name":"(.*?)""#, in: html)
        var items: [RawViewing] = []
        var page: Int? = 1
        for _ in 0..<maxPages {
            guard let number = page else { break }
            var request = URLRequest(url: URL(string: "https://api.mubi.com/v3/view_logs?page=\(number)")!)
            for (field, value) in ["Authorization": auth, "CLIENT": "web", "CLIENT_COUNTRY": country] {
                request.setValue(value, forHTTPHeaderField: field)
            }
            guard let decoded = try await checked(request, send: send).0.decoded(MubiPage.self) else {
                throw FetchError.unreadableResponse
            }
            let logs = decoded.view_logs ?? []
            items += logs.map { RawViewing(title: $0.film?.title, kind: "movie", ms: isoMilliseconds($0.watched_at)) }
            if logs.contains(where: { (isoMilliseconds($0.watched_at) ?? 0) < sinceMs }) || items.count >= maxItems { break }
            page = decoded.meta?.next_page
        }
        return (items, user ?? profile ?? "mubi", profile)
    }

    // MARK: Helpers

    static func isoMilliseconds(_ value: String?) -> Double? {
        guard let value else { return nil }
        let plain = ISO8601DateFormatter()
        let fractional = ISO8601DateFormatter()
        fractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return (plain.date(from: value) ?? fractional.date(from: value)).map { $0.timeIntervalSince1970 * 1_000 }
    }

    private static func get(_ url: URL, send: Send) async throws -> (Data, HTTPURLResponse) {
        try await checked(URLRequest(url: url), send: send)
    }

    private static func checked(_ request: URLRequest, send: Send) async throws -> (Data, HTTPURLResponse) {
        let (data, response) = try await send(request)
        guard let http = response as? HTTPURLResponse else { throw FetchError.unreadableResponse }
        if [401, 403].contains(http.statusCode) { throw FetchError.notSignedIn }
        guard (200..<300).contains(http.statusCode) else { throw FetchError.unreadableResponse }
        return (data, http)
    }

    private static func firstMatch(_ pattern: String, in text: String) -> String? {
        guard let match = try? Regex(pattern).firstMatch(in: text), match.output.count > 1,
              let capture = match.output[1].substring else { return nil }
        return String(capture)
    }

    static func decodeJSEscapes(_ value: String) -> String {
        var result = value
        while let match = result.firstMatch(of: /\\x([0-9A-Fa-f]{2})/),
              let scalar = UInt8(match.1, radix: 16).map({ Character(UnicodeScalar($0)) }) {
            result.replaceSubrange(match.range, with: String(scalar))
        }
        return result.replacingOccurrences(of: #"\/"#, with: "/")
    }

    private static func formEncode(_ value: String) -> String {
        value.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? value
    }
}

private extension Data {
    func decoded<T: Decodable>(_ type: T.Type) -> T? { try? JSONDecoder().decode(type, from: self) }
}
