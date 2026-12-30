#if os(tvOS)
import CoreImage
import CoreImage.CIFilterBuiltins
import SwiftUI
import SymairaTheme
import SymmediaKit

/// Apple TV without a server (M5): pick the server, then sign in with the phone. The TV shows a
/// QR code with the server's `/link` page and the code; a person confirms there and the TV picks
/// up its device token. Name and password stay as the way out (keyboard on screen). With
/// `adding` one more person's account joins the TV (D109).
struct TVConnectView: View {
    enum Step: Equatable {
        case server
        case waiting(DeviceLoginRequest, Discovery, URL)
        case password(URL)
    }

    var adding = false
    @Environment(AppModel.self) private var model
    @State private var browser = ServerBrowser()
    @State private var address = ""
    @State private var step: Step = .server
    @State private var working = false
    @State private var failure: String?
    @State private var name = ""
    @State private var password = ""
    @FocusState private var phoneFocused: Bool

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                Text(adding ? L("Add an Account") : L("Connect to Your Server")).symairaText(.title)
                if adding {
                    Text(L("Someone else in the household signs in with their own account. Everyone keeps their own profiles, history and password; “Who’s watching?” shows all of them."))
                        .symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
                }
                if !adding, let notice = model.notice {
                    SymairaNotice(message: notice, tone: .warning, onDismiss: { model.notice = nil })
                }
                if let failure {
                    SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil })
                }
                switch step {
                case .server: serverStep
                case let .waiting(request, info, url): WaitingForPhone(request: request, info: info, server: url, restart: { Task { await start(url) } }, back: back, paired: finish)
                case let .password(url): passwordStep(url)
                }
            }
            .padding(SymairaSpacing.xLarge)
            .frame(maxWidth: 1200, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        // The whole screen; otherwise the system wallpaper showed beside the column.
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(SymairaTokens.canvas.ignoresSafeArea())
        .onAppear {
            // One more account mostly signs in on the server this TV already uses.
            if adding, address.isEmpty, let server = model.server { address = server.url.absoluteString }
            // A filled address needs one press, so the remote starts there and not on Cancel. The
            // button is enabled only from the next update on; servers found later leave the focus.
            if !address.isEmpty { Task { @MainActor in phoneFocused = true } }
            if !UserDefaults.standard.bool(forKey: "NoServerBrowse") { browser.start() }
        }
        .onDisappear { browser.stop() }
    }

    private var serverStep: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            Text(L("Choose your server. You then confirm this TV on your phone.")).symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
            if browser.servers.isEmpty {
                HStack(spacing: SymairaSpacing.small) {
                    if browser.failure == nil { ProgressView() }
                    Text(browser.status).foregroundStyle(SymairaTokens.ink2)
                }
            }
            ForEach(browser.servers) { server in
                Button {
                    Task { await choose(server) }
                } label: {
                    Label { Text(server.name) } icon: { Image(symairaIcon: .server) }
                }
                .disabled(working)
            }
            Text(L("Server address")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            HStack(spacing: SymairaSpacing.medium) {
                TextField(L("192.168.1.20:8484"), text: $address)
                    .frame(maxWidth: 520)
                    .accessibilityLabel(L("Server address"))
                Button(working ? L("Connecting…") : L("Sign In with Phone")) {
                    Task { if let url = await typedServer() { await start(url) } }
                }
                .disabled(working || AppLink.typedServerURL(address) == nil)
                .focused($phoneFocused)
                Button(L("Name and Password")) {
                    Task { if let url = await typedServer() { step = .password(url) } }
                }
                .disabled(working || AppLink.typedServerURL(address) == nil)
            }
            Divider().padding(.vertical, SymairaSpacing.medium)
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                if adding {
                    Button(L("Cancel")) { model.addingAccount = false }
                        .disabled(working)
                } else {
                    Button(L("Start Demo")) { Task { await model.startDemo() } }
                        .disabled(working)
                    Text(L("The demo plays short clips of open Blender films. It needs no server and sends nothing.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                }
            }
            // Over the whole width, so Down reaches it from the buttons beside the address too;
            // with an address typed the remote did not get here at all (#26).
            .frame(maxWidth: .infinity, alignment: .leading)
            .focusSection()
        }
    }

    /// The typed address; without a scheme the one that answers, https first (#42).
    private func typedServer() async -> URL? {
        working = true
        defer { working = false }
        return await Pairing.firstAnswering(AppLink.typedServerURLs(address))
    }

    /// The first account, or one more on this TV (D109).
    private func finish(_ stored: StoredServer) async {
        if adding {
            await model.addAccount(stored)
        } else {
            await model.didPair(stored)
        }
    }

    private func passwordStep(_ url: URL) -> some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            Text(L("The same name and password as in the web interface.")).symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
            TextField(L("Name"), text: $name).textContentType(.username).frame(maxWidth: 520)
            SecureField(L("Password"), text: $password).textContentType(.password).frame(maxWidth: 520)
            HStack(spacing: SymairaSpacing.medium) {
                Button(working ? L("Connecting…") : L("Connect")) { Task { await signIn(url) } }
                    .disabled(working || name.isEmpty || password.isEmpty)
                Button(L("Back"), action: back)
            }
        }
    }

    private func back() {
        failure = nil
        step = .server
    }

    private func choose(_ server: FoundServer) async {
        working = true
        defer { working = false }
        do {
            await start(try await ServerBrowser.resolve(server), expected: server.serverId)
        } catch {
            failure = L("The server could not be found in the network. Type its address instead.")
        }
    }

    private func start(_ url: URL, expected: String? = nil) async {
        working = true
        failure = nil
        defer { working = false }
        do {
            let (request, info) = try await DeviceLogin.start(
                server: url, deviceName: ThisDevice.name, platform: ThisDevice.platform, expectedServerId: expected
            )
            step = .waiting(request, info, url)
        } catch {
            failure = describe(error)
        }
    }

    private func signIn(_ url: URL) async {
        working = true
        failure = nil
        defer { working = false }
        do {
            let stored = try await Pairing.pair(
                server: url, method: .password(name: name, password: password, totp: nil),
                deviceName: ThisDevice.name, platform: ThisDevice.platform
            )
            password = ""
            await finish(stored)
        } catch let error as APIError where error.code == "unauthenticated" {
            failure = L("Name or password is wrong.")
        } catch let error as APIError where error.code == "second_factor_required" {
            failure = L("This account uses a second factor. Sign in with your phone instead.")
        } catch {
            failure = describe(error)
        }
    }

    private func describe(_ error: Error) -> String {
        switch error {
        case PairingError.notReady: L("This server is not set up yet. Finish the setup in its web interface first.")
        case PairingError.serverMismatch: L("A different server answers at this address than the link named. Check the address.")
        case let error as APIError: model.message(for: error)
        default: L("The server could not be found in the network. Type its address instead.")
        }
    }
}

/// QR code, link and code; asks the server every few seconds until the phone confirmed.
struct WaitingForPhone: View {
    let request: DeviceLoginRequest
    let info: Discovery
    let server: URL
    let restart: () -> Void
    let back: () -> Void
    let paired: (StoredServer) async -> Void
    @State private var denied = false

    var body: some View {
        HStack(alignment: .top, spacing: SymairaSpacing.xLarge) {
            if let link = request.verificationUrlComplete, let image = QRCode.image(for: link) {
                Image(uiImage: image)
                    .interpolation(.none)
                    .resizable()
                    .frame(width: 460, height: 460)
                    .clipShape(RoundedRectangle(cornerRadius: SymairaRadius.card))
                    .accessibilityLabel(L("QR code to sign in this TV"))
            }
            VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                Text(L("Scan the code with your phone")).symairaText(.title)
                Text(String(format: L("Or open %@ and type this code:"), request.verificationUrl ?? server.appendingPathComponent("link").absoluteString))
                    .symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
                Text(request.code)
                    .font(SymairaFont.font(size: 38, weight: 600, relativeTo: .largeTitle))  // 76 pt on the TV
                    .monospaced()
                    .accessibilityLabel(request.code.map(String.init).joined(separator: " "))
                if denied {
                    SymairaNotice(message: L("The sign-in was refused on the phone."), tone: .critical)
                    Button(L("Try Again"), action: restart)
                } else {
                    HStack(spacing: SymairaSpacing.small) {
                        ProgressView()
                        Text(String(format: L("Waiting for confirmation on %@ …"), info.name)).foregroundStyle(SymairaTokens.ink2)
                    }
                }
                Button(L("Back"), action: back)
            }
        }
        .task(id: request.id) { await waitForPhone() }
    }

    private func waitForPhone() async {
        denied = false
        let interval = Duration.seconds(max(request.interval, 1))
        while !Task.isCancelled {
            try? await Task.sleep(for: interval)
            guard !Task.isCancelled else { return }
            switch try? await DeviceLogin.poll(server: server, info: info, request: request) {
            case let .approved(stored):
                await paired(stored)
                return
            case .denied:
                denied = true
                return
            case .expired:
                // Ten minutes are up: a fresh code, so the TV never shows a dead one.
                restart()
                return
            case .pending, nil:
                continue
            }
        }
    }
}

enum QRCode {
    /// The text as a crisp QR code; scaled with `.interpolation(.none)`. The white quiet zone of four
    /// modules is part of the image, so the code scans in the dark theme too.
    static func image(for text: String) -> UIImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        let scale: CGFloat = 12
        guard let code = filter.outputImage?.transformed(by: CGAffineTransform(scaleX: scale, y: scale)) else { return nil }
        let quiet = CIImage(color: .white).cropped(to: code.extent.insetBy(dx: -4 * scale, dy: -4 * scale))
        let output = code.composited(over: quiet)
        guard let cgImage = CIContext().createCGImage(output, from: output.extent) else { return nil }
        return UIImage(cgImage: cgImage)
    }
}

/// "Who's watching?" (M5, R14, D139): one press on a tile and the TV starts, for one person or
/// for several together. The remote starts on the last choice. With several accounts on this TV
/// everyone's profiles show, named with their account (D109); a group that has no tile yet is put
/// together under "Several Together", one more account joins with "Add Account".
struct ProfileChooser: View {
    private typealias Watcher = AppModel.CompanionCandidate

    private enum Tile: Hashable {
        case watchers([AppModel.Companion])
        case others, addAccount
    }

    @Environment(AppModel.self) private var model
    /// The profile to switch to, asking for a PIN where the server needs one.
    @State private var target: Profile?
    /// Who watches once the leader's profile is the active one.
    @State private var chosen: [Watcher] = []
    @State private var pickingGroup = false
    @State private var picked: Set<AppModel.Companion> = []
    @State private var working = false
    @FocusState private var focus: Tile?
    /// The tile the remote returns to from the group step.
    @State private var returnsTo: Tile?

    var body: some View {
        VStack(spacing: SymairaSpacing.xLarge) {
            if pickingGroup { groupStep } else { tiles }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(SymairaTokens.canvas.ignoresSafeArea())
        // Menu goes back: from the group to the tiles, from the tiles to Home when somebody was
        // watching already; at the start it leaves the app (nil).
        .onExitCommand(perform: pickingGroup ? { returnsTo = .others; pickingGroup = false }
            : model.watchersChosen ? { model.choosesProfile = false } : nil)
        .profileSwitcher(target: $target, onSwitched: { Task { await finish() } })
    }

    /// The account under each tile only when more than one account is signed in here.
    private var namesAccounts: Bool { !model.otherAccounts.isEmpty }

    private var tiles: some View {
        Group {
            Text(L("Who's watching?")).symairaText(.title)
            TileRow {
                ForEach(model.everyone) { person in
                    tile([person]) { start([person]) }
                }
                ForEach(model.groups, id: \.self) { group in
                    tile(group) { start(group) }
                }
                if model.offersOtherGroups {
                    iconTile(.team, title: L("Several Together"), caption: L("Choose who")) {
                        picked = []
                        pickingGroup = true
                    }
                    .focused($focus, equals: .others)
                }
                // The demo has no server to add an account to.
                if !model.isDemo {
                    iconTile(.userAdd, title: L("Add Account"), caption: L("Own sign-in")) { model.addingAccount = true }
                        .focused($focus, equals: .addAccount)
                }
            }
            .disabled(working)
            .defaultFocus($focus, returnsTo ?? model.recentWatchers.first.map(Tile.watchers), priority: .userInitiated)
        }
    }

    private var groupStep: some View {
        let group = model.everyone.filter { picked.contains($0.companion) }
        return Group {
            Text(L("Who's watching together?")).symairaText(.title)
            TileRow {
                ForEach(model.everyone) { person in
                    let on = picked.contains(person.companion)
                    tile([person], selected: on) {
                        if on { picked.remove(person.companion) } else { picked.insert(person.companion) }
                    }
                }
            }
            Button(L("Continue")) { start(group) }
                .symairaButtonStyle(.primary)
                .disabled(working || model.leader(of: group) == nil)
            // Two and more that cannot watch together: always a child without its own account.
            Text(group.count > 1 && model.leader(of: group) == nil ? L("A child profile watches together with an adult of its own account.") : " ")
                .symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
        }
    }

    /// The leader's account and profile become the active ones, then the others join.
    private func start(_ watchers: [Watcher]) {
        guard !working, let leader = watchers.count == 1 ? watchers.first : model.leader(of: watchers) else { return }
        chosen = watchers
        Task {
            working = true
            defer { working = false }
            if let other = model.otherAccounts.first(where: { $0.id == leader.account.id }) { await model.activate(other) }
            if leader.profile.id == model.profiles?.activeProfileId {
                await finish()
            } else {
                // As the server knows it now; leaving a child profile asks for the PIN there.
                target = model.profiles?.profiles.first { $0.id == leader.profile.id }
            }
        }
    }

    private func finish() async {
        let failed = await model.watch(with: chosen)
        if !failed.isEmpty {
            model.notice = String(format: L("%@ cannot watch along right now. Choose that profile once on its own on this TV."),
                                  failed.joined(separator: ", "))
        }
    }

    // MARK: Tiles

    /// One person, or several who watch together. In the group step `selected` marks who is in.
    private func tile(_ watchers: [Watcher], selected: Bool? = nil, action: @escaping () -> Void) -> some View {
        let names = watchers.map(\.profile.name).formatted(.list(type: .and))
        let caption = watchers.count > 1 ? L("Together") : selected == true ? L("Watching along") : watchers.first.map(caption) ?? " "
        return Button(action: action) {
            face(title: names, caption: caption, selected: selected == true) {
                if watchers.count == 1 {
                    Text(initial(watchers[0]))
                        .font(SymairaFont.font(size: 36, weight: 600, relativeTo: .largeTitle))  // 72 pt on the TV
                        .foregroundStyle(selected == true ? AnyShapeStyle(SymairaTokens.onSelected) : AnyShapeStyle(.primary))
                } else {
                    // Everyone's initial on a disc of its own, so a group differs from a person.
                    HStack(spacing: -12) {
                        ForEach(watchers.prefix(3)) { person in
                            Text(initial(person))
                                .font(SymairaFont.font(size: 20, weight: 600, relativeTo: .title))
                                .frame(width: watchers.count > 2 ? 64 : 84, height: watchers.count > 2 ? 64 : 84)
                                .background(SymairaTokens.canvas, in: Circle())
                                .overlay(Circle().strokeBorder(SymairaTokens.selection, lineWidth: 3))
                        }
                    }
                }
            }
        }
        .buttonStyle(.card)
        .focused($focus, equals: .watchers(watchers.map(\.companion)))
        .accessibilityLabel(watchers.count > 1 ? String(format: L("%@, together"), names) : watchers.first.map(label) ?? names)
        .accessibilityAddTraits(selected == true ? .isSelected : [])
    }

    private func iconTile(_ icon: SymairaIcon, title: String, caption: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            face(title: title, caption: caption) {
                Image(symairaIcon: icon).resizable().scaledToFit().frame(width: 64, height: 64)
            }
        }
        .buttonStyle(.card)
        .accessibilityLabel(title)
    }

    private func face<Picture: View>(title: String, caption: String, selected: Bool = false,
                                     @ViewBuilder picture: () -> Picture) -> some View {
        VStack(spacing: SymairaSpacing.small) {
            picture()
                .frame(width: 180, height: 180)
                .background(selected ? SymairaTokens.selected : SymairaTokens.selection,
                            in: RoundedRectangle(cornerRadius: SymairaRadius.panel))
            Text(title).symairaText(.bodyEmphasized).lineLimit(2).multilineTextAlignment(.center)
            // Every tile keeps the line, so names and tiles line up. Primary text: the focused card
            // is a lighter grey, on which the quiet caption colour is unreadable.
            Text(caption).symairaText(.caption, respectsForeground: false).foregroundStyle(SymairaTokens.ink)
                .accessibilityHidden(true)
        }
        .frame(maxWidth: 280)
        .padding(SymairaSpacing.medium)
    }

    private func initial(_ person: Watcher) -> String { String(person.profile.name.prefix(1)).uppercased() }

    private func caption(_ person: Watcher) -> String {
        // The account says nothing new when it is called like the profile.
        let account = person.account.stored.accountName
        let parts = [person.profile.isChild ? L("Child") : nil, namesAccounts && account != person.profile.name ? account : nil].compactMap { $0 }
        return parts.isEmpty ? " " : parts.joined(separator: " · ")
    }

    private func label(_ person: Watcher) -> String {
        let base = person.profile.isChild ? String(format: L("%@, child profile"), person.profile.name) : person.profile.name
        return namesAccounts ? String(format: L("%@, account %@"), base, person.account.stored.accountName) : base
    }
}

/// Tiles of "Who's watching?" centred as one row, so the remote moves straight down to the buttons
/// below; only more tiles than fit the screen scroll sideways (several accounts, D109).
private struct TileRow<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .top, spacing: SymairaSpacing.xLarge) { content }
            ScrollView(.horizontal) {
                HStack(alignment: .top, spacing: SymairaSpacing.xLarge) { content }
                    .padding(SymairaSpacing.large)
            }
            .scrollClipDisabled()
        }
    }
}
#endif
