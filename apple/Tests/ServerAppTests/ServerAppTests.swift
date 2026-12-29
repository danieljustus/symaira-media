#if os(macOS)
import AppKit
import Foundation
@testable import ServerApp
import SwiftUI
import SymairaUpdateCheck
import Testing

struct FixedKey: SecretKeySource {
    func key() throws -> String { String(repeating: "ab", count: 32) }
}

struct FailingKey: SecretKeySource {
    func key() throws -> String { throw URLError(.userAuthenticationRequired) }
}

/// A stand-in `symmedia`: a shell script in a temporary helpers folder.
func helpers(script: String) throws -> URL {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("serverapp-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let binary = dir.appendingPathComponent("symmedia")
    try "#!/bin/sh\n\(script)\n".write(to: binary, atomically: true, encoding: .utf8)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: binary.path)
    return dir
}

func layout(_ helpers: URL) -> ServerLayout {
    let base = helpers.appendingPathComponent("home", isDirectory: true)
    return ServerLayout(helpers: helpers, dataDir: base.appendingPathComponent("data"), logFile: base.appendingPathComponent("logs/server.log"), port: 18999,
                        mediaRoot: base.appendingPathComponent("media"))
}

let discovery = Data(#"{"name":"Wohnzimmer","version":"0.1.0","server_id":"abc","pairing":false,"api":["v1"],"schema_version":1}"#.utf8)

@MainActor
@Suite("Server app", .serialized)
struct ServerAppTests {
    @Test func serveArgumentsUseTheEmbeddedHelpersAndAllInterfaces() {
        let layout = ServerLayout(helpers: URL(fileURLWithPath: "/A.app/Contents/Helpers"), dataDir: URL(fileURLWithPath: "/data"),
                                  logFile: URL(fileURLWithPath: "/log"), port: 8484, mediaRoot: URL(fileURLWithPath: "/Users/x/Symaira Media"))
        #expect(layout.arguments == ["serve", "--data-dir", "/data", "--bind", "0.0.0.0:8484",
                                     "--media-root", "/Users/x/Symaira Media",
                                     "--ffmpeg", "/A.app/Contents/Helpers/ffmpeg", "--ffprobe", "/A.app/Contents/Helpers/ffprobe",
                                     "--exit-with-parent"])
        #expect(layout.environment(secretKey: "k") == ["SYMMEDIA_SECRET_KEY": "k"])
        #expect(layout.discoveryURL.absoluteString == "http://127.0.0.1:8484/api/v1/discovery")
    }

    @Test func developmentOverridesComeFromDefaults() throws {
        let defaults = try #require(UserDefaults(suiteName: "serverapp-test-\(UUID().uuidString)"))
        defaults.set("/tmp/helpers", forKey: "HelpersDir")
        defaults.set(9000, forKey: "Port")
        let layout = ServerLayout.standard(bundle: .main, defaults: defaults)
        #expect(layout.binary.path == "/tmp/helpers/symmedia")
        #expect(layout.port == 9000)
        #expect(layout.dataDir.path.hasSuffix("Library/Application Support/Symaira Media"))
    }

    @Test func secretKeysAreRandom32ByteHex() throws {
        let a = try KeychainSecretKey.generate(), b = try KeychainSecretKey.generate()
        #expect(KeychainSecretKey.isValid(a) && KeychainSecretKey.isValid(b))
        #expect(a != b)
        #expect(!KeychainSecretKey.isValid("zz" + String(a.dropFirst(2))))
    }

    @Test func runningOnceTheDiscoveryRouteAnswers() async throws {
        let dir = try helpers(script: "echo \"key=${#SYMMEDIA_SECRET_KEY}\"; exec sleep 30")
        let attempts = Counter()
        let server = ServerController(layout: layout(dir), keys: FixedKey()) { _ in
            // Two refusals like a server still opening its database, then the answer.
            if attempts.next() < 3 { throw URLError(.cannotConnectToHost) }
            return discovery
        }
        server.start()
        #expect(server.status == .starting)
        try await waitFor { server.isRunning }
        #expect(server.status == .running(ServerInfo(name: "Wohnzimmer", version: "0.1.0", pairing: false)))
        #expect(server.needsSetup, "no owner yet: the menu offers the setup")
        server.stop()
        #expect(server.status == .stopped)
        // The key reaches the server only through the environment; the log never sees it.
        try await waitFor { (try? String(contentsOf: layout(dir).logFile, encoding: .utf8))?.contains("key=64") == true }
        let log = try String(contentsOf: layout(dir).logFile, encoding: .utf8)
        #expect(!log.contains(String(repeating: "ab", count: 32)))
    }

    @Test func aCrashingServerIsRestartedThenReported() async throws {
        let dir = try helpers(script: "echo 'bind 0.0.0.0:18999: address in use' >&2; exit 1")
        let server = ServerController(layout: layout(dir), keys: FixedKey()) { _ in throw URLError(.cannotConnectToHost) }
        server.start()
        try await waitFor(seconds: 15) { if case .failed = server.status { true } else { false } }
        #expect(server.status == .failed("bind 0.0.0.0:18999: address in use", .retry))
        server.restart()
        server.restart()
        #expect(server.status == .starting)
        server.stop()
    }

    /// Another program on the port: the next one is taken and kept (devices find it via Bonjour).
    @Test func aBusyPortMovesToTheNextOne() async throws {
        let dir = try helpers(script: """
        case "$5" in *:18999) echo 'symmedia: bind 0.0.0.0:18999: Address already in use (os error 48)' >&2; exit 1;; esac
        exec sleep 30
        """)
        let defaults = try #require(UserDefaults(suiteName: "serverapp-port-\(UUID().uuidString)"))
        let server = ServerController(layout: layout(dir), keys: FixedKey(), defaults: defaults) { url in
            guard url.port == 19000 else { throw URLError(.cannotConnectToHost) }
            return discovery
        }
        server.start()
        try await waitFor { server.isRunning }
        #expect(server.layout.port == 19000)
        #expect(defaults.integer(forKey: "Port") == 19000)
        #expect(server.layout.webURL.absoluteString == "http://localhost:19000/")
        server.stop()
    }

    @Test func aMissingServerProgramSaysSo() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("empty-\(UUID().uuidString)")
        let server = ServerController(layout: layout(dir), keys: FixedKey()) { _ in discovery }
        server.start()
        guard case let .failed(message, .reinstall) = server.status else { Issue.record("expected failure"); return }
        #expect(message.contains("missing"))
    }

    /// "Show Log" is the only top-level action for this failure, so the log must exist and say why.
    @Test func anUnreadableKeyIsLoggedForInspection() throws {
        let dir = try helpers(script: "exec sleep 30")
        let server = ServerController(layout: layout(dir), keys: FailingKey()) { _ in discovery }
        server.start()
        guard case let .failed(message, .inspect) = server.status else { Issue.record("expected inspect"); return }
        let log = try String(contentsOf: layout(dir).logFile, encoding: .utf8)
        #expect(log.contains(message))
    }

    /// The setup happens in the browser; the next opening of the menu shows it (#77).
    @Test func openingTheMenuAfterTheSetupOffersToOpen() async throws {
        let answers = Answers(discovery)
        let server = ServerController(layout: layout(try helpers(script: "exec sleep 30")), keys: FixedKey()) { _ in try answers.next() }
        defer { server.stop() }
        server.start()
        try await waitFor { server.needsSetup }
        let menu = serverMenu(server)
        #expect(titles(menu).contains(L("Finish Setup in the Browser…")))

        // Not answering at that moment leaves the menu as it is.
        answers.set(nil)
        var asked = answers.asked
        open(menu)
        try await waitFor { answers.asked > asked }
        try await Task.sleep(for: .milliseconds(200))
        #expect(server.needsSetup)
        #expect(titles(menu).contains(L("Finish Setup in the Browser…")))

        // The owner exists now.
        answers.set(discovery(pairing: true))
        open(menu)
        try await waitFor { titles(menu).contains(L("Open Symaira Media…")) }
        #expect(!titles(menu).contains(L("Finish Setup in the Browser…")))

        // Nothing asks any more once the setup is done.
        asked = answers.asked
        open(menu)
        try await Task.sleep(for: .milliseconds(300))
        #expect(answers.asked == asked)
    }

    @Test func anAnswerAfterStoppingDoesNotBringTheServerBack() async throws {
        let answers = Answers(discovery)
        let server = ServerController(layout: layout(try helpers(script: "exec sleep 30")), keys: FixedKey()) { _ in
            let data = try answers.next()
            try? await Task.sleep(for: .milliseconds(200))
            return data
        }
        server.start()
        try await waitFor { server.needsSetup }
        let asked = answers.asked
        let refresh = Task { await server.refresh() }
        try await waitFor { answers.asked > asked }
        server.stop()
        await refresh.value
        #expect(server.status == .stopped)
    }

    @Test func onlyPrivateAddressesAreOffered() {
        #expect(Addresses.isPrivate172("172.16.0.4") && Addresses.isPrivate172("172.31.9.1"))
        #expect(!Addresses.isPrivate172("172.32.0.1") && !Addresses.isPrivate172("8.8.8.8"))
    }
}

func discovery(pairing: Bool) -> Data {
    Data(String(decoding: discovery, as: UTF8.self).replacingOccurrences(of: #""pairing":false"#, with: #""pairing":\#(pairing)"#).utf8)
}

/// A discovery route whose answer the test changes; nil is a server that does not answer.
final class Answers: @unchecked Sendable {
    private let lock = NSLock()
    private var data: Data?
    private var count = 0
    init(_ data: Data?) { self.data = data }
    func set(_ data: Data?) { lock.withLock { self.data = data } }
    var asked: Int { lock.withLock { count } }
    func next() throws -> Data {
        try lock.withLock {
            count += 1
            guard let data else { throw URLError(.cannotConnectToHost) }
            return data
        }
    }
}

/// The menu bar menu as AppKit builds it from the real view.
@MainActor
func serverMenu(_ server: ServerController) -> NSMenu {
    _ = NSApplication.shared
    let updates = AppUpdateChecker(checker: UpdateChecker(owner: "example", repo: "example"),
                                   store: UserDefaultsSkippedVersionStore(key: "serverapp-test-skipped"),
                                   currentVersion: { "0.0.0" })
    return NSHostingMenu(rootView: ServerMenu(server: server, updates: updates, autoUpdateCheck: .constant(false)))
}

/// What AppKit announces when the person opens the menu.
@MainActor
func open(_ menu: NSMenu) {
    NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: menu)
}

@MainActor
func titles(_ menu: NSMenu) -> [String] {
    menu.update()
    return menu.items.map(\.title)
}

final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var value = 0
    func next() -> Int { lock.withLock { value += 1; return value } }
}

@MainActor
func waitFor(seconds: Double = 10, _ condition: () -> Bool) async throws {
    let deadline = Date().addingTimeInterval(seconds)
    while !condition() {
        guard Date() < deadline else { Issue.record("timed out"); return }
        try await Task.sleep(for: .milliseconds(100))
    }
}
#endif
