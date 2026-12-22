import Foundation
import Network
import Testing
@testable import SymmediaKit

/// A web server on the loopback interface. `127.0.0.1` and `localhost` reach it as two different
/// hosts, so redirects between hosts run through the real URL loading.
private final class LocalServer: @unchecked Sendable {
    typealias Answer = (status: String, headers: [String], body: String)

    private let listener: NWListener
    private let lock = NSLock()
    private var heads: [String] = []

    var requests: [String] { lock.withLock { heads } }
    var port: UInt16 { listener.port?.rawValue ?? 0 }
    func url(_ host: String = "127.0.0.1") -> URL { URL(string: "http://\(host):\(port)")! }

    init(_ answer: @escaping @Sendable (_ head: String, _ port: UInt16) -> Answer) async throws {
        listener = try NWListener(using: .tcp, on: .any)
        listener.newConnectionHandler = { [weak self] connection in
            connection.start(queue: .global())
            self?.read(connection, Data(), answer)
        }
        try await withCheckedThrowingContinuation { (ready: CheckedContinuation<Void, Error>) in
            listener.stateUpdateHandler = { [listener] state in
                switch state {
                case .ready: ready.resume()
                case let .failed(error): ready.resume(throwing: error)
                default: return
                }
                listener.stateUpdateHandler = nil
            }
            listener.start(queue: .global())
        }
    }

    deinit { listener.cancel() }

    private func read(_ connection: NWConnection, _ so: Data, _ answer: @escaping @Sendable (String, UInt16) -> Answer) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, done, error in
            guard let self else { return }
            let all = so + (data ?? Data())
            guard all.range(of: Data("\r\n\r\n".utf8)) != nil else {
                if !done, error == nil { read(connection, all, answer) }
                return
            }
            let head = String(decoding: all, as: UTF8.self)
            lock.withLock { heads.append(head) }
            let reply = answer(head, port)
            let lines = ["HTTP/1.1 \(reply.status)"] + reply.headers
                + ["Content-Length: \(reply.body.utf8.count)", "Connection: close", "", reply.body]
            connection.send(content: Data(lines.joined(separator: "\r\n").utf8), completion: .contentProcessed { _ in connection.cancel() })
        }
    }
}

/// Its own session: `DemoServiceTests` records everything the shared one sends.
private let session = URLSession(configuration: .ephemeral)
private let discovery = #"{"name":"Home","version":"1","server_id":"abc","pairing":true,"api":["v1"]}"#
private let json = "Content-Type: application/json"
private let page = "Content-Type: text/html; charset=utf-8"

@Suite("Login portal in front of the server", .serialized)
struct LoginWallTests {
    @Test func aWebPageInsteadOfTheAnswerIsALoginWall() async throws {
        for status in ["200 OK", "401 Unauthorized", "403 Forbidden"] {
            let server = try await LocalServer { _, _ in (status, [page], "<html>Sign in</html>") }
            await #expect(throws: APIError.loginWall) { try await Pairing.discovery(at: server.url(), session: session) }
            await #expect(throws: APIError.loginWall) { try await Pairing.answers(at: server.url(), serverId: "abc", session: session) }
        }
        #expect(APIError.loginWall.code == "login_wall")
        // A proxy's error page while the server is down is no portal.
        let down = try await LocalServer { _, _ in ("502 Bad Gateway", [page], "<html></html>") }
        await #expect(throws: APIError.server(status: 502, code: "http_502", message: "")) {
            try await Pairing.discovery(at: down.url(), session: session)
        }
        #expect(try await Pairing.answers(at: down.url(), serverId: "abc", session: session) == false)
    }

    @Test func aRedirectToAnotherHostIsNotFollowedSoNoTokenLeaves() async throws {
        let server = try await LocalServer { head, port in
            head.contains("Host: 127.0.0.1")
                ? ("302 Found", ["Location: http://localhost:\(port)/login"], "")
                : ("200 OK", [json], discovery)
        }
        let client = APIClient(base: server.url(), token: "smd_secret", session: session)
        await #expect(throws: APIError.loginWall) {
            try await client.get("/api/v1/me", as: Me.self)
        }
        await #expect(throws: APIError.loginWall) { try await Pairing.discovery(at: server.url(), session: session) }
        await #expect(throws: APIError.loginWall) { try await Pairing.answers(at: server.url(), serverId: "abc", session: session) }
        #expect(server.requests.count == 3)
        #expect(server.requests[0].contains("Authorization: Bearer smd_secret"))
        #expect(server.requests.allSatisfy { $0.contains("Host: 127.0.0.1") }, "the other host saw nothing")
        // Typed without a scheme: a candidate that really answers wins over the walled one.
        #expect(await Pairing.firstAnswering([server.url(), server.url("localhost")], session: session) == server.url("localhost"))
    }

    /// 307 repeats the request with its body, so the password would go along.
    @Test func aRedirectToAnotherPortIsNotFollowedSoNoPasswordLeaves() async throws {
        let portal = try await LocalServer { _, _ in ("200 OK", [json], "{}") }
        let target = portal.url().absoluteString
        let server = try await LocalServer { head, _ in
            head.hasPrefix("GET /api/v1/discovery ")
                ? ("200 OK", [json], discovery)
                : ("307 Temporary Redirect", ["Location: \(target)/login"], "")
        }
        await #expect(throws: APIError.loginWall) {
            try await Pairing.pair(server: server.url(), method: .password(name: "a", password: "b", totp: nil),
                                   deviceName: "Mac", platform: "macos", session: session)
        }
        await #expect(throws: APIError.loginWall) {
            try await APIClient(base: server.url(), token: "smd_secret", session: session).get("/api/v1/me", as: Me.self)
        }
        #expect(server.requests.count == 3)
        #expect(portal.requests.isEmpty, "the other port saw nothing")
    }

    @Test func aRedirectOnTheSameHostStillWorks() async throws {
        let server = try await LocalServer { head, _ in
            head.hasPrefix("GET /api/v1/discovery ")
                ? ("301 Moved Permanently", ["Location: /moved"], "")
                : ("200 OK", [json], discovery)
        }
        #expect(try await Pairing.discovery(at: server.url(), session: session).serverId == "abc")
        #expect(try await Pairing.answers(at: server.url(), serverId: "abc", session: session))
    }

    @Test func redirectsStayOnTheHostAndNeverLoseEncryption() {
        func allows(_ from: String, _ to: String) -> Bool { RedirectGuard.allows(from: URL(string: from), to: URL(string: to)) }
        #expect(allows("http://media.example.org/a", "https://media.example.org/a"))
        #expect(allows("https://Media.example.org/a", "https://media.example.org/b"))
        #expect(allows("https://media.example.org/a", "https://media.example.org:443/b"))
        #expect(allows("http://media.example.org:8484/a", "http://media.example.org:8484/b"))
        #expect(!allows("https://media.example.org/a", "http://media.example.org/a"))
        #expect(!allows("https://media.example.org/a", "https://media.example.org:9091/a"))
        #expect(!allows("https://media.example.org:80/a", "https://media.example.org/a"))
        #expect(!allows("http://media.example.org:8484/a", "http://media.example.org/a"))
        #expect(!allows("http://media.example.org:8484/a", "https://media.example.org:9443/a"))
        #expect(!allows("https://media.example.org/a", "https://login.example.org/a"))
        #expect(!allows("http://media.example.org/a", "https://example.com/a"))
    }
}
