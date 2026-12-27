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

    /// Watched further on the Apple TV: the download goes on from there, also without the server.
    /// What is reached here is newer, also while the server is just being asked, and closing a
    /// player that never got to play is no place.
    @Test func aDownloadGoesOnWhereAnotherDeviceStopped() async throws {
        let service = FakeService(rights: ["play"])
        let now = Int(Date().timeIntervalSince1970)
        service.watching = [
            ContinueItem(fileId: 10, position: 60, duration: 100, watched: false, updatedAt: now - 60, titleId: 1, title: "Sintel", kind: .movie),
            ContinueItem(fileId: 11, position: 30, duration: 100, watched: false, updatedAt: now - 60, titleId: 2, title: "Not here", kind: .movie),
        ]
        let model = model(service, folder: try folder())
        await model.start()
        #expect(model.downloads.resume(fileId: 10, server: nil) == 60)
        #expect(model.downloads.catalog.watch.map(\.fileId) == [10])
        service.beforeContinue = { await model.reportWatch(fileId: 10, position: 70, duration: 100) }
        await model.refresh()
        #expect(model.downloads.resume(fileId: 10, server: nil) == 70)
        await model.reportWatch(fileId: 10, position: 0, duration: 100)
        #expect(model.downloads.resume(fileId: 10, server: nil) == 70)
    }

    /// "Continue" lists the last places only: a download starts with what the server knows about
    /// its title, however long ago that was.
    @Test func aDownloadBeginsWithThePlacesOfItsTitle() async throws {
        let service = FakeService(rights: ["play"])
        let model = model(service, folder: try folder())
        await model.start()
        let longAgo = Int(Date().timeIntervalSince1970) - 90 * 86_400
        let file = MediaFile(id: 12, container: "mp4", duration: 100, streams: [])
        var film = TitleDetail(title: Title(id: 3, kind: .movie, name: "Cosmos Laundromat", fileCount: 1), episodes: [], files: [file], progress: [])
        let page = film
        film.progress = [WatchProgress(fileId: 12, position: 40, duration: 100, watched: false, updatedAt: longAgo)]
        service.details[3] = film
        await model.downloads.download(file: file, detail: page, service: service, languages: [])
        #expect(model.downloads.resume(fileId: 12, server: nil) == 40)

        service.reading = Reading(progress: [
            BookProgress(format: .ebook, fileId: 50, locator: ReadingLocator(spine: 7), chapter: 7, fraction: 0.7, finished: false, updatedAt: longAgo),
        ], offers: [])
        await model.downloads.download(format: WorkFormat(format: .ebook, files: [50], chapters: []), detail: page, service: service)
        #expect(model.downloads.reading(titleId: 3, server: nil)?.progress(for: .ebook)?.locator.spine == 7)
    }

    /// The server answers late or not at all: a place counts from when somebody was there, or it
    /// would beat what another device reached meanwhile.
    @Test func aPlaceCountsFromWhenSomebodyWasThere() async throws {
        let service = FakeService(rights: ["play"])
        let model = model(service, folder: try folder())
        await model.start()
        service.failure = .transport("offline")
        var givenUp = Date.distantFuture
        service.beforeFiling = {
            try? await Task.sleep(for: .milliseconds(50))
            givenUp = Date()
        }
        await model.reportWatch(fileId: 10, position: 42, duration: 100)
        #expect(try #require(model.downloads.catalog.pendingWatch(profile: 3).first).at < givenUp)
        await model.saveReading(titleId: 5, fileId: 50, format: .ebook, locator: ReadingLocator(spine: 1), chapter: 1, fraction: 0.1, finished: false)
        #expect(try #require(model.downloads.catalog.pendingReading(profile: 3).first).at < givenUp)
    }

    /// A page read without the server, in a book that is not downloaded either, reaches it later;
    /// a film the server no longer has does not hold it up.
    @Test func nothingReadOfflineIsLost() async throws {
        let service = FakeService(rights: ["play"])
        let model = model(service, folder: try folder())
        await model.start()
        service.failure = .transport("offline")
        await #expect(throws: APIError.self, "nobody knows the place") { _ = try await model.readingState(titleId: 5) }
        await model.reportWatch(fileId: 10, position: 42, duration: 100)
        let kept = await model.saveReading(titleId: 5, fileId: 50, format: .audiobook, locator: ReadingLocator(position: 600), chapter: nil,
                                           fraction: 0.3, finished: false)
        #expect(kept)
        #expect(try await model.readingState(titleId: 5)?.progress(for: .audiobook)?.locator.position == 600)
        service.failure = nil
        service.gone = [10]
        await model.refresh()
        #expect(service.filed == ["3: 600.0"])
        #expect(model.downloads.catalog.pendingWatch(profile: 3).isEmpty && model.downloads.catalog.pendingReading(profile: 3).isEmpty)
    }

    /// Cancelled while the server prepares the film: nothing is fetched, and the server is told.
    @Test func cancellingEarlyLeavesNothingBehind() async throws {
        let service = FakeService(rights: ["play"])
        let model = model(service, folder: try folder())
        await model.start()
        let file = MediaFile(id: 12, container: "mp4", duration: 100, streams: [])
        let film = TitleDetail(title: Title(id: 3, kind: .movie, name: "Cosmos Laundromat", fileCount: 1), episodes: [], files: [file], progress: [])
        service.decision = PlaybackDecision(playback: "p1", mode: "direct", reason: "", url: "/x", duration: 100, audioTracks: [], remote: false)
        service.beforePlayback = { model.downloads.cancel(OfflineItem.videoId(fileId: 12, profile: 3)) }
        await model.downloads.download(file: file, detail: film, service: service, languages: [])
        #expect(service.calls.suffix(2) == ["playback", "stop"])
        #expect(model.downloads.items.map(\.titleName) == ["Sintel"])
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
