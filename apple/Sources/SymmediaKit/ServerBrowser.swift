import Foundation
import Network
import Observation

/// A server announced in the local network (`_symmedia._tcp`, R44).
public struct FoundServer: Identifiable, Hashable, Sendable {
    public var name: String
    /// TXT `id`: the server's identity, checked again after resolving.
    public var serverId: String?
    public var version: String?
    public let endpoint: NWEndpoint

    public var id: String { serverId ?? "\(endpoint)" }
}

/// Browses for servers with Network.framework. Needs `NSLocalNetworkUsageDescription` and
/// `NSBonjourServices = [_symmedia._tcp]` in the app's Info.plist.
@MainActor
@Observable
public final class ServerBrowser {
    public static let serviceType = "_symmedia._tcp"

    public private(set) var servers: [FoundServer] = []
    /// Set when browsing fails, for example when local network access is denied.
    public private(set) var failure: String?
    /// True once the search has run for a few seconds without a server; it goes on (#43).
    public var nothingFound: Bool { waitedLongEnough && servers.isEmpty }
    private var waitedLongEnough = false

    private var browser: NWBrowser?
    private var patience: Task<Void, Never>?

    public init() {}

    public func start() {
        guard browser == nil else { return }
        let parameters = NWParameters()
        parameters.includePeerToPeer = false
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: Self.serviceType, domain: nil), using: parameters)
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            let found = results.compactMap(Self.server(from:)).sorted { $0.name < $1.name }
            Task { @MainActor in self?.servers = Self.unique(found) }
        }
        browser.stateUpdateHandler = { [weak self] state in
            let message: String? = switch state {
            case let .failed(error), let .waiting(error): error.localizedDescription
            default: nil
            }
            Task { @MainActor in self?.failure = message }
        }
        browser.start(queue: .main)
        self.browser = browser
        wait(.seconds(5))
    }

    public func stop() {
        browser?.cancel()
        browser = nil
        patience?.cancel()
        waitedLongEnough = false
    }

    func wait(_ duration: Duration) {
        patience = Task { [weak self] in
            try? await Task.sleep(for: duration)
            if !Task.isCancelled { self?.waitedLongEnough = true }
        }
    }

    nonisolated static func server(from result: NWBrowser.Result) -> FoundServer? {
        guard case let .service(name, _, _, _) = result.endpoint else { return nil }
        var serverId: String?
        var version: String?
        if case let .bonjour(record) = result.metadata {
            serverId = record["id"]
            version = record["v"]
        }
        return FoundServer(name: name, serverId: serverId, version: version, endpoint: result.endpoint)
    }

    /// One entry per server even when it answers on several interfaces.
    nonisolated static func unique(_ servers: [FoundServer]) -> [FoundServer] {
        var seen = Set<String>()
        return servers.filter { seen.insert($0.id).inserted }
    }

    /// Resolves a found server to `http://<host>.local:<port>` with `DNSServiceResolve`, the API
    /// behind `dns-sd -L`. Resolving through `NWConnection` stayed in "preparing" right after
    /// another server had gone away (M3 phase 3), the SRV lookup did not.
    public nonisolated static func resolve(_ server: FoundServer, timeout: TimeInterval = 5) async throws -> URL {
        guard case let .service(name, type, domain, _) = server.endpoint else {
            if let url = httpURL(server.endpoint) { return url }
            throw APIError.transport("not a Bonjour service: \(server.endpoint)")
        }
        let (host, port) = try await ServiceResolver.resolve(name: name, type: type, domain: domain, timeout: timeout)
        var components = URLComponents()
        components.scheme = "http"
        components.host = host.hasSuffix(".") ? String(host.dropLast()) : host
        components.port = Int(port)
        guard let url = components.url else { throw APIError.invalidURL(host) }
        return url
    }

    nonisolated static func httpURL(_ endpoint: NWEndpoint) -> URL? {
        guard case let .hostPort(host, port) = endpoint else { return nil }
        var components = URLComponents()
        components.scheme = "http"
        switch host {
        case let .ipv4(address):
            components.host = "\(address)".components(separatedBy: "%").first
        case let .ipv6(address):
            // A URL host takes IPv6 in brackets; a link-local address keeps its zone as %25<if>.
            let text = "\(address)"
            let parts = text.split(separator: "%", maxSplits: 1).map(String.init)
            let zone = address.isLinkLocal && parts.count == 2 ? "%25" + parts[1] : ""
            components.percentEncodedHost = "[\(parts[0])\(zone)]"
        case let .name(name, _):
            components.host = name
        @unknown default:
            return nil
        }
        components.port = Int(port.rawValue)
        return components.url
    }
}

/// Resumes a continuation at most once.
private final class Once: @unchecked Sendable {
    private let lock = NSLock()
    private var done = false

    func run(_ body: () -> Void) {
        lock.lock()
        defer { lock.unlock() }
        guard !done else { return }
        done = true
        body()
    }
}
