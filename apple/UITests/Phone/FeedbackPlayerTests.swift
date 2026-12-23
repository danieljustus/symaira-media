import XCTest

/// TestFlight feedback build 15: the player had the app's close button on top of AVKit's own.
final class FeedbackPlayerTests: FeedbackTestCase {
    func testPlayerHasOneCloseButtonAndItCloses() {
        shelf("Filme")
        // The library card; the tile under Continue plays at once and has no title page.
        let film = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,' AND NOT (label CONTAINS 'Fortsetzen')")).firstMatch
        for _ in 0..<8 where !film.waitForExistence(timeout: 1) || !film.isHittable { app.swipeUp(velocity: .slow) }
        XCTAssertTrue(film.isHittable)
        film.tap()
        let play = app.buttons["Abspielen"].firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 10))
        play.tap()
        let player = app.otherElements["symaira.player"]
        XCTAssertTrue(player.waitForExistence(timeout: 15))
        sleep(2)
        // Controls show on a tap; AVKit names its button "Close" (German "Schließen").
        player.tap()
        let closes = app.buttons.matching(NSPredicate(format: "label == 'Schließen' OR label == 'Close' OR label == 'Fertig' OR label == 'Done'"))
        XCTAssertTrue(closes.firstMatch.waitForExistence(timeout: 5))
        attach("feedback-player-controls")
        XCTAssertEqual(closes.allElementsBoundByIndex.filter(\.isHittable).count, 1, "one close button")
        closes.allElementsBoundByIndex.first(where: \.isHittable)?.tap()
        XCTAssertTrue(player.waitForNonExistence(timeout: 10), "the player closes")
        // Back on the title page; it now offers to resume where the player stopped.
        let resume = app.buttons.matching(NSPredicate(format: "label == 'Abspielen' OR label BEGINSWITH 'Fortsetzen bei'")).firstMatch
        XCTAssertTrue(resume.waitForExistence(timeout: 10), "back on the title page")
        // A second start works too: the presentation state was reset.
        resume.tap()
        XCTAssertTrue(player.waitForExistence(timeout: 15))
        attach("feedback-player-again")
    }
}
