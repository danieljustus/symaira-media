import XCTest

/// Offline UI checks for dedicated media areas (D95, issue #76): tabs per media kind, audience
/// filter, scoped search with "Also New", and requested items at the bottom of the media page.
final class FeedbackMediaAreasTests: FeedbackTestCase {
    func testMoviesAreaFiltersAndShowsRequestedSection() {
        tab("Filme")
        XCTAssertTrue(app.staticTexts["IN DEINER BIBLIOTHEK"].waitForExistence(timeout: 10))
        let kids = app.buttons["Kinder"].firstMatch
        if kids.waitForExistence(timeout: 5) {
            kids.tap()
            XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Big Buck Bunny,'")).firstMatch.waitForExistence(timeout: 10))
            let all = app.buttons["Alle"].firstMatch
            if all.exists { all.tap() }
        }
        app.navigationBars.buttons["Suche"].tap()
        app.buttons["Auch Neues"].firstMatch.tap()
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.tap()
        field.typeText("Coffee\n")
        let request = app.buttons["Anfragen"].firstMatch
        XCTAssertTrue(request.waitForExistence(timeout: 10))
        request.tap()
        sleep(1)
        app.navigationBars.buttons["Zurück"].tap()
        let requested = app.staticTexts["ANGEFRAGT"]
        for _ in 0..<6 where !requested.exists || !requested.isHittable { app.swipeUp() }
        XCTAssertTrue(requested.waitForExistence(timeout: 10), "requested section at bottom of Movies")
        attach("feedback-media-area-requested")
    }

    /// One books area for e-books and audiobooks (D107): the work with both formats is there, the
    /// format chips narrow the area, and the iPhone tab bar fits without a More tab.
    func testBooksAreaHoldsBothFormatsOnce() {
        if UIDevice.current.userInterfaceIdiom == .phone {
            XCTAssertFalse(app.tabBars.buttons["Mehr"].exists, "five tabs fit the iPhone tab bar")
            XCTAssertFalse(app.tabBars.buttons["Hörbücher"].exists, "no separate audiobooks tab")
        }
        tab("Bücher")
        XCTAssertTrue(app.staticTexts["IN DEINER BIBLIOTHEK"].waitForExistence(timeout: 10))
        let work = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Die Verwandlung,'"))
        XCTAssertTrue(work.firstMatch.waitForExistence(timeout: 10))
        let listen = app.buttons["Format: Hören"]
        XCTAssertTrue(listen.waitForExistence(timeout: 5))
        listen.tap()
        XCTAssertTrue(listen.isSelected)
        XCTAssertTrue(work.firstMatch.waitForExistence(timeout: 10), "the demo work has an audiobook")
        attach("feedback-books-listen")
        app.buttons["Format: alle"].tap()
        XCTAssertTrue(app.buttons["Format: alle"].isSelected)
        attach("feedback-books-all")
    }
}
