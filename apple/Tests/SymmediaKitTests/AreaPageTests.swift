import Foundation
@testable import SymmediaKit
import Testing

/// Decoding contract for `GET /api/v1/areas/{key}` (D95, issue #76).
@Suite("Area page decoding")
struct AreaPageTests {
    @Test func decodesFullAreaPageResponse() throws {
        let json = """
        {
          "area": "movies",
          "audience": { "kids_max_age": 6, "family_max_age": 12 },
          "genres": [
            { "name": "Drama", "count": 12 },
            { "name": "Komödie", "count": 4 }
          ],
          "titles": [
            { "id": 7, "kind": "movie", "name": "Drama Klein", "original_name": null, "year": 2020, "file_count": 1, "added_at": 100 }
          ],
          "for_you": [
            {
              "title_id": 8, "name": "Drama Zwei", "kind": "movie", "year": 2021,
              "poster": "/api/v1/titles/8/artwork/poster?v=1", "poster_aspect": 0.667,
              "reason": { "code": "history", "value": 3, "genre": "Drama" }
            }
          ],
          "popular": [
            {
              "title_id": 9, "name": "Beliebt", "kind": "movie", "year": 2022,
              "reason": { "code": "popular", "value": 5 }
            }
          ],
          "truncated": false
        }
        """
        let page = try APIClient.decoder.decode(AreaPage.self, from: Data(json.utf8))
        #expect(page.area == "movies")
        #expect(page.audience.kidsMaxAge == 6)
        #expect(page.audience.familyMaxAge == 12)
        #expect(page.genres == [GenreCount(name: "Drama", count: 12), GenreCount(name: "Komödie", count: 4)])
        #expect(page.titles.map(\.name) == ["Drama Klein"])
        #expect(page.forYou.count == 1)
        #expect(page.forYou[0].reason.code == "history")
        #expect(page.forYou[0].reason.genre == "Drama")
        #expect(page.popular.count == 1)
        #expect(page.popular[0].reason.code == "popular")
        #expect(page.popular[0].reason.value == 5)
        #expect(!page.truncated)
    }

    @Test func decodesEmptyAreaPageResponse() throws {
        let json = """
        {
          "area": "series",
          "audience": { "kids_max_age": 6 },
          "genres": [],
          "titles": [],
          "for_you": [],
          "popular": [],
          "truncated": true
        }
        """
        let page = try APIClient.decoder.decode(AreaPage.self, from: Data(json.utf8))
        #expect(page.area == "series")
        #expect(page.audience.familyMaxAge == nil)
        #expect(page.genres.isEmpty && page.titles.isEmpty && page.forYou.isEmpty && page.popular.isEmpty)
        #expect(page.truncated)
    }
}
