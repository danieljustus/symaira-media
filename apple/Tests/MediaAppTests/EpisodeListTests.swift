@testable import MediaApp
@testable import SymmediaKit
import Testing

/// Episodes the server lacks sit between the ones it has, in episode order, and a season
/// without any file still shows (TestFlight feedback AGRPDvk3fHUQNeyPoMpAPR8).
@MainActor
struct EpisodeListTests {
    @Test func missingEpisodesJoinTheSeasonInOrder() {
        let episodes = [Episode(id: 1, season: 1, number: 1), Episode(id: 2, season: 1, number: 2),
                        Episode(id: 3, season: 1, number: 3), Episode(id: 4, season: 2, number: 1)]
        // Episode 3 in two versions, episode 1 once; episode 2 and season 2 are missing.
        let files = [MediaFile(id: 30, episodeId: 3, container: "mkv", streams: []),
                     MediaFile(id: 10, episodeId: 1, container: "mkv", streams: []),
                     MediaFile(id: 31, episodeId: 3, container: "mp4", streams: [])]
        let title = Title(id: 1, kind: .series, name: "Serie", fileCount: 3)
        let detail = TitleDetail(title: title, episodes: episodes, files: files, progress: [])
        #expect(EpisodeList.seasons(detail) == [1, 2])
        #expect(EpisodeList.rows(detail, season: 1).map(\.id) == ["file-10", "episode-2", "file-30", "file-31"])
        #expect(EpisodeList.rows(detail, season: 2).map(\.id) == ["episode-4"])
    }
}
