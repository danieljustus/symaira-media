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

/// "Who's watching?" (M5, R14): profiles as large focusable tiles at every start, followed by an
/// optional step "Who is watching along?" for adult profiles (issue #77). With several accounts on
/// this TV every account's profiles show, named with their account; one more account joins with
/// "Add Account" (D109).
struct ProfileChooser: View {
    @Environment(AppModel.self) private var model
    @State private var target: Profile?
    @State private var pickingCompanions = false
    @State private var companions: Set<Int> = []
    @State private var otherCompanions: Set<AppModel.Companion> = []
    @State private var working = false
    @FocusState private var focusedProfile: Int?
    /// The profile the remote returns to from the companion step.
    @State private var returnsTo: Int?

    var body: some View {
        VStack(spacing: SymairaSpacing.xLarge) {
            if pickingCompanions {
                companionStep
            } else {
                primaryStep
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(SymairaTokens.canvas.ignoresSafeArea())
        // Menu corrects a wrong first choice; on the first step it leaves the app (nil).
        .onExitCommand(perform: pickingCompanions ? { backToProfiles() } : nil)
        .profileSwitcher(target: $target, onSwitched: { finishPrimary() })
    }

    private func backToProfiles() {
        returnsTo = model.profiles?.activeProfileId
        pickingCompanions = false
    }

    /// The account under each tile only when more than one account is signed in here.
    private var namesAccounts: Bool { !model.otherAccounts.isEmpty }

    private var primaryStep: some View {
        Group {
            Text(L("Who's watching?")).symairaText(.title)
            TileRow {
                ForEach(model.profiles?.profiles ?? []) { profile in
                    tile(profile, account: model.server?.accountName) {
                        if profile.id == model.profiles?.activeProfileId {
                            finishPrimary()
                        } else {
                            target = profile
                        }
                    }
                    .focused($focusedProfile, equals: profile.id)
                }
                ForEach(model.otherAccounts) { other in
                    ForEach(other.profiles) { profile in
                        tile(profile, account: other.stored.accountName) {
                            Task { await choose(profile, of: other) }
                        }
                    }
                }
                // The demo has no server to add an account to.
                if !model.isDemo { addAccountTile }
            }
            .disabled(working)
            .defaultFocus($focusedProfile, returnsTo, priority: .userInitiated)
        }
    }

    private var addAccountTile: some View {
        Button { model.addingAccount = true } label: {
            VStack(spacing: SymairaSpacing.small) {
                Image(symairaIcon: .userAdd)
                    .resizable()
                    .scaledToFit()
                    .frame(width: 64, height: 64)
                    .frame(width: 180, height: 180)
                    .background(SymairaTokens.selection, in: RoundedRectangle(cornerRadius: SymairaRadius.panel))
                Text(L("Add Account")).symairaText(.bodyEmphasized)
                Text(L("Own sign-in")).symairaText(.caption, respectsForeground: false).foregroundStyle(SymairaTokens.ink)
            }
            .padding(SymairaSpacing.medium)
        }
        .buttonStyle(.card)
        .accessibilityLabel(L("Add Account"))
    }

    private func tile(_ profile: Profile, account: String?, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            VStack(spacing: SymairaSpacing.small) {
                Text(String(profile.name.prefix(1)).uppercased())
                    .font(SymairaFont.font(size: 36, weight: 600, relativeTo: .largeTitle))  // 72 pt on the TV
                    .frame(width: 180, height: 180)
                    .background(SymairaTokens.selection, in: RoundedRectangle(cornerRadius: SymairaRadius.panel))
                Text(profile.name).symairaText(.bodyEmphasized)
                // Every tile keeps the line, so names and tiles line up.
                Text(caption(profile, account: account)).symairaText(.caption, respectsForeground: false).foregroundStyle(SymairaTokens.ink)
                    .accessibilityHidden(true)
            }
            .padding(SymairaSpacing.medium)
        }
        .buttonStyle(.card)
        .accessibilityLabel(label(profile, account: account))
    }

    private func caption(_ profile: Profile, account: String?) -> String {
        let parts = [profile.isChild ? L("Child") : nil, namesAccounts ? account : nil].compactMap { $0 }
        return parts.isEmpty ? " " : parts.joined(separator: " · ")
    }

    private func label(_ profile: Profile, account: String?) -> String {
        let base = profile.isChild ? String(format: L("%@, child profile"), profile.name) : profile.name
        guard namesAccounts, let account else { return base }
        return String(format: L("%@, account %@"), base, account)
    }

    /// A profile of another account: that account becomes the active one, then the switch runs
    /// as within one account (PIN when leaving a child profile there).
    private func choose(_ profile: Profile, of other: AppModel.OtherAccount) async {
        working = true
        defer { working = false }
        await model.activate(other)
        if profile.id == model.profiles?.activeProfileId {
            finishPrimary()
        } else if let fresh = model.profiles?.profiles.first(where: { $0.id == profile.id }) {
            target = fresh
        }
    }

    private var companionStep: some View {
        let others = (model.profiles?.profiles ?? []).filter { $0.id != model.profiles?.activeProfileId }
        return Group {
            Text(L("Who is watching along?")).symairaText(.title)
            TileRow {
                ForEach(others) { profile in
                    companionTile(profile, account: model.server?.accountName, on: companions.contains(profile.id)) {
                        if companions.contains(profile.id) { companions.remove(profile.id) } else { companions.insert(profile.id) }
                    }
                }
                ForEach(model.otherCompanionCandidates) { candidate in
                    companionTile(candidate.profile, account: candidate.account.stored.accountName,
                                  on: otherCompanions.contains(candidate.companion)) {
                        if otherCompanions.contains(candidate.companion) {
                            otherCompanions.remove(candidate.companion)
                        } else {
                            otherCompanions.insert(candidate.companion)
                        }
                    }
                }
            }
            HStack(spacing: SymairaSpacing.large) {
                Button(companions.isEmpty && otherCompanions.isEmpty ? L("Just me") : L("Continue")) {
                    Task { await finishCompanions() }
                }
                .symairaButtonStyle(.primary)
                .disabled(working)
            }
        }
    }

    private func companionTile(_ profile: Profile, account: String?, on: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            VStack(spacing: SymairaSpacing.small) {
                Text(String(profile.name.prefix(1)).uppercased())
                    .font(SymairaFont.font(size: 36, weight: 600, relativeTo: .largeTitle))
                    .foregroundStyle(on ? AnyShapeStyle(SymairaTokens.onSelected) : AnyShapeStyle(.primary))
                    .frame(width: 160, height: 160)
                    .background(on ? SymairaTokens.selected : SymairaTokens.selection,
                                in: RoundedRectangle(cornerRadius: SymairaRadius.panel))
                Text(profile.name).symairaText(.bodyEmphasized)
                // Primary text: the focused card is a lighter grey, on which the quiet caption
                // colour is unreadable.
                Text(on ? L("Watching along") : caption(profile, account: account))
                    .symairaText(.caption, respectsForeground: false)
                    .foregroundStyle(SymairaTokens.ink)
            }
            .padding(SymairaSpacing.medium)
        }
        .buttonStyle(.card)
        .accessibilityLabel(label(profile, account: account))
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    private func finishCompanions() async {
        working = true
        defer { working = false }
        model.watchingWith = companions
        model.watchingWithOthers = otherCompanions
        let failed = await model.prepareCompanions()
        if !failed.isEmpty {
            model.notice = String(format: L("%@ cannot watch along right now. Choose that profile once on its own on this TV."),
                                  failed.joined(separator: ", "))
        }
        model.choosesProfile = false
    }

    private func finishPrimary() {
        let profiles = model.profiles?.profiles ?? []
        let active = model.profiles?.active
        // Child profiles never add other profiles; alone on the TV skips directly to Home.
        if active?.isChild != true, profiles.count > 1 || !model.otherCompanionCandidates.isEmpty {
            companions = []
            otherCompanions = []
            pickingCompanions = true
        } else {
            model.watchingWith = []
            model.watchingWithOthers = []
            model.choosesProfile = false
        }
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
