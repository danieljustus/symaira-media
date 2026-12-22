import Foundation

/// Error of an API call. `server` carries the server's error code (`unauthenticated`,
/// `device_not_allowed`, `stream_limit_reached`, ...), so the app can react to it.
public enum APIError: Error, Equatable, Sendable {
    case server(status: Int, code: String, message: String)
    case transport(String)
    case decoding(String)
    case invalidURL(String)
    /// A login portal answers in front of the server: a web page, or a redirect to another host.
    case loginWall

    public var code: String? {
        switch self {
        case let .server(_, code, _): code
        case .loginWall: "login_wall"
        case .transport, .decoding, .invalidURL: nil
        }
    }

    /// The server itself was not reached; its other address is worth a try (D106).
    public var isUnreachable: Bool {
        switch self {
        case .transport, .loginWall: true
        case .server, .decoding, .invalidURL: false
        }
    }

    /// The device token is no longer valid (revoked, account deleted or disabled).
    public var isSignedOut: Bool { code == "unauthenticated" }
}

/// Thin client for API v1: JSON in and out, bearer token for paired devices.
public struct APIClient: Sendable {
    public let base: URL
    public let token: String?
    let session: URLSession

    public init(base: URL, token: String? = nil, session: URLSession = .shared) {
        self.base = base
        self.token = token
        self.session = session
    }

    public func with(token: String?) -> APIClient {
        APIClient(base: base, token: token, session: session)
    }

    /// Absolute URL for a server path such as `/api/v1/stream/<token>/master.m3u8`.
    public func url(path: String, query: [URLQueryItem] = []) throws -> URL {
        guard var components = URLComponents(url: base, resolvingAgainstBaseURL: false) else {
            throw APIError.invalidURL(base.absoluteString)
        }
        let prefix = components.path.hasSuffix("/") ? String(components.path.dropLast()) : components.path
        components.path = prefix + path
        if !query.isEmpty { components.queryItems = query }
        guard let url = components.url else { throw APIError.invalidURL(path) }
        return url
    }

    public func get<T: Decodable>(
        _ path: String, query: [URLQueryItem] = [], headers: [String: String] = [:], as type: T.Type = T.self
    ) async throws -> T {
        try decode(try await perform("GET", path, query: query, body: nil, headers: headers))
    }

    public func send<T: Decodable>(
        _ method: String, _ path: String, body: (some Encodable & Sendable)? = Optional<Empty>.none, as type: T.Type = T.self
    ) async throws -> T {
        try decode(try await perform(method, path, query: [], body: try body.map(encode)))
    }

    /// For answers without a body (204).
    public func send(_ method: String, _ path: String, body: (some Encodable & Sendable)? = Optional<Empty>.none) async throws {
        _ = try await perform(method, path, query: [], body: try body.map(encode))
    }

    /// Raw bytes of a server path that may carry its own query (`…/artwork/poster?v=3`).
    public func data(_ pathAndQuery: String) async throws -> Data {
        let parts = pathAndQuery.split(separator: "?", maxSplits: 1)
        let query = parts.count > 1 ? URLComponents(string: "?" + parts[1])?.queryItems ?? [] : []
        return try await perform("GET", String(parts[0]), query: query, body: nil, headers: ["Accept": "image/*"])
    }

    /// Raw bytes as the body of a PUT (a book's cover image); the answer is not needed.
    public func put(_ path: String, data: Data, contentType: String) async throws {
        _ = try await perform("PUT", path, query: [], body: data, headers: ["Content-Type": contentType])
    }

    /// Sends a file as the request body (a book to add, D91) and decodes the answer; `progress`
    /// hears the share sent so far.
    public func upload<T: Decodable>(
        _ path: String, query: [URLQueryItem] = [], file: URL, contentType: String,
        progress: @escaping @Sendable (Double) -> Void, as type: T.Type = T.self
    ) async throws -> T {
        var request = URLRequest(url: try url(path: path, query: query))
        request.httpMethod = "POST"
        // A large PDF over a slow link: minutes, not the 30 s of a JSON call.
        request.timeoutInterval = 600
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue(contentType, forHTTPHeaderField: "Content-Type")
        if let token { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await session.upload(for: request, fromFile: file, delegate: UploadProgress(report: progress))
        } catch let error as URLError where error.code == .cancelled {
            throw CancellationError()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            throw APIError.transport(error.localizedDescription)
        }
        return try decode(try check(data, response, asked: request.url))
    }

    public struct Empty: Codable, Sendable {}

    static let decoder: JSONDecoder = {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }()

    static let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        return encoder
    }()

    private func encode(_ value: some Encodable) throws -> Data {
        try Self.encoder.encode(value)
    }

    private func decode<T: Decodable>(_ data: Data) throws -> T {
        do {
            return try Self.decoder.decode(T.self, from: data)
        } catch {
            throw APIError.decoding(String(describing: error))
        }
    }

    private func perform(
        _ method: String, _ path: String, query: [URLQueryItem], body: Data?, headers: [String: String] = [:]
    ) async throws -> Data {
        var request = URLRequest(url: try url(path: path, query: query))
        request.httpMethod = method
        request.timeoutInterval = 30
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let token { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        // After the body: a raw body (an image) names its own type.
        for (name, value) in headers { request.setValue(value, forHTTPHeaderField: name) }
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await session.data(for: request, delegate: RedirectGuard())
        } catch let error as URLError where error.code == .cancelled {
            // A superseded request (typing, leaving a page) says nothing about the server.
            throw CancellationError()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            throw APIError.transport(error.localizedDescription)
        }
        return try check(data, response, asked: request.url)
    }

    /// Whether this answer comes from a login portal instead of the server: it came from or
    /// points to another host or port, or it is a web page. The API never answers with one (#35).
    static func isLoginWall(_ response: HTTPURLResponse, asked: URL?) -> Bool {
        let host = asked?.host()?.lowercased()
        if let answered = response.url?.host()?.lowercased(), answered != host { return true }
        if (300..<400).contains(response.statusCode) {
            guard let target = response.value(forHTTPHeaderField: "Location").flatMap({ URL(string: $0, relativeTo: asked)?.absoluteURL })
            else { return false }
            // Another port on the same host is another service, e.g. the portal itself.
            return target.host()?.lowercased() != host
                || (target.scheme?.lowercased() == asked?.scheme?.lowercased() && RedirectGuard.port(target) != RedirectGuard.port(asked))
        }
        // A 5xx page is a proxy whose server is down, not a portal.
        guard (200..<300).contains(response.statusCode) || [401, 403].contains(response.statusCode) else { return false }
        return response.value(forHTTPHeaderField: "Content-Type")?.lowercased().hasPrefix("text/html") == true
    }

    private func check(_ data: Data, _ response: URLResponse, asked: URL?) throws -> Data {
        guard let http = response as? HTTPURLResponse else { throw APIError.transport("no HTTP response") }
        if Self.isLoginWall(http, asked: asked) { throw APIError.loginWall }
        guard (200..<300).contains(http.statusCode) else {
            if let envelope = try? Self.decoder.decode(ErrorEnvelope.self, from: data) {
                throw APIError.server(status: http.statusCode, code: envelope.error.code, message: envelope.error.message)
            }
            throw APIError.server(status: http.statusCode, code: "http_\(http.statusCode)", message: "")
        }
        return data
    }
}

/// Follows a redirect only to the same scheme, host and port, or from plain http to https on the
/// default ports, so a token or a password never reaches another service (#35). A refused redirect
/// is the answer.
final class RedirectGuard: NSObject, URLSessionTaskDelegate, Sendable {
    static func allows(from: URL?, to: URL?) -> Bool {
        guard let from, let to, let host = from.host()?.lowercased(), host == to.host()?.lowercased(),
              let old = port(from), let new = port(to) else { return false }
        if from.scheme?.lowercased() == to.scheme?.lowercased() { return old == new }
        return to.scheme?.lowercased() == "https" && old == 80 && new == 443
    }

    /// The port a request to `url` really uses.
    static func port(_ url: URL?) -> Int? {
        switch url?.scheme?.lowercased() {
        case "https": url?.port ?? 443
        case "http": url?.port ?? 80
        default: nil
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest) async -> URLRequest? {
        Self.allows(from: response.url, to: request.url) ? request : nil
    }
}

/// Reports how much of an upload is sent.
private final class UploadProgress: NSObject, URLSessionTaskDelegate, Sendable {
    let report: @Sendable (Double) -> Void

    init(report: @escaping @Sendable (Double) -> Void) {
        self.report = report
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didSendBodyData bytesSent: Int64, totalBytesSent: Int64, totalBytesExpectedToSend: Int64) {
        guard totalBytesExpectedToSend > 0 else { return }
        report(min(Double(totalBytesSent) / Double(totalBytesExpectedToSend), 1))
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest) async -> URLRequest? {
        RedirectGuard.allows(from: response.url, to: request.url) ? request : nil
    }
}
