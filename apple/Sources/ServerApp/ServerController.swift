#if os(macOS)
import AppKit
import Foundation
import Observation
import Security
import SymairaDaemonKit
import SymairaKeychain

/// Localized text of the server app (English source, German in `Localizable.xcstrings`).
func L(_ key: String) -> String {
    Bundle.module.localizedString(forKey: key, value: key, table: nil)
}

/// Where the server app keeps things and how it starts `symmedia serve` (ADR 0008).
public struct ServerLayout: Sendable, Equatable {
    /// `symmedia`, `ffmpeg` and `ffprobe`, signed inside the app bundle.
    public var helpers: URL
    /// Database, library state and backups.
    public var dataDir: URL
    public var logFile: URL
    public var port: Int
    /// Media folder with the subfolders for movies and series (D76), `~/Symaira Media`.
    public var mediaRoot: URL

    public init(helpers: URL, dataDir: URL, logFile: URL, port: Int, mediaRoot: URL? = nil) {
        self.helpers = helpers
        self.dataDir = dataDir
        self.logFile = logFile
        self.port = port
        self.mediaRoot = mediaRoot ?? FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Symaira Media", isDirectory: true)
    }

    /// The installed app: helpers in `Contents/Helpers`, data in `~/Library/Application Support/Symaira Media`,
    /// log in `~/Library/Logs/Symaira Media`. `defaults write com.symaira.media.server HelpersDir|Port`
    /// overrides for development builds without embedded helpers.
    public static func standard(bundle: Bundle = .main, defaults: UserDefaults = .standard) -> ServerLayout {
        let home = FileManager.default.homeDirectoryForCurrentUser
        let helpers = defaults.string(forKey: "HelpersDir").map { URL(fileURLWithPath: $0, isDirectory: true) }
            ?? bundle.bundleURL.appendingPathComponent("Contents/Helpers", isDirectory: true)
        let port = defaults.integer(forKey: "Port")
        return ServerLayout(
            helpers: helpers,
            dataDir: home.appendingPathComponent("Library/Application Support/Symaira Media", isDirectory: true),
            logFile: home.appendingPathComponent("Library/Logs/Symaira Media/server.log"),
            port: port > 0 ? port : 8484,
            mediaRoot: home.appendingPathComponent("Symaira Media", isDirectory: true)
        )
    }

    public var binary: URL { helpers.appendingPathComponent("symmedia") }

    /// Arguments of `symmedia serve`: all interfaces, so phones and the Apple TV reach it; the
    /// first setup only works from the local network (installation guide).
    public var arguments: [String] {
        ["serve", "--data-dir", dataDir.path, "--bind", "0.0.0.0:\(port)",
         // The setup creates Filme and Serien here (D76); "Open Media Folder" shows it.
         "--media-root", mediaRoot.path,
         "--ffmpeg", helpers.appendingPathComponent("ffmpeg").path,
         "--ffprobe", helpers.appendingPathComponent("ffprobe").path,
         // A crashed or force-quit app must not leave the server holding the data folder.
         "--exit-with-parent"]
    }

    /// The secret store key goes in through the environment (ADR 0009); it never touches the disk.
    public func environment(secretKey: String) -> [String: String] {
        ["SYMMEDIA_SECRET_KEY": secretKey]
    }

    /// What the menu opens; the server answers on every interface.
    public var webURL: URL { URL(string: "http://localhost:\(port)/")! }
    public var discoveryURL: URL { URL(string: "http://127.0.0.1:\(port)/api/v1/discovery")! }
}

/// The 32-byte key of the server's secret store, kept in the login keychain (Developer ID app
/// without keychain entitlement, `SymairaKeychain` `.loginKeychain`). Created once; losing it
/// makes stored secrets unreadable, the server then refuses to start (fail closed, ADR 0009).
public protocol SecretKeySource: Sendable {
    func key() throws -> String
}

public struct KeychainSecretKey: SecretKeySource {
    let keychain: SymairaKeychain

    public init(keychain: SymairaKeychain = SymairaKeychain(app: "media-server", storage: .loginKeychain)) {
        self.keychain = keychain
    }

    public func key() throws -> String {
        if let existing = try keychain.read(key: "secret-key"), Self.isValid(existing) { return existing }
        let fresh = try Self.generate()
        _ = try keychain.save(fresh, key: "secret-key")
        return fresh
    }

    static func generate() throws -> String {
        var bytes = [UInt8](repeating: 0, count: 32)
        guard SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) == errSecSuccess else {
            throw SymairaKeychainError.saveFailed(errSecAllocate)
        }
        return bytes.map { String(format: "%02x", $0) }.joined()
    }

    static func isValid(_ hex: String) -> Bool {
        hex.count == 64 && hex.allSatisfy(\.isHexDigit)
    }
}

/// What `/api/v1/discovery` says; `pairing` is false until the setup created an owner.
public struct ServerInfo: Decodable, Sendable, Equatable {
    public var name: String
    public var version: String
    public var pairing: Bool
}

/// Starts and watches `symmedia serve` through `DaemonSupervisor`, asks the discovery route
/// until the server answers, and restarts it when it dies (at most three times in a row).
@MainActor
@Observable
public final class ServerController {
    public enum Recovery: Equatable, Sendable { case reinstall, retry, inspect }

    public enum Status: Equatable, Sendable {
        case stopped
        case starting
        case running(ServerInfo)
        case failed(String, Recovery)
    }

    public private(set) var status: Status = .stopped
    /// The port moves on when another program holds it (see `daemonChanged`).
    public private(set) var layout: ServerLayout
    @ObservationIgnored private let keys: SecretKeySource
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let firstPort: Int
    @ObservationIgnored private let fetch: @Sendable (URL) async throws -> Data
    @ObservationIgnored private let supervisor = DaemonSupervisor()
    @ObservationIgnored private var health: Task<Void, Never>?
    @ObservationIgnored private var restarts = 0
    @ObservationIgnored private var stopping = false
    @ObservationIgnored private var log: FileHandle?
    @ObservationIgnored private var startedAt = Date.distantPast

    public static let maxRestarts = 3

    public init(
        layout: ServerLayout = .standard(),
        keys: SecretKeySource = KeychainSecretKey(),
        defaults: UserDefaults = .standard,
        fetch: @escaping @Sendable (URL) async throws -> Data = { url in
            var request = URLRequest(url: url, timeoutInterval: 2)
            request.cachePolicy = .reloadIgnoringLocalCacheData
            return try await URLSession.shared.data(for: request).0
        }
    ) {
        self.layout = layout
        self.keys = keys
        self.defaults = defaults
        self.firstPort = layout.port
        self.fetch = fetch
        supervisor.onLog = { [weak self] line in
            Task { @MainActor in self?.write(line) }
        }
        supervisor.onStateChange = { [weak self] state in
            Task { @MainActor in self?.daemonChanged(state) }
        }
        // The setup happens in the browser and the server does not tell: ask when the menu opens.
        NotificationCenter.default.addObserver(forName: NSMenu.didBeginTrackingNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.needsSetup else { return }
                Task { await self.refresh() }
            }
        }
        // Quit from the Dock, AppleScript, logout or shutdown: stop the server on the way out.
        NotificationCenter.default.addObserver(forName: NSApplication.willTerminateNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.stop() }
        }
    }

    public var isRunning: Bool { if case .running = status { true } else { false } }

    /// True once the server runs and still waits for its owner (first setup in the browser).
    public var needsSetup: Bool { if case let .running(info) = status { !info.pairing } else { false } }

    public func start() {
        stopping = false
        guard FileManager.default.isExecutableFile(atPath: layout.binary.path) else {
            status = .failed(L("The server program is missing from the app. Download the app again."), .reinstall)
            return
        }
        let key: String
        do {
            key = try keys.key()
        } catch {
            fail(L("The key of the secret store could not be read from the keychain."), .inspect)
            return
        }
        do {
            try FileManager.default.createDirectory(at: layout.dataDir, withIntermediateDirectories: true)
            try openLog()
        } catch {
            fail(String(format: L("The data folder cannot be created: %@"), layout.dataDir.path), .inspect)
            return
        }
        status = .starting
        startedAt = Date()
        _ = supervisor.start(executable: layout.binary, arguments: layout.arguments, environment: layout.environment(secretKey: key))
        watchUntilReady()
    }

    public func stop() {
        stopping = true
        health?.cancel()
        supervisor.stop()
        status = .stopped
    }

    public func restart() {
        guard status != .starting else { return }
        restarts = 0
        stop()
        status = .starting
        // The supervisor escalates after 2 s; give the port that long to free up.
        Task {
            try? await Task.sleep(for: .seconds(2.5))
            if status == .starting { start() }
        }
    }

    /// Recent server output for the menu and diagnosis.
    public var recentLog: [String] { supervisor.logs.suffix(40).map(\.text) }

    private func watchUntilReady() {
        health?.cancel()
        health = Task { [weak self, fetch, url = layout.discoveryURL] in
            for _ in 0..<60 {
                if Task.isCancelled { return }
                if let data = try? await fetch(url), let info = Self.decode(data) {
                    await MainActor.run {
                        // Another server on the same port must not pass for ours.
                        guard let self, !self.stopping, case .running = self.supervisor.state else { return }
                        self.status = .running(info)
                        self.restarts = 0
                    }
                    return
                }
                try? await Task.sleep(for: .milliseconds(500))
            }
            await MainActor.run {
                guard let self, case .starting = self.status else { return }
                self.status = .failed(self.lastError ?? L("The server did not answer within 30 seconds."), .retry)
            }
        }
    }

    /// Asks whether the setup is done while the server still waits for its owner (#77). Without an
    /// answer, or when the server was stopped in the meantime, the status stays as it is.
    public func refresh() async {
        guard needsSetup, let data = try? await fetch(layout.discoveryURL), let info = Self.decode(data), needsSetup else { return }
        status = .running(info)
    }

    nonisolated static func decode(_ data: Data) -> ServerInfo? {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try? decoder.decode(ServerInfo.self, from: data)
    }

    /// The server's last error line of the current run.
    private var lastError: String? {
        supervisor.logs.last { $0.isError && !$0.text.hasPrefix("[daemon]") && $0.timestamp >= startedAt }?.text
    }

    /// Ports tried after the first one when another program holds it.
    public static let portRange = 10

    private func daemonChanged(_ state: DaemonState) {
        guard !stopping else { return }
        switch state {
        case let .failed(message):
            health?.cancel()
            // Devices find the server via Bonjour, so another port is fine; it is kept for next time.
            if lastError?.contains("Address already in use") == true, layout.port < firstPort + Self.portRange {
                layout.port += 1
                defaults.set(layout.port, forKey: "Port")
                start()
            } else if restarts < Self.maxRestarts {
                restarts += 1
                status = .starting
                Task {
                    try? await Task.sleep(for: .seconds(Double(restarts)))
                    if !self.stopping { self.start() }
                }
            } else if lastError?.contains("Address already in use") == true {
                fail(String(format: L("Ports %d to %d are used by other programs."), firstPort, layout.port), .inspect)
            } else {
                status = .failed(lastError ?? message, .retry)
            }
        case .stopped:
            if isRunning { status = .failed(lastError ?? L("The server stopped."), .retry) }
        default:
            break
        }
    }

    private func openLog() throws {
        guard log == nil else { return }
        let dir = layout.logFile.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        if !FileManager.default.fileExists(atPath: layout.logFile.path) {
            FileManager.default.createFile(atPath: layout.logFile.path, contents: nil)
        }
        log = try FileHandle(forWritingTo: layout.logFile)
        log?.seekToEndOfFile()
    }

    /// A failure the user has to look into: the menu offers "Show Log", so the log must exist
    /// and name the reason (the keychain fails before the server ever wrote a line).
    private func fail(_ message: String, _ recovery: Recovery) {
        status = .failed(message, recovery)
        guard recovery == .inspect else { return }
        try? openLog()
        write(DaemonLogLine(text: message, isError: true))
    }

    private func write(_ line: DaemonLogLine) {
        let stamp = ISO8601DateFormatter().string(from: line.timestamp)
        log?.write(Data("\(stamp) \(line.text)\n".utf8))
    }
}
#endif
