#if os(iOS)
import BackgroundTasks
import SwiftUI
import SymairaTheme
import SymmediaKit
import TopShelfKit
import UserNotifications

/// Tells on iPhone and iPad that a wish came (D122). The app looks itself, in the background and
/// whenever iOS lets it: no push service, nothing leaves the household's server.
@MainActor
final class ArrivalNotices: NSObject, @preconcurrency UNUserNotificationCenterDelegate {
    static let shared = ArrivalNotices()
    /// Also in `BGTaskSchedulerPermittedIdentifiers` (`apple/project.yml`).
    static let task = "com.symaira.media.arrivals"
    static let enabledKey = "arrival_notices"

    /// Opens a link in the window; a tap that started the app waits for it.
    var open: ((URL) -> Void)? {
        didSet {
            guard let open, let link = waiting else { return }
            waiting = nil
            open(link)
        }
    }
    private var waiting: URL?

    private var center: UNUserNotificationCenter { .current() }

    func status() async -> UNAuthorizationStatus {
        await center.notificationSettings().authorizationStatus
    }

    private func allowed() async -> Bool {
        guard UserDefaults.standard.object(forKey: Self.enabledKey) as? Bool ?? true else { return false }
        return await status() == .authorized
    }

    /// Asks once, right after a wish: that is when the question makes sense. iOS shows it a
    /// single time; later the switch in Settings leads to the system's own.
    func ask() async {
        guard await status() == .notDetermined,
              (try? await center.requestAuthorization(options: [.alert, .sound])) == true else { return }
        begin()
    }

    /// From here on arrivals are news.
    func begin() {
        guard let server = try? KeychainCredentialStore().load() else { return }
        ArrivalLedger(owner: ArrivalLedger.owner(of: server), since: Int(Date.now.timeIntervalSince1970)).save(to: .standard)
        schedule()
    }

    /// Home listed them: no notice for these.
    func seen(_ arrivals: [Arrival], on server: StoredServer) {
        let now = Int(Date.now.timeIntervalSince1970)
        var ledger = ArrivalLedger.load(for: server, from: .standard, now: now)
        ledger.learn(arrivals, now: now)
        ledger.save(to: .standard)
        center.removeAllDeliveredNotifications()
    }

    /// The next look; iOS picks the moment, by how often the app is used.
    func schedule() {
        let request = BGAppRefreshTaskRequest(identifier: Self.task)
        request.earliestBeginDate = .now + 30 * 60
        // Fails in the simulator and with background refresh turned off; then nothing is told.
        try? BGTaskScheduler.shared.submit(request)
    }

    func refresh() async {
        guard await allowed() else { return }
        schedule()
        for note in await ArrivalCheck.run(store: KeychainCredentialStore(), defaults: .standard) {
            let content = UNMutableNotificationContent()
            content.title = note.title
            content.body = note.body
            content.sound = .default
            content.threadIdentifier = "arrivals"
            if let id = note.titleId { content.userInfo = ["link": TopShelfLink.title(id).url.absoluteString] }
            try? await center.add(UNNotificationRequest(
                identifier: "arrival-\(note.titleId.map(String.init) ?? "several")", content: content, trigger: nil
            ))
        }
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        if let link = (response.notification.request.content.userInfo["link"] as? String).flatMap(URL.init(string:)) {
            if let open { open(link) } else { waiting = link }
        }
        completionHandler()
    }
}

/// Settings: the switch for notices about wishes that came.
struct ArrivalNoticesSection: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase
    @AppStorage(ArrivalNotices.enabledKey) private var enabled = true
    @State private var status: UNAuthorizationStatus?

    var body: some View {
        if model.canRequest || model.canRequestBooks {
            Section {
                Toggle(isOn: Binding(get: { enabled && status == .authorized }, set: change)) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(L("When a Request Arrives"))
                        Text(L("A notice as soon as the app finds it in the library.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                }
                .tint(SymairaTokens.selected)
                .disabled(status == nil || status == .denied)
                if status == .denied {
                    LabeledContent {
                        Button(L("Open…")) {
                            if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
                        }
                        .symairaButtonStyle(.secondary)
                    } label: {
                        Text(L("Notifications for this app are turned off in the system settings.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                }
            } header: {
                Text(L("Notifications"))
            } footer: {
                Text(L("The app looks in the background, and the system decides when. A notice can come hours later."))
            }
            // Also after a visit to the system settings.
            .task(id: scenePhase) { status = await ArrivalNotices.shared.status() }
        }
    }

    private func change(_ on: Bool) {
        enabled = on
        guard on else { return }
        Task {
            if status == .notDetermined { await ArrivalNotices.shared.ask() } else { ArrivalNotices.shared.begin() }
            status = await ArrivalNotices.shared.status()
        }
    }
}
#endif
