import XCTest

/// The connect screen (#26) on iPhone and iPad: order and names in the accessibility tree, the
/// demo without credentials, the largest text size, a retry after a failure and discovery off and
/// on. `--ui-test-demo` keeps the app signed out without reading a stored pairing.
@MainActor
final class FeedbackConnectTests: XCTestCase {
    private let app = XCUIApplication()

    private struct Words {
        var code: String, region: String, address: String, demo: String, name: String, password: String
        var connect: String, advanced: String, select: String, selected: String, unreachable: String
    }

    private let german = Words(code: "de", region: "de_DE", address: "Serveradresse", demo: "Demo starten",
                               name: "Name", password: "Passwort", connect: "Verbinden", advanced: "Erweitert",
                               select: "Auswählen", selected: "Ausgewählt", unreachable: "nicht erreichbar")
    private let english = Words(code: "en", region: "en_US", address: "Server address", demo: "Start Demo",
                                name: "Name", password: "Password", connect: "Connect", advanced: "Advanced",
                                select: "Select", selected: "Selected", unreachable: "cannot be reached")
    private let example = "192.168.1.20:8484"

    override func setUp() async throws {
        continueAfterFailure = false
    }

    private func open(_ words: Words, largest: Bool = false, browsing: Bool = false) {
        app.launchArguments = ["--ui-test-demo", "-AppleLanguages", "(\(words.code))", "-AppleLocale", words.region]
        if !browsing { app.launchArguments += ["-NoServerBrowse", "YES"] }
        if largest { app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"] }
        app.launch()
        XCTAssertTrue(app.buttons[words.demo].waitForExistence(timeout: 15))
    }

    /// Every element of the tree in reading order.
    private func tree() throws -> [XCUIElementSnapshot] {
        var all: [XCUIElementSnapshot] = []
        func walk(_ element: XCUIElementSnapshot) {
            all.append(element)
            element.children.forEach(walk)
        }
        walk(try app.snapshot())
        return all
    }

    private func orderAndNames(_ words: Words) throws {
        open(words)
        let elements = try tree()
        let controls: [(XCUIElement.ElementType, String)] = [
            (.textField, words.address), (.button, words.demo), (.textField, words.name),
            (.secureTextField, words.password), (.switch, words.advanced), (.button, words.connect),
        ]
        var positions: [Int] = []
        for (type, label) in controls {
            let found = elements.indices.filter { elements[$0].elementType == type && elements[$0].label == label }
            XCTAssertGreaterThanOrEqual(found.count, 1, "\(label) in the tree")
            positions.append(found.first ?? -1)
        }
        XCTAssertEqual(positions, positions.sorted(), "reading order: address, demo, name, password, advanced, connect")
        // The example address stands once, as the field's placeholder.
        let examples = elements.filter {
            $0.label.contains(example) || ($0.value as? String)?.contains(example) == true || $0.placeholderValue?.contains(example) == true
        }
        XCTAssertEqual(examples.count, 1, "the example occurs once: \(examples.map(\.label))")
        XCTAssertFalse(app.buttons[words.connect].isEnabled, "nothing to connect yet")
        attach("connect-\(words.code)")
    }

    func testOrderAndNamesInGerman() throws { try orderAndNames(german) }
    func testOrderAndNamesInEnglish() throws { try orderAndNames(english) }

    /// Every control is reached by scrolling and lies inside the screen; the demo needs nothing.
    private func largestText(_ words: Words) {
        open(words, largest: true)
        let window = app.windows.firstMatch
        attach("connect-largest-\(words.code)-top")
        let controls = [app.textFields[words.address], app.buttons[words.demo], app.textFields[words.name],
                        app.secureTextFields[words.password], app.switches[words.advanced].firstMatch, app.buttons[words.connect]]
        for (index, control) in controls.enumerated() {
            for _ in 0..<25 where !control.isHittable { scroll(window, from: 0.7, to: 0.45) }
            XCTAssertTrue(control.isHittable, "\(control) is reached")
            XCTAssertGreaterThanOrEqual(control.frame.minX, window.frame.minX - 0.5, "\(control)")
            XCTAssertLessThanOrEqual(control.frame.maxX, window.frame.maxX + 0.5, "\(control)")
            attach("connect-largest-\(words.code)-\(index)")
        }
        for _ in 0..<25 where !app.buttons[words.demo].isHittable { scroll(window, from: 0.45, to: 0.7) }
        app.buttons[words.demo].tap()
        XCTAssertTrue(app.buttons["Alex"].firstMatch.waitForExistence(timeout: 15) || app.tabBars.firstMatch.waitForExistence(timeout: 5),
                      "the demo opens without credentials")
    }

    func testLargestTextInGerman() { largestText(german) }
    func testLargestTextInEnglish() { largestText(english) }

    /// A wrong address fails with a sentence; the corrected one connects on the next press.
    /// `TEST_RUNNER_SIGNIN_BASE`, `_NAME` and `_PASSWORD` name a running test server.
    func testRetryAfterAFailure() throws {
        let env = ProcessInfo.processInfo.environment
        guard let base = env["SIGNIN_BASE"], let name = env["SIGNIN_NAME"], let password = env["SIGNIN_PASSWORD"] else {
            throw XCTSkip("no SIGNIN_* environment")
        }
        open(german)
        let address = app.textFields[german.address]
        address.tap()
        address.typeText("127.0.0.1:9")
        app.textFields[german.name].tap()
        app.textFields[german.name].typeText(name)
        app.secureTextFields[german.password].tap()
        app.secureTextFields[german.password].typeText(password)
        app.buttons[german.connect].firstMatch.tap()
        let failure = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", german.unreachable)).firstMatch
        for _ in 0..<4 where !failure.waitForExistence(timeout: 5) { app.swipeUp() }
        XCTAssertTrue(failure.exists, app.debugDescription)
        attach("connect-failure")
        for _ in 0..<4 where !address.isHittable { app.swipeDown(velocity: .slow) }
        // The caret goes to the end, then the wrong text away.
        address.coordinate(withNormalizedOffset: CGVector(dx: 0.97, dy: 0.5)).tap()
        address.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 30) + base)
        XCTAssertEqual(address.value as? String, base)
        let connect = app.buttons[german.connect].firstMatch
        for _ in 0..<4 where !connect.isHittable { app.swipeUp() }
        connect.tap()
        XCTAssertTrue(app.staticTexts["Wer schaut?"].waitForExistence(timeout: 30) || app.buttons["Start"].firstMatch.waitForExistence(timeout: 10),
                      "signed in on the second try")
        attach("connect-retried")
    }

    /// Discovery on: the one server of the network is selected by itself and the address waits
    /// under Advanced. Needs the test server announced (`server.py --bonjour`) and alone.
    func testOneFoundServerIsSelected() throws {
        guard ProcessInfo.processInfo.environment["SIGNIN_BROWSE"] != nil else { throw XCTSkip("no SIGNIN_BROWSE") }
        open(german, browsing: true)
        XCTAssertTrue(app.buttons[german.selected].waitForExistence(timeout: 30), app.debugDescription)
        XCTAssertFalse(app.textFields[german.address].exists)
        attach("connect-found")
    }

    /// A server that shows up while somebody types neither replaces the text nor takes the field
    /// away, also when the field was emptied to start over. The runner announces a server once it
    /// reads "CONNECT-TYPED" (`TEST_RUNNER_SIGNIN_LATE`); no other server may be announced before.
    func testALateServerLeavesTheTypedAddress() throws {
        guard ProcessInfo.processInfo.environment["SIGNIN_LATE"] != nil else { throw XCTSkip("no SIGNIN_LATE") }
        open(german, browsing: true)
        let address = app.textFields[german.address]
        XCTAssertTrue(address.waitForExistence(timeout: 10))
        address.tap()
        address.typeText("media")
        print("CONNECT-TYPED")
        XCTAssertTrue(app.buttons[german.select].waitForExistence(timeout: 90), "the announced server shows up")
        XCTAssertEqual(address.value as? String, "media")
        XCTAssertFalse(app.buttons[german.selected].exists, "not selected over the typed address")
        address.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 5))
        sleep(1)
        XCTAssertTrue(address.exists, "the emptied field stays")
        address.typeText("nas")
        XCTAssertEqual(address.value as? String, "nas")
        attach("connect-late-server")
    }

    private func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}

extension XCTestCase {
    /// Scrolls inside the window: on an iPad it can be smaller than the screen, and a swipe on the
    /// app then goes past it.
    @MainActor
    func scroll(_ window: XCUIElement, from: CGFloat, to: CGFloat) {
        window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: from))
            .press(forDuration: 0.05, thenDragTo: window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: to)))
    }
}
