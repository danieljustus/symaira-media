import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing

/// Downloads to the device (R31): the start without a server, progress kept offline and sent
/// later, and nothing left behind after signing out.
@MainActor
@Suite("Downloads")
struct DownloadTests {
    /// A folder with one finished film download of profile 3 (the fake service's profile).
    func folder(fileId: Int = 10) throws -> URL {
        let folder = FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var catalog = OfflineCatalog()
        catalog.serverId = AppModelTests.server.serverId
        catalog.profileId = 3
        var item = OfflineItem(id: OfflineItem.videoId(fileId: fileId, profile: 3), kind: .video, profileId: 3, titleId: 1,
                               titleName: "Sintel", titleKind: .movie)
        item.file = MediaFile(id: fileId, container: "mp4", duration: 100, streams: [])
        let media = folder.appending(path: "sintel.mp4")
        try Data("not a real film".utf8).write(to: media)
        item.paths = [fileId: media.path]
        item.state = .done
        catalog.upsert(item)
        try JSONEncoder().encode(catalog).write(to: folder.appending(path: "catalog.json"))
        return folder
    }

    func model(_ service: FakeService, folder: URL) -> AppModel {
        AppModel(store: MemoryCredentialStore(AppModelTests.server), makeService: { _ in service }, offlineFolder: folder)
    }

    @Test func tagSurvivesTheTaskDescription() {
        let tag = DownloadTag(item: "video:3:10", file: 10, ext: "movpkg")
        #expect(DownloadTag(tag.description) == tag)
        #expect(DownloadTag("garbage") == nil)
        #expect(DownloadTag(nil) == nil)
    }

    @Test func withoutTheServerTheDownloadsComeFirst() async throws {
        let service = FakeService(rights: ["play"])
        service.failure = .transport("offline")
        let model = model(service, folder: try folder())
        await model.start()
        #expect(model.phase == .connected)
        #expect(!model.reachable)
        #expect(model.destination == .downloads)
        #expect(model.downloads.items.map(\.titleName) == ["Sintel"])
        #expect(model.downloads.localURL(fileId: 10)?.lastPathComponent == "sintel.mp4")
    }

    @Test func progressMadeOfflineReachesTheServerLater() async throws {
        let service = FakeService(rights: ["play"])
        service.failure = .transport("offline")
        let model = model(service, folder: try folder())
        await model.start()
        await model.reportWatch(fileId: 10, position: 42, duration: 100)
        #expect(model.downloads.catalog.pendingWatch(profile: 3).map(\.position) == [42])
        #expect(model.downloads.resume(fileId: 10, server: nil) == 42)
        service.failure = nil
        await model.refreshAccount()
        #expect(service.calls.filter { $0 == "progress" }.count == 2, "the failed try and the sync")
        #expect(model.downloads.catalog.pendingWatch(profile: 3).isEmpty)
    }

    @Test func anotherProfileSeesNoDownloads() async throws {
        let service = FakeService(rights: ["play"])
        let model = model(service, folder: try folder())
        await model.start()
        #expect(model.downloads.items.count == 1)
        model.downloads.profileId = 4
        #expect(model.downloads.items.isEmpty)
        #expect(model.downloads.localURL(fileId: 10) == nil)
    }

    /// "Next Episode" without the server (D96): the next downloaded episode of the series;
    /// specials only follow specials.
    @Test func nextEpisodeAmongTheDownloads() async throws {
        let folder = try folder()
        let url = folder.appending(path: "catalog.json")
        var catalog = try JSONDecoder().decode(OfflineCatalog.self, from: Data(contentsOf: url))
        for (fileId, season, number) in [(21, 1, 1), (23, 1, 3), (20, 0, 1), (22, 0, 2)] {
            var item = OfflineItem(id: OfflineItem.videoId(fileId: fileId, profile: 3), kind: .video, profileId: 3,
                                   titleId: 2, titleName: "Tears of Steel", titleKind: .series)
            item.episode = Episode(id: fileId, season: season, number: number)
            item.file = MediaFile(id: fileId, container: "mp4", duration: 100, streams: [])
            item.paths = [fileId: folder.appending(path: "\(fileId).mp4").path]
            item.state = .done
            catalog.upsert(item)
        }
        try JSONEncoder().encode(catalog).write(to: url)
        let model = model(FakeService(rights: ["play"]), folder: folder)
        await model.start()
        #expect(model.downloads.nextEpisode(after: 21)?.id == 23, "episode 2 is not on the device")
        #expect(model.downloads.nextEpisode(after: 23) == nil)
        #expect(model.downloads.nextEpisode(after: 20)?.id == 22)
        #expect(model.downloads.nextEpisode(after: 10) == nil, "a film")
    }

    @Test func signingOutRemovesTheDownloads() async throws {
        let service = FakeService(rights: ["play"])
        let folder = try folder()
        let model = model(service, folder: folder)
        await model.start()
        await model.signOut()
        #expect(model.downloads.catalog.items.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: folder.appending(path: "sintel.mp4").path))
    }
}
