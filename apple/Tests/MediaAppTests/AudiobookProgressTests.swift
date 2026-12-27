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

    /// The bundled audiobook, and a reading state at `seconds`.
    private func book() async throws -> (DemoService, WorkFormat) {
        let service = DemoService()
        let detail = try await service.title(id: DemoCatalog.Book.id)
        return (service, try #require(detail.formats?.first { $0.format == .audiobook }))
    }

    private func stopped(at seconds: Double) -> Reading {
        Reading(progress: [BookProgress(format: .audiobook, fileId: nil, locator: ReadingLocator(position: seconds), chapter: nil,
                                        fraction: 0.1, finished: false, updatedAt: 1)], offers: [])
    }

    /// The place could not be asked for: from the beginning it would be overwritten within
    /// seconds, so nothing plays until it is known. A download plays all the same.
    @Test func anUnknownPlaceIsNotTheBeginning() async throws {
        let (service, format) = try await book()
        let known = try await service.reading(titleId: DemoCatalog.Book.id).progress
        let player = AudiobookPlayer()
        player.loadReading = { _ in throw APIError.transport("down") }
        await player.open(service: service, titleId: DemoCatalog.Book.id, title: "", authors: [], format: format, from: nil, play: true)
        #expect(player.failure != nil && !player.isPlaying)
        await player.save()
        #expect(try await service.reading(titleId: DemoCatalog.Book.id).progress == known)

        let place = stopped(at: 5)
        player.loadReading = { _ in place }
        await player.open(service: service, titleId: DemoCatalog.Book.id, title: "", authors: [], format: format, from: nil, play: false)
        #expect(player.failure == nil && player.position == 5)
        await player.stop()

        let file = try service.serverURL(path: try await service.openBook(fileId: format.files[0]).url)
        player.localFile = { _ in file }
        player.loadReading = { _ in throw APIError.transport("down") }
        await player.open(service: service, titleId: DemoCatalog.Book.id, title: "", authors: [], format: format, from: nil, play: false)
        #expect(player.failure == nil && player.position == 0)
        await player.stop()
    }

    /// Two audiobooks opened one after the other on a slow connection: the second one plays, at
    /// its own place.
    @Test func theOneOpenedLastPlays() async throws {
        let (service, format) = try await book()
        let player = AudiobookPlayer()
        let places = [1: stopped(at: 90), 2: stopped(at: 5)]
        player.loadReading = { title in
            if title == 1 { try? await Task.sleep(for: .milliseconds(80)) }
            return places[title]
        }
        let first = Task { await player.open(service: service, titleId: 1, title: "A", authors: [], format: format, from: nil, play: false) }
        try await Task.sleep(for: .milliseconds(20))
        await player.open(service: service, titleId: 2, title: "B", authors: [], format: format, from: nil, play: false)
        await first.value
        #expect(player.item?.title == "B" && player.position == 5)
        await player.stop()
    }

    /// "At the end of the chapter" goes with a chapter picked by hand instead of jumping back.
    @Test func theSleepTimerFollowsThePickedChapter() async throws {
        let (service, whole) = try await book()
        let format = WorkFormat(format: .audiobook, files: whole.files, chapters: (0..<3).map {
            FormatChapter(title: "\($0)", fileId: whole.files[0], start: Double($0) * 3, offset: Double($0) * 3)
        })
        let player = AudiobookPlayer()
        await player.open(service: service, titleId: DemoCatalog.Book.id, title: "", authors: [], format: format, from: 1, play: false)
        player.setSleepAtChapterEnd()
        #expect(player.sleep == .endOfChapter(0))
        await player.play(chapter: 2)
        #expect(player.sleep == .endOfChapter(2))
        await player.stop()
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
