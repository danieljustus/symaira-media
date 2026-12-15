import XCTest

final class FeedbackHomeTests: FeedbackTestCase {
    func testContinueAtLargestTextSize() {
        app.terminate()
        app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        app.launch()
        let demo = app.buttons["Demo starten"]
        if demo.waitForExistence(timeout: 3) { demo.tap() }
        let tile = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,' AND label CONTAINS '0:07'")).firstMatch
        XCTAssertTrue(tile.waitForExistence(timeout: 10))
        XCTAssertTrue(tile.isHittable)
        XCTAssertEqual(tile.label.components(separatedBy: "Fortsetzen").count, 2)
        attach("continue-largest-verify-full-timestamp")
        tile.press(forDuration: 1)
        XCTAssertTrue(app.buttons["Fortsetzen"].waitForExistence(timeout: 5))
    }

    func testCompactHomeAndContinueListening() throws {
        let title = app.staticTexts["Start"].firstMatch
        let heading = app.staticTexts["WEITER"]
        XCTAssertTrue(heading.waitForExistence(timeout: 10))
        attach("feedback-home")
        let gap = heading.frame.minY - title.frame.maxY
        print("Home title-to-shelf gap: \(gap) pt")
        XCTAssertLessThan(gap, 60)
        // E-books and audiobooks share the books area (D107).
        shelf("Bücher")
        let book = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Die Verwandlung,'")).firstMatch
        XCTAssertTrue(book.waitForExistence(timeout: 10))
        book.tap()
        let listen = app.buttons["Hören"]
        for _ in 0..<4 where !listen.isHittable { app.swipeUp() }
        XCTAssertTrue(listen.isHittable)
        listen.tap()
        let forward = app.buttons["Forward 30 Seconds"]
        let forwardDE = app.buttons["30 Sekunden vor"]
        let jump = forwardDE.waitForExistence(timeout: 10) ? forwardDE : forward
        XCTAssertTrue(jump.waitForExistence(timeout: 5))
        jump.tap()
        // The covered mini-player also exposes Pause; target the visible sheet control.
        let pause = try XCTUnwrap(app.buttons.matching(identifier: "Pause").allElementsBoundByIndex.first { $0.isHittable })
        pause.tap()
        XCTAssertTrue(app.buttons["Abspielen"].firstMatch.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Fertig"].isHittable)
        app.buttons["Fertig"].tap()
        XCTAssertTrue(app.buttons["Fertig"].waitForNonExistence(timeout: 5))
        tab("Start")
        let resumed = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Die Verwandlung' AND label CONTAINS 'Weiterhören'")).firstMatch
        XCTAssertTrue(resumed.waitForExistence(timeout: 10))
        attach("feedback-home-listening")
        resumed.tap()
        XCTAssertTrue(app.buttons["Pause"].firstMatch.waitForExistence(timeout: 10))
    }
}
