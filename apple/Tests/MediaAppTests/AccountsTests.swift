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
    static let nora = StoredServer(
        url: URL(string: "http://192.168.1.20:8484")!, serverId: "abc", name: "Wohnzimmer",
        token: "smd_nora", deviceId: 2, accountName: "Nora"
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

    /// Daniel signed in, Nora's account joins: both stay, one service per device token.
    func twoAccounts() async -> (AppModel, MemoryCredentialStore, FakeService, FakeService) {
        let first = Self.service(id: 1, name: "Daniel", profiles: [Self.adult(1, "Daniel")])
        let second = Self.service(id: 2, name: "Nora", profiles: [Self.adult(5, "Nora"), Self.adult(6, "Sport")])
        let store = MemoryCredentialStore(Self.daniel)
        let model = AppModel(
            store: store,
            makeService: { $0.token == "smd_nora" ? second : first },
            answers: { _, _ in true },
            offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)")
        )
        // Who watched last is remembered on the device: every test starts without it.
        model.defaults = UserDefaults(suiteName: "accounts-\(UUID().uuidString)")!
        await model.start()
        await model.addAccount(Self.nora)
        await model.refreshOtherAccounts()
        return (model, store, first, second)
    }

    @Test func anotherAccountJoinsAndTheFirstStays() async throws {
        let (model, store, _, _) = await twoAccounts()
        #expect(model.server?.accountName == "Nora")
        #expect(model.profiles?.profiles.map(\.name) == ["Nora", "Sport"])
        #expect(model.otherAccounts.map(\.stored.accountName) == ["Daniel"])
        #expect(model.otherAccounts.first?.profiles.map(\.name) == ["Daniel"])
        #expect(model.allProfileCount == 3)
        #expect(try store.load()?.accountName == "Nora")
        #expect(try store.loadOthers().map(\.accountName) == ["Daniel"])
    }

    @Test func theSameAccountAgainOnlyRenewsItsPairing() async throws {
        let (model, store, _, _) = await twoAccounts()
        var renewed = Self.nora
        renewed.token = "smd_nora"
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
        #expect(model.otherAccounts.map(\.stored.accountName) == ["Nora"])
        #expect(try store.load()?.accountName == "Daniel")
        #expect(try store.loadOthers().map(\.accountName) == ["Nora"])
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
        #expect(model.server?.accountName == "Nora")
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

    /// "Who's watching?" keeps its order whoever is active, and two adults have one tile (D139).
    @Test func everyoneKeepsTheirPlaceAndTwoAdultsAreOneTile() async throws {
        let (model, _, _, second) = await twoAccounts()
        #expect(model.everyone.map(\.profile.name) == ["Daniel", "Nora", "Sport"])
        await model.activate(try #require(model.otherAccounts.first))
        #expect(model.server?.accountName == "Daniel")
        #expect(model.everyone.map(\.profile.name) == ["Daniel", "Nora", "Sport"])
        // Three adults: no pair stands out, a group is put together.
        #expect(model.groups.isEmpty)
        #expect(model.offersOtherGroups)

        second.profileList.profiles = [Self.adult(5, "Nora")]
        await model.refreshOtherAccounts()
        #expect(model.groups.map { $0.map(\.profile.name) } == [["Daniel", "Nora"]])
        #expect(!model.offersOtherGroups)
    }

    /// One press for a group: the first adult leads, the other account gets its own progress, and
    /// the choice is the first one next time.
    @Test func aGroupWatchesTogetherAndIsRemembered() async throws {
        let (model, _, first, second) = await twoAccounts()
        let group = model.everyone.filter { $0.profile.name != "Sport" }
        let leader = try #require(model.leader(of: group))
        #expect(leader.profile.name == "Daniel")
        await model.activate(try #require(model.otherAccounts.first { $0.id == leader.account.id }))
        #expect(!model.watchersChosen)
        #expect(await model.watch(with: group).isEmpty)
        #expect(model.watchersChosen && !model.choosesProfile)
        #expect(model.watchingCompanionNames == ["Nora"])
        #expect(model.watcherNames.contains("Daniel") && model.watcherNames.contains("Nora"))
        #expect(second.calls.contains("switch") && !first.calls.contains("switch"))
        #expect(model.alongside.map(\.profileIds) == [[5]])
        // It has a tile from now on, also among three adults.
        #expect(model.recentWatchers.first == group.map(\.companion))
        #expect(model.groups == [model.everyone.filter { $0.profile.name != "Sport" }])

        // Alone again: nobody else gets progress, the group keeps its tile.
        #expect(await model.watch(with: [leader]).isEmpty)
        #expect(model.watchingCompanionNames.isEmpty && model.alongside.isEmpty)
        #expect(model.recentWatchers.first == [leader.companion])
        #expect(model.groups.count == 1)
    }

    /// Profiles of one account watch together through that account; a child only with an adult
    /// of its own account (R14).
    @Test func aChildWatchesWithAnAdultOfItsAccount() async throws {
        let (model, _, _, second) = await twoAccounts()
        let kid = Profile(id: 7, name: "Kind", isChild: true, maxAge: 6, hasPin: false, languages: [])
        second.profileList.profiles = [Self.adult(5, "Nora"), kid]
        await model.refreshAccount()
        let all = model.everyone
        #expect(all.map(\.profile.name) == ["Daniel", "Nora", "Kind"])
        #expect(model.leader(of: all)?.profile.name == "Nora")
        #expect(model.leader(of: all.filter { $0.profile.name != "Nora" }) == nil)
        #expect(model.leader(of: [all[2]]) == nil)
        #expect(model.groups.map { $0.map(\.profile.name) } == [["Daniel", "Nora"]])
        #expect(await model.watch(with: all).isEmpty)
        #expect(model.watchingProfileIds == [5, 7])
        #expect(model.alongside.map(\.profileIds) == [[1]])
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
        let shared = Self.service(id: 2, name: "Nora", profiles: [Self.adult(5, "Nora"), Self.adult(6, "Sport")])
        let store = MemoryCredentialStore()
        let model = AppModel(store: store, makeService: { _ in shared },
                             offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)"))
        await model.start()
        await model.didPair(Self.nora)
        #expect(model.choosesProfile)
        model.choosesProfile = false
        // The next start does not ask again.
        let again = AppModel(store: store, makeService: { _ in shared },
                             offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)"))
        await again.start()
        #expect(!again.choosesProfile)
    }
}
