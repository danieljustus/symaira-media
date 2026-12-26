import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing

/// Notices about wishes that came (D122): what is news, told once, and never for a locked profile.
@MainActor @Suite struct ArrivalCheckTests {
    let day = 86_400
    let begin = 1_800_000_000
    let home = URL(string: "http://192.168.1.20:8484")!
    let remote = URL(string: "https://media.example.org")!

    func stored(device: Int = 7) -> StoredServer {
        StoredServer(url: home, serverId: "s1", name: "Zuhause", token: "t", deviceId: device, accountName: "Gast", remoteURL: remote)
    }

    func defaults() throws -> UserDefaults {
        try #require(UserDefaults(suiteName: "arrivals-\(UUID().uuidString)"))
    }

    func detail(_ id: Int) -> TitleDetail {
        TitleDetail(title: Title(id: id, kind: .movie, name: "T\(id)", fileCount: 1), episodes: [], files: [], progress: [])
    }

    @Test func onlyWhatCameSinceAndIsUnknownIsNews() {
        let ledger = ArrivalLedger(owner: "x", since: begin, known: [2: begin + 100, 3: begin + 100])
        let now = begin + 8 * day
        let arrivals = [
            Arrival(titleId: 1, arrivedAt: begin - 1),
            Arrival(titleId: 2, arrivedAt: begin + 100),
            // One more episode an hour later, and one after the pause.
            Arrival(titleId: 3, arrivedAt: begin + 100 + 3_600),
            Arrival(titleId: 2, arrivedAt: now - 10),
            // Older than a week: no news any more.
            Arrival(titleId: 4, arrivedAt: begin + 200),
            Arrival(titleId: 5, arrivedAt: now - 10),
        ]
        #expect(ledger.news(in: arrivals, now: now).map(\.titleId) == [2, 5])
        var learned = ledger
        learned.learn([Arrival(titleId: 5, arrivedAt: now - 10)], now: now)
        #expect(learned.known == [5: now - 10], "what is too old to be news is dropped")
    }

    @Test func everyWishIsToldOnceWithItsTitle() async throws {
        let service = FakeService(rights: ["play", "request.movie"])
        let store = MemoryCredentialStore(stored())
        let defaults = try defaults()
        var asked: [URL] = []
        var used: [URL] = []
        func look(at now: Int, homeAnswers: Bool = true) async -> [ArrivalCheck.Note] {
            await ArrivalCheck.run(store: store, defaults: defaults, now: now,
                                   makeService: { used.append($0.url); return service },
                                   answers: { url, _ in asked.append(url); return homeAnswers || url == remote })
        }
        // The first look only marks the beginning: what is here already is no news.
        service.arrivals = [Arrival(titleId: 1, arrivedAt: begin - 60)]
        service.details = [1: detail(1), 2: detail(2)]
        #expect(await look(at: begin).isEmpty)
        #expect(used == [home] && asked == [home], "home answers, nobody asks outside")

        // Away from home the look goes to the address from outside.
        service.arrivals.insert(Arrival(titleId: 2, arrivedAt: begin + 60), at: 0)
        let notes = await look(at: begin + 120, homeAnswers: false)
        #expect(notes.map(\.titleId) == [2] && notes.first?.title == "T2" && notes.first?.body == L("Your request is here."))
        #expect(used.last == remote)
        #expect(await look(at: begin + 240).isEmpty, "told once")

        // A title the server does not answer for is told with the next look.
        service.arrivals.insert(Arrival(titleId: 3, arrivedAt: begin + 300), at: 0)
        #expect(await look(at: begin + 360).isEmpty)
        service.details[3] = detail(3)
        #expect(await look(at: begin + 420).map(\.titleId) == [3])

        // Many at once are one note, and all of them count as told.
        service.arrivals = (10...14).map { Arrival(titleId: $0, arrivedAt: begin + 500) }
        let several = await look(at: begin + 600)
        #expect(several.count == 1 && several.first?.titleId == nil && several.first?.title.contains("5") == true)
        #expect(await look(at: begin + 700).isEmpty)

        // Another pairing on this device begins anew.
        try store.save(stored(device: 8))
        service.arrivals = [Arrival(titleId: 2, arrivedAt: begin + 60)]
        #expect(await look(at: begin + 800).isEmpty)
    }

    @Test func aLockedProfileAnUnreachableServerAndNoPairingTellNothing() async throws {
        let service = FakeService(rights: ["play"])
        service.arrivals = [Arrival(titleId: 2, arrivedAt: begin + 60)]
        service.details = [2: detail(2)]
        let defaults = try defaults()
        ArrivalLedger(owner: ArrivalLedger.owner(of: stored()), since: begin).save(to: defaults)
        func look(_ store: MemoryCredentialStore, answers: Bool = true) async -> [ArrivalCheck.Note] {
            await ArrivalCheck.run(store: store, defaults: defaults, now: begin + 120, makeService: { _ in service }, answers: { _, _ in answers })
        }
        #expect(await look(MemoryCredentialStore(nil)).isEmpty)
        #expect(await look(MemoryCredentialStore(stored()), answers: false).isEmpty)
        #expect(service.calls.isEmpty)
        service.profileList.profiles[0].hasPin = true
        #expect(await look(MemoryCredentialStore(stored())).isEmpty)
        // Nothing of that counted as told.
        service.profileList.profiles[0].hasPin = false
        #expect(await look(MemoryCredentialStore(stored())).map(\.titleId) == [2])
    }
}
