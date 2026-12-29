import SwiftUI
import SymairaTheme
import SymmediaKit

/// First screen without a paired server (R44): servers found per Bonjour, or an address; then
/// name and password, or under "Advanced" a one-time code from the web (D76). A single server
/// found in the network is selected on its own. Invitation links open `InvitationSheet`.
struct ConnectView: View {
    enum Method: Hashable { case code, password }

    @Environment(AppModel.self) private var model
    @State private var browser = ServerBrowser()
    @State private var chosen: FoundServer?
    @State private var address = ""
    /// Somebody typed an address: its field stays, also while emptied to start over, until a
    /// server is selected.
    @State private var typed = false
    @FocusState private var addressFocused: Bool
    @State private var method: Method = .password
    @State private var showAdvanced = false
    @State private var code = ""
    @State private var name = ""
    @State private var password = ""
    @State private var totp = ""
    @State private var needsTotp = false
    @State private var expectedServerId: String?
    @State private var working = false
    @State private var failure: String?

    var body: some View {
        SymairaPage(title: L("Connect to Your Server"), subtitle: L("Symaira Media plays what your own server holds.")) {
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                if let notice = model.notice {
                    SymairaNotice(message: notice, tone: .warning, onDismiss: { model.notice = nil })
                }
                serverCard
                SymairaCardSection(L("No Server Yet?"), footer: L("The demo plays short clips of open Blender films. It needs no server and sends nothing.")) {
                    ConnectRow(L("Try Without a Server"), description: L("Library, playback, profiles and requests with demo content.")) {
                        Button(L("Start Demo")) { Task { await model.startDemo() } }
                            .symairaButtonStyle(.secondary)
                            .disabled(working)
                    }
                }
                pairingCard
                if let failure {
                    SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil })
                }
                HStack {
                    Spacer()
                    Button(working ? L("Connecting…") : L("Connect")) { Task { await connect() } }
                        .symairaButtonStyle(.primary)
                        .shortcut(.defaultAction)
                        .disabled(working || !ready)
                }
                if !ready && !working {
                    Text(missingHint)
                        .symairaText(.caption)
                        .foregroundStyle(SymairaTokens.ink3)
                        .frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
        }
        .onAppear {
            // Test switch for automated UI runs: Bonjour triggers macOS's local network prompt,
            // which blocks input until a person answers it (the browse path has its own test).
            if !UserDefaults.standard.bool(forKey: "NoServerBrowse") { browser.start() }
        }
        .onDisappear { browser.stop() }
        .onChange(of: browser.servers) { _, servers in
            // One server in the network: nothing to choose (D76).
            if chosen == nil, address.isEmpty, !typed, servers.count == 1, let only = servers.first {
                choose(only)
            }
        }
        .onChange(of: model.pendingLink, initial: true) { _, link in apply(link) }
        .sheet(isPresented: invitationShown) {
            if case let .invite(server, token) = model.pendingLink {
                InvitationSheet(server: server, token: token)
            }
        }
    }

    private var serverCard: some View {
        SymairaCardSection(L("Server")) {
            if browser.servers.isEmpty {
                SymairaFormRow(L("In this network"), description: browser.status) {
                    if browser.failure == nil {
                        ProgressView()
                            .controlSize(.small)
                            .accessibilityLabel(L("Searching…"))
                    }
                }
            } else {
                ForEach(browser.servers) { server in
                    SymairaFormRow(server.name, description: server.version.map { String(format: L("Version %@"), $0) }) {
                        Button(chosen == server ? L("Selected") : L("Select")) { choose(server) }
                        .symairaButtonStyle(.secondary)
                        .disabled(chosen == server)
                    }
                }
            }
            // The address is needed only when no server shows up; otherwise it waits under Advanced.
            // A server found while somebody types must not take the field away (#26).
            if browser.servers.isEmpty || showAdvanced || !address.isEmpty || typed || addressFocused {
                SymairaFormDivider()
                ConnectRow(L("Address"), description: L("Only needed when the server is not listed.")) {
                    TextField(L("192.168.1.20:8484"), text: $address)
                        .textFieldStyle(.symaira)
                        .frame(maxWidth: 260)
                        .accessibilityLabel(L("Server address"))
                        .focused($addressFocused)
                        .onChange(of: address) { _, text in
                            if !text.isEmpty { typed = true; chosen = nil; expectedServerId = nil }
                        }
                }
            }
        }
    }

    private func choose(_ server: FoundServer) {
        chosen = server
        address = ""
        typed = false
        expectedServerId = server.serverId
    }

    private var pairingCard: some View {
        SymairaCardSection(L("Sign In"), footer: method == .code
            ? L("In the web interface turn on the advanced view under Settings, then Devices, Pair a Device. The code is valid for five minutes and works once.")
            : L("The same name and password as in the web interface.")) {
            if showAdvanced {
                SymairaFormRow(L("Method")) {
                    SymairaSegmentedControl(L("Method"), selection: $method, options: [
                        (value: .password, label: L("Name and Password")),
                        (value: .code, label: L("Code from the Web")),
                    ])
                    .frame(maxWidth: 320)
                }
                SymairaFormDivider()
            }
            switch method {
            case .code:
                ConnectRow(L("Code"), description: L("Eight characters, for example K7QD-2MXA.")) {
                    TextField(L("XXXX-XXXX"), text: $code)
                        .textFieldStyle(.symaira)
                        .frame(maxWidth: 180)
                        .accessibilityLabel(L("Pairing code"))
                }
            case .password:
                ConnectRow(L("Name")) {
                    // Without a label a field is only named by its placeholder, and that goes with the
                    // first letter (#26).
                    TextField(L("Name"), text: $name).textFieldStyle(.symaira).frame(maxWidth: 240)
                        .textContentType(.username)
                        .accessibilityLabel(L("Name"))
                }
                ConnectRow(L("Password")) {
                    SecureField(L("Password"), text: $password).textFieldStyle(.symaira).frame(maxWidth: 240)
                        .textContentType(.password)
                        .accessibilityLabel(L("Password"))
                }
                if needsTotp {
                    ConnectRow(L("Authenticator Code"), description: L("Six digits from your authenticator app.")) {
                        TextField(L("123456"), text: $totp).textFieldStyle(.symaira).frame(maxWidth: 140)
                            .textContentType(.oneTimeCode)
                            .accessibilityLabel(L("Authenticator Code"))
                    }
                }
            }
            SymairaFormDivider()
            ConnectRow(L("Advanced"), description: L("Address and one-time code from the web.")) {
                Toggle(L("Advanced"), isOn: $showAdvanced.animation())
                    .labelsHidden()
                    #if !os(tvOS)
                    .toggleStyle(.switch)
                    #endif
                    .tint(SymairaTokens.selected)
                    .accessibilityLabel(L("Advanced"))
            }
        }
        .onChange(of: showAdvanced) { _, on in
            if !on { method = .password }
        }
    }

    private var invitationShown: Binding<Bool> {
        Binding(
            get: { if case .invite = model.pendingLink { true } else { false } },
            set: { if !$0 { model.pendingLink = nil } }
        )
    }

    private var ready: Bool {
        let hasServer = chosen != nil || AppLink.typedServerURL(address) != nil
        let hasCredentials = method == .code ? !code.trimmingCharacters(in: .whitespaces).isEmpty : !name.isEmpty && !password.isEmpty
        return hasServer && hasCredentials
    }

    private var missingHint: String {
        if chosen == nil && AppLink.typedServerURL(address) == nil {
            return L("Select a server or type its address.")
        }
        return method == .code ? L("Enter the code from the web interface.") : L("Enter name and password.")
    }

    private func apply(_ link: AppLink?) {
        guard case let .pair(server, serverId, linkCode) = link else { return }
        // The link names its server; a server picked automatically from the network gives way.
        chosen = nil
        address = server.absoluteString
        expectedServerId = serverId
        showAdvanced = true
        method = .code
        code = linkCode
        model.pendingLink = nil
    }

    private func connect() async {
        working = true
        failure = nil
        defer { working = false }
        do {
            let url: URL
            if let chosen {
                url = try await ServerBrowser.resolve(chosen)
            } else if let typed = await Pairing.firstAnswering(AppLink.typedServerURLs(address)) {
                url = typed
            } else {
                return
            }
            let pairing: PairingMethod = method == .code
                ? .code(code.trimmingCharacters(in: .whitespaces))
                : .password(name: name, password: password, totp: totp.isEmpty ? nil : totp)
            let stored = try await Pairing.pair(
                server: url, method: pairing, deviceName: ThisDevice.name,
                platform: ThisDevice.platform, expectedServerId: expectedServerId
            )
            password = ""
            await model.didPair(stored)
        } catch let error as PairingError {
            failure = switch error {
            case .notReady: L("This server is not set up yet. Finish the setup in its web interface first.")
            case .serverMismatch: L("A different server answers at this address than the link named. Check the address.")
            }
        } catch let error as APIError {
            if error.code == "second_factor_required" { needsTotp = true }
            failure = error.code == "unauthenticated"
                ? (method == .code ? AppModel.text(forCode: "pairing_code_invalid") : L("Name or password is wrong."))
                : model.message(for: error)
        } catch {
            failure = L("The server could not be found in the network. Type its address instead.")
        }
    }
}

/// A form row whose control stands below its text at accessibility sizes: beside it the text had
/// so little room that words broke in the middle (#26).
// ponytail: goes once the row in CoreKit does this itself.
private struct ConnectRow<Control: View>: View {
    let label: String
    let description: String?
    let control: Control
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    init(_ label: String, description: String? = nil, @ViewBuilder control: () -> Control) {
        self.label = label
        self.description = description
        self.control = control()
    }

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: 0) {
                SymairaFormRow(label, description: description) { EmptyView() }
                control.padding(.bottom, SymairaSpacing.small)
            }
        } else {
            SymairaFormRow(label, description: description) { control }
        }
    }
}

/// Accepting an invitation from `symmedia://invite` (R49, R55): what the account may do and what
/// the owner can see, then name and password for the new account.
struct InvitationSheet: View {
    let server: URL
    let token: String

    @Environment(AppModel.self) private var model
    @State private var info: SymairaPageLoadState<InvitationInfo> = .idle
    @State private var name = ""
    @State private var password = ""
    @State private var working = false
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text(String(format: L("From %@"), server.host() ?? server.absoluteString))
                        .symairaText(.caption)
                        .foregroundStyle(SymairaTokens.ink3)
                }
                switch info {
                case .idle, .loading:
                    Section {
                        ProgressView(L("Loading invitation…"))
                    }
                case let .failed(message):
                    Section {
                        SymairaNotice(message: message, tone: .critical)
                        Button(L("Try Again")) { Task { await load() } }
                    }
                case let .loaded(info):
                    Section(L("Your Account May")) {
                        ForEach(RightsText.lines(for: info.permissions), id: \.self) { line in
                            Text(line)
                        }
                    }
                    Section(L("The Owner Sees")) {
                        LabeledContent(L("Running streams"), value: info.adminVisibility.activeSessions ? L("Yes, while you watch.") : L("No."))
                        LabeledContent(L("Watch history"), value: L("Only with your consent."))
                    }
                }
                Section {
                    TextField(L("Name"), text: $name)
                        .textContentType(.username)
                    SecureField(L("Password"), text: $password)
                        .textContentType(.newPassword)
                } header: {
                    Text(L("New Account"))
                } footer: {
                    Text(L("At least eight characters. You can delete the account in this app at any time."))
                }
                if let failure {
                    Section {
                        SymairaNotice(message: failure, tone: .critical)
                    }
                }
            }
            .formStyle(.grouped)
            .navigationTitle(L("Invitation"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L("Cancel")) { model.pendingLink = nil }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(working ? L("Accepting…") : L("Accept Invitation")) { Task { await accept() } }
                        .disabled(working || name.isEmpty || password.count < 8 || !loaded)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 460, idealWidth: 520, minHeight: 460)
        #endif
        .task { await load() }
    }

    private var loaded: Bool { if case .loaded = info { true } else { false } }

    private func load() async {
        info = .loading
        do {
            info = .loaded(try await Pairing.invitation(at: server, token: token))
        } catch APIError.loginWall {
            info = .failed(AppModel.text(forCode: "login_wall"))
        } catch {
            info = .failed(L("This invitation is no longer valid. Ask for a new one."))
        }
    }

    private func accept() async {
        working = true
        defer { working = false }
        do {
            let stored = try await Pairing.acceptInvitation(
                at: server, token: token, name: name, password: password,
                deviceName: ThisDevice.name, platform: ThisDevice.platform
            )
            await model.didPair(stored)
        } catch {
            failure = model.message(for: error)
        }
    }
}

extension ServerBrowser {
    /// What the search says while no server is listed (also on Apple TV, D88).
    var status: String {
        if failure != nil { return L("Local network access is off. Allow it in System Settings, Privacy & Security, Local Network.") }
        return nothingFound ? L("No server found. If it runs in Docker, type its address.") : L("Searching…")
    }
}

/// Rights as sentences (R49): what an account may do, in the words of the invitation page.
enum RightsText {
    static func lines(for permissions: Permissions) -> [String] {
        var lines: [String] = []
        if permissions.has(.play) { lines.append(L("Watch movies and series")) }
        if permissions.has(.requestMovie) || permissions.has(.requestSeries) { lines.append(L("Request titles that are not here yet")) }
        if permissions.has(.remote) { lines.append(L("Watch away from home")) }
        if let age = permissions.maxAge { lines.append(String(format: L("Titles up to age %d"), age)) }
        if let streams = permissions.streamsMax { lines.append(String(format: L("Up to %d streams at once"), streams)) }
        return lines.isEmpty ? [L("Nothing yet; the owner grants rights later.")] : lines
    }
}
