import XCTest

/// Pages with long names, every badge and every score (`--ui-test-long-texts`), as a real library
/// has them: nothing reaches beyond the screen at the largest text size (#18, #64), and the
/// entries of a long-press menu run over every kind of button (#66).
final class FeedbackLongTextTests: FeedbackTestCase {
    private struct Words {
        var code: String, region: String, demo: String, movies: String, books: String, activity: String
        var listen: String, resume: String, reading: String
    }

    private let german = Words(code: "de", region: "de_DE", demo: "Demo starten", movies: "Filme", books: "Bücher", activity: "Aktivität",
                               listen: "Hören", resume: "Fortsetzen", reading: "Weiterlesen")
    private let english = Words(code: "en", region: "en_US", demo: "Start Demo", movies: "Movies", books: "Books", activity: "Activity",
                                listen: "Listen", resume: "Resume", reading: "Continue Reading")

    private func open(_ words: Words, largest: Bool) {
        app.terminate()
        app.launchArguments = ["--ui-test-demo", "--ui-test-long-texts", "-AppleLanguages", "(\(words.code))",
                               "-AppleLocale", words.region, "-NoServerBrowse", "YES"]
        if largest { app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"] }
        app.launch()
        let demo = app.buttons[words.demo]
        if demo.waitForExistence(timeout: 10) {
            for _ in 0..<6 where !demo.isHittable { app.swipeUp() }
            demo.tap()
        }
        XCTAssertTrue(app.tabBars.buttons[words.movies].waitForExistence(timeout: 15))
    }

    /// Scrolls through the page; every text and button on the screen lies between its edges.
    private func assertPageFits(_ name: String, pages: Int) {
        let screen = app.windows.firstMatch.frame
        var wide: Set<String> = []
        for page in 0..<pages {
            attach("\(name)-\(page)")
            for query in [app.scrollViews.staticTexts, app.scrollViews.buttons] {
                for element in query.allElementsBoundByIndex where element.exists {
                    let frame = element.frame
                    guard frame.width > 0, frame.intersects(screen) else { continue }
                    if frame.minX < -0.5 || frame.maxX > screen.maxX + 0.5 { wide.insert("\(element.label.prefix(50)) \(frame)") }
                }
            }
            app.swipeUp(velocity: .slow)
        }
        XCTAssertTrue(wide.isEmpty, "\(name): beyond the screen (\(screen.width) pt): " + wide.sorted().joined(separator: " | "))
    }

    /// The library card of a title: neither its Continue tile nor its request, which says "Demo".
    private func card(_ name: String, not excluded: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@ AND NOT (label CONTAINS %@) AND NOT (label CONTAINS 'Demo')", name, excluded)).firstMatch
    }

    private func activity(_ words: Words) {
        open(words, largest: true)
        app.tabBars.buttons[words.activity].tap()
        sleep(2)
        assertPageFits("activity-\(words.code)", pages: 7)
    }

    private func titlePage(_ words: Words) {
        open(words, largest: true)
        app.tabBars.buttons[words.movies].tap()
        let card = card("Sintel", not: words.resume)
        // The grid is lazy: the card is there once the page is scrolled near it.
        for _ in 0..<12 where !card.waitForExistence(timeout: 1) || !card.isHittable { app.swipeUp(velocity: .slow) }
        XCTAssertTrue(card.isHittable)
        attach("movie-cards-\(words.code)")
        card.tap()
        XCTAssertTrue(app.staticTexts["4K"].firstMatch.waitForExistence(timeout: 10), "the facts of the title page")
        assertPageFits("title-\(words.code)", pages: 5)
    }

    private func audiobook(_ words: Words) {
        open(words, largest: true)
        app.tabBars.buttons[words.books].tap()
        let book = card("Die Verwandlung", not: words.reading)
        XCTAssertTrue(book.waitForExistence(timeout: 10))
        for _ in 0..<10 where !book.isHittable { app.swipeUp(velocity: .slow) }
        book.tap()
        let listen = app.buttons[words.listen].firstMatch
        for _ in 0..<10 where !listen.isHittable { app.swipeUp(velocity: .slow) }
        listen.tap()
        XCTAssertTrue(app.sliders.firstMatch.waitForExistence(timeout: 10))
        assertPageFits("audiobook-\(words.code)", pages: 3)
    }

    func testActivityFitsInGerman() { activity(german) }
    func testActivityFitsInEnglish() { activity(english) }
    func testTitlePageFitsInGerman() { titlePage(german) }
    func testTitlePageFitsInEnglish() { titlePage(english) }
    func testAudiobookPlayerFitsInGerman() { audiobook(german) }
    func testAudiobookPlayerFitsInEnglish() { audiobook(english) }

    /// The name of a Continue tile is whole at the largest text size: the tile grows with it (#18).
    func testContinueTileShowsTheWholeName() {
        open(german, largest: true)
        let tile = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel' AND label CONTAINS '0:07'")).firstMatch
        XCTAssertTrue(tile.waitForExistence(timeout: 10))
        attach("continue-long-name")
        let height = tile.frame.height
        let book = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Die Verwandlung' AND label CONTAINS 'Weiterlesen'")).firstMatch
        print("continue tile \(tile.frame.size) book \(book.frame.size)")
        app.swipeUp(velocity: .slow)
        attach("continue-long-name-rest")
        // Two lines of the name and two of the time end below 450 pt; the whole name needs more.
        XCTAssertGreaterThan(height, 500)
        XCTAssertLessThan(book.frame.minX, tile.frame.minX, "the shorter tile comes first")
        let shelf = app.scrollViews.containing(NSPredicate(format: "label BEGINSWITH 'Sintel' AND label CONTAINS '0:07'"))
            .allElementsBoundByIndex.map(\.frame).min { $0.height < $1.height }
        print("continue shelf \(shelf ?? .zero) tile \(tile.frame)")
        XCTAssertLessThanOrEqual(tile.frame.maxY, (shelf?.maxY ?? 0) + 1, "the shelf cuts the taller tile")
        XCTAssertGreaterThanOrEqual(book.frame.width, 250, "text column wider than the cover")
    }

    /// A Continue tile is one element of the accessibility tree that names title, position and
    /// action, each once; nothing inside it speaks a second time (#18).
    func testContinueTilesReadEachPartOnce() {
        open(german, largest: false)
        let video = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel' AND label CONTAINS 'Fortsetzen'"))
        let book = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Die Verwandlung' AND label CONTAINS 'Weiterlesen'"))
        XCTAssertTrue(video.firstMatch.waitForExistence(timeout: 10))
        XCTAssertTrue(book.firstMatch.waitForExistence(timeout: 10))
        XCTAssertEqual(video.count, 1, app.debugDescription)
        XCTAssertEqual(book.count, 1, app.debugDescription)
        for (tile, once) in [(video.firstMatch, ["Sintel", "Fortsetzen", "0:07"]),
                             (book.firstMatch, ["Die Verwandlung", "Prozent geschafft", "Weiterlesen"])] {
            for part in once {
                XCTAssertEqual(tile.label.components(separatedBy: part).count, 2, "\(part) once in \(tile.label)")
            }
            XCTAssertEqual(tile.descendants(matching: .staticText).count, 0, "no second text in \(tile.label)")
            XCTAssertEqual(tile.descendants(matching: .progressIndicator).count, 0, "the bar is not read on its own")
            print("continue tile reads: \(tile.label)")
        }
    }

    /// The name on a library card is whole at the largest text size, next to a shorter card (#18).
    func testLibraryCardShowsTheWholeName() {
        open(german, largest: true)
        app.tabBars.buttons[german.movies].tap()
        let card = card("Sintel", not: german.resume)
        for _ in 0..<12 where !card.waitForExistence(timeout: 1) || !card.isHittable { app.swipeUp(velocity: .slow) }
        attach("library-card")
        let size = card.frame.size
        print("library card \(size)")
        // Down to the end of the card, above the tab bar.
        let bar = app.tabBars.firstMatch.frame.minY
        for _ in 0..<6 where card.exists && card.frame.maxY > bar { app.swipeUp(velocity: .slow) }
        attach("library-card-rest")
        // On a 402 pt wide iPhone the card that cut the name was 1003 pt high, one line less.
        XCTAssertGreaterThan(size.height, 1030, "the card cuts the name")
    }

    /// A menu entry over the filter chips runs its action (#66).
    /// In portrait at the default text size the menu opens below the tile and covers no chip.
    func testMenuOverChipsLandscape() throws { try menuOverChips(.landscapeLeft, largest: false) }
    func testMenuOverChipsPortraitLargest() throws { try menuOverChips(.portrait, largest: true) }

    private func menuOverChips(_ orientation: UIDeviceOrientation, largest: Bool) throws {
        open(german, largest: largest)
        app.tabBars.buttons[german.movies].tap()
        addTeardownBlock { @MainActor in XCUIDevice.shared.orientation = .portrait }
        XCUIDevice.shared.orientation = orientation
        sleep(2)
        let tile = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel' AND label CONTAINS 'Fortsetzen'")).firstMatch
        XCTAssertTrue(tile.waitForExistence(timeout: 10))
        // The selected chip has no glass, so only the others count.
        let chips = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Zielgruppe' OR label BEGINSWITH 'Genre'"))
            .allElementsBoundByIndex.filter { !$0.isSelected }.map(\.frame)
        XCTAssertFalse(chips.isEmpty, app.debugDescription)
        tile.press(forDuration: 1.2)
        let entries = ["Fortsetzen", "Titel öffnen"].map { app.buttons[$0].firstMatch }
        XCTAssertTrue(entries[0].waitForExistence(timeout: 5))
        attach("menu-over-chips-\(orientation.rawValue)-\(largest)")
        print("chips \(chips.prefix(3)) tile \(tile.frame) entries \(entries.map(\.frame))")
        let overlaps = entries.flatMap { entry in chips.map { (entry, $0.intersection(entry.frame)) } }
            .filter { !$0.1.isNull && $0.1.width > 40 && $0.1.height > 12 }
        let (entry, overlap) = try XCTUnwrap(overlaps.max { $0.1.width * $0.1.height < $1.1.width * $1.1.height }, "no entry lies over a chip")
        print("chips tap \(entry.label) at \(overlap)")
        let resumes = entry.label == "Fortsetzen"
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: overlap.midX, dy: overlap.midY)).tap()
        if resumes {
            XCTAssertTrue(app.otherElements["symaira.player"].waitForExistence(timeout: 10), "the player opened")
        } else {
            XCTAssertTrue(app.staticTexts["4K"].firstMatch.waitForExistence(timeout: 10), "the title page opened")
        }
    }
}
