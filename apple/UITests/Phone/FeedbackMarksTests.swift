import XCTest

/// Marks and late covers against a real server with the self-made library (#22, #23, #86), on
/// iPhone and iPad. Needs `tests/apple/server.py` behind `tests/apple/proxy.py`, named by
/// `TEST_RUNNER_SIGNIN_*`; skipped without them. `TEST_RUNNER_EXPECT_REDUCE_TRANSPARENCY` and
/// `_REDUCE_MOTION` (`1`) name what the simulator is set to.
@MainActor
final class FeedbackMarksTests: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() async throws {
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
        app.launchArguments = ["-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
        for (variable, setting) in [("EXPECT_REDUCE_TRANSPARENCY", UIAccessibility.isReduceTransparencyEnabled),
                                    ("EXPECT_REDUCE_MOTION", UIAccessibility.isReduceMotionEnabled)] {
            XCTAssertEqual(setting, expects(variable), variable)
        }
    }

    /// #86: search and a person's list say "Seen Elsewhere" and show the stars when they open.
    func testSeenElsewhereShowsInSearchAndPersonList() async throws {
        let server = try await TestServer.signedIn()
        try await server.proxy("marks=ok")
        let film = "Cosmos Laundromat"
        let found = try await server.discovered(film)
        let searched = try await server.seenElsewhere(wikidataId: found, stars: 4.5)

        // Somebody of the cast of a library film, and a film of theirs that is not here.
        let library = try await server.title("Tears of Steel")
        let detail = try await server.call("GET", "/api/v1/titles/\(library)")
        let cast = (detail["facts"] as? [String: Any])?["cast"] as? [[String: Any]] ?? []
        let actor = try XCTUnwrap(cast.first { $0["name"] as? String == "Derek de Lint" }, "\(cast)")
        let qid = try XCTUnwrap(actor["qid"] as? String)
        let works = try await server.call("GET", "/api/v1/people/\(qid)/titles")["results"] as? [[String: Any]] ?? []
        let other = try XCTUnwrap(works.first {
            $0["kind"] as? String == "movie" && $0["title_id"] is NSNull && $0["name"] as? String != film
        }, "\(works.count) works")
        let name = try XCTUnwrap(other["name"] as? String)
        let listed = try await server.seenElsewhere(wikidataId: try XCTUnwrap(other["wikidata_id"] as? String), stars: 3)

        try launch()
        tab("Filme")
        app.navigationBars.buttons["Suche"].tap()
        app.buttons["Auch Neues"].firstMatch.tap()
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.tap()
        field.typeText(film + "\n")
        XCTAssertTrue(app.staticTexts["Woanders gesehen"].firstMatch.waitForExistence(timeout: 30), app.debugDescription)
        XCTAssertFalse(app.buttons["Als woanders gesehen markieren"].exists, "nothing to press a second time")
        let stars = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Deine Wertung'")).firstMatch
        XCTAssertTrue(stars.waitForExistence(timeout: 10))
        XCTAssertEqual(stars.value as? String, "4,5 von 5 Sternen")
        attach("seen-elsewhere-search")
        var views = try await server.views(of: searched)
        XCTAssertEqual(views, 1, "opening the list added no view")

        try launch()
        tab("Filme")
        let tile = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Tears of Steel,'")).firstMatch
        scroll(to: tile)
        tile.tap()
        let person = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Derek de Lint'")).firstMatch
        XCTAssertTrue(person.waitForExistence(timeout: 30))
        scroll(to: person)
        person.tap()
        XCTAssertTrue(app.buttons["Anfragen"].firstMatch.waitForExistence(timeout: 90))
        let row = app.buttons[name].firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10), "the list names \(name)")
        scroll(to: row)
        app.swipeUp(velocity: .slow)
        let badge = app.staticTexts["Woanders gesehen"].firstMatch
        XCTAssertTrue(badge.waitForExistence(timeout: 10))
        let three = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label == 'Deine Wertung' AND value == '3 von 5 Sternen'")).firstMatch
        XCTAssertTrue(three.waitForExistence(timeout: 10), app.debugDescription)
        attach("seen-elsewhere-person")
        views = try await server.views(of: listed)
        XCTAssertEqual(views, 1)
    }

    /// #22: the marks say whether they are on (label and selected trait, after Play in the
    /// reading order), and a toggle the server refuses shows why and selects nothing.
    func testMarksSayTheirStateAndARefusedToggleSelectsNothing() async throws {
        let server = try await TestServer.signedIn()
        try await server.proxy("marks=ok")
        let id = try await server.title("Sintel")
        try await server.call("DELETE", "/api/v1/watchlist/\(id)")
        try await server.call("DELETE", "/api/v1/history/manual/\(id)")

        try launch()
        tab("Filme")
        let tile = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel,'")).firstMatch
        scroll(to: tile)
        tile.tap()
        let play = app.buttons.matching(NSPredicate(format: "label == 'Abspielen' OR label BEGINSWITH 'Fortsetzen bei'")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 30))
        let add = app.buttons["Auf die Merkliste"].firstMatch
        let mark = app.buttons["Als woanders gesehen markieren"].firstMatch
        XCTAssertTrue(add.waitForExistence(timeout: 10) && mark.exists)
        scroll(to: mark)
        XCTAssertFalse(add.isSelected || mark.isSelected)
        let order = app.buttons.allElementsBoundByIndex.map(\.label)
        let playAt = try XCTUnwrap(order.firstIndex(of: play.label))
        XCTAssertLessThan(playAt, try XCTUnwrap(order.firstIndex(of: add.label)), "Play is read first: \(order)")
        XCTAssertLessThan(playAt, try XCTUnwrap(order.firstIndex(of: mark.label)))
        attach("marks-off")

        let refusal = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Der Server hat das abgelehnt'")).firstMatch
        try await server.proxy("marks=fail")
        for button in [add, mark] {
            scroll(to: button)
            button.tap()
            XCTAssertTrue(refusal.waitForExistence(timeout: 15), "the error shows")
            XCTAssertTrue(button.exists, "the label stays")
            XCTAssertFalse(button.isSelected, "no false selection")
            attach("marks-refused-\(button.label)")
        }
        var views = try await server.views(of: id)
        XCTAssertEqual(views, 0)

        try await server.proxy("marks=ok")
        scroll(to: add)
        add.tap()
        let listed = app.buttons["Auf der Merkliste"].firstMatch
        XCTAssertTrue(listed.waitForExistence(timeout: 10))
        XCTAssertTrue(listed.isSelected)
        scroll(to: mark)
        mark.tap()
        let seen = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Woanders gesehen'")).firstMatch
        XCTAssertTrue(seen.waitForExistence(timeout: 10))
        XCTAssertTrue(seen.isSelected)
        XCTAssertTrue(play.exists && play.isEnabled)
        for button in [listed, seen] {
            XCTAssertGreaterThanOrEqual(button.frame.minX, 0)
            XCTAssertLessThanOrEqual(button.frame.maxX, app.windows.firstMatch.frame.maxX, "\(button.label) is not clipped")
        }
        attach("marks-on")

        try await server.proxy("marks=fail")
        scroll(to: listed)
        listed.tap()
        XCTAssertTrue(refusal.waitForExistence(timeout: 15))
        XCTAssertTrue(listed.exists && listed.isSelected, "still on the watchlist")
        try await server.proxy("marks=ok")
        views = try await server.views(of: id)
        XCTAssertEqual(views, 1)
    }

    /// #23: covers that come late move no frame, caption or scroll position. On the iPad the
    /// hits of a library search wait for them, and the keyboard stays in the search field: the
    /// only thing an iPad gives its focus without Full Keyboard Access.
    func testLateCoversMoveNothing() async throws {
        try await coversMoveNothing(release: "ok")
    }

    /// #23: the same when the covers do not come at all.
    func testFailedCoversMoveNothing() async throws {
        try await coversMoveNothing(release: "fail")
    }

    private func coversMoveNothing(release: String) async throws {
        let server = try await TestServer.signedIn()
        try await server.watchlist(only: ["Big Buck Bunny", "Sprite Fright"])
        // Sign in first: the app gives a cover up after 30 seconds, so nothing that waits may
        // come between asking and letting go.
        try launch()
        app.terminate()
        // A failed assertion stops the test: the proxy must not go on holding covers.
        addTeardownBlock { _ = try? await server.proxy("artwork=ok") }
        // The iPad searches while its hit waits for the cover. With every cover held, the six
        // connections to the server would be taken and the search itself would wait.
        let keyboard = UIDevice.current.userInterfaceIdiom == .pad
        var only = ""
        if keyboard {
            let id = try await server.title("Sintel")
            only = "&only=/titles/\(id)/"
        }
        try await server.proxy("artwork=hold\(only)")
        app.launch()
        XCTAssertTrue(app.buttons["Merkliste öffnen"].firstMatch.waitForExistence(timeout: 15))
        if keyboard {
            app.buttons["Suche"].firstMatch.tap()
            let field = app.textFields.firstMatch
            XCTAssertTrue(field.waitForExistence(timeout: 10))
            field.tap()
            field.typeText("Si")
            XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Sintel'")).firstMatch
                .waitForExistence(timeout: 15), app.debugDescription)
        } else {
            app.swipeUp(velocity: .slow)
        }
        sleep(1)
        let waiting = try await server.proxy()
        XCTAssertGreaterThan(waiting["requested", default: 0], 0, "covers were asked for")
        XCTAssertEqual(waiting["answered"], 0, "and none has come")
        let before = try layout()
        let focus = focusedElements()
        if keyboard { XCTAssertFalse(focus.isEmpty, "the keyboard has a focus") }
        attach("covers-\(release)-before")
        let colour = XCUIScreen.main.screenshot().colourShare

        try await server.proxy("release=\(release)")
        sleep(6)
        let after = try await server.proxy()
        XCTAssertEqual(after["answered"], after["requested"], "all of them came")
        XCTAssertEqual(try layout(), before, "nothing moved")
        XCTAssertEqual(focusedElements(), focus, "the focus stays")
        attach("covers-\(release)-after")
        let now = XCUIScreen.main.screenshot().colourShare
        if release == "ok" {
            XCTAssertGreaterThan(now, colour + 0.01, "the covers are there")
        } else {
            XCTAssertEqual(now, colour, accuracy: 0.005, "the placeholders stay")
        }
        print("COVERS \(release): \(after), focus \(focus), \(before.count) elements")
    }

    // MARK: - Helpers

    private func expects(_ variable: String) -> Bool { ProcessInfo.processInfo.environment[variable] == "1" }

    /// Every button and text with its place.
    private func layout() throws -> [String] {
        var rows: [String] = []
        func walk(_ element: XCUIElementSnapshot) {
            if element.elementType == .button || element.elementType == .staticText, !element.label.isEmpty {
                let f = element.frame
                rows.append("\(element.label) @\(Int(f.minX)),\(Int(f.minY)) \(Int(f.width))x\(Int(f.height))")
            }
            element.children.forEach(walk)
        }
        walk(try app.snapshot())
        return rows
    }

    private func focusedElements() -> [String] {
        app.descendants(matching: .any).matching(NSPredicate(format: "hasKeyboardFocus == true"))
            .allElementsBoundByIndex.map { "\($0.label) \($0.frame)" }
    }

    /// A fresh start, signed in and on Home.
    private func launch() throws {
        app.terminate()
        app.launch()
        let env = ProcessInfo.processInfo.environment
        let address = app.textFields["Serveradresse"]
        if address.waitForExistence(timeout: 6), let base = env["SIGNIN_BASE"], let name = env["SIGNIN_NAME"],
           let password = env["SIGNIN_PASSWORD"] {
            address.tap()
            address.typeText(base)
            let nameField = app.textFields["Name"]
            nameField.tap()
            nameField.typeText(name)
            let secret = app.secureTextFields["Passwort"]
            secret.tap()
            secret.typeText(password)
            app.buttons["Verbinden"].firstMatch.tap()
        }
        let owner = app.buttons[env["SIGNIN_NAME"] ?? "Daniel"].firstMatch
        if app.staticTexts["Wer schaut?"].waitForExistence(timeout: 4) { owner.tap() }
        XCTAssertTrue(app.buttons["Start"].firstMatch.waitForExistence(timeout: 30), app.debugDescription)
    }

    private func tab(_ label: String) {
        let direct = app.tabBars.buttons[label]
        let target = direct.exists ? direct : app.buttons[label].firstMatch
        XCTAssertTrue(target.waitForExistence(timeout: 10), "tab \(label)")
        target.tap()
    }

    private func scroll(to element: XCUIElement) {
        _ = element.waitForExistence(timeout: 10)
        for _ in 0..<12 where !element.isHittable { app.swipeUp(velocity: .slow) }
        for _ in 0..<12 where !element.isHittable { app.swipeDown(velocity: .slow) }
        XCTAssertTrue(element.isHittable, "\(element) is out of reach")
    }

    private func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
