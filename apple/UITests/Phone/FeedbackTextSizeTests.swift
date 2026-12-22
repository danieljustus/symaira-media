import XCTest

/// Cards at the largest accessibility text size (#50): the text stands above badge and buttons.
final class FeedbackTextSizeTests: FeedbackTestCase {
    private let title = "Agent 327: Operation Barbershop"

    private func openMoviesAtLargestTextSize() {
        app.terminate()
        app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        app.launch()
        let demo = app.buttons["Demo starten"]
        if demo.waitForExistence(timeout: 5) { demo.tap() }
        XCTAssertTrue(app.tabBars.buttons["Filme"].waitForExistence(timeout: 10))
        tab("Filme")
    }

    /// Sort order and filters of the search (#61): the menu works, says what is chosen and resets.
    func testSearchOptionsAtLargestTextSize() {
        openMoviesAtLargestTextSize()
        app.navigationBars.buttons["Suche"].tap()
        let menu = app.buttons["Sortieren und filtern"].firstMatch
        XCTAssertTrue(menu.waitForExistence(timeout: 10))
        for _ in 0..<4 where !menu.isHittable { app.swipeUp() }
        attach("search-options-largest")
        choose("Sortieren nach", "Neueste zuerst", in: menu)
        choose("Jahre", "2010 – 2019", in: menu)
        XCTAssertEqual(menu.value as? String, "Neueste zuerst · 2010 – 2019")
        attach("search-options-chosen-largest")
        let reset = app.buttons["Filter zurücksetzen"].firstMatch
        let screen = app.windows.firstMatch.frame
        for control in [menu, reset] {
            XCTAssertTrue(control.isHittable, control.label)
            XCTAssertGreaterThanOrEqual(control.frame.height, 44, control.label)
            XCTAssertGreaterThanOrEqual(control.frame.minX, 0, control.label)
            XCTAssertLessThanOrEqual(control.frame.maxX, screen.maxX, control.label)
        }
        reset.tap()
        XCTAssertTrue(reset.waitForNonExistence(timeout: 5))
        XCTAssertEqual(menu.value as? String, "Sortieren und filtern")
    }

    private func choose(_ group: String, _ entry: String, in menu: XCUIElement) {
        menu.tap()
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", group)).element(boundBy: 0)
        XCTAssertTrue(row.waitForExistence(timeout: 5), group)
        row.tap()
        let item = app.buttons[entry].firstMatch
        XCTAssertTrue(item.waitForExistence(timeout: 5), entry)
        for _ in 0..<4 where !item.isHittable { app.swipeUp() }
        attach("search-options-\(group)-largest")
        item.tap()
        sleep(1)
    }

    func testRequestCardsAtLargestTextSize() {
        openMoviesAtLargestTextSize()
        app.navigationBars.buttons["Suche"].tap()
        app.buttons["Auch Neues"].firstMatch.tap()
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.tap()
        field.typeText("Agent 327\n")
        let request = app.buttons["Anfragen"].firstMatch
        XCTAssertTrue(request.waitForExistence(timeout: 10))
        for _ in 0..<6 where !request.isHittable { app.swipeUp() }
        request.tap()
        sleep(1)

        // The preview of the hit shows the same request with its date and state.
        let hit = app.buttons.matching(NSPredicate(format: "label == %@", title)).firstMatch
        XCTAssertTrue(hit.waitForExistence(timeout: 10))
        for _ in 0..<6 where !hit.isHittable { app.swipeUp() }
        hit.tap()
        let requested = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Angefragt am'")).firstMatch
        XCTAssertTrue(requested.waitForExistence(timeout: 10))
        for _ in 0..<6 where !requested.isHittable { app.swipeUp() }
        attach("preview-request-card-largest")
        // The preview's column is the screen less its padding and the card's.
        XCTAssertGreaterThan(requested.frame.width, app.windows.firstMatch.frame.width * 0.6)
        app.buttons["Fertig"].firstMatch.tap()

        tab("Aktivität")
        let row = app.buttons.matching(NSPredicate(format: "label CONTAINS %@ AND label CONTAINS 'Film'", title)).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        for _ in 0..<6 where !row.isHittable { app.swipeUp() }
        attach("request-card-largest")
        let screen = app.windows.firstMatch.frame
        XCTAssertLessThanOrEqual(row.frame.height, 2 * screen.height, "request card at most two screens")
        let name = row.staticTexts[title]
        XCTAssertTrue(name.exists, "title inside the card: \(row.debugDescription)")
        assertFills(name, of: row)
        print("request card \(row.frame.size), title \(name.frame.size)")
        app.swipeUp()
        attach("request-card-largest-rest")
    }

    /// The title breaks between words over the card's width. A text's frame is its longest line,
    /// so more than half of the inner width; beside badge and buttons it had less than a quarter.
    private func assertFills(_ text: XCUIElement, of card: XCUIElement) {
        XCTAssertGreaterThan(text.frame.width, (card.frame.width - 32) * 0.5,
                             "title \(text.frame.width) pt in a card of \(card.frame.width) pt")
    }
}
/// Episode rows against a real server with a series (the demo has none); skipped without the
/// `TEST_RUNNER_SIGNIN_*` environment like the screen tour. `TEST_RUNNER_SIGNIN_SERIES` names a
/// series of its library with a file for the first episode. Not part of `make apple-check`.
@MainActor
final class EpisodeRowTextSizeTour: XCTestCase {
    private let app = XCUIApplication()

    func testEpisodeRowsAtLargestTextSize() throws {
        let env = ProcessInfo.processInfo.environment
        guard let base = env["SIGNIN_BASE"], let name = env["SIGNIN_NAME"], let password = env["SIGNIN_PASSWORD"],
              let series = env["SIGNIN_SERIES"] else { throw XCTSkip("no SIGNIN_* environment") }
        continueAfterFailure = false
        app.launchArguments += ["-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
        app.launch()
        // Sign in at the default text size; the form is not what this checks.
        let address = app.textFields["Serveradresse"]
        if address.waitForExistence(timeout: 8) {
            address.tap()
            address.typeText(base)
            app.textFields["Name"].tap()
            app.textFields["Name"].typeText(name)
            app.secureTextFields["Passwort"].tap()
            app.secureTextFields["Passwort"].typeText(password)
            app.buttons["Verbinden"].firstMatch.tap()
        }
        chooseProfile(name)
        XCTAssertTrue(app.tabBars.buttons["Serien"].waitForExistence(timeout: 30))
        app.terminate()
        app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        app.launch()
        chooseProfile(name)
        XCTAssertTrue(app.tabBars.buttons["Serien"].waitForExistence(timeout: 30))
        app.tabBars.buttons["Serien"].tap()
        let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", series)).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 15))
        for _ in 0..<6 where !card.isHittable { app.swipeUp() }
        card.tap()

        let window = app.windows.firstMatch.frame
        let episode = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'S1E1'")).firstMatch
        for _ in 0..<20 where !episode.waitForExistence(timeout: 1) || !episode.isHittable { app.swipeUp(velocity: .slow) }
        XCTAssertTrue(episode.exists, app.debugDescription)
        let play = app.buttons.matching(identifier: "Abspielen").allElementsBoundByIndex
            .first { $0.frame.minY >= episode.frame.maxY }
        attach("episode-row-largest")
        XCTAssertGreaterThan(episode.frame.width, window.width * 0.4, "name beside the buttons: \(episode.frame.width) pt")
        let button = try XCTUnwrap(play, "play below the name")
        XCTAssertGreaterThanOrEqual(button.frame.width, 44)
        XCTAssertGreaterThanOrEqual(button.frame.height, 44)
        print("episode name \(episode.frame), play \(button.frame)")

        let missing = app.buttons["Auf den Server laden"].firstMatch
        for _ in 0..<20 where !missing.isHittable { app.swipeUp(velocity: .slow) }
        attach("missing-episode-row-largest")
        XCTAssertTrue(missing.isHittable)
        XCTAssertGreaterThanOrEqual(missing.frame.width, 44)
        XCTAssertGreaterThanOrEqual(missing.frame.height, 44)
    }

    private func chooseProfile(_ name: String) {
        guard app.staticTexts["Wer schaut?"].waitForExistence(timeout: 5) else { return }
        app.buttons[name].firstMatch.tap()
    }

    private func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
