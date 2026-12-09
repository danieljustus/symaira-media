import AppKit
import ServerApp
import SwiftUI

/// Symaira Media Server: menu bar app around the embedded `symmedia` (ADR 0008, M3 phase 7).
@main
struct SymmediaServerApp: App {
    @NSApplicationDelegateAdaptor private var delegate: ReopenDelegate
    private let server: ServerController

    init() {
        let server = ServerController()
        self.server = server
        ReopenDelegate.server = server
    }

    var body: some Scene {
        ServerAppScene(server: server)
    }
}

/// The app has no window, so opening it again (Finder, Spotlight, Launchpad) showed nothing.
/// Reopening brings the web interface to the front instead.
@MainActor
final class ReopenDelegate: NSObject, NSApplicationDelegate {
    static var server: ServerController?

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if let server = Self.server, server.isRunning {
            NSWorkspace.shared.open(server.layout.webURL)
        }
        return false
    }
}
