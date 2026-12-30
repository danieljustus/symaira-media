import Foundation
@testable import SymmediaKit
import Testing
@testable import VideoPlayback

/// The server goes by what a device says it plays. When that turns out wrong, the film shall start
/// all the same.
@Suite("A stream the device does not play after all")
@MainActor
struct PlaybackFallbackTests {
    let device = DeviceCapabilities(containers: ["mp4"], video: ["hevc"], audio: ["aac", "eac3", "flac"], hls: true, hdr: true)

    /// Decisions of the given modes for a broken file, the last one for a film if it shall play.
    private func service(_ modes: [String], lastPlays: Bool, broken: URL) async throws -> (FakeService, MediaFile) {
        let demo = DemoService()
        let file = try #require(try await demo.title(id: 1).files.first)
        let plays = try await demo.startPlayback(fileId: file.id, capabilities: device, audioLanguage: nil)
        try Data("no film".utf8).write(to: broken)
        let service = FakeService(rights: ["play"])
        service.decisions = modes.enumerated().map { i, mode in
            var decision = plays
            decision.playback = "\(i)"
            decision.mode = mode
            if !lastPlays || i < modes.count - 1 { decision.url = broken.absoluteString }
            return decision
        }
        return (service, file)
    }

    @Test func asksForLessUntilItPlays() async throws {
        let broken = FileManager.default.temporaryDirectory.appending(path: "broken-\(UUID().uuidString).mp4")
        defer { try? FileManager.default.removeItem(at: broken) }
        let modes = ["audio_transcode", "audio_transcode", "video_transcode"]
        let (service, file) = try await service(modes, lastPlays: true, broken: broken)
        let session = PlaybackSession(service: service, file: file, preferredLanguages: [], capabilities: device)
        await session.prepare()
        #expect(session.state == .ready, "\(session.state)")
        #expect(session.decision?.playback == "2")
        #expect(service.asked.map { $0.audio.contains("flac") } == [true, false, false])
        #expect(service.asked.map(\.hdr) == [true, true, false])
        // Each try gives its place on the server back before the next one.
        #expect(service.calls == ["playback", "stop", "playback", "stop", "playback"])
        await session.stop()
    }

    @Test func aBrokenFilmEndsWithItsReason() async throws {
        let broken = FileManager.default.temporaryDirectory.appending(path: "broken-\(UUID().uuidString).mp4")
        defer { try? FileManager.default.removeItem(at: broken) }
        let (service, file) = try await service(["remux", "remux"], lastPlays: false, broken: broken)
        let session = PlaybackSession(service: service, file: file, preferredLanguages: [], capabilities: device)
        await session.prepare()
        guard case .failed("playback_failed", let message) = session.state else {
            Issue.record("\(session.state)")
            return
        }
        #expect(message.contains("AVFoundationErrorDomain"))
        #expect(service.calls == ["playback", "stop", "playback", "stop"])
    }

    /// Whoever closes the player while it loads starts nothing anymore.
    @Test func aClosedPlayerAsksForNothing() async throws {
        let broken = FileManager.default.temporaryDirectory.appending(path: "broken-\(UUID().uuidString).mp4")
        defer { try? FileManager.default.removeItem(at: broken) }
        let (service, file) = try await service(["remux", "remux"], lastPlays: false, broken: broken)
        let session = PlaybackSession(service: service, file: file, preferredLanguages: [], capabilities: device)
        let loading = Task { await session.prepare() }
        // On the same actor: closes it as soon as the player waits for its film.
        for _ in 0..<1_000_000 where session.player == nil { await Task.yield() }
        await session.stop()
        await loading.value
        #expect(service.calls.filter { $0 == "playback" }.count == 1)
        #expect(service.calls.contains("stop"))
        #expect(session.state == .idle)
    }

    /// Closed while the server still thinks: its answer goes back, and nothing plays in a window
    /// that is gone.
    @Test func closedWhileTheServerAnswers() async throws {
        let broken = FileManager.default.temporaryDirectory.appending(path: "broken-\(UUID().uuidString).mp4")
        defer { try? FileManager.default.removeItem(at: broken) }
        let (service, file) = try await service(["remux"], lastPlays: true, broken: broken)
        let session = PlaybackSession(service: service, file: file, preferredLanguages: [], capabilities: device)
        service.beforePlayback = { await session.stop() }
        await session.prepare()
        #expect(session.state == .idle)
        #expect(session.player == nil)
        #expect(service.calls == ["playback", "stop"])
        // The same session can be opened again.
        service.beforePlayback = nil
        service.decisions = [try #require(try await DemoService().startPlayback(fileId: file.id, capabilities: device, audioLanguage: nil))]
        await session.prepare()
        #expect(session.state == .ready)
        await session.stop()
    }
}
