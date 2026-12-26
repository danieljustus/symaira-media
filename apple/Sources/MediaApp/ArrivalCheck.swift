import Foundation
import SymmediaKit

/// What this device already told about, or the person saw on Home, so every wish that came is
/// told once (D122). Title ids and times only, never names.
struct ArrivalLedger: Codable, Equatable, Sendable {
    /// Server and pairing the entries belong to; another one starts anew.
    var owner: String
    /// Notices began here: what came earlier is no news.
    var since: Int
    /// Title id to the arrival (server time) the person knows of.
    var known: [Int: Int] = [:]

    static let key = "arrival_ledger"
    /// Older arrivals are no news, also after weeks without a look at the server.
    static let maxAge = 7 * 86_400
    /// A series that arrives episode by episode is told at most this often.
    static let pause = 12 * 3_600

    func news(in arrivals: [Arrival], now: Int) -> [Arrival] {
        arrivals.filter { arrival in
            guard arrival.arrivedAt >= since, arrival.arrivedAt > now - Self.maxAge else { return false }
            return known[arrival.titleId].map { arrival.arrivedAt >= $0 + Self.pause } ?? true
        }
    }

    mutating func learn(_ arrivals: [Arrival], now: Int) {
        for arrival in arrivals { known[arrival.titleId] = arrival.arrivedAt }
        known = known.filter { $0.value > now - Self.maxAge }
    }

    static func owner(of server: StoredServer) -> String { "\(server.serverId)/\(server.deviceId)" }

    /// The stored ledger of this pairing, else a new one that begins now.
    static func load(for server: StoredServer, from defaults: UserDefaults, now: Int) -> Self {
        let owner = owner(of: server)
        if let data = defaults.data(forKey: key), let ledger = try? JSONDecoder().decode(Self.self, from: data),
           ledger.owner == owner { return ledger }
        return Self(owner: owner, since: now)
    }

    func save(to defaults: UserDefaults) {
        defaults.set(try? JSONEncoder().encode(self), forKey: Self.key)
    }
}

/// One look at the server for wishes that came, without the app's window: iOS runs it in the
/// background (D122).
@MainActor
enum ArrivalCheck {
    struct Note: Equatable, Sendable {
        /// The title a tap opens; `nil` for several at once.
        var titleId: Int?
        var title: String
        var body: String
    }

    /// More at once become one note.
    static let single = 3

    static func run(
        store: CredentialStore, defaults: UserDefaults, now: Int = Int(Date.now.timeIntervalSince1970),
        makeService: (StoredServer) -> MediaService = { LiveMediaService(server: $0) },
        answers: (URL, String) async throws -> Bool = { try await Pairing.answers(at: $0, serverId: $1) }
    ) async -> [Note] {
        guard let stored = try? store.load() else { return [] }
        var ledger = ArrivalLedger.load(for: stored, from: defaults, now: now)
        ledger.save(to: defaults)
        var service: MediaService?
        // Home first, then the address from outside, each only if this server answers there.
        for address in [stored.url, stored.remoteURL].compactMap(\.self)
        where (try? await answers(address, stored.serverId)) == true {
            service = makeService(stored.reached(at: address))
            break
        }
        // A profile with a PIN tells nothing on the lock screen, like on the TV's Home Screen.
        guard let service, let active = try? await service.profiles().active, !active.hasPin,
              let arrivals = try? await service.continuing().arrived else { return [] }
        let news = ledger.news(in: arrivals, now: now)
        var notes: [Note] = []
        if news.count > single {
            notes = [Note(titleId: nil, title: String(format: L("%d requests are here"), news.count), body: L("Home shows them all."))]
            ledger.learn(news, now: now)
        } else {
            for arrival in news {
                // Without an answer the title is told next time.
                guard let detail = try? await service.title(id: arrival.titleId) else { continue }
                notes.append(Note(titleId: arrival.titleId, title: detail.title.name, body: L("Your request is here.")))
                ledger.learn([arrival], now: now)
            }
        }
        ledger.save(to: defaults)
        return notes
    }
}
