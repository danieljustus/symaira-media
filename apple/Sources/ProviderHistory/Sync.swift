import CryptoKit
import Foundation
import Observation
import SymmediaKit

/// Sends fetched entries to `POST /api/v1/history/imports` (M4 phase 2) for the device's active profile.
public enum Uploader {
    /// The server takes at most 10 000 entries per request.
    public static let chunkSize = 5_000

    public struct Report: Codable, Equatable, Sendable {
        public var imported: Int
        public var duplicates: Int
        public var matched: Int
        public var pending: Int

        public static let zero = Report(imported: 0, duplicates: 0, matched: 0, pending: 0)

        static func + (a: Report, b: Report) -> Report {
            Report(imported: a.imported + b.imported, duplicates: a.duplicates + b.duplicates,
                   matched: a.matched + b.matched, pending: b.pending)
        }
    }

    /// Opaque, stable account key: the provider's account id never leaves the device in clear (ADR 0005).
    public static func accountKey(provider: Provider, accountId: String) -> String {
        let digest = SHA256.hash(data: Data("\(provider.rawValue)\u{1f}\(accountId)".utf8))
        return digest.map { String(format: "%02x", $0) }.joined()
    }

    struct Body: Encodable, Sendable {
        var provider: String
        var accountKey: String
        var accountLabel: String?
        var confirmAccountChange: Bool
        var entries: [ProviderEntry]
    }

    /// Chunks in order; only the first chunk can meet an account change, the rest are the same account.
    public static func upload(_ result: FetchResult, client: APIClient, confirmAccountChange: Bool = false) async throws -> Report {
        let key = accountKey(provider: result.provider, accountId: result.accountId)
        var total = Report.zero
        var start = 0
        repeat {
            let end = min(start + chunkSize, result.entries.count)
            let body = Body(provider: result.provider.rawValue, accountKey: key, accountLabel: result.accountLabel,
                            confirmAccountChange: confirmAccountChange, entries: Array(result.entries[start..<end]))
            let report: Report = try await client.send("POST", "/api/v1/history/imports", body: body)
            total = total + report
            start = end
        } while start < result.entries.count
        return total
    }
}

/// What the app remembers about one connected provider. No session data: the cookies stay in
/// the web view's data store on this device (Q08).
public struct ProviderLink: Codable, Equatable, Sendable {
    public var accountKey: String
    public var accountLabel: String?
    /// Server identity and profile the history belongs to; automatic fetches only run for them.
    public var serverId: String
    public var profileId: Int
    public var automatic: Bool
    public var lastFetch: Date
    public var lastReport: Uploader.Report?
}

/// Where the provider cookies live: the app's WebKit store in the app, a fake in tests.
@MainActor
public protocol CookieJar: AnyObject {
    func cookies(for provider: Provider) async -> [HTTPCookie]
    func store(_ cookies: [HTTPCookie]) async
    func remove(_ provider: Provider) async
}

/// Fetches and uploads; automatic fetches on activation at most every 6 hours (M4 phase 6).
@MainActor
@Observable
public final class ProviderSync {
    public static let interval: TimeInterval = 6 * 3_600
    /// Overlap of an incremental fetch; the server drops duplicates.
    static let overlap: TimeInterval = 3 * 86_400

    public enum Note: Equatable, Sendable {
        case signedOut
        case otherAccount(String?)
        case failed
    }

    public private(set) var links: [Provider: ProviderLink] = [:]
    public private(set) var running: Set<Provider> = []
    public var notes: [Provider: Note] = [:]

    let jar: CookieJar
    let defaults: UserDefaults
    let send: (@Sendable (URLSession, URLRequest) async throws -> (Data, URLResponse))
    private static let storageKey = "provider_links"

    public init(jar: CookieJar, defaults: UserDefaults = .standard,
                send: @escaping @Sendable (URLSession, URLRequest) async throws -> (Data, URLResponse) = { try await $0.data(for: $1) }) {
        self.jar = jar
        self.defaults = defaults
        self.send = send
        if let data = defaults.data(forKey: Self.storageKey),
           let stored = try? JSONDecoder().decode([String: ProviderLink].self, from: data) {
            links = Dictionary(uniqueKeysWithValues: stored.compactMap { key, value in Provider(rawValue: key).map { ($0, value) } })
        }
    }

    /// Fetches with the provider cookies from the jar and keeps rotated cookies.
    public func fetch(_ provider: Provider, since: Date? = nil) async throws -> FetchResult {
        let cookies = await jar.cookies(for: provider)
        guard !cookies.isEmpty else { throw FetchError.notSignedIn }
        let session = Fetcher.session(cookies: cookies)
        defer { session.finishTasksAndInvalidate() }
        let send = self.send
        let result = try await Fetcher.fetch(provider, since: since) { try await send(session, $0) }
        await jar.store(session.configuration.httpCookieStorage?.cookies ?? [])
        return result
    }

    /// After the person confirmed the profile: upload and remember the connection.
    public func commit(_ result: FetchResult, client: APIClient, serverId: String, profileId: Int,
                       automatic: Bool, confirmAccountChange: Bool) async throws -> Uploader.Report {
        let report = try await Uploader.upload(result, client: client, confirmAccountChange: confirmAccountChange)
        save(result.provider, ProviderLink(
            accountKey: Uploader.accountKey(provider: result.provider, accountId: result.accountId),
            accountLabel: result.accountLabel, serverId: serverId, profileId: profileId,
            automatic: automatic, lastFetch: Date(), lastReport: report
        ))
        notes[result.provider] = nil
        return report
    }

    public func setAutomatic(_ provider: Provider, _ on: Bool) {
        guard var link = links[provider] else { return }
        link.automatic = on
        save(provider, link)
    }

    /// Signs out locally: deletes the cookies and forgets the connection. Imported history stays on the server.
    public func disconnect(_ provider: Provider) async {
        await jar.remove(provider)
        links[provider] = nil
        notes[provider] = nil
        persist()
    }

    /// On activation: automatic providers of this server and profile whose last fetch is older
    /// than the interval. A different provider account or an expired login only leaves a note;
    /// nothing is imported silently (R15).
    public func syncDue(client: APIClient, serverId: String, profileId: Int, now: Date = Date(), force: Bool = false) async {
        for provider in Provider.allCases {
            guard var link = links[provider], link.automatic, link.serverId == serverId, link.profileId == profileId,
                  !running.contains(provider),
                  force || now.timeIntervalSince(link.lastFetch) >= Self.interval else { continue }
            running.insert(provider)
            defer { running.remove(provider) }
            do {
                let result = try await fetch(provider, since: link.lastFetch.addingTimeInterval(-Self.overlap))
                guard Uploader.accountKey(provider: provider, accountId: result.accountId) == link.accountKey else {
                    notes[provider] = .otherAccount(result.accountLabel)
                    continue
                }
                let report = try await Uploader.upload(result, client: client)
                link.lastFetch = now
                link.lastReport = report
                link.accountLabel = result.accountLabel ?? link.accountLabel
                save(provider, link)
                notes[provider] = nil
            } catch FetchError.notSignedIn {
                notes[provider] = .signedOut
            } catch FetchError.emptyHistory {
                link.lastFetch = now
                save(provider, link)
            } catch let error as APIError where error.code == "provider_account_changed" {
                notes[provider] = .otherAccount(nil)
            } catch {
                // ponytail: network and server errors are retried on the next activation only.
                notes[provider] = .failed
            }
        }
    }

    private func save(_ provider: Provider, _ link: ProviderLink) {
        links[provider] = link
        persist()
    }

    private func persist() {
        let stored = Dictionary(uniqueKeysWithValues: links.map { ($0.key.rawValue, $0.value) })
        defaults.set(try? JSONEncoder().encode(stored), forKey: Self.storageKey)
    }
}
