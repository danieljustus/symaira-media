import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing

/// Several accounts on one Apple TV (D109) and profiles from the app (D110).
@MainActor
@Suite("Accounts on one device")
struct AccountsTests {
    static let daniel = StoredServer(
        url: URL(string: "http://192.168.1.20:8484")!, serverId: "abc", name: "Wohnzimmer",
        token: "smd_daniel", deviceId: 1, accountName: "Daniel"
    )
    static let irene = StoredServer(
        url: URL(string: "http://192.168.1.20:8484")!, serverId: "abc", name: "Wohnzimmer",
        token: "smd_irene", deviceId: 2, accountName: "Irene"
    )

    static func service(id: Int, name: String, profiles: [Profile]) -> FakeService {
        let service = FakeService(rights: ["play", "profiles.manage"])
        service.me = Me(account: AccountInfo(id: id, name: name, kind: "household"), profileId: profiles.first?.id,
                        permissions: Permissions(rights: ["play", "profiles.manage"], maxAge: nil, streamsMax: nil, quotas: []))
        service.profileList = ProfileList(activeProfileId: profiles.first?.id, profiles: profiles)
        return service
    }

    static func adult(_ id: Int, _ name: String) -> Profile {
        Profile(id: id, name: name, isChild: false, maxAge: nil, hasPin: false, languages: [])
    }

    /// Daniel signed in, Irene's account joins: both stay, one service per device token.
    func twoAccounts() async -> (AppModel, MemoryCredentialStore, FakeService, FakeService) {
        let first = Self.service(id: 1, name: "Daniel", profiles: [Self.adult(1, "Daniel")])
        let second = Self.service(id: 2, name: "Irene", profiles: [Self.adult(5, "Irene"), Self.adult(6, "Sport")])
        let store = MemoryCredentialStore(Self.daniel)
        let model = AppModel(
            store: store,
            makeService: { $0.token == "smd_irene" ? second : first },
            answers: { _, _ in true },
            offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)")
        )
        await model.start()
        await model.addAccount(Self.irene)
        await model.refreshOtherAccounts()
        return (model, store, first, second)
    }

    @Test func anotherAccountJoinsAndTheFirstStays() async throws {
        let (model, store, _, _) = await twoAccounts()
        #expect(model.server?.accountName == "Irene")
        #expect(model.profiles?.profiles.map(\.name) == ["Irene", "Sport"])
        #expect(model.otherAccounts.map(\.stored.accountName) == ["Daniel"])
        #expect(model.otherAccounts.first?.profiles.map(\.name) == ["Daniel"])
        #expect(model.allProfileCount == 3)
        #expect(try store.load()?.accountName == "Irene")
        #expect(try store.loadOthers().map(\.accountName) == ["Daniel"])
    }

    @Test func theSameAccountAgainOnlyRenewsItsPairing() async throws {
        let (model, store, _, _) = await twoAccounts()
        var renewed = Self.irene
        renewed.token = "smd_irene"
        renewed.deviceId = 9
        await model.addAccount(renewed)
        #expect(model.otherAccounts.map(\.stored.accountName) == ["Daniel"])
        #expect(try store.load()?.deviceId == 9)
    }

    @Test func choosingAProfileOfAnotherAccountMakesItActive() async throws {
        let (model, store, _, _) = await twoAccounts()
        let daniel = try #require(model.otherAccounts.first)
        await model.activate(daniel)
        #expect(model.server?.accountName == "Daniel")
        #expect(model.profiles?.active?.name == "Daniel")
        #expect(model.otherAccounts.map(\.stored.accountName) == ["Irene"])
        #expect(try store.load()?.accountName == "Daniel")
        #expect(try store.loadOthers().map(\.accountName) == ["Irene"])
    }

    @Test func signingOutLetsTheNextAccountTakeOver() async throws {
        let (model, store, _, second) = await twoAccounts()
        await model.signOut()
        #expect(second.calls.contains("signout"))
        #expect(model.phase == .connected)
        #expect(model.server?.accountName == "Daniel")
        #expect(model.otherAccounts.isEmpty)
        #expect(try store.load()?.accountName == "Daniel")
        #expect(try store.loadOthers().isEmpty)
        // The last account leaves: the connect screen.
        await model.signOut()
        #expect(model.phase == .disconnected)
    }

    @Test func anAccountSignedOutOnTheServerLeavesTheDevice() async throws {
        let (model, store, first, _) = await twoAccounts()
        first.failure = .server(status: 401, code: "unauthenticated", message: "")
        await model.refreshOtherAccounts()
        #expect(model.otherAccounts.isEmpty)
        #expect(try store.loadOthers().isEmpty)
        #expect(model.server?.accountName == "Irene")
    }

    @Test func profilesOfAnotherAccountWatchAlongWithTheirOwnToken() async throws {
        let (model, _, first, _) = await twoAccounts()
        let candidate = try #require(model.otherCompanionCandidates.first)
        #expect(candidate.profile.name == "Daniel")
        model.watchingWithOthers = [candidate.companion]
        #expect(model.watchingCompanionNames == ["Daniel"])
        let failed = await model.prepareCompanions()
        #expect(failed.isEmpty)
        #expect(first.calls.contains("switch"))
        let along = model.alongside
        #expect(along.count == 1)
        #expect(along.first?.profileIds == [1])
        // The other account refuses the switch (a child profile is active there and wants its
        // PIN): that profile no longer watches along.
        first.failure = .server(status: 403, code: "forbidden", message: "pin_required")
        model.watchingWithOthers = [candidate.companion]
        #expect(await model.prepareCompanions() == ["Daniel"])
        #expect(model.watchingWithOthers.isEmpty)
    }

    @Test func newProfilesNeedTheRightAndNeverComeFromAChild() async throws {
        let (model, _, _, second) = await twoAccounts()
        #expect(model.canCreateProfiles)
        let created = try await model.createProfile(name: "Kino", isChild: true, maxAge: 12)
        #expect(created?.name == "Kino")
        #expect(created?.maxAge == 12)
        #expect(second.calls.contains("createProfile"))
        second.me.permissions = Permissions(rights: ["play"], maxAge: nil, streamsMax: nil, quotas: [])
        await model.refreshAccount()
        #expect(!model.canCreateProfiles)
    }

    /// iPhone, iPad and Mac ask once who uses a newly paired device of a shared account (D110).
    @Test func aNewDeviceOfAnAccountWithSeveralProfilesAsksOnce() async throws {
        let shared = Self.service(id: 2, name: "Irene", profiles: [Self.adult(5, "Irene"), Self.adult(6, "Sport")])
        let store = MemoryCredentialStore()
        let model = AppModel(store: store, makeService: { _ in shared },
                             offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)"))
        await model.start()
        await model.didPair(Self.irene)
        #expect(model.choosesProfile)
        model.choosesProfile = false
        // The next start does not ask again.
        let again = AppModel(store: store, makeService: { _ in shared },
                             offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)"))
        await again.start()
        #expect(!again.choosesProfile)
    }
}
