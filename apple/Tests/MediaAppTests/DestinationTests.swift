import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing

@Suite("Destinations and media areas")
struct DestinationTests {
    @Test func destinationCasesAndShelfMapping() {
        #expect(AppModel.Destination.allCases.contains(.movies))
        #expect(AppModel.Destination.allCases.contains(.series))
        #expect(AppModel.Destination.allCases.contains(.books))
        #expect(AppModel.Destination.allCases.count == 6, "one books area, no audiobooks destination (D107)")
        #expect(AppModel.Destination.movies.shelf == .movies)
        #expect(AppModel.Destination.series.shelf == .series)
        #expect(AppModel.Destination.books.shelf == .books)
        #expect(AppModel.Destination.home.shelf == nil)
        #expect(AppModel.Destination.activity.shelf == nil)
    }

    @Test func demoAreaFiltersByGenreAndAudience() async throws {
        let demo = DemoService()
        let movies = try await demo.area("movies", genre: nil, audience: nil, format: nil)
        #expect(movies.titles.count == 4)
        #expect(!movies.genres.isEmpty)
        #expect(!movies.popular.isEmpty)

        let kids = try await demo.area("movies", genre: nil, audience: .kids, format: nil)
        #expect(kids.titles.map(\.name) == ["Big Buck Bunny"])

        let sciFi = try await demo.area("movies", genre: "science fiction", audience: nil, format: nil)
        #expect(sciFi.titles.map(\.name) == ["Tears of Steel"])

        let books = try await demo.area("books", genre: nil, audience: nil, format: nil)
        #expect(books.titles.map(\.name) == ["Die Verwandlung"])
        let listen = try await demo.area("books", genre: nil, audience: nil, format: .audiobook)
        #expect(listen.titles.map(\.name) == ["Die Verwandlung"], "the demo work has both formats")
    }
}
