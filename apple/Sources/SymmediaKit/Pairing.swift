import Foundation

/// A paired server as the app keeps it: address, identity and the device token (R44).
public struct StoredServer: Codable, Sendable, Hashable {
    public var url: URL
    /// The server's random identity; a different server at the same address is noticed.
    public var serverId: String
    public var name: String
    public var token: String
    public var deviceId: Int
    public var accountName: String
    /// The address from outside the home network, learned from `GET /api/v1/me`; the app
    /// switches to it when `url` does not answer (TestFlight feedback ACbb8gJiwCMy25csOhk49QA).
    public var remoteURL: URL?

    public init(url: URL, serverId: String, name: String, token: String, deviceId: Int, accountName: String,
                remoteURL: URL? = nil) {
        self.url = url
        self.serverId = serverId
        self.name = name
        self.token = token
        self.deviceId = deviceId
        self.accountName = accountName
        self.remoteURL = remoteURL
    }

    /// The same pairing reached at another address; the token stays.
    public func reached(at address: URL) -> StoredServer {
        var copy = self
        copy.url = address
        return copy
    }

    /// The same account on the same server (account names are unique per server, any case).
    public func isSameAccount(as other: StoredServer) -> Bool {
        serverId == other.serverId && accountName.lowercased() == other.accountName.lowercased()
    }
}

public enum PairingError: Error, Equatable, Sendable {
    /// Discovery answered with another server id than the link or Bonjour record named.
    case serverMismatch(expected: String, found: String)
    /// The server has no owner yet; setup happens in the web first.
    case notReady
}

/// How the app pairs: a one-time code from the web, or name and password (with TOTP).
public enum PairingMethod: Sendable {
    case code(String)
    case password(name: String, password: String, totp: String?)
}

public enum Pairing {
    public static func discovery(at server: URL, session: URLSession = .shared) async throws -> Discovery {
        try await APIClient(base: server, session: session).get("/api/v1/discovery")
    }

    /// Whether this very server answers at `address` within a few seconds: a quick look before
    /// switching between the home address and the one from outside. Throws `APIError.loginWall`
    /// when a login portal answers there.
    public static func answers(at address: URL, serverId: String, timeout: TimeInterval = 4,
                               session: URLSession = .shared) async throws -> Bool {
        try await quickDiscovery(at: address, timeout: timeout, session: session)?.serverId == serverId
    }

    /// The first of `candidates` (from `AppLink.typedServerURLs`) where a server answers, else the
    /// first one, so the error that follows names the address the person most likely meant (#42).
    public static func firstAnswering(_ candidates: [URL], timeout: TimeInterval = 4,
                                      session: URLSession = .shared) async -> URL? {
        guard candidates.count > 1 else { return candidates.first }
        for candidate in candidates {
            if (try? await quickDiscovery(at: candidate, timeout: timeout, session: session)) != nil { return candidate }
        }
        return candidates.first
    }

    private static func quickDiscovery(at address: URL, timeout: TimeInterval, session: URLSession) async throws -> Discovery? {
        guard let url = try? APIClient(base: address).url(path: "/api/v1/discovery") else { return nil }
        var request = URLRequest(url: url)
        request.timeoutInterval = timeout
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        guard let (data, response) = try? await session.data(for: request, delegate: RedirectGuard()),
              let http = response as? HTTPURLResponse else { return nil }
        if APIClient.isLoginWall(http, asked: url) { throw APIError.loginWall }
        guard http.statusCode == 200 else { return nil }
        return try? APIClient.decoder.decode(Discovery.self, from: data)
    }

    /// Checks the server, pairs and returns what to store. `expectedServerId` comes from a link
    /// or a Bonjour record and must match the server's answer.
    public static func pair(
        server: URL,
        method: PairingMethod,
        deviceName: String,
        platform: String,
        expectedServerId: String? = nil,
        session: URLSession = .shared
    ) async throws -> StoredServer {
        let info = try await discovery(at: server, session: session)
        if let expectedServerId, expectedServerId != info.serverId {
            throw PairingError.serverMismatch(expected: expectedServerId, found: info.serverId)
        }
        guard info.pairing else { throw PairingError.notReady }
        let body: PairBody = switch method {
        case let .code(code):
            PairBody(deviceName: deviceName, platform: platform, code: code)
        case let .password(name, password, totp):
            PairBody(deviceName: deviceName, platform: platform, name: name, password: password, totp: totp)
        }
        let result: PairResult = try await APIClient(base: server, session: session)
            .send("POST", "/api/v1/auth/pair", body: body)
        return StoredServer(
            url: server,
            serverId: result.serverId,
            name: info.name,
            token: result.token,
            deviceId: result.device.id,
            accountName: result.me.account.name,
            remoteURL: await remoteURL(named: result.me, at: server, token: result.token, session: session)
        )
    }

    /// The server's address from outside, for a new pairing (#37): from the pairing answer, else
    /// asked right away with `GET /me`. A failing question costs the address, not the pairing.
    static func remoteURL(named me: Me, at server: URL, token: String, session: URLSession) async -> URL? {
        if let url = me.remoteUrl { return url }
        let client = APIClient(base: server, token: token, session: session)
        return (try? await client.get("/api/v1/me", as: Me.self))?.remoteUrl
    }

    /// Invitation details before accepting (R55).
    public static func invitation(at server: URL, token: String, session: URLSession = .shared) async throws -> InvitationInfo {
        try await APIClient(base: server, session: session).get("/api/v1/invitations/\(token)")
    }

    /// Accepts an invitation (creates the account with exactly the granted rights) and pairs
    /// this device with the new account.
    public static func acceptInvitation(
        at server: URL,
        token: String,
        name: String,
        password: String,
        deviceName: String,
        platform: String,
        session: URLSession = .shared
    ) async throws -> StoredServer {
        let client = APIClient(base: server, session: session)
        let _: Me = try await client.send(
            "POST", "/api/v1/invitations/\(token)/accept", body: Credentials(name: name, password: password)
        )
        return try await pair(
            server: server,
            method: .password(name: name, password: password, totp: nil),
            deviceName: deviceName,
            platform: platform,
            session: session
        )
    }

    struct PairBody: Encodable, Sendable {
        var deviceName: String
        var platform: String
        var code: String?
        var name: String?
        var password: String?
        var totp: String?
    }

    struct Credentials: Encodable, Sendable {
        var name: String
        var password: String
    }
}
