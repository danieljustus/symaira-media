import SwiftUI
import SymairaTheme
import SymmediaKit
import VideoPlayback
#if os(iOS)
import UserNotifications
#endif

/// What the player plays: a window on the Mac (restored with it), full screen on iPhone and iPad.
public struct PlayRequest: Codable, Hashable, Identifiable, Sendable {
    public var titleId: Int
    public var fileId: Int
    /// Profiles watching together on this device (issue #77); empty means active profile only.
    public var profileIds: [Int]
    /// Active multi-device watch session id, if joined or hosted (issue #78).
    public var watchSessionId: Int?

    public var id: String { "\(titleId)-\(fileId)" }

    public init(titleId: Int, fileId: Int, profileIds: [Int] = [], watchSessionId: Int? = nil) {
        self.titleId = titleId
        self.fileId = fileId
        self.profileIds = profileIds
        self.watchSessionId = watchSessionId
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        titleId = try c.decode(Int.self, forKey: .titleId)
        fileId = try c.decode(Int.self, forKey: .fileId)
        profileIds = try c.decodeIfPresent([Int].self, forKey: .profileIds) ?? []
        watchSessionId = try c.decodeIfPresent(Int.self, forKey: .watchSessionId)
    }
}

/// Scenes of the client app. Mac: the main window, one window per playback and Settings (⌘,).
/// iPhone and iPad: one window with tabs; settings and the player open from there.
public struct MediaAppScene: Scene {
    @State private var model: AppModel
    @AppStorage("media_appearance") private var appearance: SymairaAppearance = .mediaDefault

    public init(model: AppModel) {
        _model = State(initialValue: model)
        _ = ArtworkCache.diskCache
        #if os(iOS)
        // Before the launch ends, or iOS drops the tap that started the app.
        UNUserNotificationCenter.current().delegate = ArrivalNotices.shared
        #endif
    }

    #if os(macOS)
    public var body: some Scene {
        WindowGroup(L("Symaira Media"), id: "main") {
            MainView()
                .environment(model)
                .frame(minWidth: 860, minHeight: 580)
                // An open window takes symmedia:// links; without this SwiftUI opens a second one.
                .handlesExternalEvents(preferring: ["*"], allowing: ["*"])
                .onAppear { appearance.apply() }
                .onChange(of: appearance) { _, new in new.apply() }
        }
        .symairaWorkspaceWindow()
        .defaultSize(width: 1180, height: 780)
        .handlesExternalEvents(matching: ["*"])
        .commands {
            SymairaCommands(destinations: model.destinations.map { (value: $0, label: $0.label) }, selection: $model.destination)
            CommandGroup(replacing: .newItem) {
                Button(L("Open Book…")) { model.showsBookImporter = true }
                    .keyboardShortcut("o", modifiers: .command)
                    .disabled(!model.canAddBooks)
            }
            CommandGroup(after: .toolbar) {
                Button(L("Reload")) { model.reload() }
                    .keyboardShortcut("r", modifiers: .command)
                    .disabled(model.phase != .connected)
            }
            CommandMenu(L("Watch With")) {
                let others = (model.profiles?.profiles ?? []).filter { $0.id != model.profiles?.activeProfileId }
                let allowed = model.phase == .connected && model.profiles?.active?.isChild != true && !others.isEmpty
                if !allowed {
                    Text(L("Just me"))
                } else {
                    ForEach(others) { profile in
                        Toggle(profile.name, isOn: Binding(
                            get: { model.watchingWith.contains(profile.id) },
                            set: { on in
                                if on { model.watchingWith.insert(profile.id) } else { model.watchingWith.remove(profile.id) }
                            }
                        ))
                    }
                    Divider()
                    Button(L("Just me")) { model.watchingWith = [] }
                        .disabled(model.watchingWith.isEmpty)
                }
            }
        }

        WindowGroup(L("Player"), id: "player", for: PlayRequest.self) { $request in
            if let request {
                PlayerWindow(request: request)
                    .environment(model)
                    .frame(minWidth: 640, minHeight: 360)
            }
        }
        .defaultSize(width: 1280, height: 720)
        .handlesExternalEvents(matching: [])

        WindowGroup(L("Reader"), id: "reader", for: ReadRequest.self) { $request in
            if let request {
                ReaderView(request: request)
                    .environment(model)
                    .frame(minWidth: 560, minHeight: 480)
            }
        }
        .defaultSize(width: 900, height: 860)
        .handlesExternalEvents(matching: [])

        SymairaSettingsScene {
            SettingsView()
                .environment(model)
                // Tall enough that the account section (delete account, R54) shows without scrolling.
                .frame(width: 620, height: 760)
        }
    }
    #else
    public var body: some Scene {
        WindowGroup {
            MainView()
                .environment(model)
                .preferredColorScheme(appearance.colorScheme)
        }
        #if os(iOS)
        .backgroundTask(.appRefresh(ArrivalNotices.task)) { await ArrivalNotices.shared.refresh() }
        #endif
    }
    #endif
}

#if os(macOS)
extension View {
    /// Lets the model save and close this player or reader window when the profile changes.
    func closesWithProfile(_ window: AppModel.OpenWindow) -> some View { modifier(ClosesWithProfile(window: window)) }
}

private struct ClosesWithProfile: ViewModifier {
    let window: AppModel.OpenWindow
    @Environment(AppModel.self) private var model
    @State private var id = UUID()

    func body(content: Content) -> some View {
        content
            .onAppear { model.openWindows[id] = window }
            .onDisappear { model.openWindows[id] = nil }
    }
}
#endif

extension AppModel {
    /// A download played from this device (R31): the position goes to the server and stays on
    /// the device until it is there. Inside a watch session the player reports nothing by itself.
    func localPlayback(fileId: Int, url: URL, resume: Double?) -> PlaybackSession.Local {
        PlaybackSession.Local(url: url, resume: resume) { [self] position, duration in
            await reportWatch(fileId: fileId, position: position, duration: duration, profileIds: watchingProfileIds)
        }
    }
}

/// Loads the file, then plays it with the profile's audio language (R12) through
/// `PlaybackSession`; closing the window stops the playback and saves the position.
/// "Next Episode" (D96) plays the following episode in the same window.
struct PlayerWindow: View {
    let request: PlayRequest
    @Environment(AppModel.self) private var model
    #if os(macOS) || os(tvOS)
    @Environment(\.dismiss) private var dismiss
    #endif
    /// The episode "Next Episode" moved on to; `request` until then.
    @State private var current: PlayRequest?
    @State private var session: PlaybackSession?
    @State private var title = ""
    @State private var failure: String?
    /// Watched before this session; unknown counts as watched, so nothing asks for a rating.
    @State private var watchedBefore = true
    @State private var selectedProfiles: Set<Int> = []
    @State private var togetherViewId: Int?
    @State private var watchSync = WatchSessionSync()
    @State private var showsWatchSession = false
    #if os(iOS)
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    /// Follows AVKit's controls: shown at the start and with a tap on the picture, hidden after
    /// `headerSeconds` or with the next tap (TestFlight feedback AFISvmtHassVWohfbjWH5eM).
    @State private var headerShown = true
    /// Restarts the countdown to hide the header.
    @State private var headerTicket = 0
    @State private var brightness = ScreenBrightness.device()
    @Environment(\.scenePhase) private var scenePhase
    private static let headerSeconds: Duration = .seconds(4)
    #endif

    private var otherProfiles: [Profile] {
        guard let list = model.profiles, list.active?.isChild != true else { return [] }
        return list.profiles.filter { $0.id != list.activeProfileId }
    }

    private var active: PlayRequest { current ?? request }

    private var activeProfileIds: [Int] {
        guard let active = model.profiles?.active, !active.isChild else { return [] }
        let extras = selectedProfiles.filter { $0 != active.id }.sorted()
        return extras.isEmpty ? [] : [active.id] + extras
    }

    #if os(iOS)
    private var showsHeader: Bool {
        !otherProfiles.isEmpty || (!model.isDemo && model.me?.account.kind != "guest") || watchSync.session != nil
    }
    #endif

    #if os(iOS)
    /// iPhone and iPad: the header floats over the player instead of a bar above it (TestFlight
    /// feedback ACCR6hxsLM0LvzEqjJpGQm0). AVKit has no place for own buttons on iOS and does not
    /// say when its controls show, so the header follows the taps on the picture instead.
    ///
    /// ponytail: mirrors AVKit's timing from the taps, so it can be off for a moment (a swipe or a
    /// keyboard shows the controls without a tap). Upgrade path: an AVKit API for own controls.
    private var showsFloatingHeader: Bool {
        showsHeader && headerShown
    }

    /// A tap on the picture shows or hides the header like AVKit's controls; a tap on one of
    /// AVKit's controls keeps it up. Either way the countdown starts again.
    private func pictureTapped(onControl: Bool) {
        headerShown = onControl || !headerShown
        headerTicket += 1
    }
    #endif

    var body: some View {
        VStack(spacing: 0) {
            if !watchSync.disconnectedNames.isEmpty {
                SymairaNotice(
                    message: String(format: L("Device disconnected: %@"), watchSync.disconnectedNames.joined(separator: ", ")),
                    tone: .warning
                )
                .padding(.horizontal, SymairaSpacing.medium)
                .padding(.vertical, SymairaSpacing.xSmall)
            }
            if watchSync.endedByHost {
                SymairaNotice(message: L("The host ended the watch session."), tone: .informative)
                    .padding(.horizontal, SymairaSpacing.medium)
                    .padding(.vertical, SymairaSpacing.xSmall)
            }
            ZStack {
                if let session {
                    // Resume points and "continue" rows change once the player is gone.
                    let playing = active
                    let watchedBefore = watchedBefore
                    PlayerView(session: session, failureText: { code in
                        if code == "forbidden", !activeProfileIds.isEmpty {
                            return L("This title is above the age limit of one of the watching profiles.")
                        }
                        return AppModel.text(forCode: code)
                    }, actions: playerActions, prompts: prompts(session), onPictureTap: pictureTapHandler, onStopped: {
                        let viewId = togetherViewId
                        togetherViewId = nil
                        Task {
                            // The place that was reached, before the session is left.
                            await watchSync.push(playback: session, model: model, force: true)
                            await watchSync.leave(model: model)
                            if let viewId { _ = try? await model.call { try await $0.endTogether(id: viewId) } }
                            await model.finishedPlaying(playing, watchedBefore: watchedBefore)
                        }
                    })
                    .id(playing)
                } else if let failure {
                    SymairaNotice(message: failure, tone: .critical)
                        .frame(maxWidth: 480)
                        .padding(SymairaSpacing.large)
                } else {
                    ProgressView(L("Loading the title…"))
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            #if os(iOS)
            .overlay(alignment: .top) {
                if showsFloatingHeader {
                    playerHeaderBar
                        .environment(\.colorScheme, .dark)
                        // Below AVKit's own top row (close, Picture in Picture, volume); in
                        // landscape that row sits lower relative to the (zero) safe area.
                        .padding(.top, verticalSizeClass == .compact ? SymairaSpacing.spacious + SymairaSpacing.section : SymairaSpacing.spacious)
                        .transition(.opacity)
                }
            }
            .overlay(alignment: .leading) {
                if headerShown, session?.player != nil {
                    BrightnessSlider(brightness: brightness) { headerTicket += 1 }
                        .environment(\.colorScheme, .dark)
                        // In landscape the safe area ends where AVKit's close button begins.
                        // Upright, "back 10 seconds" is close on a narrow iPhone.
                        .padding(.leading, verticalSizeClass == .compact ? 0 : SymairaSpacing.small)
                        .transition(.opacity)
                }
            }
            .animation(.easeInOut(duration: 0.2), value: headerShown)
            .onChange(of: scenePhase) { _, phase in
                if phase == .background { brightness.leave() } else if phase == .active { brightness.comeBack() }
            }
            .onDisappear { brightness.leave() }
            .task(id: headerTicket) {
                guard headerShown else { return }
                try? await Task.sleep(for: Self.headerSeconds)
                if !Task.isCancelled { headerShown = false }
            }
            #endif
        }
        .background(SymairaTokens.canvas)
        .navigationTitle(title)
        #if os(macOS)
        .closesWithProfile(AppModel.OpenWindow(
            save: { await session?.savePosition() }, setSaving: { session?.savesPosition = $0 }, close: { dismiss() }
        ))
        #endif
        .task(id: active) { await load() }
        .onChange(of: session?.state) { _, newState in
            guard let session, let newState else { return }
            #if os(iOS)
            // AVKit shows its controls at the end of the file.
            if newState == .ended { headerShown = true }
            #elseif os(tvOS)
            // Nothing left to play: back to the title page, where the stars are asked for. AVKit
            // stayed on the last frame until somebody pressed Menu twice.
            if newState == .ended, session.nextFileId == nil, session.watchSessionId == nil, watchSync.session == nil { dismiss() }
            #endif
            if newState == .ready, let wsId = active.watchSessionId, watchSync.session == nil {
                Task { await watchSync.attach(sessionId: wsId, playback: session, model: model) }
                return
            }
            if watchSync.synced, newState == .playing || newState == .paused || newState == .ended {
                Task { await watchSync.push(playback: session, model: model) }
            }
        }
        .onChange(of: session?.seekRevision) { _, _ in
            guard let session, watchSync.synced else { return }
            Task { await watchSync.pushJump(playback: session, model: model) }
        }
        .sheet(isPresented: $showsWatchSession) {
            if let session {
                WatchSessionSheet(fileId: active.fileId, playback: session, sync: watchSync)
            }
        }
    }

    private var pictureTapHandler: ((Bool) -> Void)? {
        #if os(iOS)
        return { pictureTapped(onControl: $0) }
        #else
        return nil
        #endif
    }

    /// Apple TV and Mac: "Watch Together" lives in AVKit's own controls instead of a bar above the
    /// picture (TestFlight feedback AHeW_FMZJ1FaSwl5PUNMP9U, ACVQ7O-v4t2Gn5nYrGVRdjU); it names the
    /// companions once a session runs. On the Mac the action menu also picks who watches along.
    /// iPhone and iPad show `playerHeaderBar`.
    private var playerActions: [PlayerAction] {
        #if os(tvOS) || os(macOS)
        var actions: [PlayerAction] = []
        if !model.isDemo, model.me?.account.kind != "guest" {
            let names = watchSync.companionNames(excluding: model.profiles?.activeProfileId)
            let title = names.isEmpty ? L("Watch Together") : String(format: L("Together with %@"), names.joined(separator: ", "))
            actions.append(PlayerAction(title: title, icon: .team) { showsWatchSession = true })
        }
        #if os(macOS)
        for profile in otherProfiles {
            actions.append(PlayerAction(
                title: profile.name, icon: .user, checked: selectedProfiles.contains(profile.id), section: L("Watching with?")
            ) { Task { await toggleCompanion(profile.id) } })
        }
        #endif
        return actions
        #else
        return []
        #endif
    }

    /// "Skip Intro" while the opening runs; "Watch Credits" and "Next Episode" with its
    /// countdown from the credits on, only "Next Episode" once the file has ended (D96).
    private func prompts(_ session: PlaybackSession) -> [PlayerAction] {
        // AirPods suggest the person fell asleep (D111): one button, the video pauses at zero.
        if let left = session.stillWatching {
            return [PlayerAction(title: String(format: L("Still Watching? Yes (%d)"), max(left, 0)), icon: .play, prominent: true) {
                session.keepWatching()
            }]
        }
        switch session.prompt {
        case let .skipIntro(to)?:
            return [PlayerAction(title: L("Skip Intro"), icon: .forward) {
                Task { await session.skip(to: to) }
            }]
        case .nextEpisode?:
            // The Apple TV clips a focused contextual action and scrolls its title; a title that
            // changed every second would restart the scrolling (and rebuild the actions), so the
            // countdown runs there without a number.
            #if os(tvOS)
            let title = L("Next Episode")
            #else
            let title = String(format: L("Next Episode (%d)"), max(session.countdown, 0))
            #endif
            let next = PlayerAction(title: title, icon: .play, prominent: true) {
                Task { await playNext() }
            }
            guard session.state != .ended else { return [next] }
            return [PlayerAction(title: L("Watch Credits"), icon: .close) { session.watchCredits() }, next]
        case nil:
            return []
        }
    }

    /// Saves this episode as watched and plays the next one in the same window.
    private func playNext() async {
        guard let session, let fileId = session.nextFileId else { return }
        await session.stop(finished: true)
        current = PlayRequest(titleId: active.titleId, fileId: fileId, profileIds: model.watchingProfileIds)
    }

    #if os(iOS)
    private var playerHeaderBar: some View {
        HStack(spacing: SymairaSpacing.small) {
            if !otherProfiles.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: SymairaSpacing.small) {
                        Text(L("Watching with?"))
                            .symairaText(.caption)
                            .foregroundStyle(SymairaTokens.ink2)
                        ForEach(otherProfiles) { profile in
                            let on = selectedProfiles.contains(profile.id)
                            Button(profile.name) {
                                Task { await toggleCompanion(profile.id) }
                            }
                            .symairaButtonStyle(on ? .primary : .secondary)
                            .accessibilityAddTraits(on ? .isSelected : [])
                        }
                    }
                }
            }
            let sessionNames = watchSync.companionNames(excluding: model.profiles?.activeProfileId)
            if !sessionNames.isEmpty {
                SymairaBadge(String(format: L("Together with %@"), sessionNames.joined(separator: ", ")), tone: .informative)
            }
            Spacer(minLength: 0)
            if !model.isDemo && model.me?.account.kind != "guest", session != nil {
                Button { showsWatchSession = true } label: {
                    Label { Text(L("Watch Together")) } icon: { Image(symairaIcon: .team) }
                }
                .symairaButtonStyle(.secondary)
            }
        }
        .padding(.horizontal, SymairaSpacing.medium)
        .padding(.vertical, SymairaSpacing.small)
    }
    #endif

    #if !os(tvOS)
    private func toggleCompanion(_ profileId: Int) async {
        #if os(iOS)
        headerTicket += 1
        #endif
        if selectedProfiles.contains(profileId) {
            selectedProfiles.remove(profileId)
            model.watchingWith.remove(profileId)
        } else {
            selectedProfiles.insert(profileId)
            model.watchingWith.insert(profileId)
        }
        let ids = activeProfileIds
        if let viewId = togetherViewId {
            _ = try? await model.call { try await $0.endTogether(id: viewId) }
            togetherViewId = nil
        }
        if ids.count > 1 {
            do {
                let view = try await model.call { [fileId = active.fileId] in
                    try await $0.startTogether(fileId: fileId, profileIds: ids)
                }
                togetherViewId = view.id
                session?.profileIds = ids
            } catch let error as APIError where error.code == "forbidden" {
                selectedProfiles.remove(profileId)
                model.watchingWith.remove(profileId)
                failure = L("This title is above the age limit of one of the watching profiles.")
                session = nil
            } catch {
                session?.profileIds = ids
            }
        } else {
            session?.profileIds = []
        }
    }
    #endif

    private func load() async {
        let request = active
        session = nil
        failure = nil
        watchedBefore = true
        guard model.phase == .connected, let service = model.service else {
            failure = L("Connect to your server in the main window first.")
            return
        }
        // One player answers the headphones and the lock screen: an open audiobook (saved) would
        // otherwise take the pause AirPods send when someone falls asleep, and the video plays on.
        await model.audiobook.stop()
        let initialIds = request.profileIds.isEmpty ? model.watchingProfileIds : request.profileIds
        if let activeId = model.profiles?.activeProfileId {
            selectedProfiles = Set(initialIds.filter { $0 != activeId })
        }
        if initialIds.count > 1 {
            do {
                let view = try await model.call { [fileId = request.fileId] in
                    try await $0.startTogether(fileId: fileId, profileIds: initialIds)
                }
                togetherViewId = view.id
            } catch let error as APIError where error.code == "forbidden" {
                failure = model.profiles?.active?.isChild == true
                    ? L("A child profile cannot watch together for other profiles.")
                    : L("This title is above the age limit of one of the watching profiles.")
                return
            } catch {
                // Older servers have no /api/v1/together; progress still sends profile_ids.
            }
        }
        #if !os(tvOS)
        if let item = model.downloads.localItem(fileId: request.fileId), let url = model.downloads.localURL(fileId: request.fileId),
           let file = item.file {
            // A download plays from this device (R31); the server's position counts when it is reachable.
            title = item.titleName
            let server = model.reachable ? (try? await model.call { [request] in try await $0.title(id: request.titleId) })?.progress(for: file) : nil
            watchedBefore = server?.watched ?? true
            let local = model.localPlayback(fileId: file.id, url: url, resume: model.downloads.resume(fileId: file.id, server: server))
            let session = PlaybackSession(
                service: service, file: file, preferredLanguages: model.preferredLanguages,
                capabilities: .current, local: local, profileIds: initialIds, watchSessionId: request.watchSessionId
            )
            // Without the server, the next episode is the next one on this device.
            session.nextFileId = model.downloads.nextEpisode(after: file.id)?.id
            session.onCountdownEnd = { Task { await playNext() } }
            self.session = session
            return
        }
        #endif
        do {
            let detail = try await model.call { [request] in try await $0.title(id: request.titleId) }
            guard let file = detail.files.first(where: { $0.id == request.fileId }) else {
                failure = AppModel.text(forCode: "not_found")
                return
            }
            title = model.isDemo ? "\(detail.title.name) · \(L("Demo"))" : detail.title.name
            // Also when it runs again: `watched` says only that nothing of it is left to see.
            watchedBefore = detail.progress(for: file)?.watched == true || detail.watchedSources?.contains(HistorySource.local) == true
            let session = PlaybackSession(
                service: service, file: file, preferredLanguages: model.preferredLanguages,
                capabilities: .current, profileIds: initialIds, watchSessionId: request.watchSessionId
            )
            session.alongside = model.alongside
            session.title = title
            session.subtitle = detail.episodes.first { $0.id == file.episodeId }
                .flatMap { Format.episode(season: $0.season, number: $0.number, name: $0.name) }
            session.onCountdownEnd = { Task { await playNext() } }
            self.session = session
        } catch {
            failure = model.message(for: error)
        }
    }
}
