import Foundation
import Testing
@testable import SymmediaKit

/// The `facts` object of `GET /api/v1/titles/{id}` (shape fixed by the server test
/// `the_title_page_gets_wikidata_facts_once_and_portraits_for_people_only`).
@Suite("Title facts")
struct TitleFactsTests {
    private func detail(facts: String?) throws -> TitleDetail {
        let facts = facts.map { ", \"facts\": \($0)" } ?? ""
        let json = """
        {"title": {"id": 1, "kind": "movie", "name": "Sunshine", "original_name": null, "year": 2007, "file_count": 1},
         "episodes": [], "files": [], "progress": [], "age": null\(facts)}
        """
        return try APIClient.decoder.decode(TitleDetail.self, from: Data(json.utf8))
    }

    @Test func factsDecodeWithSnakeCaseKeys() throws {
        let decoded = try detail(facts: """
        {"genres": ["science fiction"], "scores": [{"source": "rotten_tomatoes", "value": "76%"}],
         "cast": [{"name": "Cillian Murphy", "role": "Capa", "photo": "/api/v1/people/Q1/photo"},
                  {"name": "Rose Byrne", "role": null, "photo": null}],
         "directors": ["Danny Boyle"], "studios": ["DNA Films"], "countries": ["United Kingdom"],
         "trailer": {"youtube_id": "KDiNiQQaUnU", "url": "https://www.youtube.com/watch?v=KDiNiQQaUnU"}}
        """)
        let facts = try #require(decoded.facts)
        #expect(facts.genres == ["science fiction"])
        #expect(facts.scores == [Score(source: "rotten_tomatoes", value: "76%")])
        #expect(facts.cast == [
            CastMember(name: "Cillian Murphy", role: "Capa", photo: "/api/v1/people/Q1/photo"),
            CastMember(name: "Rose Byrne"),
        ])
        #expect(facts.directors == ["Danny Boyle"])
        #expect(facts.studios == ["DNA Films"])
        #expect(facts.countries == ["United Kingdom"])
        #expect(facts.trailer?.youtubeId == "KDiNiQQaUnU")
        #expect(facts.trailer?.url == URL(string: "https://www.youtube.com/watch?v=KDiNiQQaUnU"))
    }

    /// People carry their Wikidata id for the person page (feedback ABcddT7BFrSbirVp6eVVtIs).
    @Test func peopleCarryTheirWikidataIdAndThePersonPageDecodes() throws {
        let facts = try #require(try detail(facts: """
        {"cast": [{"name": "Cillian Murphy", "role": "Capa", "photo": null, "qid": "Q1"}],
         "directors": ["Danny Boyle"], "directed_by": [{"name": "Danny Boyle", "role": null, "photo": null, "qid": "Q2"}]}
        """).facts)
        #expect(facts.cast.first?.qid == "Q1")
        #expect(facts.directedBy == [CastMember(name: "Danny Boyle", qid: "Q2")])
        let page = try APIClient.decoder.decode(PersonTitles.self, from: Data("""
        {"name": "Danny Boyle", "results": [
          {"kind": "movie", "name": "Sunshine", "year": 2007, "wikidata_id": "Q3", "tvmaze_id": null, "title_id": 1,
           "status": "present", "scores": [{"source": "metacritic", "value": "64/100"}]}]}
        """.utf8))
        #expect(page.name == "Danny Boyle" && page.results.first?.titleId == 1)
        #expect(page.results.first?.scores == [Score(source: "metacritic", value: "64/100")])
    }

    /// The reception passage from Wikipedia (feedback AAvoZyzW1eUtS8MLUigxqK0); the server's
    /// `version` is no concern of the app.
    @Test func theReceptionDecodesWithItsArticle() throws {
        let decoded = try detail(facts: """
        {"genres": [], "reception": {"text": "Critics liked it.", "url": "https://en.wikipedia.org/wiki/Sunshine_(2007_film)",
         "language": "en"}, "version": 2}
        """)
        let reception = try #require(decoded.facts?.reception)
        #expect(reception.text == "Critics liked it.")
        #expect(reception.url == URL(string: "https://en.wikipedia.org/wiki/Sunshine_(2007_film)"))
        #expect(reception.language == "en")
        #expect(try detail(facts: "{}").facts?.reception == nil)
    }

    @Test func missingPartsReadEmptyAndOlderServersSendNoFacts() throws {
        let sparse = try #require(try detail(facts: #"{"genres": ["Drama"]}"#).facts)
        #expect(sparse.genres == ["Drama"])
        #expect(sparse.scores.isEmpty && sparse.cast.isEmpty && sparse.directors.isEmpty)
        #expect(sparse.studios.isEmpty && sparse.countries.isEmpty && sparse.trailer == nil)
        #expect(try detail(facts: "{}").facts == TitleFacts())
        #expect(try detail(facts: nil).facts == nil)
    }

    /// Without a trailer in the open data the title page searches YouTube for one (D102).
    @Test func theTrailerSearchKeepsNamesWithSymbolsInOneQuery() throws {
        let url = Trailer.searchURL(name: "Fast & Furious + 7", year: 2015)
        #expect(url.absoluteString == "https://www.youtube.com/results?search_query=Fast%20%26%20Furious%20%2B%207%202015%20Trailer")
        let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems
        #expect(query == [URLQueryItem(name: "search_query", value: "Fast & Furious + 7 2015 Trailer")])
        #expect(Trailer.searchURL(name: "Ö", year: nil).absoluteString.hasSuffix("=%C3%96%20Trailer"))
    }

    @Test func demoFilmsCarryOnlyVerifiableFacts() async throws {
        let demo = DemoService()
        let sintel = try await demo.title(id: 3)
        let facts = try #require(sintel.facts)
        #expect(facts.directors == ["Colin Levy"])
        #expect(facts.cast.isEmpty && facts.trailer == nil)
    }
}
