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

    public init(url: URL, serverId: String, name: String, token: String, deviceId: Int, accountName: String) {
        self.url = url
        self.serverId = serverId
        self.name = name
        self.token = token
        self.deviceId = deviceId
        self.accountName = accountName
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
            accountName: result.me.account.name
        )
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
