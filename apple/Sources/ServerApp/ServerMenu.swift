#if os(macOS)
import AppKit
import ServiceManagement
import SwiftUI
import SymairaTheme
import SymairaUpdateCheck
import SystemConfiguration

/// The menu bar app (ADR 0008): status, web interface, media folder, start at login; addresses,
/// restart, log and updates under "Advanced" (D76).
/// There is no window; setup and administration happen in the web interface (D34).
public struct ServerAppScene: Scene {
    @State private var server: ServerController
    @StateObject private var updates: AppUpdateChecker
    @AppStorage("AutoUpdateCheck") private var autoUpdateCheck = true
    @AppStorage("OpenedSetup") private var openedSetup = false

    public init(server: ServerController) {
        _server = State(initialValue: server)
        _updates = StateObject(wrappedValue: AppUpdateChecker(
            checker: UpdateChecker(owner: "danieljustus", repo: "symaira-media"),
            store: UserDefaultsSkippedVersionStore(key: "SkippedUpdate"),
            currentVersion: { Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.0.0" }
        ))
    }

    public var body: some Scene {
        MenuBarExtra {
            ServerMenu(server: server, updates: updates, autoUpdateCheck: $autoUpdateCheck)
        } label: {
            Image(symairaIcon: .server, size: 18)
                .opacity(server.isRunning ? 1 : 0.5)
                .accessibilityLabel(L("Symaira Media Server"))
                .task {
                    // Once per launch: start the server, open the setup on first run, check updates.
                    guard server.status == .stopped else { return }
                    server.start()
                    if autoUpdateCheck { await updates.checkForUpdate() }
                }
                .onChange(of: server.needsSetup) { _, needsSetup in
                    if needsSetup && !openedSetup {
                        openedSetup = true
                        NSWorkspace.shared.open(server.layout.webURL)
                    }
                }
        }
        .menuBarExtraStyle(.menu)
    }
}

struct ServerMenu: View {
    let server: ServerController
    @ObservedObject var updates: AppUpdateChecker
    @Binding var autoUpdateCheck: Bool
    @State private var loginItem = SMAppService.mainApp.status == .enabled

    var body: some View {
        Text(statusText)
        if case let .failed(_, recovery) = server.status {
            switch recovery {
            case .reinstall:
                Button(L("Show Server Downloads…")) {
                    if let url = URL(string: "https://github.com/danieljustus/symaira-media/releases") {
                        NSWorkspace.shared.open(url)
                    }
                }
            case .retry:
                Button(L("Restart Server")) { server.restart() }
            case .inspect:
                showLog
            }
        }
        Divider()
        // Simple by default (D76): open the app, open the folder for movies and series.
        Button(server.needsSetup ? L("Finish Setup in the Browser…") : L("Open Symaira Media…")) {
            NSWorkspace.shared.open(server.layout.webURL)
        }
        .keyboardShortcut("o")
        .disabled(!server.isRunning)
        Button(L("Open Media Folder")) {
            // Checked on click: a menu bar menu keeps its first rendering. Without the folder (a
            // server set up before D76) the web interface offers "Create Media Folder".
            if FileManager.default.fileExists(atPath: server.layout.mediaRoot.path) {
                NSWorkspace.shared.open(server.layout.mediaRoot)
            } else {
                NSWorkspace.shared.open(server.layout.webURL)
            }
        }
        .disabled(!server.isRunning)
        if case .available = updates.status {
            Button(updateText) { openUpdate() }
        }
        Divider()
        Toggle(L("Start at Login"), isOn: Binding(get: { loginItem }, set: { setLoginItem($0) }))
        Menu(L("Advanced")) {
            if case .running = server.status {
                Section(L("Addresses for Other Devices")) {
                    ForEach(Addresses.lan(port: server.layout.port), id: \.self) { address in
                        Button(String(format: L("Copy %@"), address)) {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(address, forType: .string)
                        }
                    }
                }
            }
            // After a failure the user fixed (port freed, keychain access allowed) this is the
            // way back without quitting the app.
            if server.status != .starting {
                Button(server.isRunning ? L("Restart Server") : L("Start Server")) {
                    server.status == .stopped ? server.start() : server.restart()
                }
            }
            showLog
            Divider()
            Toggle(L("Check for Updates Automatically"), isOn: $autoUpdateCheck)
            Button(updateText) { openUpdate() }
        }
        Divider()
        Button(L("Quit Symaira Media Server")) {
            server.stop()
            NSApplication.shared.terminate(nil)
        }
        .keyboardShortcut("q")
    }

    private var showLog: some View {
        Button(L("Show Log in Finder")) {
            NSWorkspace.shared.activateFileViewerSelecting([server.layout.logFile])
        }
        .disabled(!FileManager.default.fileExists(atPath: server.layout.logFile.path))
    }

    private func openUpdate() {
        if case let .available(release) = updates.status, let url = URL(string: release.htmlURL) {
            NSWorkspace.shared.open(url)
        } else {
            Task { await updates.checkForUpdate(force: true) }
        }
    }

    private var statusText: String {
        switch server.status {
        case .stopped: L("Server stopped")
        case .starting: L("Server starting…")
        case let .running(info): String(format: L("%@ is running · version %@"), info.name, info.version)
        case let .failed(message, _): String(format: L("Server stopped: %@"), message)
        }
    }

    private var updateText: String {
        switch updates.status {
        case let .available(release): String(format: L("Version %@ Available…"), release.tagName)
        case .upToDate: L("Up to Date · Check Again")
        case .error: L("Update Check Failed · Try Again")
        default: L("Check for Updates")
        }
    }

    private func setLoginItem(_ on: Bool) {
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
        } catch {
            // The system asks in System Settings, Login Items; the toggle shows the real state.
        }
        loginItem = SMAppService.mainApp.status == .enabled
    }
}

/// Addresses other devices use: the Bonjour name and the IPv4 addresses of active interfaces.
enum Addresses {
    static func lan(port: Int) -> [String] {
        var result: [String] = []
        // The name macOS answers to via Bonjour (System Settings, General, Sharing, Local hostname).
        if let host = SCDynamicStoreCopyLocalHostName(nil) as String?, !host.isEmpty {
            result.append("http://\(host).local:\(port)")
        }
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0, let first = list else { return result }
        defer { freeifaddrs(list) }
        for pointer in sequence(first: first, next: { $0.pointee.ifa_next }) {
            let entry = pointer.pointee
            // Wi-Fi and Ethernet only (en0, en1, ...); bridges of VMs and containers are no use to a TV.
            guard let addr = entry.ifa_addr, addr.pointee.sa_family == UInt8(AF_INET),
                  String(cString: entry.ifa_name).hasPrefix("en"),
                  entry.ifa_flags & UInt32(IFF_UP) != 0, entry.ifa_flags & UInt32(IFF_LOOPBACK) == 0 else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(addr, socklen_t(addr.pointee.sa_len), &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0 else { continue }
            let ip = String(decoding: host.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
            // Only private networks; a public address is not where the household is.
            if ip.hasPrefix("10.") || ip.hasPrefix("192.168.") || isPrivate172(ip) {
                result.append("http://\(ip):\(port)")
            }
        }
        return result
    }

    static func isPrivate172(_ ip: String) -> Bool {
        let parts = ip.split(separator: ".").compactMap { Int($0) }
        return parts.count == 4 && parts[0] == 172 && (16...31).contains(parts[1])
    }
}
#endif
