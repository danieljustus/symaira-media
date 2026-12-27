import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing
import VideoPlayback

/// The server files a position under the profile in use when it arrives: what is open while the
/// profile or the account changes saves before that, and never afterwards.
@MainActor
@Suite("Positions stay with the profile")
struct ProfileSwitchTests {
    private let nora = Profile(id: 4, name: "Nora", isChild: false, maxAge: nil, hasPin: true, languages: [])

    private func connected(_ service: FakeService) async -> AppModel {
        service.profileList.profiles.append(nora)
        let model = AppModel(
            store: MemoryCredentialStore(AppModelTests.server), makeService: { _ in service },
            offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)")
        )
        await model.start()
        return model
    }

    /// Opens the audiobook of the demo five seconds in, for whoever is signed in.
    private func listen(_ model: AppModel) async throws {
        let detail = try await DemoService().title(id: DemoCatalog.Book.id)
        let format = try #require(detail.formats?.first { $0.format == .audiobook })
        await model.audiobook.open(service: try #require(model.service), titleId: detail.title.id, title: detail.title.name,
                                   authors: [], format: format, from: 5, play: false)
        #expect(model.audiobook.position == 5)
    }

    @Test func anAudiobookIsFiledUnderTheProfileThatListened() async throws {
        let service = FakeService(rights: ["play"])
        let model = await connected(service)
        try await listen(model)
        try await model.switchProfile(nora, pin: nil, password: nil)
        #expect(service.filed == ["3: 5.0"])
        #expect(model.audiobook.item == nil)
    }

    @Test func aWrongPinLeavesTheAudiobookOpen() async throws {
        let service = FakeService(rights: ["play"])
        let model = await connected(service)
        try await listen(model)
        service.failure = .server(status: 403, code: "forbidden", message: "")
        await #expect(throws: APIError.self) { try await model.switchProfile(nora, pin: "0000", password: nil) }
        service.failure = nil
        #expect(model.audiobook.item != nil)
        await model.audiobook.stop()
        #expect(service.filed == ["3: 5.0"])
    }

    /// Two books heard without the server, and the profile changes while the first place is on its
    /// way there: that one arrives before the change, the other waits until its profile is back.
    @Test func placesKeptOfflineAreNotFiledUnderTheNextProfile() async throws {
        let service = FakeService(rights: ["play"])
        let model = await connected(service)
        let guest = try #require(model.profiles?.profiles.first)
        service.failure = .transport("offline")
        for (title, position) in [(5, 10.0), (6, 20.0)] {
            await model.saveReading(titleId: title, fileId: title * 10, format: .audiobook, locator: ReadingLocator(position: position),
                                    chapter: nil, fraction: 0.1, finished: false)
        }
        service.failure = nil
        var change: Task<Void, any Error>?
        service.beforeFiling = {
            guard change == nil else { return }
            change = Task { try await model.switchProfile(nora, pin: nil, password: nil) }
            try? await Task.sleep(for: .milliseconds(100))
        }
        await model.refresh()
        try await change?.value
        #expect(service.filed == ["3: 10.0"])
        #expect(model.downloads.profileId == 4)
        #expect(model.downloads.catalog.pendingReading(profile: 3).map(\.titleId) == [6])
        try await model.switchProfile(guest, pin: nil, password: nil)
        #expect(service.filed == ["3: 10.0", "3: 20.0"])
        #expect(model.downloads.catalog.pendingReading(profile: 3).isEmpty)
    }

    /// Pages take the revision as part of their identity: what one profile marked, searched or
    /// scrolled to is not there for the next. A wrong PIN and an ordinary reload leave them alone.
    @Test func pagesStartOverForTheNextProfile() async throws {
        let service = FakeService(rights: ["play"])
        let model = await connected(service)
        let before = model.profileRevision
        service.failure = .server(status: 403, code: "forbidden", message: "")
        await #expect(throws: APIError.self) { try await model.switchProfile(nora, pin: "0000", password: nil) }
        service.failure = nil
        await model.refresh()
        #expect(model.profileRevision == before)
        try await model.switchProfile(nora, pin: nil, password: nil)
        #expect(model.profileRevision == before + 1)
    }

    /// The Mac keeps player and reader windows open next to the settings.
    @Test func windowsSaveBeforeTheSwitchAndCloseAfterIt() async throws {
        let service = FakeService(rights: ["play"])
        let model = await connected(service)
        var log: [String] = []
        model.openWindows[UUID()] = AppModel.OpenWindow(
            save: { log.append("save for \(service.profileList.activeProfileId ?? 0)") },
            setSaving: { log.append($0 ? "saving" : "not saving") },
            close: { log.append("close for \(service.profileList.activeProfileId ?? 0)") }
        )
        service.failure = .server(status: 403, code: "forbidden", message: "")
        await #expect(throws: APIError.self) { try await model.switchProfile(nora, pin: "0000", password: nil) }
        #expect(log == ["save for 3", "not saving", "saving"])
        log = []
        service.failure = nil
        try await model.switchProfile(nora, pin: nil, password: nil)
        #expect(log == ["save for 3", "not saving", "close for 4"])
    }

    /// What the closing player window does after the switch.
    @Test func aPlayerThatMayNotSaveLeavesTheProgressAlone() async throws {
        let demo = DemoService()
        let film = try await demo.title(id: 1)
        let file = try #require(film.files.first)
        let session = PlaybackSession(service: demo, file: file, preferredLanguages: [], capabilities: .current)
        await session.prepare()
        await session.seek(to: 6)
        await session.savePosition()
        let saved = try #require(try await demo.title(id: 1).progress(for: file))
        #expect(abs(saved.position - 6) < 0.5)
        await session.seek(to: 12)
        session.savesPosition = false
        await session.stop()
        #expect(try await demo.title(id: 1).progress(for: file)?.position == saved.position)
    }

    /// Highlights made for one profile never end up in the file of the next one.
    @Test func annotationsStayWithTheirProfile() async throws {
        let service = FakeService(rights: ["play"])
        let model = await connected(service)
        let notes = ReaderAnnotations(titleId: 7, model: model)
        try await model.switchProfile(nora, pin: nil, password: nil)
        notes.save(BookAnnotation(fileId: 1, kind: .highlight, locator: AnnotationLocator(spine: 0, page: nil, start: 1, end: 2), quote: "Q", color: .yellow, chapter: 0))
        #expect(model.loadAnnotations(titleId: 7, of: AnnotationOwner(server: "abc", profile: 3))?.annotations.count == 1)
        #expect(model.annotationOwner?.profile == 4)
        #expect(model.loadAnnotations(titleId: 7, of: model.annotationOwner)?.annotations.isEmpty == true)
    }

    /// Apple TV (D109): Nora listens, then Daniel's account takes over.
    @Test(arguments: [true, false])
    func theNextAccountGetsNoPositionOfTheOneBefore(signsOut: Bool) async throws {
        let (model, _, daniel, nora) = await AccountsTests().twoAccounts()
        try await listen(model)
        if signsOut { await model.signOut() } else { await model.activate(try #require(model.otherAccounts.first)) }
        #expect(model.server?.accountName == "Daniel")
        // Whatever still runs in the background comes to its end.
        try await Task.sleep(for: .milliseconds(200))
        #expect(model.audiobook.item == nil)
        #expect(nora.filed == ["5: 5.0"])
        #expect(daniel.filed == [])
    }
}
