import XCTest

/// Labelled cards without artwork (#23): one accessible name, and tap and long press still work.
/// The demo has no posters for its films, so every card here shows the placeholder; the one
/// visible title is checked on the attached screenshots.
final class FeedbackArtworkTests: FeedbackTestCase {
    func testCardsWithoutArtworkOnHomeAndInTheMovieGrid() {
        // "Play" or, for a film already seen, "Play Again".
        let play = app.buttons.matching(NSPredicate(format: "label CONTAINS[c] 'abspielen'")).firstMatch
        let tonight = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Tears of Steel,'")).firstMatch
        for _ in 0..<6 where !tonight.waitForExistence(timeout: 2) || !tonight.isHittable { app.swipeUp() }
        XCTAssertTrue(tonight.exists)
        attach("artwork-home")
        tonight.press(forDuration: 1.2)
        let open = app.buttons["Titel öffnen"]
        XCTAssertTrue(open.waitForExistence(timeout: 5))
        open.tap()
        XCTAssertTrue(play.waitForExistence(timeout: 30))

        tab("Filme")
        let tile = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Elephants Dream,'"))
        XCTAssertTrue(tile.firstMatch.waitForExistence(timeout: 10))
        for _ in 0..<6 where !tile.firstMatch.isHittable { app.swipeUp() }
        XCTAssertEqual(tile.count, 1, "one card with one name")
        attach("artwork-movies")
        tile.firstMatch.tap()
        XCTAssertTrue(play.waitForExistence(timeout: 30))
    }

    func testDiscoverPreviewWithoutArtwork() {
        tab("Filme")
        app.navigationBars.buttons["Suche"].tap()
        app.buttons["Auch Neues"].firstMatch.tap()
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.tap()
        field.typeText("Cosmos\n")
        let hit = app.buttons.matching(NSPredicate(format: "label == 'Cosmos Laundromat'")).firstMatch
        XCTAssertTrue(hit.waitForExistence(timeout: 10))
        for _ in 0..<6 where !hit.isHittable { app.swipeUp() }
        hit.tap()
        XCTAssertTrue(app.buttons["Fertig"].waitForExistence(timeout: 10))
        attach("artwork-preview")
    }
}
