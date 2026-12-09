import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing

@MainActor @Suite("Watch together (issue #77)") struct TogetherTests {
    @Test func adultSelectsCompanionsChildCannotAndProfileSwitchClears() async throws {
        let model = AppModel(
            store: InMemoryStore(),
            offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)")
        )
        await model.start()
        await model.startDemo()
        let profiles = try #require(model.profiles?.profiles)
        let active = try #require(model.profiles?.active)
        let foundKids = profiles.first(where: \.isChild)
        let kids = try #require(foundKids)

        #expect(model.watchingProfileIds.isEmpty, "watching alone by default")
        model.toggleWatchingWith(kids.id)
        #expect(model.watchingProfileIds == [active.id, kids.id])
        #expect(model.watchingCompanionNames == [kids.name])

        // Switching to the child profile clears watchingWith and prevents adding others.
        try await model.switchProfile(kids, pin: nil, password: nil)
        #expect(model.watchingWith.isEmpty)
        model.toggleWatchingWith(active.id)
        #expect(model.watchingProfileIds.isEmpty, "child profile never adds companions")
    }

    @Test func demoRejectsAgeRestrictedTogetherStartAndWritesBothForAllowedFilm() async throws {
        let demo = DemoService()
        // Sintel (id 3) is not in DemoCatalog.allowedForChildren (only id 1 Big Buck Bunny is).
        await #expect(throws: APIError.self) {
            _ = try await demo.startTogether(fileId: 3, profileIds: [DemoService.adult.id, DemoService.child.id])
        }
        // Big Buck Bunny (id 1) is allowed for both profiles.
        let view = try await demo.startTogether(fileId: 1, profileIds: [DemoService.adult.id, DemoService.child.id])
        #expect(view.profiles.map(\.id) == [DemoService.adult.id, DemoService.child.id])
        try await demo.saveProgress(fileId: 1, position: 19, duration: 20, profileIds: [DemoService.adult.id, DemoService.child.id])
        let adultHistory = try await demo.history()
        #expect(adultHistory.contains(where: { $0.titleId == 1 }))
        try await demo.switchProfile(id: DemoService.child.id, pin: nil, password: nil)
        let kidsHistory = try await demo.history()
        #expect(kidsHistory.contains(where: { $0.titleId == 1 }), "both profiles got the watched view")
    }
}

private final class InMemoryStore: CredentialStore, @unchecked Sendable {
    private var stored: StoredServer?
    func load() throws -> StoredServer? { stored }
    func save(_ server: StoredServer) throws { stored = server }
    func clear() throws { stored = nil }
}
