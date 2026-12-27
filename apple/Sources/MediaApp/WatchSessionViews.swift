import CoreImage
import CoreImage.CIFilterBuiltins
import SwiftUI
import SymairaTheme
import SymmediaKit
import VideoPlayback
#if os(macOS)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

// MARK: - Multi-device watch sessions (issues #78, #79)

/// Generates a crisp QR code SwiftUI image on macOS, iOS, iPadOS and tvOS without extra frameworks.
enum WatchQR {
    private static let context = CIContext()

    static func image(for text: String) -> Image? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        let scale: CGFloat = 10
        guard let code = filter.outputImage?.transformed(by: CGAffineTransform(scaleX: scale, y: scale)) else { return nil }
        let quiet = CIImage(color: .white).cropped(to: code.extent.insetBy(dx: -4 * scale, dy: -4 * scale))
        let output = code.composited(over: quiet)
        guard let cg = Self.context.createCGImage(output, from: output.extent) else { return nil }
        #if os(macOS)
        return Image(nsImage: NSImage(cgImage: cg, size: NSSize(width: cg.width, height: cg.height)))
        #else
        return Image(uiImage: UIImage(cgImage: cg))
        #endif
    }
}

/// Synchronizes a `PlaybackSession` with a server `watch_session` (issue #78): polls every 1.5 s,
/// corrects drift above 1.5 s, mirrors pause/play and reports members missing for more than 10 s.
@MainActor
@Observable
final class WatchSessionSync {
    static let pollInterval: Duration = .milliseconds(1500)
    static let driftThreshold: Double = 1.5

    private(set) var session: WatchSession?
    private(set) var joinCode: String?
    private(set) var guestInvite: GuestInvite?
    private(set) var endedByHost = false
    private(set) var synced = false
    private(set) var failure: String?

    @ObservationIgnored private var pollTask: Task<Void, Never>?
    @ObservationIgnored private var applyingRemote = false
    @ObservationIgnored private var suppressPushUntil: ContinuousClock.Instant = .now
    @ObservationIgnored private var lastPushedState: (playing: Bool, position: Double)?

    /// Extrapolates where the session should be right now using the server's clock, avoiding
    /// client/server clock skew and preventing 1.5 s rewind loops while playing.
    static func expectedPosition(for remote: WatchSession) -> Double {
        var target = remote.position
        if remote.playing, let serverNow = remote.serverNow {
            target += Double(max(0, serverNow - remote.updatedAt))
        }
        if let duration = remote.duration, duration > 0 {
            target = min(target, duration)
        }
        return max(0, target)
    }

    /// Member names currently disconnected (no heartbeat within 10 s).
    var disconnectedNames: [String] {
        (session?.members ?? []).filter { !$0.connected }.map(\.name)
    }

    /// Names of all other members participating in the session.
    func companionNames(excluding profileId: Int?) -> [String] {
        let others = (session?.members ?? []).filter { $0.profileId != profileId }
        var seen: [String] = []
        for member in others where !seen.contains(member.name) {
            seen.append(member.name)
        }
        return seen
    }

    /// Starts hosting a new watch session for `fileId` and begins polling.
    func startHosting(fileId: Int, playback: PlaybackSession, model: AppModel) async {
        failure = nil
        endedByHost = false
        do {
            let pos = playback.currentPosition
            let dur = playback.duration
            let answer = try await model.call {
                try await $0.createWatchSession(fileId: fileId, position: pos, duration: dur)
            }
            session = answer.session
            joinCode = answer.joinCode
            playback.watchSessionId = answer.session.id
            synced = true
            await push(playback: playback, model: model, force: true)
            startPolling(sessionId: answer.session.id, playback: playback, model: model)
        } catch {
            failure = model.message(for: error)
        }
    }

    /// Attaches an already-joined session once the player is ready, applying the host's position
    /// and play/pause state before enabling local pushes (issues #78, #79).
    func attach(sessionId: Int, playback: PlaybackSession, model: AppModel) async {
        failure = nil
        endedByHost = false
        synced = false
        do {
            let answer = try await model.call { try await $0.watchSession(id: sessionId, newCode: false) }
            session = answer.session
            playback.watchSessionId = answer.session.id
            await applyRemote(answer.session, to: playback, force: true)
            synced = true
            startPolling(sessionId: sessionId, playback: playback, model: model)
        } catch {
            failure = model.message(for: error)
        }
    }

    /// Rotates a fresh single-use household join code so another device can join.
    func rotateCode(model: AppModel) async {
        guard let id = session?.id else { return }
        failure = nil
        do {
            let answer = try await model.call { try await $0.watchSession(id: id, newCode: true) }
            session = answer.session
            joinCode = answer.joinCode
            guestInvite = nil
        } catch {
            failure = model.message(for: error)
        }
    }

    /// Requests a 10-minute single-use guest invite QR/code for the active session (issue #79).
    func requestGuestInvite(model: AppModel) async {
        guard let id = session?.id else { return }
        failure = nil
        do {
            guestInvite = try await model.call { try await $0.guestInvite(sessionId: id) }
        } catch {
            failure = model.message(for: error)
        }
    }

    /// Pushes local playback position and playing state to the server (last-write-wins).
    func push(playback: PlaybackSession, model: AppModel, force: Bool = false) async {
        guard synced, let id = session?.id, !applyingRemote, session?.state != "ended" else { return }
        guard force || ContinuousClock.now >= suppressPushUntil else { return }
        switch playback.state {
        case .playing, .paused, .ended:
            break
        default:
            return
        }
        let pos = playback.state == .ended ? (playback.duration ?? playback.currentPosition) : playback.currentPosition
        let playing = playback.isPlaying
        let dur = playback.duration
        if !force, let last = lastPushedState, last.playing == playing, abs(last.position - pos) < 0.75 { return }
        lastPushedState = (playing, pos)
        let now = Int(Date().timeIntervalSince1970)
        if let updated = try? await model.call({
            try await $0.updateWatchSession(id: id, position: pos, duration: dur, playing: playing, updatedAt: now)
        }) {
            session = updated
        }
    }

    /// Leaves (or ends, if host) the watch session and cancels polling.
    func leave(model: AppModel) async {
        pollTask?.cancel()
        pollTask = nil
        synced = false
        guard let id = session?.id else { return }
        session = nil
        joinCode = nil
        guestInvite = nil
        _ = try? await model.call { try await $0.leaveWatchSession(id: id) }
    }

    private func startPolling(sessionId: Int, playback: PlaybackSession, model: AppModel) {
        pollTask?.cancel()
        pollTask = Task { [weak self, weak playback] in
            while !Task.isCancelled {
                try? await Task.sleep(for: Self.pollInterval)
                guard !Task.isCancelled, let self, let playback else { return }
                guard let answer = try? await model.call({ try await $0.watchSession(id: sessionId, newCode: false) }) else { continue }
                self.session = answer.session
                if answer.session.state == "ended" {
                    self.endedByHost = true
                    playback.pause()
                    return
                }
                await self.applyRemote(answer.session, to: playback, force: false)
            }
        }
    }

    /// Applies remote play/pause and corrects position drift when exceeding `driftThreshold` (1.5 s).
    func applyRemote(_ remote: WatchSession, to playback: PlaybackSession, force: Bool = false) async {
        guard force || remote.state != "open" else { return }
        applyingRemote = true
        suppressPushUntil = .now + .milliseconds(800)
        defer { applyingRemote = false }
        let target = Self.expectedPosition(for: remote)
        let localPos = playback.currentPosition
        if force || abs(localPos - target) > Self.driftThreshold {
            await playback.seek(to: target)
        }
        if remote.playing {
            if !playback.isPlaying { playback.play() }
        } else if playback.isPlaying {
            playback.pause()
        }
        lastPushedState = (remote.playing, target)
    }
}

/// Sheet shown from the player to host a Watch Together session, copy/share the code or QR,
/// inspect connected members, invite guests (issue #79) or end the session.
struct WatchSessionSheet: View {
    let fileId: Int
    let playback: PlaybackSession
    @Bindable var sync: WatchSessionSync
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var copied = false

    private var shareLink: URL? {
        guard let base = model.server?.url, let code = sync.joinCode else { return nil }
        var c = URLComponents()
        c.scheme = AppLink.scheme
        c.host = "watch"
        var items = [
            URLQueryItem(name: "server", value: base.absoluteString),
            URLQueryItem(name: "code", value: code),
        ]
        if let sid = sync.session?.id {
            items.append(URLQueryItem(name: "session", value: String(sid)))
        }
        c.queryItems = items
        return c.url
    }

    private var isHost: Bool {
        sync.session?.hostProfileId == model.profiles?.activeProfileId && model.me?.account.kind != "guest"
    }

    private var canInviteGuests: Bool {
        isHost && model.profiles?.active?.isChild != true
    }

    var body: some View {
        #if os(tvOS)
        tvBody
        #else
        formBody
        #endif
    }

    #if !os(tvOS)
    private var formBody: some View {
        NavigationStack {
            Form {
                if let failure = sync.failure {
                    Section {
                        SymairaNotice(message: failure, tone: .critical)
                    }
                }
                if let session = sync.session {
                    if isHost {
                        Section {
                            if let code = sync.joinCode {
                                VStack(spacing: SymairaSpacing.medium) {
                                    if let link = shareLink?.absoluteString ?? Optional(code),
                                       let qr = WatchQR.image(for: link) {
                                        qr
                                            .interpolation(.none)
                                            .resizable()
                                            .scaledToFit()
                                            .frame(width: 180, height: 180)
                                            .clipShape(RoundedRectangle(cornerRadius: SymairaRadius.control))
                                            .accessibilityLabel(L("QR code to join this watch session"))
                                    }
                                    Text(code)
                                        .font(SymairaFont.font(size: 28, weight: 600, relativeTo: .title))
                                        .monospaced()
                                    WrappingRow(spacing: SymairaSpacing.small) {
                                        Button(copied ? L("Copied") : L("Copy Code")) {
                                            copyText(code)
                                            copied = true
                                        }
                                        .symairaButtonStyle(.secondary)
                                        if let url = shareLink {
                                            ShareLink(item: url) {
                                                Label { Text(L("Share")) } icon: { Image(symairaIcon: .share) }
                                            }
                                            .symairaButtonStyle(.secondary)
                                        }
                                        Button(L("New Code")) {
                                            copied = false
                                            Task { await sync.rotateCode(model: model) }
                                        }
                                        .symairaButtonStyle(.secondary)
                                    }
                                }
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, SymairaSpacing.small)
                            } else {
                                Button(L("New Code")) {
                                    Task { await sync.rotateCode(model: model) }
                                }
                                .symairaButtonStyle(.secondary)
                            }
                        } header: {
                            Text(L("Household Join Code"))
                        } footer: {
                            Text(L("Valid for 10 minutes and works once. Devices in your household account join with this code."))
                        }
                    }

                    if canInviteGuests {
                        Section {
                            if let invite = sync.guestInvite {
                                VStack(spacing: SymairaSpacing.medium) {
                                    if let qr = WatchQR.image(for: invite.qrContent) {
                                        qr
                                            .interpolation(.none)
                                            .resizable()
                                            .scaledToFit()
                                            .frame(width: 180, height: 180)
                                            .clipShape(RoundedRectangle(cornerRadius: SymairaRadius.control))
                                            .accessibilityLabel(L("QR code for guest join"))
                                    }
                                    Text(invite.code)
                                        .font(SymairaFont.font(size: 28, weight: 600, relativeTo: .title))
                                        .monospaced()
                                    WrappingRow(spacing: SymairaSpacing.small) {
                                        Button(L("Copy Code")) { copyText(invite.code) }
                                            .symairaButtonStyle(.secondary)
                                        if let url = URL(string: invite.qrContent) {
                                            ShareLink(item: url) {
                                                Label { Text(L("Share")) } icon: { Image(symairaIcon: .share) }
                                            }
                                            .symairaButtonStyle(.secondary)
                                        }
                                        Button(L("New Guest Code")) {
                                            Task { await sync.requestGuestInvite(model: model) }
                                        }
                                        .symairaButtonStyle(.secondary)
                                    }
                                }
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, SymairaSpacing.small)
                            } else {
                                Button(L("Invite Guests")) {
                                    Task { await sync.requestGuestInvite(model: model) }
                                }
                                .symairaButtonStyle(.secondary)
                            }
                        } header: {
                            Text(L("Guests"))
                        } footer: {
                            Text(L("Your watch history stays on this server. Guests need an account on this server and must be in this network or reach it via remote access."))
                        }
                    }

                    Section(L("Who is here?")) {
                        ForEach(Array(session.members.enumerated()), id: \.offset) { _, member in
                            LabeledContent {
                                SymairaStatusLabel(
                                    member.connected ? L("Connected") : L("Device disconnected"),
                                    tone: member.connected ? .positive : .warning
                                )
                            } label: {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(member.name)
                                    if let dev = member.deviceName {
                                        Text(dev).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                                    }
                                }
                            }
                        }
                    }

                    Section {
                        Button(isHost ? L("End Session") : L("Leave Session"), role: .destructive) {
                            Task {
                                await sync.leave(model: model)
                                dismiss()
                            }
                        }
                    }
                } else {
                    Section {
                        ProgressView(L("Starting watch session…"))
                    }
                }
            }
            .formStyle(.grouped)
            .navigationTitle(L("Watch Together"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button(L("Done")) { dismiss() }
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 440, idealWidth: 500, minHeight: 460)
        #endif
        .task {
            if sync.session == nil {
                await sync.startHosting(fileId: fileId, playback: playback, model: model)
            }
        }
    }

    private func copyText(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #elseif os(iOS)
        UIPasteboard.general.string = text
        #endif
    }
    #endif

    #if os(tvOS)
    private var tvBody: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                Text(L("Watch Together")).symairaText(.display).accessibilityAddTraits(.isHeader)
                if let failure = sync.failure {
                    SymairaNotice(message: failure, tone: .critical)
                }
                if let session = sync.session {
                    HStack(alignment: .top, spacing: SymairaSpacing.xLarge) {
                        let shownCode = sync.guestInvite?.code ?? sync.joinCode ?? ""
                        let shownQR = sync.guestInvite?.qrContent ?? shareLink?.absoluteString ?? shownCode
                        if !shownQR.isEmpty, let qr = WatchQR.image(for: shownQR) {
                            qr
                                .interpolation(.none)
                                .resizable()
                                .frame(width: 320, height: 320)
                                .clipShape(RoundedRectangle(cornerRadius: SymairaRadius.card))
                        }
                        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
                            Text(sync.guestInvite != nil ? L("Guest Join Code") : L("Household Join Code"))
                                .symairaText(.sectionLabel)
                                .foregroundStyle(SymairaTokens.ink3)
                            if !shownCode.isEmpty {
                                Text(shownCode)
                                    .font(SymairaFont.font(size: 38, weight: 600, relativeTo: .largeTitle))
                                    .monospaced()
                            }
                            HStack(spacing: SymairaSpacing.medium) {
                                if isHost {
                                    Button(L("New Code")) {
                                        Task { await sync.rotateCode(model: model) }
                                    }
                                    .symairaButtonStyle(.secondary)
                                }
                                if canInviteGuests {
                                    Button(L("Invite Guests")) {
                                        Task { await sync.requestGuestInvite(model: model) }
                                    }
                                    .symairaButtonStyle(.secondary)
                                }
                                Button(isHost ? L("End Session") : L("Leave Session"), role: .destructive) {
                                    Task {
                                        await sync.leave(model: model)
                                        dismiss()
                                    }
                                }
                                .symairaButtonStyle(.secondary)
                            }
                        }
                    }
                    SymairaCardSection(L("Who is here?")) {
                        ForEach(Array(session.members.enumerated()), id: \.offset) { _, member in
                            SymairaFormRow(member.name, description: member.deviceName) {
                                SymairaStatusLabel(
                                    member.connected ? L("Connected") : L("Device disconnected"),
                                    tone: member.connected ? .positive : .warning
                                )
                            }
                        }
                    }
                } else {
                    ProgressView(L("Starting watch session…"))
                }
                Button(L("Done")) { dismiss() }.symairaButtonStyle(.primary)
            }
            .padding(SymairaSpacing.xLarge)
        }
        .background(SymairaTokens.canvas.ignoresSafeArea())
        .task {
            if sync.session == nil {
                await sync.startHosting(fileId: fileId, playback: playback, model: model)
            }
        }
    }
    #endif
}

/// Sheet to join an active household or guest watch session by typing its 6-character code.
struct JoinWatchSessionSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var code = ""
    @State private var sessionId: Int?
    @State private var asGuest = false
    @State private var working = false
    @State private var failure: String?

    var body: some View {
        #if os(tvOS)
        VStack(alignment: .leading, spacing: SymairaSpacing.large) {
            Text(L("Join Watch Session")).symairaText(.display).accessibilityAddTraits(.isHeader)
            SymairaCardSection(footer: L("Type the 6-character code shown on the other device. Your watch history stays on this server.")) {
                SymairaFormRow(L("Code")) {
                    TextField(L("Code"), text: $code)
                        .textFieldStyle(.symaira)
                        .frame(maxWidth: 320)
                }
                SymairaFormRow(L("Join as Guest")) {
                    Toggle(L("Join as Guest"), isOn: $asGuest)
                        .labelsHidden()
                }
            }
            if let failure { SymairaNotice(message: failure, tone: .critical) }
            HStack(spacing: SymairaSpacing.medium) {
                Button(L("Cancel")) { dismiss() }.symairaButtonStyle(.secondary)
                Button(working ? L("Joining…") : L("Join")) { Task { await join() } }
                    .symairaButtonStyle(.primary)
                    .disabled(working || code.trimmingCharacters(in: .whitespaces).count < 4)
            }
        }
        .padding(SymairaSpacing.xLarge)
        .background(SymairaTokens.canvas.ignoresSafeArea())
        .onAppear { seedFromModel() }
        #else
        NavigationStack {
            Form {
                Section {
                    TextField(L("Code"), text: $code)
                        .monospaced()
                    Toggle(L("Join as Guest"), isOn: $asGuest)
                        .tint(SymairaTokens.selected)
                } footer: {
                    Text(L("Type the 6-character code shown on the other device. Your watch history stays on this server."))
                }
                if let failure {
                    Section {
                        SymairaNotice(message: failure, tone: .critical)
                    }
                }
            }
            .formStyle(.grouped)
            // Short enough between Cancel and Join on an iPhone (#67).
            .navigationTitle(L("Watch Along"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L("Cancel")) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(working ? L("Joining…") : L("Join")) { Task { await join() } }
                        .disabled(working || code.trimmingCharacters(in: .whitespaces).count < 4)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, idealWidth: 460, minHeight: 260)
        #endif
        .onAppear { seedFromModel() }
        #endif
    }

    private func seedFromModel() {
        sessionId = model.joinWatchSessionId
        model.joinWatchSessionId = nil
        if !model.joinWatchCode.isEmpty {
            code = model.joinWatchCode
            asGuest = model.joinWatchAsGuest
            model.joinWatchCode = ""
            model.joinWatchAsGuest = false
        } else if model.me?.account.kind == "guest" {
            asGuest = true
        }
    }

    private func join() async {
        let trimmed = code.trimmingCharacters(in: .whitespaces)
        guard !trimmed.isEmpty else { return }
        working = true
        failure = nil
        defer { working = false }
        let sid = sessionId
        sessionId = nil
        do {
            let joined: WatchSession
            if asGuest || model.me?.account.kind == "guest" {
                joined = try await model.call { try await $0.joinWatchSessionAsGuest(id: sid, code: trimmed) }
            } else {
                joined = try await model.call { try await $0.joinWatchSession(id: sid, code: trimmed) }
            }
            dismiss()
            model.playing = PlayRequest(titleId: joined.titleId, fileId: joined.fileId, watchSessionId: joined.id)
        } catch let error as APIError where error.code == "forbidden" {
            failure = L("The code is wrong, used or expired, or this title is above your profile's age limit.")
        } catch {
            failure = model.message(for: error)
        }
    }
}
