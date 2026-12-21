import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing

@MainActor
struct AudiobookProgressTests {
    @Test func firstSecondsOfLongAudiobooksRemainResumable() async throws {
        let service = DemoService()
        let detail = try await service.title(id: DemoCatalog.Book.id)
        var format = try #require(detail.formats?.first { $0.format == .audiobook })
        // Keep the real bundled audio; emulate a long work's duration metadata.
        format.duration = 100_000
        let player = AudiobookPlayer()
        await player.open(service: service, titleId: detail.title.id, title: detail.title.name,
                          authors: [], format: format, from: 1, play: false)
        await player.stop()
        let progress = try #require(try await service.reading(titleId: detail.title.id).progress(for: .audiobook))
        #expect(progress.locator.position == 1)
        #expect(progress.fraction > 0)
        #expect(try await service.continueBooks().contains { $0.format == .audiobook })
    }

    /// A closed audiobook leaves the headphone and lock screen commands to the video player, so
    /// a pause from AirPods ("Pause Media When Falling Asleep") reaches the video.
    @Test func remoteCommandsLeaveWithTheAudiobook() async throws {
        let service = DemoService()
        let detail = try await service.title(id: DemoCatalog.Book.id)
        let format = try #require(detail.formats?.first { $0.format == .audiobook })
        let player = AudiobookPlayer()
        #expect(!player.handlesRemoteCommands)
        await player.open(service: service, titleId: detail.title.id, title: detail.title.name,
                          authors: [], format: format, from: 1, play: false)
        #expect(player.handlesRemoteCommands)
        await player.stop()
        #expect(!player.handlesRemoteCommands)
    }
}
