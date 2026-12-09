import Foundation

/// Links from the web into the app (D74): `symmedia://pair?server=…&id=…&code=…` and
/// `symmedia://invite?server=…&token=…`. The server address must be plain http(s) without
/// credentials, path or query, so a link cannot smuggle a different target.
public enum AppLink: Equatable, Sendable {
    case pair(server: URL, serverId: String?, code: String)
    case invite(server: URL, token: String)
    case watch(server: URL, sessionId: Int?, code: String, guest: Bool)

    public static let scheme = "symmedia"

    public init?(url: URL) {
        guard url.scheme?.lowercased() == Self.scheme,
              let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let action = components.host?.lowercased() else { return nil }
        let items = Dictionary(
            (components.queryItems ?? []).compactMap { item in item.value.map { (item.name, $0) } },
            uniquingKeysWith: { first, _ in first }
        )
        guard let server = items["server"].flatMap(Self.serverURL) else { return nil }
        switch action {
        case "pair":
            guard let code = items["code"], !code.isEmpty, code.count <= 16 else { return nil }
            self = .pair(server: server, serverId: items["id"], code: code)
        case "invite":
            guard let token = items["token"], !token.isEmpty, token.count <= 128,
                  token.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber) }) else { return nil }
            self = .invite(server: server, token: token)
        case "watch":
            guard let code = items["code"], !code.isEmpty, code.count <= 16 else { return nil }
            let sid = items["session"].flatMap(Int.init)
            let guest = items["guest"] == "1" || items["guest"] == "true"
            self = .watch(server: server, sessionId: sid, code: code, guest: guest)
        default:
            return nil
        }
    }

    public var server: URL {
        switch self {
        case let .pair(server, _, _), let .invite(server, _), let .watch(server, _, _, _): server
        }
    }

    /// `http(s)://host[:port]` only.
    public static func serverURL(_ text: String) -> URL? {
        guard let components = URLComponents(string: text.trimmingCharacters(in: .whitespaces)),
              let scheme = components.scheme?.lowercased(), scheme == "http" || scheme == "https",
              let host = components.host, !host.isEmpty,
              components.user == nil, components.password == nil,
              components.path.isEmpty || components.path == "/",
              components.query == nil, components.fragment == nil else { return nil }
        var clean = URLComponents()
        clean.scheme = scheme
        clean.host = host
        clean.port = components.port
        return clean.url
    }

    /// What a person types as server address: `192.168.1.10:8484`, `media.example.org` or a full
    /// URL. Without a scheme, http with the default port 8484 for bare hosts.
    public static func typedServerURL(_ text: String) -> URL? {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        if trimmed.contains("://") { return serverURL(trimmed) }
        let withScheme = "http://" + trimmed
        guard let components = URLComponents(string: withScheme), components.host != nil else { return nil }
        if components.port == nil, components.path.isEmpty || components.path == "/" {
            return serverURL(withScheme.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + ":8484")
        }
        return serverURL(withScheme)
    }
}
