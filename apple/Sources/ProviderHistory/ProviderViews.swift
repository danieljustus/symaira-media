import MediaApp
import SwiftUI
import SymairaTheme
import SymmediaKit
import WebKit

/// Localized text of the provider screens (English source, German in `Localizable.xcstrings`).
func L(_ key: String) -> String {
    Bundle.module.localizedString(forKey: key, value: key, table: nil)
}

/// Wires the provider history into the shared app: a settings section and the fetch on activation.
/// Only the self-build app calls this (ADR 0007).
@MainActor
public enum ProviderHistoryFeature {
    public static func install(on model: AppModel, sync: ProviderSync = ProviderSync(jar: WebKitCookieJar())) {
        model.settingsExtension = { AnyView(ProviderSection(sync: sync)) }
        model.onActive = { [weak model] in
            guard let model, let target = SyncTarget(model) else { return }
            await sync.syncDue(client: target.client, serverId: target.serverId, profileId: target.profileId)
        }
    }
}

/// Server, device token and active profile an import goes to; nil in the demo.
struct SyncTarget {
    var client: APIClient
    var serverId: String
    var profileId: Int
    var profileName: String

    @MainActor init?(_ model: AppModel) {
        guard !model.isDemo, let live = model.service as? LiveMediaService, let server = model.server,
              let profile = model.profiles?.active else { return nil }
        client = live.client
        serverId = server.serverId
        profileId = profile.id
        profileName = profile.name
    }
}

/// The app's WebKit store, where the provider sign-in happens. Nothing of it leaves the device.
@MainActor
public final class WebKitCookieJar: CookieJar {
    public init() {}

    public func cookies(for provider: Provider) async -> [HTTPCookie] {
        await WKWebsiteDataStore.default().httpCookieStore.allCookies().filter(provider.owns(cookie:))
    }

    public func store(_ cookies: [HTTPCookie]) async {
        let store = WKWebsiteDataStore.default().httpCookieStore
        for cookie in cookies { await store.setCookie(cookie) }
    }

    public func remove(_ provider: Provider) async {
        let store = WKWebsiteDataStore.default(), types = WKWebsiteDataStore.allWebsiteDataTypes()
        let records = await store.dataRecords(ofTypes: types)
            .filter { record in provider.domains.contains { record.displayName == $0 || record.displayName.hasSuffix("." + $0) } }
        await store.removeData(ofTypes: types, for: records)
    }
}

extension ProviderSync.Note {
    var text: String {
        switch self {
        case .signedOut: L("Sign-in expired. Fetch again to sign in.")
        case let .otherAccount(label?): String(format: L("%@ is now active at the provider. Nothing was imported; fetch again to confirm."), label)
        case .otherAccount(nil): L("Another account is active at the provider. Nothing was imported; fetch again to confirm.")
        case .failed: L("The last automatic fetch failed. It is tried again later.")
        }
    }
}

/// Settings section of the self-build app: one row per provider (R15).
struct ProviderSection: View {
    let sync: ProviderSync
    @Environment(AppModel.self) private var model
    @State private var open: Provider?
    @State private var disconnecting: Provider?

    var body: some View {
        Section {
            if SyncTarget(model) == nil {
                VStack(alignment: .leading, spacing: 2) {
                    Text(L("Not available"))
                    Text(L("Connect to your server to fetch your history from streaming services."))
                        .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                }
            } else {
                ForEach(Provider.allCases) { provider in row(provider) }
            }
        } header: {
            Text(L("Streaming Services"))
        } footer: {
            Text(L("You sign in on the provider's own page; Symaira Media never sees your password. The session stays on this iPhone. Only the titles and times you watched go to your server, for the active profile."))
        }
        .sheet(item: $open) { provider in
            if #available(iOS 26.0, macOS 26.0, *) {
                ConnectSheet(provider: provider, sync: sync)
            } else {
                SymairaNotice(message: L("Signing in to a provider needs iOS 26 or later."), tone: .warning)
                    .padding(SymairaSpacing.large)
            }
        }
        .confirmationDialog(L("Disconnect?"), isPresented: Binding(get: { disconnecting != nil }, set: { if !$0 { disconnecting = nil } }),
                            titleVisibility: .visible, presenting: disconnecting) { provider in
            Button(String(format: L("Disconnect %@"), provider.name), role: .destructive) {
                Task { await sync.disconnect(provider) }
            }
            Button(L("Cancel"), role: .cancel) {}
        } message: { _ in
            Text(L("Signs the app out at the provider. The history already on your server stays."))
        }
    }

    private func row(_ provider: Provider) -> some View {
        let link = sync.links[provider]
        return LabeledContent {
            HStack(spacing: SymairaSpacing.small) {
                Button(link == nil ? L("Connect") : L("Fetch")) { open = provider }
                    .symairaButtonStyle(link == nil ? .primary : .secondary)
                    .disabled(sync.running.contains(provider))
                    .accessibilityIdentifier("provider-" + provider.rawValue)
                if let link {
                    Menu {
                        Toggle(L("Fetch Automatically"), isOn: Binding(get: { link.automatic }, set: { sync.setAutomatic(provider, $0) }))
                        Button(L("Disconnect…"), role: .destructive) { disconnecting = provider }
                    } label: {
                        Image(symairaIcon: .more).accessibilityLabel(String(format: L("%@ Options"), provider.name))
                    }
                }
            }
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                Text(provider.name)
                Text(description(provider, link)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            }
        }
    }

    private func description(_ provider: Provider, _ link: ProviderLink?) -> String {
        if sync.running.contains(provider) { return L("Fetching…") }
        if let note = sync.notes[provider] { return note.text }
        guard let link else { return L("Not connected") }
        var parts = [String(format: L("Fetched %@"), link.lastFetch.formatted(.relative(presentation: .named)))]
        if let report = link.lastReport { parts.append(String(format: L("%d new"), report.imported)) }
        if let label = link.accountLabel { parts.append(label) }
        parts.append(link.automatic ? L("automatic") : L("manual"))
        return parts.joined(separator: " · ")
    }
}

/// Sign-in in WebKit, preview, profile confirmation, upload (R15). A known connection with the
/// same account uploads directly; an expired login shows the provider page again.
@available(iOS 26.0, macOS 26.0, *)
struct ConnectSheet: View {
    let provider: Provider
    let sync: ProviderSync
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var page: WebPage = {
        var configuration = WebPage.Configuration()
        configuration.websiteDataStore = .default()
        // Mobile Safari token so providers serve their regular mobile website.
        configuration.applicationNameForUserAgent = "Version/26.0 Mobile/15E148 Safari/604.1"
        return WebPage(configuration: configuration)
    }()
    @State private var showsBrowser = false
    @State private var busy = false
    @State private var result: FetchResult?
    @State private var report: Uploader.Report?
    @State private var accountChanged = false
    @State private var confirmed = false
    @State private var automatic = true
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            Group {
                if let report { done(report) }
                else if let result { review(result) }
                else if showsBrowser { browser }
                else { ProgressView(L("Fetching your history…")) }
            }
            .navigationTitle(provider.name)
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(report == nil ? L("Cancel") : L("Done")) { dismiss() } }
            }
        }
        .task { await start() }
    }

    private var browser: some View {
        WebView(page)
            .overlay {
                if busy { ProgressView(L("Fetching your history…")).padding(SymairaSpacing.large).background(.regularMaterial, in: RoundedRectangle(cornerRadius: 20)) }
            }
            .safeAreaInset(edge: .bottom) {
                VStack(spacing: SymairaSpacing.small) {
                    if let failure {
                        SymairaNotice(message: failure, tone: .critical)
                    } else {
                        Text(L("Sign in and choose your profile. Then tap Fetch History."))
                            .font(SymairaTypography.caption).foregroundStyle(SymairaTokens.ink2).multilineTextAlignment(.center)
                    }
                    Button(L("Fetch History")) { Task { await fetch(silent: false) } }
                        .symairaButtonStyle(.primary)
                        .disabled(busy || page.isLoading || !provider.owns(page.url))
                        .accessibilityIdentifier("fetchHistoryButton")
                }
                .padding(SymairaSpacing.large)
                .background(.bar)
            }
    }

    private func review(_ result: FetchResult) -> some View {
        let profile = SyncTarget(model)?.profileName ?? ""
        return Form {
            if accountChanged {
                Section {
                    SymairaNotice(message: L("This profile imported from another account of this provider so far. Import only if the history below belongs to the profile."), tone: .warning)
                }
            }
            if let failure {
                Section {
                    SymairaNotice(message: failure, tone: .critical)
                }
            }
            Section {
                Text(String(format: L("%d entries found"), result.entries.count))
                if let label = result.accountLabel {
                    LabeledContent(String(format: L("%@ profile"), provider.name), value: label)
                }
                if let oldest = result.oldest, let newest = result.newest {
                    LabeledContent(L("Period"), value: "\(oldest.formatted(date: .abbreviated, time: .omitted)) – \(newest.formatted(date: .abbreviated, time: .omitted))")
                }
            } header: {
                Text(L("Preview"))
            } footer: {
                Text(String(format: L("Fetched directly from your %@ account. Entries already on the server are not imported twice."), provider.name))
            }
            Section {
                Toggle(String(format: L("This history belongs to %@"), profile), isOn: $confirmed)
                    .tint(SymairaTokens.selected)
                    .accessibilityIdentifier("confirmImportProfile")
                Toggle(L("Fetch Automatically"), isOn: $automatic)
                    .tint(SymairaTokens.selected)
            } header: {
                Text(L("Profile"))
            } footer: {
                Text(L("Automatic: the app fetches new entries when you open it, at most every 6 hours, and only while the same provider profile is active."))
            }
            Section {
                Button(L("Import History")) { Task { await commit(result) } }
                    .symairaButtonStyle(.primary)
                    .disabled(!confirmed || busy)
                    .accessibilityIdentifier("commitImportButton")
                Button(L("Choose Another Profile at the Provider")) {
                    self.result = nil
                    confirmed = false
                    showsBrowser = true
                    Task { do { for try await _ in page.load(URLRequest(url: provider.startURL)) {} } catch {} }
                }
                .symairaButtonStyle(.secondary)
            }
        }
        .formStyle(.grouped)
    }

    private func done(_ report: Uploader.Report) -> some View {
        SymairaEmptyState(
            icon: .success, title: L("History imported"),
            message: String(format: L("%d new, %d already there. %d matched to titles, %d still open in your history."),
                            report.imported, report.duplicates, report.matched, report.pending)
        )
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// Known connection: fetch straight away. Otherwise, or with an expired login: the provider page.
    private func start() async {
        automatic = sync.links[provider]?.automatic ?? true
        if sync.links[provider] != nil, await fetch(silent: true) { return }
        showsBrowser = true
        do { for try await _ in page.load(URLRequest(url: provider.startURL)) {} } catch {}
    }

    @discardableResult
    private func fetch(silent: Bool) async -> Bool {
        guard !busy else { return false }
        busy = true
        failure = nil
        defer { busy = false }
        do {
            let fetched = try await sync.fetch(provider)
            let key = Uploader.accountKey(provider: provider, accountId: fetched.accountId)
            if let link = sync.links[provider], let target = SyncTarget(model),
               link.accountKey == key, link.serverId == target.serverId, link.profileId == target.profileId {
                // Same account and profile as confirmed before: no second confirmation.
                return await upload(fetched, automatic: link.automatic, confirmChange: false)
            }
            accountChanged = sync.links[provider].map { $0.accountKey != key } ?? false
            confirmed = false
            result = fetched
            return true
        } catch FetchError.notSignedIn where silent {
            return false
        } catch {
            failure = Self.text(for: error)
            return false
        }
    }

    private func commit(_ result: FetchResult) async {
        busy = true
        defer { busy = false }
        _ = await upload(result, automatic: automatic, confirmChange: accountChanged)
    }

    private func upload(_ result: FetchResult, automatic: Bool, confirmChange: Bool) async -> Bool {
        guard let target = SyncTarget(model) else {
            failure = L("Connect to your server first.")
            return false
        }
        do {
            report = try await sync.commit(result, client: target.client, serverId: target.serverId, profileId: target.profileId,
                                           automatic: automatic, confirmAccountChange: confirmChange)
            self.result = nil
            return true
        } catch let error as APIError where error.code == "provider_account_changed" {
            // The server knows another account for this profile: the person decides (R15).
            accountChanged = true
            confirmed = false
            self.result = result
            return true
        } catch {
            failure = model.message(for: error)
            self.result = self.result ?? result
            return false
        }
    }

    static func text(for error: Error) -> String {
        switch error as? FetchError {
        case .notSignedIn: L("You are not signed in yet. Sign in on the provider's page and choose your profile.")
        case .emptyHistory: L("The provider reports no history for this profile.")
        default: L("The provider returned an unexpected history. Nothing was imported; try again later.")
        }
    }
}
