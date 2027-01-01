import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Testing

/// Activity page and discover rows (TestFlight feedback build 15).
@MainActor @Suite struct ActivityTests {
    @Test func librariesOnOneVolumeShareARow() {
        let spaces = [
            LibrarySpace(library: "Filme", kind: "movie", freeBytes: 100, totalBytes: 1000),
            LibrarySpace(library: "NAS", kind: "series", freeBytes: 5, totalBytes: 50),
            LibrarySpace(library: "Serien", kind: "series", freeBytes: 100, totalBytes: 1000),
            LibrarySpace(library: "Fehlt", kind: "book", freeBytes: nil, totalBytes: nil),
            LibrarySpace(library: "Auch fehlt", kind: "book", freeBytes: nil, totalBytes: nil),
        ]
        #expect(Format.volumes(spaces).map(\.names) == ["Filme, Serien", "NAS", "Fehlt", "Auch fehlt"])
        // With the volume the free space may differ by a few bytes between two reads.
        let measured = [
            LibrarySpace(library: "Bücher", kind: "book", freeBytes: 101, totalBytes: 1000, volume: 7),
            LibrarySpace(library: "Filme", kind: "movie", freeBytes: 100, totalBytes: 1000, volume: 7),
            LibrarySpace(library: "NAS", kind: "series", freeBytes: 100, totalBytes: 1000, volume: 9),
        ]
        #expect(Format.volumes(measured).map(\.names) == ["Bücher, Filme", "NAS"])
    }

    @Test func requestStageFollowsTheWish() {
        let title = WishTitle(kind: .movie, name: "A", year: 2020, wikidataId: "Q1", tvmazeId: nil, imdbId: nil)
        var request = WishRequest(id: 1, state: "proposed", title: title, note: "", requestedBy: nil, viaAgent: false, createdAt: 0, decidedBy: nil, decidedAt: nil)
        #expect(Format.requestStage(request).text == Format.requestState("proposed").text)
        #expect(Format.requestExplanation(request) != nil, "waits for approval")
        request.state = "executed"
        request.wantedState = "monitored"
        #expect(Format.requestStage(request).text == L("Searching"), "accepted, searching")
        #expect(Format.requestExplanation(request) != nil, "says the download follows")
        // The title is out there, only not in the required language (#94); other rules stay with the web.
        let looking = Format.requestExplanation(request)
        request.nothingFits = NothingFits(rule: "size_too_large")
        #expect(Format.requestExplanation(request) == looking)
        request.nothingFits = NothingFits(rule: "language_missing", missing: ["ger"])
        let german = SettingsView.languageName("ger") ?? "ger"
        #expect(Format.requestExplanation(request) == String(format: L("Only found in other languages so far, missing: %@. The server keeps looking."), german))
        request.nothingFits = nil
        // Made only to watch the film now (#52); kept, it reads like any other wish.
        let lasting = Format.requestExplanation(request)
        request.watchNow = true
        #expect(Format.requestExplanation(request) == L("Only to watch: the film is removed after a day unless you keep it."))
        request.watchNow = false
        #expect(Format.requestExplanation(request) == lasting)
        // TestFlight feedback AOkjUBttLV6l1Jr8KGlAmLI: shadow mode is named and explained.
        request.downloadState = "shadow"
        #expect(Format.inShadowMode(request))
        #expect(Format.requestStage(request).text == L("Searching, not Downloading"))
        #expect(Format.requestStage(request).tone == .warning)
        #expect(Format.requestExplanation(request) == L("The server searches but downloads nothing: shadow mode is on."))
        request.downloadState = nil
        request.wantedState = "downloading"
        #expect(Format.requestExplanation(request) == nil, "the progress says enough")
        // TestFlight feedback ANf5IXZJo2SGtXLhXHL3gIU: a queued download says what it waits for.
        request.downloadState = "queued"
        #expect(Format.requestStage(request).text == L("Queued"))
        #expect(Format.requestExplanation(request) == L("Found and handed to the download; it starts once the downloads ahead of it are done."))
        request.downloadState = nil
        request.progress = 0.42
        #expect(Format.requestStage(request).text.contains("42"))
        request.wantedState = "available"
        #expect(Format.requestStage(request).tone == .positive)
    }

    /// The answer of a real server (`GET /api/v1/activity`, smoke run against the built binary).
    @Test func activityAnswerDecodes() throws {
        let json = #"{"quotas":[{"kind":"movie","count":5,"period_days":7,"used":5,"next_at":1795000000}],"schema_version":1,"storage":[{"free_bytes":61734592512,"kind":"book","library":"Bücher","total_bytes":999995129856,"volume":16777234}]}"#
        let activity = try APIClient.decoder.decode(Activity.self, from: Data(json.utf8))
        #expect(activity.quotas.first?.used == 5)
        #expect(activity.storage.first?.freeBytes == 61_734_592_512)
    }

    @Test func requestsFollowTheShelf() {
        let film = WishRequest(id: 1, state: "executed", title: WishTitle(kind: .movie, name: "A", year: nil, wikidataId: "Q1", tvmazeId: nil, imdbId: nil),
                               note: "", requestedBy: nil, viaAgent: false, createdAt: 0, decidedBy: nil, decidedAt: nil)
        var book = film
        book.title = WishTitle(kind: .book, name: "B", year: nil, wikidataId: "Q2", tvmazeId: nil, imdbId: nil, format: .audiobook)
        #expect(HomeShelf.movies.contains(film) && !HomeShelf.movies.contains(book))
        #expect(HomeShelf.books.contains(book) && !HomeShelf.series.contains(book), "one books area for both formats (D107)")
    }

    /// Covers in lists carry the title's scores; VoiceOver reads them with the source's name
    /// (TestFlight feedback APJBQ8xoiUg4pinZ3N1G4-s).
    @Test func listedTitlesCarryScoresForTheirCovers() throws {
        let title = try APIClient.decoder.decode(TitleSummary.self, from: Data("""
        {"id": 1, "kind": "movie", "name": "Narnia", "original_name": null, "year": 2005, "file_count": 1,
         "scores": [{"source": "rotten_tomatoes", "value": "75%"}, {"source": "imdb", "value": "6.9/10"}]}
        """.utf8))
        #expect(TitleFormat.scoreLabels(title.scores ?? []) == ["Rotten Tomatoes 75%", "IMDb 6.9/10"])
    }

    /// Score marks name the source by monogram, so the number drops its scale (feedback ALDH6x2a).
    @Test func scoreMarksShowTheNumberWithoutItsScale() {
        #expect(TitleFormat.shortScore("72%") == "72%")
        #expect(TitleFormat.shortScore("68/100") == "68")
        #expect(TitleFormat.shortScore("7.5/10") == "7.5")
        #expect(TitleFormat.shortScore("A/B") == "A/B", "anything but a number scale stays")
    }

    @Test func onlyRowsWithSomethingToDoShowBelowTheLibrary() {
        let allShelves = HomeShelf.allCases
        let film = DiscoverHit(kind: .movie, name: "A", year: nil, wikidataId: "Q1", tvmazeId: nil, status: "present", titleId: 4)
        #expect(!DiscoverRow.hasAction(film, shelf: .movies, visibleShelves: allShelves), "films in the library show above")
        var work = DiscoverHit(kind: .book, name: "B", year: nil, wikidataId: "Q2", tvmazeId: nil, status: nil, titleId: 5)
        work.formats = [FormatStatus(format: .ebook, status: "present"), FormatStatus(format: .audiobook, status: nil)]
        #expect(DiscoverRow.hasAction(work, shelf: nil, visibleShelves: allShelves), "the audiobook can still be requested")
        #expect(DiscoverRow.hasAction(work, shelf: .books, visibleShelves: allShelves), "the e-book is here, the audiobook is missing")
        work.formats = [FormatStatus(format: .ebook, status: "present"), FormatStatus(format: .audiobook, status: "present")]
        #expect(!DiscoverRow.hasAction(work, shelf: .books, visibleShelves: allShelves), "both formats are here")
    }

    /// "Also New" from Home asks for every requestable kind, not only films, the server's default
    /// (TestFlight feedback AJRkXoywzZeRuF_bdzd8weU: a series was found on the web only).
    @MainActor @Test func alsoNewFromHomeSearchesEveryRequestableKind() {
        let all = HomeShelf.allCases
        #expect(MediaSearchPage.discoverKinds(shelf: nil, visible: all) { _ in true } == [.movie, .series, .book])
        #expect(MediaSearchPage.discoverKinds(shelf: nil, visible: [.series, .movies]) { $0 != .movies } == [.series])
        #expect(MediaSearchPage.discoverKinds(shelf: .series, visible: all) { _ in true } == [.series])
        #expect(MediaSearchPage.discoverKinds(shelf: .books, visible: all) { _ in true } == [.book])
    }

    /// The history as a timeline: one group per day, the verb follows the kind and the format
    /// (TestFlight feedback build 17).
    @Test func historyGroupsByDayAndNamesWhatWasDone() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try #require(TimeZone(identifier: "Europe/Berlin"))
        let now = try #require(calendar.date(from: DateComponents(year: 2026, month: 11, day: 19, hour: 15)))
        func item(_ id: Int, _ kind: TitleKind, hoursAgo: Double, formats: [String]? = nil, sources: [String] = [HistorySource.local]) -> HistoryItem {
            HistoryItem(titleId: id, name: "T\(id)", kind: kind, year: nil, lastWatchedAt: Int(now.timeIntervalSince1970 - hoursAgo * 3600),
                        views: 1, sources: sources, stars: nil, onWatchlist: false, inLibrary: true, formats: formats)
        }
        let items = [item(1, .movie, hoursAgo: 1), item(2, .book, hoursAgo: 20, formats: ["audiobook"]),
                     item(3, .book, hoursAgo: 2, formats: ["ebook"]), item(4, .movie, hoursAgo: 100, sources: [HistorySource.manual])]
        let days = Format.days(items, now: now, calendar: calendar)
        #expect(days.map { $0.items.map(\.titleId) } == [[1, 3], [2], [4]])
        #expect(days.prefix(2).map(\.label) == [L("TODAY"), L("YESTERDAY")])
        #expect(items.map(Format.finished) == [L("Watched"), L("Heard"), L("Read"), L("Seen Elsewhere")])
    }

    /// Home shelves show the newest titles first.
    @Test func shelvesPutTheNewestFirst() {
        func title(_ id: Int, added: Int?) -> TitleSummary {
            TitleSummary(id: id, kind: .movie, name: "T\(id)", originalName: nil, year: nil, fileCount: 1, addedAt: added)
        }
        let titles = [title(1, added: 10), title(2, added: 30), title(3, added: nil)]
        #expect(HomeShelf.newest(titles).map(\.id) == [2, 1, 3])
        // Wishes that came keep the server's order; a title the page does not show stays away (D120).
        let arrivals = [3, 9, 1].map { Arrival(titleId: $0, arrivedAt: 0) }
        #expect(HomeShelf.arrived(arrivals, in: titles).map(\.id) == [3, 1])
    }

    /// Home shows a title in one row (D127): suggestions leave out what stands above and, with
    /// enough left, what stands below; asking who watches gets everything.
    @Test func suggestionsDoNotRepeatTheOtherRows() {
        let all = (1...20).map { TonightCandidate(titleId: $0, name: "\($0)", kind: .movie, year: 2000, reasons: []) }
        func shown(_ n: Int, asked: Bool = false, above: Set<Int>, below: Set<Int>) -> [Int] {
            TonightSection.shown(Array(all.prefix(n)), asked: asked, above: above, below: below).map(\.titleId)
        }
        #expect(shown(20, above: [1, 2], below: [3, 4]) == Array(5...16))
        #expect(shown(8, above: [1, 2], below: [3, 4]) == Array(3...8), "a small library keeps the rows below")
        #expect(shown(3, above: [1, 2, 3], below: []).isEmpty, "all of them stand above")
        #expect(shown(3, asked: true, above: [1, 2, 3], below: []) == [1, 2, 3])
    }

    @Test func aSuggestionSaysWhatTellsItApart() {
        func why(_ reasons: [TonightReason]) -> String {
            Format.why(TonightCandidate(titleId: 1, name: "Film", kind: .movie, year: 2013, reasons: reasons))
        }
        #expect(why([TonightReason(code: "history", genre: "Actionfilm"), TonightReason(code: "new")]) == "Actionfilm")
        #expect(why([TonightReason(code: "new")]) == Format.kindAndYear(.movie, 2013), "new is every one of them")
        #expect(why([TonightReason(code: "unseen")]) == Format.kindAndYear(.movie, 2013))
    }
}
