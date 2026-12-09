import AVFoundation
import Foundation
import Testing
@testable import SymmediaKit

/// Downloads for offline use against a real server (`make apple-integration`): the server's HLS
/// stream goes through `AVAssetDownloadURLSession` into a package that plays with no server, and
/// a book file arrives whole and unpacks (R31).
@Suite("Offline against a real server", .enabled(if: ServerState.current != nil), .serialized)
struct OfflineIntegrationTests {
    let state = ServerState.current!

    func service() async throws -> LiveMediaService {
        let stored = try await Pairing.pair(
            server: state.base, method: .password(name: state.owner, password: state.password, totp: nil),
            deviceName: "Offline-Test", platform: "macos"
        )
        return LiveMediaService(server: stored)
    }

    final class Delegate: NSObject, AVAssetDownloadDelegate, @unchecked Sendable {
        var location: URL?
        var finished: CheckedContinuation<Error?, Never>?

        func urlSession(_ session: URLSession, assetDownloadTask: AVAssetDownloadTask, willDownloadTo location: URL) {
            self.location = location
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            finished?.resume(returning: error)
            finished = nil
        }
    }

    @Test func hlsStreamDownloadsAndPlaysWithoutTheServer() async throws {
        let service = try await service()
        let titles = try await service.titles(query: nil, kind: .movie)
        let bunny = try #require(titles.first { $0.name == "Big Buck Bunny" })
        let file = try #require(try await service.title(id: bunny.id).files.first)
        let decision = try await service.startPlayback(fileId: file.id, capabilities: mac, audioLanguage: nil)
        #expect(decision.mode != "direct")
        let delegate = Delegate()
        let configuration = URLSessionConfiguration.background(withIdentifier: "com.symaira.media.tests.\(UUID().uuidString)")
        let session = AVAssetDownloadURLSession(configuration: configuration, assetDownloadDelegate: delegate, delegateQueue: .main)
        let asset = AVURLAsset(url: try service.streamURL(for: decision))
        let task = session.makeAssetDownloadTask(downloadConfiguration: AVAssetDownloadConfiguration(asset: asset, title: bunny.name))
        let error = await withCheckedContinuation { continuation in
            delegate.finished = continuation
            task.resume()
        }
        try await service.stopPlayback(decision.playback)
        #expect(error == nil, "\(String(describing: error))")
        let location = try #require(delegate.location)
        defer { try? FileManager.default.removeItem(at: location) }
        // Offline: the package alone, the server's playback slot already gone.
        let local = AVURLAsset(url: location)
        #expect(local.assetCache?.isPlayableOffline == true)
        let duration = try await local.load(.duration).seconds
        #expect(abs(duration - decision.duration) < 2, "\(duration) vs \(decision.duration)")
        let item = AVPlayerItem(asset: local)
        let player = AVPlayer(playerItem: item)
        for _ in 0..<500 where item.status == .unknown { try await Task.sleep(for: .milliseconds(20)) }
        #expect(item.status == .readyToPlay, "\(String(describing: item.error))")
        player.isMuted = true
        player.play()
        try await Task.sleep(for: .seconds(2))
        #expect(player.currentTime().seconds > 0.5)
        player.pause()
    }

    @Test func bookFileArrivesWholeAndUnpacks() async throws {
        let service = try await service()
        let books = try await service.titles(query: nil, kind: .book)
        let work = try #require(books.first)
        let detail = try await service.title(id: work.id)
        let format = try #require(detail.formats?.first { $0.format == .ebook })
        let opened = try await service.openBook(fileId: try #require(format.files.first))
        let epub = try #require(opened.epub)
        let (temp, response) = try await URLSession.shared.download(from: try service.serverURL(path: opened.url))
        #expect((response as? HTTPURLResponse)?.statusCode == 200)
        let folder = FileManager.default.temporaryDirectory.appending(path: "epub-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: folder) }
        try ZipArchive.extract(temp, to: folder)
        // Every document of the reading order is on disk under the path the reader asks for.
        for item in epub.spine {
            #expect(FileManager.default.fileExists(atPath: folder.appending(path: item.path).path), "\(item.path)")
        }
    }
}
