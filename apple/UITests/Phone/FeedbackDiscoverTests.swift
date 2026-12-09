import XCTest

/// Media search with "Also New" scope (D95, builds 15/17/18): Discover lives inside each media
/// area's search with library hits above "Not Here Yet"; Activity holds requests and history.
final class FeedbackDiscoverTests: FeedbackTestCase {
    func testSearchAlsoNewKeepsLibraryHitsOnTopAndActivityHasTheHistory() {
        XCTAssertTrue(app.tabBars.buttons["Filme"].exists)
        XCTAssertTrue(app.tabBars.buttons["Aktivität"].exists)
        XCTAssertFalse(app.tabBars.buttons["Entdecken"].exists, "Discover moved into media search")
        XCTAssertFalse(app.tabBars.buttons["Suche"].exists, "Search opens from the navigation bar")
        tab("Filme")
        app.navigationBars.buttons["Suche"].tap()
        app.buttons["Auch Neues"].firstMatch.tap()
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.tap()
        field.typeText("Sintel\n")
        sleep(2)
        XCTAssertTrue(app.staticTexts["IN DEINER BIBLIOTHEK"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,'")).firstMatch.exists)
        XCTAssertTrue(app.staticTexts["NOCH NICHT DA"].waitForExistence(timeout: 10))
        attach("feedback-discover-demo")
        tab("Aktivität")
        XCTAssertTrue(app.staticTexts["DEINE ANFRAGEN"].waitForExistence(timeout: 10))
        attach("feedback-activity-demo")
    }

    /// TestFlight feedback build 18: a request whose title is not here yet opens it in its media
    /// area's search with "Also New" selected.
    func testRequestNotHereYetOpensInMediaSearch() {
        tab("Filme")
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
        tab("Aktivität")
        let row = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Coffee Run'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10), "the request row is a button")
        tab("Filme")
        app.navigationBars.buttons["Suche"].tap()
        app.textFields.firstMatch.clearText()
        tab("Aktivität")
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        row.tap()
        XCTAssertTrue(app.tabBars.buttons["Filme"].waitForSelected(timeout: 5))
        XCTAssertEqual(app.textFields.firstMatch.value as? String, "Coffee Run")
        attach("feedback-request-opens-discover")
    }
}

private extension XCUIElement {
    func clearText() {
        guard let text = value as? String, !text.isEmpty else { return }
        tap()
        typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: text.count) + "\n")
    }

    func waitForSelected(timeout: TimeInterval) -> Bool {
        let done = XCTNSPredicateExpectation(predicate: NSPredicate(format: "isSelected == true"), object: self)
        return XCTWaiter().wait(for: [done], timeout: timeout) == .completed
    }
}

/// The same against a real server (covers, scores, author search); skipped without the
/// `TEST_RUNNER_SIGNIN_*` environment like the screen tour. Not part of `make apple-check`.
@MainActor
final class FeedbackDiscoverServerTour: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() async throws {
        continueAfterFailure = true
        app.launchArguments += ["-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
        app.launch()
    }

    func testDiscoverShowsCoversScoresAndAuthors() throws {
        try signInIfNeeded()
        if app.staticTexts["Wer schaut?"].waitForExistence(timeout: 5) { app.buttons["Daniel"].firstMatch.tap() }
        XCTAssertTrue(app.tabBars.buttons["Filme"].waitForExistence(timeout: 15))
        XCTAssertFalse(app.tabBars.buttons["Entdecken"].exists)
        app.tabBars.buttons["Filme"].tap()
        app.navigationBars.buttons["Suche"].tap()
        app.buttons["Auch Neues"].firstMatch.tap()
        search("Chroniken von Narnia")
        // Scores are marks now; their accessibility label still names the source.
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'Rotten Tomatoes'")).firstMatch.waitForExistence(timeout: 30))
        sleep(2)
        attach("01-discover-films")
        app.navigationBars.buttons["Zurück"].tap()
        openTab("Bücher")
        app.navigationBars.buttons["Suche"].tap()
        app.buttons["Auch Neues"].firstMatch.tap()
        search("C. S. Lewis")
        XCTAssertTrue(app.staticTexts["C. S. Lewis · 1950"].waitForExistence(timeout: 60), "works found by their author")
        sleep(4)
        attach("02-discover-author")
        search("Philipp Mickenbecker")
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Nichts zu Titel oder Autor'")).firstMatch.waitForExistence(timeout: 30))
        attach("03-discover-unknown-author")
        app.navigationBars.buttons["Zurück"].tap()
        openTab("Aktivität")
        XCTAssertTrue(app.staticTexts["SPEICHERPLATZ"].waitForExistence(timeout: 15))
        sleep(1)
        attach("04-activity")
    }

    private func openTab(_ label: String) {
        let direct = app.tabBars.buttons[label]
        if direct.exists { direct.tap(); return }
        if app.tabBars.buttons["Mehr"].exists {
            app.tabBars.buttons["Mehr"].tap()
            let row = app.tables.cells.staticTexts[label].firstMatch
            XCTAssertTrue(row.waitForExistence(timeout: 5), "tab \(label)")
            row.tap()
            return
        }
        let chip = app.buttons.matching(NSPredicate(format: "label == %@", label)).firstMatch
        guard chip.waitForExistence(timeout: 10) else { return XCTFail("no tab \(label)") }
        chip.tap()
    }

    private func search(_ text: String) {
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.tap()
        if let old = field.value as? String, !old.isEmpty, old != field.placeholderValue {
            field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: old.count))
        }
        field.typeText(text + "\n")
    }

    private func signInIfNeeded() throws {
        let env = ProcessInfo.processInfo.environment
        let address = app.textFields["Serveradresse"]
        guard address.waitForExistence(timeout: 8) else { return }
        guard let base = env["SIGNIN_BASE"], let name = env["SIGNIN_NAME"], let password = env["SIGNIN_PASSWORD"] else {
            throw XCTSkip("no SIGNIN_* environment")
        }
        address.tap()
        address.typeText(base)
        let nameField = app.textFields["Name"]
        nameField.tap()
        nameField.typeText(name)
        let secret = app.secureTextFields["Passwort"]
        secret.tap()
        secret.typeText(password)
        app.buttons["Verbinden"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Start"].firstMatch.waitForExistence(timeout: 30) || app.staticTexts["Wer schaut?"].exists)
    }

    private func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
