import XCTest

/// TestFlight feedback build 17: the title page like the Apple TV app, and the long press that
/// always reaches the title.
final class FeedbackTitleTests: FeedbackTestCase {
    func testTitlePageShowsFactsLikeTheTVApp() {
        shelf("Filme")
        // The library tile, not the Continue tile above it: that one plays.
        let film = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,' AND NOT (label CONTAINS 'Fortsetzen')")).firstMatch
        XCTAssertTrue(film.waitForExistence(timeout: 10))
        film.tap()
        XCTAssertTrue(app.buttons["Abspielen"].firstMatch.waitForExistence(timeout: 10))
        // The trailer sits next to Play (D105); the demo names none, so it searches YouTube.
        let trailer = app.buttons["Trailer"].firstMatch
        XCTAssertTrue(trailer.waitForExistence(timeout: 5) && trailer.isHittable, "trailer next to Play")
        attach("feedback-title-top")
        let add = app.buttons["Auf die Merkliste"].firstMatch
        for _ in 0..<4 where !add.isHittable { app.swipeUp() }
        add.tap()
        let listed = app.buttons["Auf der Merkliste"].firstMatch
        XCTAssertTrue(listed.waitForExistence(timeout: 5))
        XCTAssertTrue(listed.isSelected)
        XCTAssertTrue(app.buttons["Abspielen"].firstMatch.exists && trailer.exists)
        attach("feedback-title-listed")
        listed.tap()
        XCTAssertTrue(add.waitForExistence(timeout: 5))
        let information = app.staticTexts["INFORMATIONEN"]
        for _ in 0..<6 where !information.isHittable { app.swipeUp() }
        XCTAssertTrue(information.exists, "information section")
        XCTAssertTrue(app.staticTexts["Colin Levy"].exists, "director from the facts")
        attach("feedback-title-facts")
    }

    func testLongPressOpensTheTitle() {
        let tile = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,'")).firstMatch
        for _ in 0..<6 where !tile.isHittable { app.swipeUp() }
        XCTAssertTrue(tile.waitForExistence(timeout: 10))
        tile.press(forDuration: 1.2)
        let open = app.buttons["Titel öffnen"]
        XCTAssertTrue(open.waitForExistence(timeout: 5))
        attach("feedback-long-press")
        XCTAssertFalse(app.buttons["Von der Festplatte löschen"].exists, "the demo cannot delete")
        open.tap()
        XCTAssertTrue(app.buttons["Abspielen"].firstMatch.waitForExistence(timeout: 10))
    }

    /// "Resume" in the Continue tile's menu starts the player (#28).
    func testLongPressResumesPlayback() {
        let tile = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,' AND label CONTAINS 'Fortsetzen'")).firstMatch
        XCTAssertTrue(tile.waitForExistence(timeout: 10))
        tile.press(forDuration: 1.2)
        let resume = app.buttons["Fortsetzen"]
        XCTAssertTrue(resume.waitForExistence(timeout: 5))
        resume.tap()
        XCTAssertTrue(app.otherElements["symaira.player"].waitForExistence(timeout: 10), "the player opened")
    }
}
