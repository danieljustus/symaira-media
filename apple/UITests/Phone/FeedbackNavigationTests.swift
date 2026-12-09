import XCTest

final class FeedbackNavigationTests: FeedbackTestCase {
    func testBackRemainsAvailableAfterScrolling() {
        shelf("Bücher")
        let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Die Verwandlung,'")).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 10))
        card.tap()
        XCTAssertTrue(app.buttons["Lesen"].waitForExistence(timeout: 10) || app.buttons["Weiterlesen"].exists)
        attach("feedback-title")
        app.swipeUp()
        attach("feedback-title-scrolled")
        let back = app.navigationBars.buttons["Zurück"]
        XCTAssertTrue(back.exists)
        XCTAssertTrue(back.isHittable)
        back.tap()
        XCTAssertTrue(card.waitForExistence(timeout: 10), "back on the Books area")
        XCTAssertFalse(app.navigationBars.buttons["Zurück"].exists)
    }
}
