import XCTest

/// The reader on iPhone and iPad against a real server (D91; not part of `make apple-check`):
/// pages, the controls on a tap, the appearance, a highlight from the selection menu, a
/// bookmark, contents and notes. Sign-in as in `PhoneScreenTour` (`TEST_RUNNER_SIGNIN_*`); the
/// library needs "Die Verwandlung" as EPUB (tests/apple/make_library.py). German labels.
@MainActor
final class ReaderAcceptance: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() async throws {
        continueAfterFailure = true
        app.launchArguments += ["-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
        app.launch()
    }

    /// iPhone: the whole reading flow.
    func testReadHighlightAndBookmark() throws {
        try signInIfNeeded()
        try openBook("Die Verwandlung")
        let page = app.webViews.firstMatch
        XCTAssertTrue(page.waitForExistence(timeout: 20), "the page")
        sleep(2)
        attach("r01-page")
        // One page back (from the second document that is the cover with its picture) and on again.
        page.coordinate(withNormalizedOffset: CGVector(dx: 0.03, dy: 0.5)).tap()
        sleep(2)
        attach("r01b-page-before")
        page.coordinate(withNormalizedOffset: CGVector(dx: 0.97, dy: 0.5)).tap()
        sleep(2)

        // Turning: a tap at the right edge and a swipe move one page each.
        let before = pageLine()
        page.coordinate(withNormalizedOffset: CGVector(dx: 0.97, dy: 0.5)).tap()
        sleep(1)
        let afterTap = pageLine()
        XCTAssertNotEqual(before, afterTap, "a tap at the edge turns the page (\(before) → \(afterTap))")
        attach("r02-turned")
        page.swipeLeft()
        sleep(1)
        XCTAssertNotEqual(afterTap, pageLine(), "a swipe turns the page")
        page.coordinate(withNormalizedOffset: CGVector(dx: 0.03, dy: 0.5)).tap()
        sleep(1)
        XCTAssertEqual(afterTap, pageLine(), "a tap at the left edge goes back")

        // The controls come with a tap in the middle.
        showControls()
        attach("r03-controls")

        // Appearance: sepia, then back to automatic at the end.
        app.buttons["Erscheinungsbild"].firstMatch.tap()
        let sepia = app.buttons["Sepia"].firstMatch
        XCTAssertTrue(sepia.waitForExistence(timeout: 5), "theme choice")
        sepia.tap()
        sleep(1)
        attach("r04-appearance")
        dismissSheet()
        sleep(1)
        attach("r05-sepia")

        // A highlight from the system's selection menu.
        page.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        sleep(1)
        // A word in the first paragraph of the page (text sits from about 40 % of the height).
        page.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.42)).press(forDuration: 1.2)
        sleep(1)
        attach("r06-selection-menu")
        let highlight = menuItem("Markieren")
        XCTAssertTrue(highlight.waitForExistence(timeout: 5), "Markieren in the selection menu")
        highlight.tap()
        sleep(1)
        attach("r07-highlighted")
        sleep(6)
        attach("r07b-highlighted-later")

        // A bookmark on this page.
        showControls()
        // A bookmark from an earlier run on this page goes first, so every run sets one.
        let old = app.buttons["Lesezeichen entfernen"].firstMatch
        if old.exists { old.tap(); sleep(1) }
        let mark = app.buttons["Lesezeichen setzen"].firstMatch
        XCTAssertTrue(mark.waitForExistence(timeout: 5))
        mark.tap()
        sleep(1)
        XCTAssertTrue(app.buttons["Lesezeichen entfernen"].firstMatch.waitForExistence(timeout: 5), "bookmark set")

        // Contents, bookmarks and notes.
        app.buttons["Inhalt und Notizen"].firstMatch.tap()
        sleep(2)
        attach("r08-contents")
        app.buttons["Notizen"].firstMatch.tap()
        sleep(1)
        attach("r09-notes")
        app.buttons["Lesezeichen"].firstMatch.tap()
        sleep(1)
        attach("r10-bookmarks")
        app.buttons["Fertig"].firstMatch.tap()
        sleep(1)

        // Back to the default look, then close.
        showControls()
        app.buttons["Erscheinungsbild"].firstMatch.tap()
        app.buttons["Automatisch"].firstMatch.tap()
        dismissSheet()
        showControls()
        app.buttons["Schließen"].firstMatch.tap()
        sleep(2)
        attach("r11-closed")
    }

    /// iPad (second device): the book opens where the iPhone stopped, with its highlight;
    /// landscape shows two pages.
    func testContinueOnAnotherDevice() throws {
        try signInIfNeeded()
        XCUIDevice.shared.orientation = .landscapeLeft
        try openBook("Die Verwandlung")
        XCTAssertTrue(app.webViews.firstMatch.waitForExistence(timeout: 20))
        sleep(4)
        attach("d01-continued-landscape")
        showControls()
        app.buttons["Inhalt und Notizen"].firstMatch.tap()
        sleep(2)
        app.buttons["Notizen"].firstMatch.tap()
        sleep(1)
        attach("d02-notes-from-iphone")
        app.buttons["Fertig"].firstMatch.tap()
        XCUIDevice.shared.orientation = .portrait
        sleep(2)
        attach("d03-portrait")
    }

    /// A PDF added from a Mac (upload "Leseprobe.pdf"): it opens, pages turn, the controls come.
    func testReadPdf() throws {
        try signInIfNeeded()
        try openBook("Leseprobe")
        sleep(4)
        attach("p01-pdf")
        let window = app.windows.firstMatch
        let before = pageLine()
        window.coordinate(withNormalizedOffset: CGVector(dx: 0.97, dy: 0.5)).tap()
        sleep(2)
        attach("p02-pdf-turned")
        XCTAssertNotEqual(before, pageLine(), "a tap at the edge turns a PDF page (\(before))")
        XCTAssertFalse(app.buttons["Inhalt und Notizen"].exists, "the edge turns without the controls")
        window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.45)).tap()
        XCTAssertTrue(app.buttons["Inhalt und Notizen"].firstMatch.waitForExistence(timeout: 5), "controls on a PDF")
        attach("p03-pdf-controls")
        app.buttons["Schließen"].firstMatch.tap()
    }

    /// Contents with levels (needs the book corpus with "Patriot" and the "Tourismus" lexicon):
    /// parts show their chapters, a long lexicon shows only its top, sections fold.
    func testContentsOutline() throws {
        try signInIfNeeded()
        for (book, shot) in [("Tourismus, Hotellerie", "c02-lexicon"), ("Patriot", "c01-parts")] {
            try openBook(book)
            XCTAssertTrue(app.webViews.firstMatch.waitForExistence(timeout: 20))
            sleep(3)
            attach(shot + "-page")
            showControls()
            app.buttons["Inhalt und Notizen"].firstMatch.tap()
            sleep(2)
            attach(shot)
            let unfold = app.buttons.matching(NSPredicate(format: "label == 'Abschnitt aufklappen'")).firstMatch
            if unfold.waitForExistence(timeout: 3) {
                unfold.tap()
                sleep(1)
                attach(shot + "-unfolded")
            }
            app.buttons["Fertig"].firstMatch.tap()
            sleep(1)
            showControls()
            app.buttons["Schließen"].firstMatch.tap()
            sleep(1)
            app.terminate()
            app.launch()
        }
    }

    // MARK: Helpers

    private func pageLine() -> String {
        let line = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'im Kapitel' OR label BEGINSWITH 'Seite ' OR label ENDSWITH '%'")).firstMatch
        return line.waitForExistence(timeout: 3) ? line.label : ""
    }

    private func showControls() {
        if app.buttons["Inhalt und Notizen"].exists { return }
        app.webViews.firstMatch.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.45)).tap()
        XCTAssertTrue(app.buttons["Inhalt und Notizen"].firstMatch.waitForExistence(timeout: 5), "controls after a tap in the middle")
    }

    private func menuItem(_ label: String) -> XCUIElement {
        let item = app.menuItems[label].firstMatch
        return item.exists ? item : app.buttons[label].firstMatch
    }

    private func dismissSheet() {
        // A sheet goes down with a swipe on its top.
        let window = app.windows.firstMatch
        window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
        if app.buttons["Sepia"].exists {
            window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.45))
                .press(forDuration: 0.05, thenDragTo: window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.98)))
        }
    }

    private func openBook(_ name: String) throws {
        if app.tabBars.buttons["Bücher"].exists {
            app.tabBars.buttons["Bücher"].tap()
        } else if app.tabBars.buttons["Mehr"].exists {
            app.tabBars.buttons["Mehr"].tap()
            let row = app.tables.cells.staticTexts["Bücher"].firstMatch
            if row.waitForExistence(timeout: 5) { row.tap() }
        } else if app.buttons["Bücher"].firstMatch.waitForExistence(timeout: 5) {
            app.buttons["Bücher"].firstMatch.tap()
        }
        let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch
        // A large library: the card may sit further down the grid.
        for _ in 0..<12 where !(card.exists && card.isHittable) { app.swipeUp() }
        XCTAssertTrue(card.waitForExistence(timeout: 15), "card \(name)")
        card.tap()
        let read = app.buttons.matching(NSPredicate(format: "label == 'Lesen' OR label == 'Weiterlesen'")).firstMatch
        XCTAssertTrue(read.waitForExistence(timeout: 15), "Lesen")
        read.tap()
    }

    private func signInIfNeeded() throws {
        let env = ProcessInfo.processInfo.environment
        let address = app.textFields["Serveradresse"]
        guard address.waitForExistence(timeout: 8) else { return }
        guard let base = env["SIGNIN_BASE"], let name = env["SIGNIN_NAME"], let password = env["SIGNIN_PASSWORD"] else {
            throw XCTSkip("no SIGNIN_* environment")
        }
        let passwordWay = app.buttons["Name und Passwort"].firstMatch
        if passwordWay.exists { passwordWay.tap() }
        address.tap()
        if let old = address.value as? String, !old.isEmpty, old != "192.168.1.20:8484" {
            address.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: old.count))
        }
        address.typeText(base)
        let nameField = app.textFields["Name"]
        nameField.tap()
        nameField.typeText(name)
        let secret = app.secureTextFields["Passwort"]
        secret.tap()
        secret.typeText(password)
        app.buttons["Verbinden"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Start"].firstMatch.waitForExistence(timeout: 30))
    }

    private func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
