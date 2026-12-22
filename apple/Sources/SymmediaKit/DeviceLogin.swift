import Foundation

/// A sign-in request of a device without a keyboard (M5, Apple TV): the screen shows the code
/// and the link as QR code, a person confirms it in the web, the device asks until then.
public struct DeviceLoginRequest: Codable, Sendable, Hashable {
    public var id: Int
    /// `ABCD-EFGH`, for typing on the confirmation page.
    public var code: String
    /// Proves the device when it picks up the token; it never leaves the device.
    public var secret: String
    /// `http://server/link`; nil when the server could not tell its own address.
    public var verificationUrl: String?
    /// The same with the code, for the QR code.
    public var verificationUrlComplete: String?
    public var expiresIn: Int
    /// Seconds between two questions.
    public var interval: Int
}

/// What the server says about a request.
public enum DeviceLoginState: Sendable, Equatable {
    case pending
    case denied
    /// Expired, already picked up or unknown: start again.
    case expired
    case approved(StoredServer)
}

public enum DeviceLogin {
    /// Header that carries the secret, so it stays out of URLs and access logs.
    public static let secretHeader = "x-device-secret"

    /// Asks the server for a sign-in; checks it like pairing does (identity, set up).
    public static func start(
        server: URL,
        deviceName: String,
        platform: String,
        expectedServerId: String? = nil,
        session: URLSession = .shared
    ) async throws -> (DeviceLoginRequest, Discovery) {
        let info = try await Pairing.discovery(at: server, session: session)
        if let expectedServerId, expectedServerId != info.serverId {
            throw PairingError.serverMismatch(expected: expectedServerId, found: info.serverId)
        }
        guard info.pairing else { throw PairingError.notReady }
        let request: DeviceLoginRequest = try await APIClient(base: server, session: session)
            .send("POST", "/api/v1/auth/device-requests", body: Body(deviceName: deviceName, platform: platform))
        return (request, info)
    }

    /// One question; `approved` carries what to store, like after pairing.
    public static func poll(
        server: URL,
        info: Discovery,
        request: DeviceLoginRequest,
        session: URLSession = .shared
    ) async throws -> DeviceLoginState {
        let answer: Answer
        do {
            answer = try await APIClient(base: server, session: session).get(
                "/api/v1/auth/device-requests/\(request.id)", headers: [secretHeader: request.secret]
            )
        } catch let error as APIError where error.code == "not_found" {
            return .expired
        }
        switch answer.state {
        case "approved":
            guard let token = answer.token, let device = answer.device, let serverId = answer.serverId, let me = answer.me else {
                throw APIError.decoding("approved without token")
            }
            return .approved(StoredServer(
                url: server, serverId: serverId, name: info.name, token: token,
                deviceId: device.id, accountName: me.account.name,
                remoteURL: await Pairing.remoteURL(named: me, at: server, token: token, session: session)
            ))
        case "denied": return .denied
        case "expired": return .expired
        default: return .pending
        }
    }

    struct Body: Encodable, Sendable {
        var deviceName: String
        var platform: String
    }

    struct Answer: Decodable, Sendable {
        var state: String
        var token: String?
        var device: Device?
        var serverId: String?
        var me: Me?
    }
}
