@testable import MediaApp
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
