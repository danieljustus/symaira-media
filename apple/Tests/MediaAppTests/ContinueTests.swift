@testable import MediaApp
import SwiftUI
@testable import SymmediaKit
import Testing

/// Continue and the big button of a series lead to the next episode (R11), and only subtitles
/// the player can draw are promised (R12).
@MainActor
struct ContinueTests {
    private func item(position: Double, upNext: Bool?) -> ContinueItem {
        ContinueItem(fileId: 13, position: position, duration: 600, watched: false, updatedAt: 1, titleId: 1, title: "Serie",
                     kind: .series, season: 1, episode: 3, episodeName: "Drei", upNext: upNext)
    }

    @Test func theNextEpisodeSaysSoInsteadOfATime() {
        let next = ContinueEntry.video(item(position: 0, upNext: true))
        #expect(next.caption == "S1E3 · Drei · \(L("Next Episode"))")
        #expect(next.fraction == nil, "no empty progress bar")
        #expect(next.actionLabel == L("Play"))
        let started = ContinueEntry.video(item(position: 300, upNext: nil))
        #expect(started.caption.hasSuffix("5:00"))
        #expect(started.fraction == 0.5)
        #expect(started.actionLabel == L("Resume"))
    }

    /// The tile's one label names each part once, the position of a book too (#18).
    @Test func theTileReadsNamePositionAndActionOnce() {
        let video = ContinueEntry.video(item(position: 300, upNext: nil))
        #expect(video.spoken == "Serie, S1E3 · Drei · \(String(format: L("Resume at %@"), "5:00"))")
        let book = ContinueEntry.book(ContinueBook(
            titleId: 2, title: "Die Verwandlung", authors: ["Franz Kafka"], format: .audiobook, fileId: 20,
            locator: ReadingLocator(), fraction: 0.4, finished: false, updatedAt: 1))
        let position = String(format: L("%d percent done"), 40)
        #expect(book.spoken == "Die Verwandlung, Franz Kafka, \(position), \(L("Continue Listening"))")
        let anonymous = ContinueEntry.book(ContinueBook(
            titleId: 3, title: "Ohne Autor", authors: [], format: .ebook, fileId: 30,
            locator: ReadingLocator(), fraction: 0.4, finished: false, updatedAt: 1))
        #expect(anonymous.spoken == "Ohne Autor, \(position), \(L("Continue Reading"))")
    }

    /// At accessibility sizes the tile grows until the name is whole, on the Mac too, whose text
    /// does not grow by itself (#18).
    @Test func aLongNameIsWholeAtAccessibilitySizes() throws {
        let entry = ContinueEntry.video(ContinueItem(
            fileId: 1, position: 7, duration: 600, watched: false, updatedAt: 1, titleId: 1,
            title: "Sintel und die außergewöhnlich lange Reise zur Weltraumforschungsgesellschaft am Ende der Milchstraße",
            kind: .movie))
        func height(_ size: DynamicTypeSize) throws -> Int {
            let tile = ContinueTile(entry: entry).environment(AppModel(store: MemoryCredentialStore())).dynamicTypeSize(size)
            return try #require(ImageRenderer(content: tile).cgImage).height
        }
        #expect(try height(.accessibility5) > height(.large) + 10)
    }

    private func series(upNext: Int?, progress: [WatchProgress]) -> TitleDetail {
        TitleDetail(title: Title(id: 1, kind: .series, name: "Serie", fileCount: 3),
                    episodes: (1...3).map { Episode(id: $0, season: 1, number: $0) },
                    files: (1...3).map { MediaFile(id: 10 + $0, episodeId: $0, container: "mkv", streams: []) },
                    progress: progress, upNext: upNext)
    }

    @Test func theSeriesPagePlaysWhatTheServerSaysIsNext() throws {
        let watched = WatchProgress(fileId: 11, position: 600, duration: 600, watched: true, updatedAt: 1)
        let next = series(upNext: 12, progress: [watched])
        let file = try #require(TitlePage.mainFile(next))
        #expect(file.id == 12)
        #expect(TitlePage.playLabel(next, file) == String(format: L("Play %@"), "S1E2"))
        let half = series(upNext: 13, progress: [watched, WatchProgress(fileId: 13, position: 200, duration: 600, watched: false, updatedAt: 2)])
        #expect(TitlePage.playLabel(half, try #require(TitlePage.mainFile(half))) == String(format: L("Resume %@"), "S1E3"))
        // Older servers name none: the started episode, else the first one as before.
        let old = series(upNext: nil, progress: [watched])
        let first = try #require(TitlePage.mainFile(old))
        #expect(first.id == 11)
        #expect(TitlePage.playLabel(old, first) == L("Play Again"))
    }

    @Test func onlySubtitlesThePlayerDrawsArePromised() {
        let stream = { (index: Int, codec: String, language: String) in
            MediaStream(index: index, kind: "subtitle", codec: codec, language: language)
        }
        let file = MediaFile(id: 1, episodeId: nil, container: "mkv",
                             streams: [stream(2, "hdmv_pgs_subtitle", "ger"), stream(3, "subrip", "eng"), stream(4, "ass", "eng")])
        #expect(TitleFormat.languages(file, kind: "subtitle").count == 1)
    }
}
