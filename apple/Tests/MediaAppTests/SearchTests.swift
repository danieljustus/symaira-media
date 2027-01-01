import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing

/// The search page's own rules (#61, #51, #47).
@MainActor @Suite struct SearchTests {
    @Test func fromHomeAnOrderAppliesWithinEachKind() {
        func title(_ id: Int, _ kind: TitleKind) -> TitleSummary {
            TitleSummary(id: id, kind: kind, name: "\(id)", originalName: nil, year: nil, fileCount: 1)
        }
        let found = [title(1, .book), title(2, .movie), title(3, .series), title(4, .movie)]
        let areas: [HomeShelf] = [.movies, .series, .books]
        #expect(MediaSearchPage.byKind(found, sorted: .newest, areas: areas).map(\.id) == [2, 4, 3, 1])
        #expect(MediaSearchPage.byKind(found, sorted: .relevance, areas: areas).map(\.id) == [1, 2, 3, 4])
    }

    @Test func theMenuNamesWhatIsChosen() {
        var options = SearchOptions()
        #expect(SearchOptionsMenu.summary(options) == L("Sort and Filter"))
        options.sort = .oldest
        options.yearFrom = 1990
        options.yearTo = 1999
        options.onlyNew = true
        #expect(SearchOptionsMenu.summary(options) == "\(L("Oldest First")) · 1990 – 1999 · \(L("Only New"))")
        #expect(Set(SearchOptionsMenu.YearSpan.offered.map(\.label)).count == SearchOptionsMenu.YearSpan.offered.count)
        #expect(SearchOptionsMenu.languages.allSatisfy { $0.name != $0.code })
    }

    /// A film requested before stays: no hint that it goes, no button that would fail (#51).
    @Test func aKeptWishOffersNoActions() {
        for state in ["not_found", "failed"] {
            let kept = WatchNowStatus(wantedId: 1, state: state, kept: true)
            let new = WatchNowStatus(wantedId: 1, state: state, kept: false)
            #expect(!WatchNowSection.offersActions(kept) && WatchNowSection.offersActions(new))
            #expect(WatchNowSection.hint(kept) != WatchNowSection.hint(new))
        }
        #expect(!WatchNowSection.offersActions(WatchNowStatus(wantedId: 1, state: "searching", kept: false)))
        // Only other languages were found (#94): named while nothing plays, whether it stays or not.
        let german = SettingsView.languageName("ger") ?? "ger"
        for (state, kept, named) in [("not_found", true, true), ("not_found", false, true), ("loading", true, false)] {
            let status = WatchNowStatus(wantedId: 1, state: state, kept: kept,
                                        nothingFits: NothingFits(rule: "language_missing", missing: ["ger"]))
            #expect(WatchNowSection.line(status).contains(german) == named)
        }
        // Episodes have words of their own, and what was not shown yet cannot be watched.
        for state in ["gone", "searching"] {
            for kept in [true, false] {
                let status = WatchNowStatus(wantedId: 1, state: state, kept: kept)
                #expect(WatchNowSection.hint(status) != WatchNowSection.hint(status, episode: true))
                #expect((WatchNowSection.line(status) == WatchNowSection.line(status, episode: true)) == (state != "gone"))
            }
        }
        var episode = Episode(id: 1, season: 1, number: 2, name: nil, airdate: "2026-12-27")
        #expect(episode.aired(by: "2026-12-27") && !episode.aired(by: "2026-12-26"))
        episode.airdate = nil
        #expect(episode.aired(by: "2026-12-26"))
    }

    @Test func aBookWithoutAnIdIsWishedByName() {
        var hit = DiscoverHit(kind: .book, name: "Übungsbuch", year: 2017, wikidataId: "Q1", tvmazeId: nil, status: nil, titleId: nil)
        hit.authors = ["Erika Muster"]
        #expect(FormatWishButton.Book(hit) == .wikidata("Q1"))
        hit.wikidataId = nil
        #expect(FormatWishButton.Book(hit) == .named("Übungsbuch", authors: ["Erika Muster"]))
    }

    /// #86: a list starts with what the server knows of the profile; an older server says
    /// nothing, and the row is as before.
    @Test func aHitStartsWithTheMarksOfTheProfile() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        func marks(_ json: String) throws -> OwnMarks {
            OwnMarks(try decoder.decode(DiscoverHit.self, from: Data(json.utf8)))
        }
        let older = try marks(#"{"kind":"movie","name":"Arrival","wikidata_id":"Q1"}"#)
        #expect(!older.seen && older.stars == nil && older.ratedTitle == nil && !older.hasStars)

        let seen = try marks(#"{"kind":"movie","name":"Arrival","wikidata_id":"Q1","seen":true,"rating":4.5,"known_title_id":7}"#)
        #expect(seen.seen && seen.stars == 4.5 && seen.ratedTitle == 7)
        let unrated = try marks(#"{"kind":"movie","name":"Arrival","wikidata_id":"Q1","seen":true,"known_title_id":7}"#)
        #expect(unrated.seen && unrated.ratedTitle == 7 && unrated.hasStars)
        let rated = try marks(#"{"kind":"movie","name":"Arrival","wikidata_id":"Q1","seen":false,"rating":3,"known_title_id":8}"#)
        #expect(!rated.seen && rated.ratedTitle == 8)
    }
}
