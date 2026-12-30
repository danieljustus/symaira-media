import XCTest

/// Apple TV acceptance with the remote (M5 phase 4, Q05, R09, R12). Runs against a real server
/// the simulator is already signed in to (see `m5/acceptance/` outside the repo); not part of
/// `make apple-check`. Labels are the German ones, the simulator runs in German.
@MainActor
final class TVRemoteAcceptance: XCTestCase {
    private let app = XCUIApplication()
    private let remote = XCUIRemote.shared

    override func setUp() async throws {
        continueAfterFailure = false
        if name.contains("testDemo") {
            app.launchArguments = ["--ui-test-demo", "-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
            app.launch()
            let demo = app.buttons["Demo starten"]
            XCTAssertTrue(demo.waitForExistence(timeout: 10))
            moveFocus(to: demo)
            remote.press(.select)
            chooseProfile("Alex")
        } else if name.contains("testConnectScreen") {
            // Signed out without reading a stored pairing; `SIGNIN_BROWSE` searches the network.
            app.launchArguments = ["--ui-test-demo", "-AppleLanguages", "(de)", "-AppleLocale", "de_DE"]
            if ProcessInfo.processInfo.environment["SIGNIN_BROWSE"] == nil { app.launchArguments += ["-NoServerBrowse", "YES"] }
            app.launch()
        } else if name.contains("testPersonTitles") {
            app.launchArguments = ["-AppleLanguages", "(de)", "-AppleLocale", "de_DE", "-NoServerBrowse", "YES"]
            app.launch()
        } else if name.contains("testWhoIsWatching") {
            // These start on "Who's watching?" themselves, against the demo or a test server.
            app.launchArguments = ["-AppleLanguages", "(de)", "-AppleLocale", "de_DE"]
            // `TEST_RUNNER_SIGNIN_BROWSE` lets the app search the network, to see that servers found
            // there do not move the focus.
            if ProcessInfo.processInfo.environment["SIGNIN_BROWSE"] == nil {
                app.launchArguments += ["-NoServerBrowse", "YES"]
            }
            if name.contains("Demo") { app.launchArguments.append("--ui-test-demo") }
            // The TV app is dark unless chosen otherwise in its settings.
            if ProcessInfo.processInfo.environment["SIGNIN_APPEARANCE"] == "light" {
                app.launchArguments += ["-media_appearance", "light"]
            }
            app.launch()
        } else {
            app.launch()
            chooseProfile("Daniel")
        }
    }

    /// Check both directions without selecting a movie or changing real playback progress.
    func testDemoHomeFocus() {
        let home = app.tabBars.buttons["Start"]
        let who = app.buttons["Es schaut: Alex"].firstMatch
        let search = app.buttons["Suche"].firstMatch
        let resume = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Fortsetzen bei'")).firstMatch
        XCTAssertTrue(home.waitForExistence(timeout: 10))
        XCTAssertTrue(resume.waitForExistence(timeout: 10))
        moveFocus(to: home)
        for (key, target) in [(XCUIRemote.Button.down, who), (.right, search), (.left, who), (.down, resume), (.up, who), (.up, home)] {
            remote.press(key)
            XCTAssertTrue(target.wait(for: \.hasFocus, toEqual: true, timeout: 4), "Expected focus on \(target.label)")
        }
    }

    /// Sort order and filters of the search with the remote (#61): open, choose, reset.
    func testDemoSearchOptions() {
        openTab("Filme")
        openMediaSearch()
        let menu = app.buttons["Sortieren und filtern"].firstMatch
        XCTAssertTrue(menu.waitForExistence(timeout: 10))
        moveFocus(to: menu)
        remote.press(.select)
        let group = app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Sortieren nach'")).firstMatch
        XCTAssertTrue(group.waitForExistence(timeout: 5), app.debugDescription)
        attach("tv-search-options-open")
        remote.press(.select)  // the first row, "Sort by", has the focus
        let newest = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Neueste zuerst'")).firstMatch
        XCTAssertTrue(newest.waitForExistence(timeout: 5), app.debugDescription)
        attach("tv-search-options-sorts")
        moveFocus(to: newest)
        remote.press(.select)
        let reset = app.buttons["Filter zurücksetzen"].firstMatch
        XCTAssertTrue(reset.waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertEqual(menu.value as? String, "Neueste zuerst")
        attach("tv-search-options-chosen")
        moveFocus(to: reset)
        remote.press(.select)
        XCTAssertTrue(reset.waitForNonExistence(timeout: 5))
        XCTAssertEqual(menu.value as? String, "Sortieren und filtern")
    }

    /// "Who's watching?" in the demo (D139): one press starts, alone or together; the button on
    /// Home leads back to the choice, where the remote stands on the last one and Menu returns to
    /// Home. Only at the start Menu leaves the app (#53). Demo content, no server.
    func testWhoIsWatchingDemoOnePressAndBack() {
        let demo = app.buttons["Demo starten"]
        XCTAssertTrue(demo.waitForExistence(timeout: 10))
        moveFocus(to: demo)
        remote.press(.select)
        let alex = app.buttons["Alex"].firstMatch
        XCTAssertTrue(alex.waitForExistence(timeout: 15))
        moveFocus(to: alex)
        remote.press(.select)
        let start = app.tabBars.buttons["Start"]
        XCTAssertTrue(start.waitForExistence(timeout: 10), "one press starts")
        let watching = app.buttons["Es schaut: Alex"].firstMatch
        XCTAssertTrue(watching.waitForExistence(timeout: 10))
        moveFocus(to: watching)
        attach("who-is-watching-home")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Wer schaut?"].waitForExistence(timeout: 5))
        XCTAssertTrue(alex.wait(for: \.hasFocus, toEqual: true, timeout: 4), "the remote stands on the last choice")
        remote.press(.menu)
        XCTAssertTrue(start.waitForExistence(timeout: 5), "Menu returns to Home")

        moveFocus(to: watching)
        remote.press(.select)
        let together = app.buttons["Alex und Kinder, zusammen"].firstMatch
        XCTAssertTrue(together.waitForExistence(timeout: 5))
        moveFocus(to: together)
        attach("who-is-watching-together")
        remote.press(.select)
        XCTAssertTrue(app.buttons["Es schaut: Alex und Kinder"].firstMatch.waitForExistence(timeout: 10))

        // Going back to the choice: the remote stands on the group now.
        moveFocus(to: app.buttons["Es schaut: Alex und Kinder"].firstMatch)
        remote.press(.select)
        XCTAssertTrue(together.wait(for: \.hasFocus, toEqual: true, timeout: 5), "the last choice is one press away")

        app.terminate()
        app.launch()
        XCTAssertTrue(demo.waitForExistence(timeout: 10))
        moveFocus(to: demo)
        remote.press(.select)
        XCTAssertTrue(together.waitForExistence(timeout: 15))
        remote.press(.menu)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10), "Menu at the start leaves the app")
    }

    /// Two accounts on one TV (D109, D139): the pair has a tile, a group is put together, and the
    /// first focus of "Add Account" (#53). Needs a test server with a second account
    /// (`TEST_RUNNER_SIGNIN_OTHER_NAME`, `_OTHER_PASSWORD`) that has a second profile, `_OTHER_PROFILE`.
    func testWhoIsWatchingTwoAccountsOnAServer() throws {
        let env = ProcessInfo.processInfo.environment
        guard let owner = env["SIGNIN_NAME"], let base = env["SIGNIN_BASE"], let name = env["SIGNIN_OTHER_NAME"],
              let password = env["SIGNIN_OTHER_PASSWORD"], let profile = env["SIGNIN_OTHER_PROFILE"] else {
            throw XCTSkip("no SIGNIN_OTHER_* environment")
        }
        try signInIfNeeded()
        let second = app.buttons["\(name), Konto \(name)"].firstMatch
        let first = app.buttons["\(owner), Konto \(owner)"].firstMatch
        if !second.waitForExistence(timeout: 10) {
            // Alone on this TV there is no choice yet: the account joins in Settings.
            openTab("Einstellungen")
            let add = app.buttons["Konto hinzufügen …"].firstMatch
            XCTAssertTrue(add.waitForExistence(timeout: 10))
            moveFocus(to: add)
            remote.press(.select)
            let phone = app.buttons["Mit Telefon anmelden"]
            XCTAssertTrue(phone.wait(for: \.hasFocus, toEqual: true, timeout: 10), "starts on Sign In with Phone")
            attach("add-account-first-focus")
            try signIn(base: base, name: name, password: password, typesAddress: false)
            XCTAssertTrue(second.waitForExistence(timeout: 20))
        }
        // The order stays, whoever is active: the owner joined first.
        XCTAssertLessThan(first.frame.minX, second.frame.minX)

        // A group without a tile: toggles, the button only for those who can watch together.
        moveFocus(to: app.buttons["Mehrere zusammen"].firstMatch)
        attach("who-is-watching-three")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Wer schaut zusammen?"].waitForExistence(timeout: 5))
        let go = app.buttons["Weiter"].firstMatch
        XCTAssertFalse(go.isEnabled)
        for tile in [first, second] {
            moveFocus(to: tile)
            remote.press(.select)
            XCTAssertTrue(tile.wait(for: \.isSelected, toEqual: true, timeout: 4))
        }
        sleep(1)
        attach("who-is-watching-group")
        remote.press(.menu)
        XCTAssertTrue(app.staticTexts["Wer schaut?"].waitForExistence(timeout: 5), "Menu returns to the tiles")
        XCTAssertTrue(app.buttons["Mehrere zusammen"].firstMatch.wait(for: \.hasFocus, toEqual: true, timeout: 4))
        remote.press(.select)
        for tile in [first, second] {
            moveFocus(to: tile)
            remote.press(.select)
        }
        moveFocus(to: go)
        remote.press(.select)
        let watching = app.buttons["Es schaut: \(owner) und \(name)"].firstMatch
        XCTAssertTrue(watching.waitForExistence(timeout: 20), app.debugDescription)
        attach("who-is-watching-together-home")

        // From now on the pair is one press away, also after a restart.
        app.terminate()
        app.launch()
        let pair = app.buttons["\(owner) und \(name), zusammen"].firstMatch
        XCTAssertTrue(pair.waitForExistence(timeout: 20))
        XCTAssertTrue(pair.wait(for: \.hasFocus, toEqual: true, timeout: 5), "the remote stands on the last choice")
        attach("who-is-watching-restart")
        remote.press(.select)
        XCTAssertTrue(watching.waitForExistence(timeout: 20))

        // The other account's second profile, alone.
        moveFocus(to: watching)
        remote.press(.select)
        moveFocus(to: app.buttons["\(profile), Konto \(name)"].firstMatch)
        remote.press(.select)
        XCTAssertTrue(app.buttons["Es schaut: \(profile)"].firstMatch.waitForExistence(timeout: 20))
    }

    /// The connect screen with the remote (#26): the demo without credentials, every control, a
    /// wrong address with a sentence and the retry with the right one. `SIGNIN_BASE` names a
    /// running test server.
    func testConnectScreenWithTheRemote() throws {
        let env = ProcessInfo.processInfo.environment
        guard let base = env["SIGNIN_BASE"] else { throw XCTSkip("no SIGNIN_* environment") }
        let field = app.textFields["Serveradresse"]
        let demo = app.buttons["Demo starten"]
        let byPhone = app.buttons["Mit Telefon anmelden"]
        let byPassword = app.buttons["Name und Passwort"]
        XCTAssertTrue(demo.waitForExistence(timeout: 10))
        attach("connect-tv")
        moveFocus(to: demo)
        moveFocus(to: field)
        let example = app.descendants(matching: .any).matching(NSPredicate(
            format: "label CONTAINS '192.168.1.20' OR value CONTAINS '192.168.1.20' OR placeholderValue CONTAINS '192.168.1.20'"))
        XCTAssertEqual(example.count, 1, "the example occurs once")
        XCTAssertFalse(byPhone.isEnabled, "no address yet")

        remote.press(.select)
        app.typeText("127.0.0.1:9")
        dismissKeyboard()
        moveFocus(to: byPhone)
        remote.press(.select)
        let failure = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'nicht erreichbar'")).firstMatch
        XCTAssertTrue(failure.waitForExistence(timeout: 30), app.debugDescription)
        attach("connect-tv-failure")

        moveFocus(to: field)
        remote.press(.select)
        app.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 30) + base)
        dismissKeyboard()
        moveFocus(to: byPassword)
        moveFocus(to: byPhone)
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Scanne den Code mit deinem Telefon"].waitForExistence(timeout: 30), "the second try reaches the server")
        attach("connect-tv-retried")
        let back = app.buttons["Zurück"]
        moveFocus(to: back)
        remote.press(.select)
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        // With an address typed the buttons beside the field are enabled; one press down leads
        // from each of them to the demo below.
        for button in [byPhone, byPassword] {
            moveFocus(to: button)
            remote.press(.down)
            XCTAssertTrue(demo.wait(for: \.hasFocus, toEqual: true, timeout: 4), "Down from \(button.label) reaches the demo")
        }
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Wer schaut?"].waitForExistence(timeout: 20), "the demo opens without credentials")
    }

    /// Discovery on: the server found in the network is a button the remote reaches (#26).
    func testConnectScreenFindsAServer() throws {
        let env = ProcessInfo.processInfo.environment
        guard env["SIGNIN_BROWSE"] != nil else { throw XCTSkip("no SIGNIN_BROWSE") }
        let server = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Symaira Test'")).firstMatch
        XCTAssertTrue(server.waitForExistence(timeout: 30), app.debugDescription)
        moveFocus(to: server)
        attach("connect-tv-found")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Scanne den Code mit deinem Telefon"].waitForExistence(timeout: 30))
    }

    private func signInIfNeeded() throws {
        let field = app.textFields["Serveradresse"]
        guard field.waitForExistence(timeout: 10) else { return }  // already signed in
        try testDeviceSignIn()
    }

    /// Search with the remote from the Movies area: the field opens the system keyboard, the hit
    /// opens its page.
    func testSearchFindsATitleWithTheRemote() {
        openTab("Filme")
        openMediaSearch()
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        moveFocus(to: field)
        remote.press(.select)
        app.typeText("Sintel")
        dismissKeyboard()
        let hit = app.buttons["Sintel, Film · 2010"]
        XCTAssertTrue(hit.waitForExistence(timeout: 15), "library hit for the query")
        attach("search")
        moveFocus(to: hit)
        remote.press(.select)
        // The facts line under the genres (D86); a score may follow the length.
        let facts = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH '2010 · 1 Min.'")).firstMatch
        XCTAssertTrue(facts.waitForExistence(timeout: 10))
    }

    /// A person's titles on the whole screen (#87): the heading stays above the rows, the remote
    /// reaches every row, Menu returns to the person in the cast row, a title of the library opens
    /// and one that is not here can be requested. Needs the self-made test library on a server
    /// (`SIGNIN_*`); Derek de Lint acts in "Tears of Steel".
    func testPersonTitlesWithTheRemote() throws {
        try signInIfNeeded()
        chooseProfile("Daniel")
        openTitle("Tears of Steel, Film · 2012")
        let person = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Derek de Lint'")).firstMatch
        XCTAssertTrue(person.waitForExistence(timeout: 30), "the cast comes from Wikidata")
        moveFocus(to: person)
        remote.press(.select)
        let heading = app.staticTexts["Derek de Lint"].firstMatch
        XCTAssertTrue(app.buttons["Anfragen"].firstMatch.waitForExistence(timeout: 90))
        sleep(2)
        attach("person-titles-open")
        continueAfterFailure = true
        let own = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Tears of Steel, Film'")).firstMatch
        XCTAssertGreaterThan(own.frame.width, app.windows.firstMatch.frame.width * 0.8, "the list uses the screen")
        // The rows scroll below the heading, not under it.
        let lists = app.scrollViews.containing(.button, identifier: "Anfragen").allElementsBoundByIndex.map(\.frame)
        let list = try XCTUnwrap(lists.min { $0.height < $1.height })
        XCTAssertGreaterThanOrEqual(list.minY, heading.frame.maxY, "the list \(list) reaches under the heading \(heading.frame)")

        // Down to the end, one snapshot per press: which row has the focus, and where.
        var rows: [String] = []
        var reached: Set<Int> = []
        var last = ""
        var still = 0
        var covered: [String] = []
        for press in 0..<200 where still < 3 {
            remote.press(.down)
            usleep(600_000)
            let found = try focusInPersonList()
            rows = found.rows
            if let row = found.row { reached.insert(row) }
            if found.focused.frame.minY < heading.frame.maxY { covered.append("\(found.focused.label) \(found.focused.frame)") }
            let now = "\(found.focused.label) \(found.row ?? -1) \(found.focused.frame)"
            still = now == last ? still + 1 : 0
            last = now
            if press == 8 { attach("person-titles-scrolled") }
        }
        attach("person-titles-end")
        print("PERSON rows \(rows.count), reached \(reached.count): \(rows.prefix(6))")
        XCTAssertGreaterThan(rows.count, 20, "a long list")
        XCTAssertEqual(reached.sorted(), Array(rows.indices), "rows the remote did not reach: \(rows.indices.filter { !reached.contains($0) }.map { rows[$0] })")
        XCTAssertTrue(covered.isEmpty, "the heading lies over the focused row: \(covered)")

        remote.press(.menu)
        XCTAssertTrue(app.buttons["Fertig"].waitForNonExistence(timeout: 5), "Menu closes the list")
        XCTAssertTrue(person.wait(for: \.hasFocus, toEqual: true, timeout: 5), "back on the person in the cast row")

        // One that is not here is requested from the list.
        remote.press(.select)
        let request = app.buttons["Anfragen"].firstMatch
        XCTAssertTrue(request.waitForExistence(timeout: 60))
        moveFocus(to: request)
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Angefragt"].waitForExistence(timeout: 30), "badge after the request")
        attach("person-titles-requested")
        remote.press(.menu)
        XCTAssertTrue(person.wait(for: \.hasFocus, toEqual: true, timeout: 5))
    }

    /// A title of the library opens from a person's list (#87). `SIGNIN_OTHER_TITLE` names a second
    /// film of Colin Levy, the director of "Sintel", in the library of the test server.
    func testPersonTitlesOpenALibraryTitle() throws {
        guard let other = ProcessInfo.processInfo.environment["SIGNIN_OTHER_TITLE"] else { throw XCTSkip("no SIGNIN_OTHER_TITLE") }
        try signInIfNeeded()
        chooseProfile("Daniel")
        openTitle("Sintel, Film · 2010")
        let director = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Colin Levy'")).firstMatch
        XCTAssertTrue(director.waitForExistence(timeout: 30))
        moveFocus(to: director)
        remote.press(.select)
        let hit = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", other + ", Film")).firstMatch
        XCTAssertTrue(hit.waitForExistence(timeout: 60))
        moveFocus(to: hit)
        attach("person-titles-library-row")
        remote.press(.select)
        XCTAssertTrue(app.buttons["Fertig"].waitForNonExistence(timeout: 5), "the list closes")
        XCTAssertTrue(app.staticTexts[other].firstMatch.waitForExistence(timeout: 15), "its title page opened")
        XCTAssertTrue(primaryAction().waitForExistence(timeout: 15))
        sleep(1)
        attach("person-titles-library-opened")
    }

    /// The rows of a person's list in order (every row starts with a button named after its title)
    /// and the row the focus is in.
    private func focusInPersonList() throws -> (rows: [String], row: Int?, focused: XCUIElementSnapshot) {
        let actions: Set<String> = ["Fertig", "Anfragen", "Wird angefragt…", "Gesehen", "Als woanders gesehen markieren", "Staffeln und Folgen anfragen"]
        var rows: [String] = []
        var row: Int?
        var focused: XCUIElementSnapshot?
        func walk(_ element: XCUIElementSnapshot) {
            if element.elementType == .button, !element.label.isEmpty, !actions.contains(element.label), rows.last != element.label {
                rows.append(element.label)
            }
            if element.hasFocus, focused == nil {
                focused = element
                // "Done" stands above the list.
                if element.label != "Fertig" { row = rows.indices.last }
            }
            element.children.forEach(walk)
        }
        walk(try app.snapshot())
        return (rows, row, try XCTUnwrap(focused, "nothing has the focus"))
    }

    /// Start, jump, leave and resume: the position goes to the server and comes back.
    func testPlaySkipAndResume() throws {
        openTitle("Sintel, Film · 2010")
        let play = primaryAction()
        XCTAssertTrue(play.hasFocus, "the title page starts on Play")
        remote.press(.select)
        let elapsed = app.otherElements["AXElapsedTime"]
        sleep(4)
        remote.press(.playPause)  // pause; shows the transport bar with the position
        XCTAssertTrue(elapsed.waitForExistence(timeout: 10))
        let before = seconds(elapsed.label)
        remote.press(.playPause)  // play again
        sleep(1)
        remote.press(.right)  // while playing: jumps ten seconds ahead (paused it only previews)
        sleep(1)
        remote.press(.playPause)
        XCTAssertTrue(elapsed.waitForExistence(timeout: 10))
        let after = seconds(elapsed.label)
        attach("player-after-skip")
        XCTAssertGreaterThanOrEqual(after - before, 10, "skip moved \(before) → \(after)")
        closePlayer()
        let resume = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Fortsetzen bei'")).firstMatch
        XCTAssertTrue(resume.waitForExistence(timeout: 15), "resume offered after leaving the player")
        let offered = expectation(for: NSPredicate { _, _ in self.seconds(resume.label) >= after - 2 }, evaluatedWith: resume)
        if XCTWaiter.wait(for: [offered], timeout: 15) != .completed {
            XCTFail("offered '\(resume.label)' after skipping \(before) → \(after)")
        }
        attach("title-resume")
        moveFocus(to: resume)
        remote.press(.select)
        sleep(3)
        remote.press(.playPause)
        XCTAssertTrue(elapsed.waitForExistence(timeout: 10))
        XCTAssertGreaterThanOrEqual(seconds(elapsed.label), after - 1, "resumed near \(after) s")
        attach("player-resumed")
        closePlayer()
    }

    /// Wish with the remote: an outside hit from the search with "Also New" gets "Anfragen" (D63, D95).
    func testWishATitleWithTheRemote() {
        openTab("Filme")
        openMediaSearch()
        let alsoNew = app.buttons["Auch Neues"].firstMatch
        XCTAssertTrue(alsoNew.waitForExistence(timeout: 10))
        moveFocus(to: alsoNew)
        remote.press(.select)
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        let request = app.buttons["Anfragen"].firstMatch
        // Open Blender films, so a repeated run finds one that is not requested yet.
        for name in ["Cosmos Laundromat", "Sprite Fright", "Coffee Run", "Wing It!", "Charge", "Spring"] {
            moveFocus(to: field)
            remote.press(.select)
            app.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 30) + name)
            dismissKeyboard()
            if request.waitForExistence(timeout: 20) { break }
        }
        XCTAssertTrue(request.exists, "outside hit with a request button")
        moveFocus(to: request)
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Angefragt"].waitForExistence(timeout: 15), "badge after the request")
        attach("wish-requested")
    }

    /// Audiobooks with simple controls; no reader on the TV (M5 decision, spike S8).
    func testAudiobookWithTheRemoteAndNoReader() {
        openTab("Hörbücher")
        let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Die Verwandlung'")).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 15))
        moveFocus(to: card)
        remote.press(.select)
        let listen = app.buttons.matching(NSPredicate(format: "label == 'Hören' OR label == 'Weiterhören'")).firstMatch
        XCTAssertTrue(listen.waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["Lesen"].exists, "no e-book reader on the TV")
        attach("audiobook-work")
        moveFocus(to: listen)
        remote.press(.select)
        let forward = app.buttons["30 Sekunden vor"]
        XCTAssertTrue(forward.waitForExistence(timeout: 15))
        XCTAssertTrue(app.buttons["Pause"].wait(for: \.hasFocus, toEqual: true, timeout: 5), "the player starts on play and pause (D128)")
        let position = app.progressIndicators["Position"]
        XCTAssertTrue(position.waitForExistence(timeout: 10))
        sleep(3)
        moveFocus(to: forward)
        let before = seconds(position.value as? String ?? "")
        remote.press(.select)
        sleep(1)
        let after = seconds(position.value as? String ?? "")
        attach("audiobook-player")
        // The test audiobook is 12 s long: the step stops just before the end.
        XCTAssertGreaterThanOrEqual(after, min(before + 29, 11), "30 s step moved \(before) → \(after)")
        let back = app.buttons["30 Sekunden zurück"]
        moveFocus(to: back)
        remote.press(.select)
        sleep(1)
        XCTAssertLessThanOrEqual(seconds(position.value as? String ?? ""), max(after - 29, 1), "back 30 s")
        // The play/pause key of the remote flips the state, whichever it is.
        let wasPlaying = app.buttons["Pause"].exists
        remote.press(.playPause)
        XCTAssertTrue(app.buttons[wasPlaying ? "Abspielen" : "Pause"].waitForExistence(timeout: 5), "play/pause key of the remote")
        remote.press(.menu)
    }

    /// "Skip Intro" and "Next Episode" (D96) with the remote, against the markers library
    /// (`The Last of Us` with three short episodes that share a 30 s opening at 14 s, 20 s and
    /// 26 s and 25 s credits; outside the repo in `builds/symaira-media/markers/library`, the
    /// profile's progress cleared before). AVKit shows the prompt as a contextual action over the
    /// picture and gives it the focus; XCUI does not list it, so the test checks what the remote
    /// does: Select jumps to the end of the opening, the countdown starts the next episode.
    func testSkipIntroAndNextEpisodeWithTheRemote() {
        openTab("Serien")
        let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'The Last of Us'")).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 15))
        moveFocus(to: card)
        remote.press(.select)
        XCTAssertTrue(primaryAction().waitForExistence(timeout: 15))
        moveFocus(to: primaryAction())
        remote.press(.select)
        let player = app.otherElements["symaira.player"]
        XCTAssertTrue(player.waitForExistence(timeout: 15))
        // Episode 1 from the start: inside the opening (14 s to 44 s) after about 20 s.
        sleep(20)
        attach("tv-skip-intro")
        remote.press(.select)
        sleep(2)
        let jumped = position()
        XCTAssertTrue((44...60).contains(jumped), "Select on Skip Intro jumped to the end of the opening (\(jumped) s)")
        remote.press(.playPause)  // play on
        // Credits from 114 s; the countdown runs 10 s, then episode 2 starts from its beginning.
        sleep(UInt32(max(114 - jumped, 0)) + 3)
        attach("tv-next-episode")
        sleep(14)
        attach("tv-episode-2")
        let second = position()
        XCTAssertLessThan(second, 30, "the countdown started episode 2 (\(second) s, episode 1 would be near its end)")
        closePlayer()
    }

    /// Seconds played, read from AVKit's transport bar, which a pause shows; leaves it paused.
    private func position() -> Int {
        remote.press(.playPause)
        let elapsed = app.otherElements["AXElapsedTime"]
        guard elapsed.waitForExistence(timeout: 10) else {
            XCTFail("no elapsed time")
            return -1
        }
        return seconds(elapsed.label)
    }

    /// Signs a real Apple TV in with name and password when it shows the connect screen; the
    /// runner gets the server from `TEST_RUNNER_SIGNIN_BASE`, `_NAME`, `_PASSWORD` (test values).
    func testDeviceSignIn() throws {
        let env = ProcessInfo.processInfo.environment
        guard let base = env["SIGNIN_BASE"], let name = env["SIGNIN_NAME"], let password = env["SIGNIN_PASSWORD"] else {
            throw XCTSkip("no SIGNIN_* environment")
        }
        guard app.textFields["Serveradresse"].waitForExistence(timeout: 10) else { return }  // already signed in
        try signIn(base: base, name: name, password: password)
        attach("device-signed-in")
    }

    /// Name and password on the connect screen; "Add Account" has the address filled in.
    private func signIn(base: String, name: String, password: String, typesAddress: Bool = true) throws {
        if typesAddress {
            moveFocus(to: app.textFields["Serveradresse"])
            remote.press(.select)
            app.typeText(base)
            dismissKeyboard()
        }
        let byPassword = app.buttons["Name und Passwort"]
        moveFocus(to: byPassword)
        remote.press(.select)
        let nameField = app.textFields["Name"]
        XCTAssertTrue(nameField.waitForExistence(timeout: 10))
        moveFocus(to: nameField)
        remote.press(.select)
        app.typeText(name)
        dismissKeyboard()
        let secret = app.secureTextFields["Passwort"]
        moveFocus(to: secret)
        remote.press(.select)
        app.typeText(password)
        dismissKeyboard()
        let connect = app.buttons["Verbinden"]
        moveFocus(to: connect)
        remote.press(.select)
        XCTAssertTrue(app.tabBars.buttons["Start"].waitForExistence(timeout: 30) || app.staticTexts["Wer schaut?"].exists)
    }

    /// Screenshot tour on whatever library the device is signed in to (real Apple TV): presses
    /// like a person, a screenshot after each step, the focused element in the log.
    func testDeviceTour() {
        func shot(_ name: String) {
            sleep(2)
            let focused = app.descendants(matching: .any).element(matching: NSPredicate(format: "hasFocus == true"))
            print("TOUR \(name): focus \(focused.exists ? focused.label : "none")")
            attach("device-\(name)")
        }
        shot("01-start")
        remote.press(.down)
        shot("02-start-down")
        remote.press(.down)
        shot("03-start-down2")
        remote.press(.down)
        shot("03b-start-tonight")
        remote.press(.right)
        shot("03c-start-tonight-right")
        openTab("Filme")
        shot("04-movies")
        for step in 1...4 {
            remote.press(.down)
            shot("05-movies-down\(step)")
        }
        remote.press(.right)
        shot("06-movies-right")
        remote.press(.select)
        shot("07-title")
        remote.press(.down)
        shot("08-title-down")
        remote.press(.menu)
        shot("09-back")
        openMediaSearch()
        shot("10-search")
        remote.press(.menu)
        openTab("Einstellungen")
        shot("11-settings")
    }

    /// Screenshot tour for the TV layout review: every page once, with the focus on a card.
    func testScreenTour() {
        sleep(2)
        attach("tour-01-home")
        remote.press(.down)
        sleep(1)
        attach("tour-02-home-focus")
        // Tonight, the watchlist and newly added below (D88, D95).
        for step in 1...3 {
            remote.press(.down)
            sleep(1)
            attach("tour-02-home-shelf\(step)")
        }
        openTab("Filme")
        sleep(2)
        attach("tour-03-movies")
        // The first film of whatever library the simulator is signed in to.
        let card = app.buttons.matching(NSPredicate(format: "label CONTAINS ', Film · '")).firstMatch
        if card.waitForExistence(timeout: 10) {
            moveFocus(to: card)
            sleep(1)
            attach("tour-04-movies-focus")
            remote.press(.select)
            _ = primaryAction().waitForExistence(timeout: 15)
            sleep(1)
            attach("tour-05-title")
            remote.press(.down)
            sleep(1)
            attach("tour-06-title-marks")
            // Ratings, cast, information and languages need focus stops, or the remote cannot
            // scroll to them (D88).
            for _ in 1...6 { remote.press(.down) }
            sleep(1)
            attach("tour-06-title-facts")
            XCTAssertTrue(app.staticTexts["INFORMATIONEN"].isHittable, "the remote reaches the facts below the marks")
            remote.press(.menu)
            // No Back button on the TV: Menu closes the title page and shows the Movies area again.
            XCTAssertTrue(card.waitForExistence(timeout: 5), "Menu leads back to Movies")
            XCTAssertFalse(primaryAction().exists, "title page closed")
        }
        openMediaSearch()
        sleep(1)
        attach("tour-07-search")
        let field = app.textFields.firstMatch
        if field.waitForExistence(timeout: 10) {
            moveFocus(to: field)
            remote.press(.select)
            app.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 30) + "Sintel")
            dismissKeyboard()
            sleep(4)
            attach("tour-08-search-hits")
        }
        remote.press(.menu)
        openTab("Aktivität")
        sleep(2)
        attach("tour-09-activity")
        openTab("Einstellungen")
        sleep(2)
        attach("tour-10-settings")
    }

    // MARK: - Marks, the watchlist heading and late covers (#76, #86, #22, #23)

    /// #76: going down from any column of the row above stops on the heading of the watchlist,
    /// and Menu brings the remote back to it. Needs a test server with the self-made library.
    func testWatchlistHeadingFromEveryColumn() async throws {
        let server = try await TestServer.signedIn()
        try await server.watchlist(only: ["Big Buck Bunny", "Sprite Fright"])
        // With two films on the watchlist, "Tonight" above it offers the whole small library.
        try await server.forgetPlaces()
        try relaunch()

        let heading = app.buttons.matching(NSPredicate(
            format: "label == 'Merkliste öffnen' OR label BEGINSWITH[c] 'Merkliste'")).firstMatch
        XCTAssertTrue(heading.waitForExistence(timeout: 30))
        attach("watchlist-home")
        var columns: [String] = []
        for column in 0..<6 {
            moveFocus(to: heading)
            remote.press(.up)
            for _ in 0..<6 { remote.press(.left) }
            for _ in 0..<column { remote.press(.right) }
            sleep(1)
            let start = focused().label
            if columns.contains(start) { break }
            columns.append(start)
            attach("watchlist-column-\(column)")
            remote.press(.down)
            XCTAssertTrue(heading.wait(for: \.hasFocus, toEqual: true, timeout: 3),
                          "down from column \(column), \(start), passed the heading: \(focused().label)")
        }
        print("WATCHLIST columns above the heading: \(columns)")
        XCTAssertGreaterThan(columns.count, 2, "the row above has several columns")

        // The shelves below stay reachable.
        moveFocus(to: heading)
        let place = heading.frame
        remote.press(.down)
        sleep(1)
        let tile = focused().label
        XCTAssertTrue(tile.hasPrefix("Big Buck Bunny") || tile.hasPrefix("Sprite Fright"), "a watchlist tile, not \(tile)")
        remote.press(.down)
        sleep(1)
        XCTAssertFalse(heading.hasFocus)
        XCTAssertNotEqual(focused().label, tile, "on to the shelf below")
        attach("watchlist-below")

        // Back from the whole list: the same place (D125).
        moveFocus(to: heading)
        sleep(1)
        let before = heading.frame
        XCTAssertEqual(before.minX, place.minX)
        remote.press(.select)
        XCTAssertTrue(heading.waitForNonExistence(timeout: 10), "the whole list covers Home")
        sleep(1)
        attach("watchlist-page")
        remote.press(.menu)
        XCTAssertTrue(heading.wait(for: \.hasFocus, toEqual: true, timeout: 6), "back on the heading: \(focused().label)")
        sleep(1)
        XCTAssertEqual(heading.frame, before, "Home stands where it was")
        attach("watchlist-back")
    }

    /// #86: a film marked as seen elsewhere says so, with its stars, as soon as the search
    /// shows it, and offers nothing that would add a second view.
    func testSeenElsewhereShowsWhenTheListOpens() async throws {
        let server = try await TestServer.signedIn()
        let film = "Cosmos Laundromat"
        let qid = try await server.discovered(film)
        let id = try await server.seenElsewhere(wikidataId: qid, stars: 4.5)
        try relaunch()

        openTab("Filme")
        openMediaSearch()
        let alsoNew = app.buttons["Auch Neues"].firstMatch
        XCTAssertTrue(alsoNew.waitForExistence(timeout: 10))
        moveFocus(to: alsoNew)
        remote.press(.select)
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        moveFocus(to: field)
        remote.press(.select)
        app.typeText(film)
        dismissKeyboard()

        XCTAssertTrue(app.staticTexts["Woanders gesehen"].firstMatch.waitForExistence(timeout: 30), app.debugDescription)
        XCTAssertFalse(app.buttons["Als woanders gesehen markieren"].exists, "nothing to press a second time")
        let rated = app.buttons.matching(NSPredicate(format: "value == '4,5 von 5 Sternen'"))
        XCTAssertTrue(rated.firstMatch.waitForExistence(timeout: 10))
        XCTAssertEqual(rated.count, 5, "the five stars of the row")
        attach("seen-elsewhere-row")

        let preview = app.buttons[film].firstMatch
        moveFocus(to: preview)
        remote.press(.select)
        XCTAssertTrue(app.buttons["Fertig"].waitForExistence(timeout: 15))
        sleep(2)
        XCTAssertFalse(app.buttons["Als woanders gesehen markieren"].exists, "nor in the preview")
        attach("seen-elsewhere-preview")
        remote.press(.menu)
        let views = try await server.views(of: id)
        XCTAssertEqual(views, 1, "opening the list added no view")
    }

    /// #22: with both marks set the remote still starts on Play, the marks say that they are
    /// selected, and a toggle the server refuses leaves them as they were.
    func testTitleStartsOnPlayWithBothMarks() async throws {
        let server = try await TestServer.signedIn()
        try await server.proxy("marks=ok")
        let id = try await server.title("Sintel")
        try await server.call("PUT", "/api/v1/watchlist/\(id)")
        try await server.call("DELETE", "/api/v1/history/manual/\(id)")
        try await server.call("POST", "/api/v1/history/manual", ["title_id": id])
        try relaunch()

        openTitle("Sintel, Film · 2010")
        let play = primaryAction()
        XCTAssertTrue(play.wait(for: \.hasFocus, toEqual: true, timeout: 5), "the title page starts on Play")
        let listed = app.buttons["Auf der Merkliste"].firstMatch
        let seen = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Woanders gesehen'")).firstMatch
        XCTAssertTrue(listed.waitForExistence(timeout: 10) && seen.exists)
        XCTAssertTrue(listed.isSelected && seen.isSelected, "both say they are on")
        XCTAssertFalse(play.isSelected)
        XCTAssertLessThan(play.frame.minY, listed.frame.minY, "Play comes first")
        attach("marks-title")

        moveFocus(to: listed)
        attach("marks-title-remote-on-watchlist")
        let refusal = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Der Server hat das abgelehnt'")).firstMatch
        try await server.proxy("marks=fail")
        remote.press(.select)
        XCTAssertTrue(refusal.waitForExistence(timeout: 15), "the error shows")
        XCTAssertTrue(listed.exists && listed.isSelected, "no false selection")
        XCTAssertFalse(app.buttons["Auf die Merkliste"].exists)
        attach("marks-title-refused-watchlist")
        moveFocus(to: seen)
        remote.press(.select)
        sleep(2)
        XCTAssertTrue(seen.exists && seen.isSelected)
        XCTAssertFalse(app.buttons["Als woanders gesehen markieren"].exists)
        attach("marks-title-refused-seen")
        try await server.proxy("marks=ok")
    }

    /// #23: covers that come late leave the focus, every frame and caption and the scroll
    /// position where they were. `EXPECT_REDUCE_MOTION` names what the simulator is set to.
    func testLateCoversMoveNothing() async throws {
        try await coversMoveNothing(release: "ok")
    }

    /// #23: the same when the covers do not come at all.
    func testFailedCoversMoveNothing() async throws {
        try await coversMoveNothing(release: "fail")
    }

    private func coversMoveNothing(release: String) async throws {
        XCTAssertEqual(UIAccessibility.isReduceMotionEnabled,
                       ProcessInfo.processInfo.environment["EXPECT_REDUCE_MOTION"] == "1")
        let server = try await TestServer.signedIn()
        try await server.watchlist(only: ["Big Buck Bunny", "Sprite Fright"])
        // Sign in first: the app gives a cover up after 30 seconds, so nothing that waits may
        // come between asking and letting go.
        try relaunch()
        app.terminate()
        // A failed assertion stops the test: the proxy must not go on holding covers.
        addTeardownBlock { _ = try? await server.proxy("artwork=ok") }
        try await server.proxy("artwork=hold")
        app.launch()
        XCTAssertTrue(app.tabBars.buttons["Start"].waitForExistence(timeout: 15), app.debugDescription)
        sleep(2)
        // Down to a lower shelf of Home, so the page is scrolled, then one tile to the right.
        for _ in 0..<3 {
            remote.press(.down)
            sleep(1)
        }
        remote.press(.right)
        sleep(2)
        let waiting = try await server.proxy()
        XCTAssertGreaterThan(waiting["requested", default: 0], 0, "covers were asked for")
        XCTAssertEqual(waiting["answered"], 0, "and none has come")
        let before = try layout()
        let focus = focused().label
        XCTAssertFalse(focus.isEmpty)
        attach("covers-\(release)-before")
        let colour = XCUIScreen.main.screenshot().colourShare

        try await server.proxy("release=\(release)")
        sleep(6)
        let after = try await server.proxy()
        XCTAssertEqual(after["answered"], after["requested"], "all of them came")
        XCTAssertEqual(focused().label, focus, "the focus stays")
        XCTAssertEqual(try layout(), before, "nothing moved")
        attach("covers-\(release)-after")
        let now = XCUIScreen.main.screenshot().colourShare
        if release == "ok" {
            XCTAssertGreaterThan(now, colour + 0.02, "the covers are there")
        } else {
            XCTAssertEqual(now, colour, accuracy: 0.005, "the placeholders stay")
        }
        print("COVERS \(release): \(after), focus \(focus), \(before.count) elements")
    }

    /// Every button and text on screen with its place.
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

    private func focused() -> XCUIElement {
        app.descendants(matching: .any).element(matching: NSPredicate(format: "hasFocus == true"))
    }

    /// A fresh start, signed in and on Home, after the test set the server up.
    private func relaunch() throws {
        app.terminate()
        app.launch()
        try signInIfNeeded()
        chooseProfile("Daniel")
        XCTAssertTrue(app.tabBars.buttons["Start"].waitForExistence(timeout: 30), app.debugDescription)
        sleep(2)
    }

    // MARK: - Remote helpers

    private func chooseProfile(_ name: String) {
        let tile = app.buttons[name].firstMatch
        guard tile.waitForExistence(timeout: 15), app.staticTexts["Wer schaut?"].exists else { return }
        moveFocus(to: tile)
        remote.press(.select)
        XCTAssertTrue(app.tabBars.buttons["Start"].waitForExistence(timeout: 15))
    }

    private func openTab(_ name: String) {
        let tab = app.tabBars.buttons[name]
        XCTAssertTrue(tab.waitForExistence(timeout: 10))
        moveFocus(to: tab)
        remote.press(.select)
    }

    private func openMediaSearch() {
        let search = app.buttons["Suche"].firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 10))
        moveFocus(to: search)
        remote.press(.select)
    }

    private func openTitle(_ label: String) {
        openTab("Filme")
        let card = app.buttons[label]
        XCTAssertTrue(card.waitForExistence(timeout: 15))
        moveFocus(to: card)
        remote.press(.select)
        XCTAssertTrue(primaryAction().waitForExistence(timeout: 15))
    }

    private func primaryAction() -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label == 'Abspielen' OR label BEGINSWITH 'Fortsetzen bei'")).firstMatch
    }

    /// Menu hides the transport bar first and closes the player with the next press.
    private func closePlayer(file: StaticString = #filePath, line: UInt = #line) {
        let player = app.otherElements["symaira.player"]
        for _ in 0..<3 where player.exists {
            remote.press(.menu)
            sleep(2)
        }
        XCTAssertFalse(player.exists, "player still open after Menu", file: file, line: line)
    }

    /// The tvOS keyboard keeps the text when the person leaves it with Menu.
    private func dismissKeyboard() {
        sleep(1)
        remote.press(.menu)
        sleep(1)
    }

    /// Presses the direction towards the target until it has the focus, like a person would.
    private func moveFocus(to target: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        var last: CGRect?
        var vertical = false
        for _ in 0..<40 {
            if target.hasFocus { return }
            let focused = app.descendants(matching: .any).element(matching: NSPredicate(format: "hasFocus == true"))
            guard focused.exists else {
                remote.press(.down)
                continue
            }
            // Labels may change while a page reloads ("Hören" → "Weiterhören").
            guard target.waitForExistence(timeout: 3) else { continue }
            // A menu gives the focus to an unnamed element inside its button.
            if focused.label.isEmpty, target.frame.contains(CGPoint(x: focused.frame.midX, y: focused.frame.midY)) { return }
            let from = focused.frame, to = target.frame
            let dx = to.midX - from.midX, dy = to.midY - from.midY
            // The larger distance first, like a person with the remote; when that press moved
            // nothing, the other direction (a button at the right end of the row below).
            if from == last { vertical.toggle() } else { vertical = abs(dy) >= abs(dx) }
            // Sideways in the tab bar switches the tab; leave it downwards first.
            // Towards a tab: up into the tab bar first, sideways only inside it.
            // The connect screen has no tab bar.
            let bar = app.tabBars.firstMatch.exists ? app.tabBars.firstMatch.frame : .zero
            let inTabBar = bar.contains(CGPoint(x: from.midX, y: from.midY))
            if from != last, inTabBar != bar.contains(CGPoint(x: to.midX, y: to.midY)) { vertical = true }
            last = from
            if vertical {
                remote.press(dy > 0 ? .down : .up)
            } else {
                remote.press(dx > 0 ? .right : .left)
            }
            usleep(400_000)
        }
        let focused = app.descendants(matching: .any).matching(NSPredicate(format: "hasFocus == true"))
        print("HIERARCHY\n" + app.debugDescription)
        XCTFail("focus never reached \(target); focused: \(focused.allElementsBoundByIndex.map(\.debugDescription))",
                file: file, line: line)
    }

    /// "01:05" or "1:02:03" in seconds.
    private func seconds(_ label: String) -> Int {
        let digits = label.split(separator: ":").compactMap { Int($0.filter(\.isNumber)) }
        return digits.reduce(0) { $0 * 60 + $1 }
    }

    private func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
