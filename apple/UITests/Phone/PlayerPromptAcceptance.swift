import XCTest

/// "Skip Intro" and "Next Episode" (D96) on the iPhone against a real server (not part of
/// `make apple-check`). The library is a short series of three episodes that share a 30 s
/// opening and 25 s credits (`markers` analysis on the server); the folder is named after a
/// real series so the catalog finds it. Sign-in as in `PhoneScreenTour` (`TEST_RUNNER_SIGNIN_*`).
@MainActor
final class PlayerPromptAcceptance: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() async throws {
        continueAfterFailure = false
        app.launchArguments += ["-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
        app.launch()
    }

    func testSkipIntroThenNextEpisodeCountsDownAndPlays() throws {
        try signInIfNeeded()
        if app.staticTexts["Wer schaut?"].waitForExistence(timeout: 5) { app.buttons["Daniel"].firstMatch.tap() }
        let series = app.tabBars.buttons["Serien"].exists ? app.tabBars.buttons["Serien"] : app.buttons["Serien"].firstMatch
        XCTAssertTrue(series.waitForExistence(timeout: 15))
        series.tap()
        let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'The Last of Us'")).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 15), "the series")
        card.tap()
        // The button of the page names the episode; those of the rows only say "Abspielen" (D119).
        let play = app.buttons.matching(NSPredicate(format: "label IN {'S1E1 abspielen', 'S1E1 fortsetzen'}")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 15))
        play.tap()

        // Episode 1: the opening runs from 14 s to 44 s.
        let skip = app.buttons["Intro überspringen"]
        XCTAssertTrue(skip.waitForExistence(timeout: 40), "Skip Intro during the opening")
        attach("p01-skip-intro")
        skip.tap()
        XCTAssertTrue(skip.waitForNonExistence(timeout: 5), "gone after the jump")

        // Credits from 114 s: "Next Episode" with its countdown and "Watch Credits".
        let next = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Nächste Folge'")).firstMatch
        XCTAssertTrue(next.waitForExistence(timeout: 120), "Next Episode from the credits")
        XCTAssertTrue(app.buttons["Abspann ansehen"].exists)
        attach("p02-next-episode")
        let first = next.label
        sleep(3)
        XCTAssertNotEqual(next.label, first, "the countdown runs (\(first) → \(next.label))")

        // It presses itself: episode 2 plays, its opening starts at 20 s.
        XCTAssertTrue(next.waitForNonExistence(timeout: 20), "the countdown pressed the button")
        XCTAssertTrue(skip.waitForExistence(timeout: 60), "episode 2 plays and offers its opening")
        attach("p03-episode-2")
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
