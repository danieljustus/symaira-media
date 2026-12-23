import XCTest

/// Screenshot tour on iPhone and iPad against a real server (layout review, not part of
/// `make apple-check`). The runner gets the server from `TEST_RUNNER_SIGNIN_BASE`, `_NAME` and
/// `_PASSWORD` (test values); a simulator already signed in skips the sign-in. German labels.
@MainActor
final class PhoneScreenTour: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() async throws {
        continueAfterFailure = true
        app.launchArguments += ["-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
        app.launch()
    }

    func testScreenTour() throws {
        try signInIfNeeded()
        chooseProfile("Daniel")
        sleep(3)
        attach("01-start")
        app.swipeUp()
        sleep(2)
        attach("02-start-scrolled")
        shelf("Filme")
        sleep(3)
        attach("03-library")
        let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Der wilde Roboter'")).firstMatch
        if card.waitForExistence(timeout: 10) {
            card.tap()
            sleep(3)
            attach("04-title")
            app.swipeUp()
            sleep(1)
            attach("05-title-scrolled")
        }
        restart()
        shelf("Bücher")
        let listenOnly = app.buttons["Format: Hören"]
        if listenOnly.waitForExistence(timeout: 10) { listenOnly.tap() }
        sleep(3)
        attach("06-audiobooks")
        let book = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Die Hütte'")).firstMatch
        if book.waitForExistence(timeout: 10) {
            book.tap()
            sleep(3)
            attach("07-audiobook-title")
            let listen = app.buttons.matching(NSPredicate(format: "label == 'Hören' OR label == 'Weiterhören'")).firstMatch
            if listen.waitForExistence(timeout: 10) {
                listen.tap()
                sleep(4)
                attach("08-audiobook-player")
            }
        }
        restart()
        shelf("Bücher")
        let allFormats = app.buttons["Format: alle"]
        if allFormats.waitForExistence(timeout: 10) { allFormats.tap() }
        sleep(3)
        attach("09-books")
        open("Start")
        sleep(3)
        attach("10-start-continue")
    }

    /// Title page of the self-made test library's Tears of Steel (trailer, no artwork) at the
    /// default and at the largest text size (#99): no play button over the trailer placeholder,
    /// action labels without "…" where the app owns the layout.
    func testTitleTextSizes() throws {
        try signInIfNeeded()
        for (name, size) in [("default", nil), ("largest", "UICTContentSizeCategoryAccessibilityXXXL")] {
            app.terminate()
            if let size { app.launchArguments += ["-UIPreferredContentSizeCategoryName", size] }
            app.launch()
            chooseProfile("Daniel")
            sleep(2)
            shelf("Filme")
            let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Tears of Steel'")).firstMatch
            guard card.waitForExistence(timeout: 10) else { return XCTFail("no Tears of Steel") }
            card.tap()
            sleep(3)
            attach("title-\(name)-0")
            for step in 1...5 {
                app.swipeUp()
                sleep(1)
                attach("title-\(name)-\(step)")
            }
        }
    }

    /// The Watch Together button on Home and its sheet, whose title fits between the two buttons
    /// in both languages (#67). The demo has neither.
    func testWatchTogetherSheet() throws {
        try signInIfNeeded()
        for (code, region, button, title) in [("de", "de_DE", "Gemeinsam schauen beitreten", "Mitschauen"),
                                              ("en", "en_US", "Join Watch Session", "Watch Along")] {
            app.terminate()
            app.launchArguments = ["-AppleLanguages", "(\(code))", "-AppleLocale", region, "-NoServerBrowse", "YES"]
            app.launch()
            let open = app.navigationBars.buttons[button].firstMatch
            guard open.waitForExistence(timeout: 20) else { return XCTFail("no \(button)") }
            attach("together-\(code)-home")
            open.tap()
            sleep(2)
            attach("together-\(code)-sheet")
            // The label stays whole when the bar cuts the text, so the width counts as well.
            let shown = app.navigationBars.staticTexts[title].firstMatch
            XCTAssertTrue(shown.waitForExistence(timeout: 5), title)
            let needed = (title as NSString).size(withAttributes: [.font: UIFont.systemFont(ofSize: 17, weight: .semibold)]).width
            XCTAssertGreaterThanOrEqual(shown.frame.width, needed - 1, "\(title) is cut")
        }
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

    private func chooseProfile(_ name: String) {
        guard app.staticTexts["Wer schaut?"].waitForExistence(timeout: 5) else { return }
        app.buttons[name].firstMatch.tap()
    }

    /// A tab (iPhone tab bar, iPad sidebar) or an area of the area row.
    private func open(_ label: String, area: Bool = false) {
        let button = area
            ? app.buttons.matching(NSPredicate(format: "label == %@", label)).firstMatch
            : app.tabBars.buttons[label].exists ? app.tabBars.buttons[label] : app.buttons[label].firstMatch
        guard button.waitForExistence(timeout: 10) else { return XCTFail("no \(label)") }
        // The area row scrolls sideways; a chip half outside would be tapped at the wrong place.
        if !button.isHittable { app.scrollViews.firstMatch.swipeLeft() }
        XCTAssertTrue(button.isHittable, "\(label) hittable")
        button.tap()
    }

    /// Opens a media area tab (D95: Movies, Series, Books, Audiobooks).
    private func shelf(_ label: String) {
        open(label)
    }

    /// A fresh start between the parts of the tour: no sheet or page from before in the way.
    private func restart() {
        app.terminate()
        app.launch()
        chooseProfile("Daniel")
        sleep(3)
    }

    /// Back sits in the page header: scroll up first, a tap on it scrolled away hits Play.
    private func back() {
        app.swipeDown()
        app.swipeDown()
        sleep(1)
        let back = app.buttons["Zurück"].firstMatch
        if back.isHittable { back.tap() } else { app.navigationBars.buttons.firstMatch.tap() }
        sleep(1)
    }

    private func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
