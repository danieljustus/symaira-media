#if os(tvOS)
import CoreImage
import CoreImage.CIFilterBuiltins
import SwiftUI
import SymairaTheme
import SymmediaKit

/// Apple TV without a server (M5): pick the server, then sign in with the phone. The TV shows a
/// QR code with the server's `/link` page and the code; a person confirms there and the TV picks
/// up its device token. Name and password stay as the way out (keyboard on screen).
struct TVConnectView: View {
    enum Step: Equatable {
        case server
        case waiting(DeviceLoginRequest, Discovery, URL)
        case password(URL)
    }

    @Environment(AppModel.self) private var model
    @State private var browser = ServerBrowser()
    @State private var address = ""
    @State private var step: Step = .server
    @State private var working = false
    @State private var failure: String?
    @State private var name = ""
    @State private var password = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                Text(L("Connect to Your Server")).symairaText(.title)
                if let notice = model.notice {
                    SymairaNotice(message: notice, tone: .warning, onDismiss: { model.notice = nil })
                }
                if let failure {
                    SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil })
                }
                switch step {
                case .server: serverStep
                case let .waiting(request, info, url): WaitingForPhone(request: request, info: info, server: url, restart: { Task { await start(url) } }, back: back)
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
        .onAppear { if !UserDefaults.standard.bool(forKey: "NoServerBrowse") { browser.start() } }
        .onDisappear { browser.stop() }
    }

    private var serverStep: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            Text(L("Choose your server. You then confirm this TV on your phone.")).symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
            if browser.servers.isEmpty {
                HStack(spacing: SymairaSpacing.small) {
                    if browser.failure == nil { ProgressView() }
                    Text(browser.failure == nil ? L("Searching…") : L("Local network access is off. Allow it in System Settings, Privacy & Security, Local Network.")).foregroundStyle(SymairaTokens.ink2)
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
                    if let url = AppLink.typedServerURL(address) { Task { await start(url) } }
                }
                .disabled(working || AppLink.typedServerURL(address) == nil)
                Button(L("Name and Password")) {
                    if let url = AppLink.typedServerURL(address) { step = .password(url) }
                }
                .disabled(working || AppLink.typedServerURL(address) == nil)
            }
            Divider().padding(.vertical, SymairaSpacing.medium)
            Button(L("Start Demo")) { Task { await model.startDemo() } }
                .disabled(working)
            Text(L("The demo plays short clips of open Blender films. It needs no server and sends nothing.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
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
            await model.didPair(stored)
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
        case let error as APIError where error.code != nil: model.message(for: error)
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
    @Environment(AppModel.self) private var model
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
                await model.didPair(stored)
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
/// optional step "Who is watching along?" for adult profiles when the account has more than one
/// profile (issue #77).
struct ProfileChooser: View {
    @Environment(AppModel.self) private var model
    @State private var target: Profile?
    @State private var pickingCompanions = false
    @State private var companions: Set<Int> = []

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
        .profileSwitcher(target: $target, onSwitched: { finishPrimary() })
    }

    private var primaryStep: some View {
        Group {
            Text(L("Who's watching?")).symairaText(.title)
            HStack(alignment: .top, spacing: SymairaSpacing.xLarge) {
                ForEach(model.profiles?.profiles ?? []) { profile in
                    Button {
                        if profile.id == model.profiles?.activeProfileId {
                            finishPrimary()
                        } else {
                            target = profile
                        }
                    } label: {
                        VStack(spacing: SymairaSpacing.small) {
                            Text(String(profile.name.prefix(1)).uppercased())
                                .font(SymairaFont.font(size: 36, weight: 600, relativeTo: .largeTitle))  // 72 pt on the TV
                                .frame(width: 180, height: 180)
                                .background(SymairaTokens.selection, in: RoundedRectangle(cornerRadius: SymairaRadius.panel))
                            Text(profile.name).symairaText(.bodyEmphasized)
                            // Every tile keeps the line, so names and tiles line up.
                            Text(L("Child")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                                .opacity(profile.isChild ? 1 : 0)
                                .accessibilityHidden(true)
                        }
                        .padding(SymairaSpacing.medium)
                    }
                    .buttonStyle(.card)
                    .accessibilityLabel(profile.isChild ? String(format: L("%@, child profile"), profile.name) : profile.name)
                }
            }
        }
    }

    private var companionStep: some View {
        let others = (model.profiles?.profiles ?? []).filter { $0.id != model.profiles?.activeProfileId }
        return Group {
            Text(L("Who is watching along?")).symairaText(.title)
            HStack(alignment: .top, spacing: SymairaSpacing.xLarge) {
                ForEach(others) { profile in
                    let on = companions.contains(profile.id)
                    Button {
                        if on { companions.remove(profile.id) } else { companions.insert(profile.id) }
                    } label: {
                        VStack(spacing: SymairaSpacing.small) {
                            Text(String(profile.name.prefix(1)).uppercased())
                                .font(SymairaFont.font(size: 36, weight: 600, relativeTo: .largeTitle))
                                .frame(width: 160, height: 160)
                                .background(on ? SymairaTokens.selected : SymairaTokens.selection,
                                            in: RoundedRectangle(cornerRadius: SymairaRadius.panel))
                            Text(profile.name).symairaText(.bodyEmphasized)
                            Text(on ? L("Watching along") : (profile.isChild ? L("Child") : " "))
                                .symairaText(.caption)
                                .foregroundStyle(on ? SymairaTokens.selected : SymairaTokens.ink3)
                        }
                        .padding(SymairaSpacing.medium)
                    }
                    .buttonStyle(.card)
                    .accessibilityAddTraits(on ? .isSelected : [])
                }
            }
            HStack(spacing: SymairaSpacing.large) {
                Button(companions.isEmpty ? L("Just me") : L("Continue")) {
                    model.watchingWith = companions
                    model.choosesProfile = false
                }
                .symairaButtonStyle(.primary)
            }
        }
    }

    private func finishPrimary() {
        let profiles = model.profiles?.profiles ?? []
        let active = model.profiles?.active
        // Child profiles never add other profiles; single-profile accounts skip directly to Home.
        if active?.isChild != true, profiles.count > 1 {
            companions = []
            pickingCompanions = true
        } else {
            model.watchingWith = []
            model.choosesProfile = false
        }
    }
}
#endif
