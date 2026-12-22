import Foundation
@testable import SymmediaKit
import Testing

/// Sort orders and filters of the search (#61).
@Suite struct SearchOptionsTests {
    private func text(_ items: [URLQueryItem]) -> String {
        items.map { "\($0.name)=\($0.value ?? "")" }.joined(separator: "&")
    }

    @Test func parametersOfBothSearches() {
        var options = SearchOptions()
        #expect(options.libraryQuery.isEmpty && options.discoverQuery(kind: .book).isEmpty)
        options.sort = .name
        options.yearFrom = 1990
        options.yearTo = 1999
        options.language = "de"
        options.onlyNew = true
        options.match = .author
        #expect(text(options.libraryQuery) == "sort=name&year_from=1990&year_to=1999")
        #expect(text(options.discoverQuery(kind: .book))
            == "sort=title&year_from=1990&year_to=1999&language=de&status=new&match=author")
        // The server refuses `match` for films.
        #expect(!text(options.discoverQuery(kind: .movie)).contains("match"))
        // An order only the other search has counts as the default.
        options.sort = .added
        #expect(!text(options.discoverQuery(kind: .movie)).contains("sort"))
        options.sort = .popularity
        #expect(!text(options.libraryQuery).contains("sort"))
    }

    @Test func changingTheScopeDropsWhatItDoesNotHave() {
        var options = SearchOptions()
        options.sort = .popularity
        options.yearFrom = 2020
        options.language = "ja"
        options.onlyNew = true
        options.match = .title
        #expect(options.adapted(to: .alsoNew, books: true) == options)
        #expect(options.adapted(to: .alsoNew, books: false).match == .any)
        var years = SearchOptions()
        years.yearFrom = 2020
        #expect(options.adapted(to: .library, books: true) == years)
        #expect(years.isActive && years.filters)
        years.yearFrom = nil
        years.sort = .newest
        #expect(years.isActive && !years.filters, "an order hides nothing")
        #expect(!SearchOptions().isActive)
    }

    @Test func requestsCarryThemAndTheAnswerNamesWhatIsMissing() async throws {
        let session = StubProtocol.session("search-options") { request in
            request.url?.path == "/api/v1/titles"
                ? (200, Data(#"{"titles":[]}"#.utf8))
                : (200, Data(#"{"results":[],"left_out_unknown":3}"#.utf8))
        }
        let server = try #require(URL(string: "http://192.0.2.10:8484"))
        let service = LiveMediaService(client: APIClient(base: server, token: "t", session: session))
        var options = SearchOptions()
        options.sort = .newest
        options.language = "fr"
        _ = try await service.titles(query: "Harbor", kind: nil, options: options)
        let found = try await service.discover(query: "Harbor", kind: .movie, options: options)
        #expect(found.leftOutUnknown == 3)
        #expect(StubProtocol.requests("search-options").compactMap { $0.url?.query() }
            == ["q=Harbor&sort=newest", "q=Harbor&kind=movie&sort=newest&language=fr"])
    }

    @Test func theDemoFollowsTheSameRules() async throws {
        let demo = DemoService()
        #expect(try await demo.me().searchFilters == true)
        var options = SearchOptions()
        options.sort = .newest
        let years = try await demo.titles(query: nil, kind: .movie, options: options).compactMap(\.year)
        #expect(years == years.sorted(by: >) && years.count > 1)
        options.yearFrom = 2010
        #expect(try await demo.titles(query: nil, kind: .movie, options: options).allSatisfy { ($0.year ?? 0) >= 2010 })
        options = SearchOptions()
        options.onlyNew = true
        let new = try await demo.discover(query: "", kind: nil, options: options).hits
        #expect(!new.isEmpty && new.allSatisfy { $0.status == nil })
        options.language = "en"
        let unknown = try await demo.discover(query: "", kind: nil, options: options)
        #expect(unknown.hits.isEmpty && unknown.leftOutUnknown == new.count)
    }
}
