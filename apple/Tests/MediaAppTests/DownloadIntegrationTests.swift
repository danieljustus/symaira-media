import AVFoundation
import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing
import VideoPlayback

/// `DownloadManager` end to end against a real `symmedia serve` (`make apple-integration`):
/// the background sessions, the relay, the catalog and the EPUB unpacking, then playback from
/// the device. Skipped unless `SYMMEDIA_TEST_STATE` names the server's state file.
enum DownloadTestServer {
    struct State: Decodable {
        var base: URL
        var owner: String
        var password: String
    }

    static let state: State? = {
        guard let path = ProcessInfo.processInfo.environment["SYMMEDIA_TEST_STATE"],
              let data = FileManager.default.contents(atPath: path) else { return nil }
        return try? JSONDecoder().decode(State.self, from: data)
    }()
}

@MainActor
@Suite("Downloads against a real server", .enabled(if: DownloadTestServer.state != nil), .serialized)
struct DownloadIntegrationTests {

    func setUp() async throws -> (DownloadManager, LiveMediaService) {
        let state = try #require(DownloadTestServer.state)
        let stored = try await Pairing.pair(
            server: state.base, method: .password(name: state.owner, password: state.password, totp: nil),
            deviceName: "Download-Test", platform: "macos"
        )
        let service = LiveMediaService(server: stored)
        let manager = DownloadManager(folder: FileManager.default.temporaryDirectory.appending(path: "offline-\(UUID().uuidString)"),
                                      sessionPrefix: "com.symaira.media.tests.\(UUID().uuidString)")
        await manager.activate()
        manager.profileId = try await service.profiles().activeProfileId
        manager.endPlaybackSlot = { try? await service.stopPlayback($0) }
        return (manager, service)
    }

    func waitUntilFinished(_ manager: DownloadManager, _ id: String) async throws -> OfflineItem {
        for _ in 0..<1200 {
            if let item = manager.item(id), item.state != .downloading { return item }
            try await Task.sleep(for: .milliseconds(100))
        }
        Issue.record("download did not finish")
        return try #require(manager.item(id))
    }

    /// The system names a stream's place while its task is made, sometimes before the task says
    /// whose it is; the download then failed with "could not be saved" now and then.
    @Test func thePlaceOfAStreamMayComeBeforeItsName() throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: "relay-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: folder) }
        var relay = DownloadRelay(owner: DownloadManager(), folder: folder)
        let configuration = URLSessionConfiguration.background(withIdentifier: "com.symaira.media.tests.\(UUID().uuidString)")
        let session = AVAssetDownloadURLSession(configuration: configuration, assetDownloadDelegate: nil, delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        let asset = AVURLAsset(url: try #require(URL(string: "http://127.0.0.1:9/film.m3u8")))
        let task = session.makeAssetDownloadTask(downloadConfiguration: AVAssetDownloadConfiguration(asset: asset, title: "Film"))
        let place = URL(filePath: "/tmp/film.movpkg")
        relay.urlSession(session, assetDownloadTask: task, willDownloadTo: place)
        let tag = DownloadTag(item: "video:1:3", file: 3, ext: "movpkg")
        task.taskDescription = tag.description
        // The app was quit while it loaded: the system does not name the place again (#93).
        relay = DownloadRelay(owner: DownloadManager(), folder: folder)
        #expect(relay.take(tag, of: task).0?.path == place.path)
        #expect(relay.take(tag, of: task).0 == nil)
        #expect(DownloadRelay(owner: DownloadManager(), folder: folder).take(tag, of: task).0 == nil)
    }

    /// Big Buck Bunny is an MKV (HLS package), Sintel an MP4 (direct file).
    @Test(arguments: [("Big Buck Bunny", "movpkg"), ("Sintel", "mp4")])
    func filmDownloadsAndPlaysFromTheDevice(name: String, ext: String) async throws {
        let (manager, service) = try await setUp()
        let film = try #require(try await service.titles(query: nil, kind: .movie).first { $0.name == name })
        let detail = try await service.title(id: film.id)
        let file = try #require(detail.files.first)
        // Stopped at 0:11 on another device before it is downloaded here.
        try await service.saveProgress(fileId: file.id, position: 11, duration: file.duration)
        await manager.download(file: file, detail: detail, service: service, languages: [])
        let item = try await waitUntilFinished(manager, OfflineItem.videoId(fileId: file.id, profile: manager.profileId))
        #expect(item.state == .done, "\(item.state)")
        #expect(item.bytes > 100_000)
        let url = try #require(manager.localURL(fileId: file.id))
        defer { manager.remove(item.id) }
        #expect(url.pathExtension == ext)
        let asset = AVURLAsset(url: url)
        let playable = try await asset.load(.isPlayable)
        #expect(playable)
        let duration = try await asset.load(.duration).seconds
        #expect(abs(duration - (file.duration ?? 0)) < 2, "\(duration)")
        if ext == "movpkg" {
            #expect(asset.assetCache?.isPlayableOffline == true)
            // Every subtitle track of the package is here: the player stops at one that is not (R12).
            let group = try #require(try await asset.loadMediaSelectionGroup(for: .legible))
            let offline = asset.assetCache?.mediaSelectionOptions(in: group) ?? []
            #expect(offline.map(\.extendedLanguageTag) == ["de", "en"], "the languages of the profile")
            #expect(offline.count == group.options.count)
        }
        // The server's playback slot is free again: a stream limit would not count it.
        #expect(item.playback == nil)

        // It goes on there without the server. Watched here offline, then further on the other
        // device: what arrives late is older, and both know the newer place.
        #expect(manager.resume(fileId: file.id, server: nil) == 11)
        manager.record(watch: file.id, position: 14, duration: file.duration, synced: false)
        try await Task.sleep(for: .seconds(1.1))
        try await service.saveProgress(fileId: file.id, position: 17, duration: file.duration)
        await manager.sync(service: service)
        #expect(try await service.title(id: film.id).progress(for: file)?.position == 17)
        #expect(manager.resume(fileId: file.id, server: nil) == 17)

        // The app's player in local mode: resumes where the device says, reports there.
        var reported: [Double] = []
        let local = PlaybackSession.Local(url: url, resume: 20) { position, _ in reported.append(position) }
        let session = PlaybackSession(service: service, file: file, preferredLanguages: [], capabilities: .current, local: local)
        await session.prepare()
        #expect(session.state == .ready, "\(session.state)")
        #expect(session.decision == nil, "no server decision for a download")
        let position = try #require(session.player?.currentTime().seconds)
        #expect(abs(position - 20) < 0.5, "\(position)")
        await session.stop()
        #expect(reported.last.map { abs($0 - 20) < 0.5 } == true, "\(reported)")
    }

    @Test func bookAndAudiobookArriveForUseWithoutTheServer() async throws {
        let (manager, service) = try await setUp()
        let work = try #require(try await service.titles(query: nil, kind: .book).first)
        let detail = try await service.title(id: work.id)
        let ebook = try #require(detail.formats?.first { $0.format == .ebook })
        await manager.download(format: ebook, detail: detail, service: service)
        let book = try await waitUntilFinished(manager, OfflineItem.bookId(ebook, profile: manager.profileId))
        #expect(book.state == .done, "\(book.state)")
        let ebookFile = try #require(ebook.files.first)
        let folder = try #require(manager.localURL(fileId: ebookFile))
        for document in try #require(book.epub).spine {
            #expect(FileManager.default.fileExists(atPath: folder.appending(path: document.path).path), "\(document.path)")
        }
        if let audio = detail.formats?.first(where: { $0.format == .audiobook }) {
            await manager.download(format: audio, detail: detail, service: service)
            let item = try await waitUntilFinished(manager, OfflineItem.bookId(audio, profile: manager.profileId))
            #expect(item.state == .done, "\(item.state)")
            for fileId in audio.files {
                let url = try #require(manager.localURL(fileId: fileId))
                let playable = try await AVURLAsset(url: url).load(.isPlayable)
                #expect(playable, "\(url.path)")
            }
        }
        manager.removeAll()
        #expect(!FileManager.default.fileExists(atPath: folder.path))
    }
}
