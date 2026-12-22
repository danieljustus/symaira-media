import XCTest

/// Offline regression checks for screenshot feedback; the demo uses the shipping views.
@MainActor
class FeedbackTestCase: XCTestCase {
    let app = XCUIApplication()

    override func setUp() async throws {
        continueAfterFailure = false
        app.launchArguments = ["--ui-test-demo", "-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
        app.launch()
        let demo = app.buttons["Demo starten"]
        XCTAssertTrue(demo.waitForExistence(timeout: 10))
        demo.tap()
        // iPad shows the tabs as a top bar or sidebar, not as a tab bar.
        XCTAssertTrue(app.buttons["Start"].firstMatch.waitForExistence(timeout: 10))
    }

    func tab(_ label: String) {
        let direct = app.tabBars.buttons[label]
        if direct.exists {
            direct.tap()
            return
        }
        let more = app.tabBars.buttons["Mehr"]
        if more.exists {
            more.tap()
            let row = app.tables.cells.staticTexts[label].firstMatch
            XCTAssertTrue(row.waitForExistence(timeout: 5), "tab \(label) under More")
            row.tap()
            return
        }
        let sidebar = app.buttons[label].firstMatch
        XCTAssertTrue(sidebar.waitForExistence(timeout: 10), "tab \(label)")
        sidebar.tap()
    }

    /// Opens a media area tab (D95: Movies, Series, Books, Audiobooks have their own tabs).
    func shelf(_ label: String) {
        tab(label)
    }

    func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}

/// Media areas (D95, issue #76): each media kind has its own tab instead of Library/Discover and
/// the area bar; search belongs to the active media area or Home.
final class FeedbackLibraryTests: FeedbackTestCase {
    func testMediaAreasAndScopedSearch() {
        XCTAssertFalse(app.tabBars.buttons["Bibliothek"].exists, "no library tab")
        XCTAssertFalse(app.tabBars.buttons["Entdecken"].exists, "no discover tab")
        XCTAssertFalse(app.buttons["Filme und Serien"].exists, "no area bar")
        XCTAssertTrue(app.staticTexts["WEITER"].waitForExistence(timeout: 10))
        attach("feedback-home-shelves")
        tab("Bücher")
        let book = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Die Verwandlung,'")).firstMatch
        XCTAssertTrue(book.waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,'")).firstMatch.exists)
        attach("feedback-shelf-books")
        app.navigationBars.buttons["Suche"].tap()
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.typeText("Sintel")
        XCTAssertTrue(app.staticTexts["In der Bibliothek passt nichts."].waitForExistence(timeout: 10), "book search stays inside books")
        attach("feedback-search-filter")
        app.navigationBars.buttons["Zurück"].tap()
        tab("Filme")
        app.navigationBars.buttons["Suche"].tap()
        let filmField = app.textFields.firstMatch
        XCTAssertTrue(filmField.waitForExistence(timeout: 10))
        filmField.typeText("Sintel")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,'")).firstMatch.waitForExistence(timeout: 10))
        XCTAssertFalse(book.exists)
    }
}
