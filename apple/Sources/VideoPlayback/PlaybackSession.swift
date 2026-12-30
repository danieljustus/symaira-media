import AVFoundation
import Foundation
import MediaAccessibility
import Observation
import SymmediaKit

/// One playback of one file (R09, R12): asks the server for its decision, plays the stream with
/// AVPlayer, picks the profile's audio language, resumes, and reports progress every 10 seconds,
/// on pause and at the end (04a "Wiedergabe in der App").
@MainActor
@Observable
public final class PlaybackSession {
    public enum State: Equatable, Sendable {
        case idle
        case loading
        case ready
        case playing
        case paused
        case ended
        case failed(code: String, message: String)
    }

    public private(set) var state: State = .idle
    public private(set) var decision: PlaybackDecision?
    public private(set) var player: AVPlayer?
    /// Language actually selected by AVFoundation (BCP 47), when the asset offers a choice.
    public private(set) var selectedAudio: String?
    /// Seconds the Apple TV spent switching the screen to the stream's mode ("Match Content").
    public private(set) var displaySwitch: Double = 0

    public let file: MediaFile
    /// Length the progress reports name: the decision's, or the file's for a download.
    public private(set) var duration: Double?
    /// Profiles of the same account watching together on this device (issue #77).
    public var profileIds: [Int]
    /// Profiles of other accounts on this Apple TV watching along (D109): their progress goes to
    /// their own account through that account's service.
    public var alongside: [(service: MediaService, profileIds: [Int])] = []
    /// What the Apple TV shows above the timeline: the title, and the episode of a series.
    public var title: String?
    public var subtitle: String?
    /// Optional watch session id for shared stream counting across devices (issue #78).
    public var watchSessionId: Int?
    /// Where the picture stood when `stop()` let go of it; `nil` until then. A watch session
    /// reports it after the player is gone.
    public private(set) var stoppedAt: Double?
    /// Incremented on user-initiated seeks (not programmatic `seek(to:)`) so watch sessions push scrubs.
    public private(set) var seekRevision = 0
    /// "Skip Intro" or "Next Episode" right now (D96), looked at twice a second.
    public private(set) var prompt: PlayerPrompt?
    /// Seconds before "Next Episode" plays the next episode by itself; counts only while the
    /// picture plays or the file has ended, so a pause stops it.
    public private(set) var countdown = PlayerPrompt.countdown
    /// File of the episode "Next Episode" plays: the server's choice, or set by the app for a
    /// download. Watch sessions never offer it (the host decides what plays).
    public var nextFileId: Int? {
        didSet { updatePrompt() }
    }
    /// Runs when the countdown is over.
    @ObservationIgnored public var onCountdownEnd: (@MainActor () -> Void)?
    /// Seconds left of "Still watching?" (D111): asked when the head movement of AirPods
    /// suggests the person fell asleep; at zero the video pauses. `nil` while nobody is asked.
    public private(set) var stillWatching: Int?
    public static let stillWatchingSeconds = 60
    @ObservationIgnored private var stillWatchingTask: Task<Void, Never>?
    #if os(iOS) || os(macOS)
    @ObservationIgnored private let sleepWatch = SleepWatch()
    #endif
    @ObservationIgnored private var creditsDismissed = false
    @ObservationIgnored private var promptObserver: Any?
    @ObservationIgnored private var countdownTask: Task<Void, Never>?
    private let service: MediaService
    private let local: Local?
    private let preferredLanguages: [String]
    private let capabilities: DeviceCapabilities
    /// The viewer's subtitle setting; only tests set it, what a test process reads depends on
    /// earlier runs.
    @ObservationIgnored var captionChoice: MACaptionAppearanceDisplayType?
    @ObservationIgnored private var timeObserver: Any?
    @ObservationIgnored private var observations: [NSKeyValueObservation] = []
    @ObservationIgnored private var endObserver: NSObjectProtocol?
    @ObservationIgnored private var jumpObserver: NSObjectProtocol?
    @ObservationIgnored private var programmaticSeek = false
    @ObservationIgnored private var lastSaved: Double = -1
    /// Counts every start and stop. A start that finds it changed was closed meanwhile: what the
    /// server granted goes back, and no picture or sound begins anymore.
    @ObservationIgnored private var generation = 0

    public static let progressInterval: Double = 10

    /// A download on this device (R31): no server decision and no playback slot; progress goes
    /// to `report`, which keeps it on the device until the server takes it.
    public struct Local: Sendable {
        public var url: URL
        public var resume: Double?
        public var report: @MainActor @Sendable (_ position: Double, _ duration: Double?) async -> Void

        public init(url: URL, resume: Double?, report: @escaping @MainActor @Sendable (Double, Double?) async -> Void) {
            self.url = url
            self.resume = resume
            self.report = report
        }
    }

    public init(
        service: MediaService, file: MediaFile, preferredLanguages: [String],
        capabilities: DeviceCapabilities, local: Local? = nil,
        profileIds: [Int] = [], watchSessionId: Int? = nil
    ) {
        self.service = service
        self.file = file
        self.preferredLanguages = preferredLanguages
        self.capabilities = capabilities
        self.local = local
        self.profileIds = profileIds
        self.watchSessionId = watchSessionId
    }

    public var item: AVPlayerItem? { player?.currentItem }

    /// Current playback position in seconds, or 0 if not loaded yet.
    public var currentPosition: Double {
        let secs = player?.currentTime().seconds ?? 0
        return secs.isFinite && secs >= 0 ? secs : 0
    }

    /// True while the player is actively advancing.
    public var isPlaying: Bool { state == .playing }

    /// Playing or about to: what was last pressed, also while the picture still loads and
    /// before `state` follows.
    public var wantsToPlay: Bool { player.map { $0.timeControlStatus != .paused } ?? false }

    /// Decision, player item ready to play, audio language and resume position. Does not start.
    public func prepare() async {
        guard state == .idle else { return }
        state = .loading
        stoppedAt = nil
        generation += 1
        let start = generation
        #if os(iOS) || os(tvOS)
        // Plays with the ring/silent switch off and keeps playing in Picture in Picture; on the
        // Apple TV the movie mode lets the system pick the surround route. Comes before the server
        // is asked: only the open route says how many channels get out.
        let audio = AVAudioSession.sharedInstance()
        try? audio.setCategory(.playback, mode: .moviePlayback)
        try? audio.setSupportsMultichannelContent(true)
        try? audio.setActive(true)
        #endif
        do {
            let language = AudioLanguage.choose(preferred: preferredLanguages, available: file.audioLanguages)
            if local != nil { duration = file.duration }
            let (player, item) = if let local {
                try await open(AVURLAsset(url: local.url), resume: local.resume, start: start)
            } else {
                try await openStream(language: language, start: start)
            }
            let audio = await selectAudio(item: item, language: language)
            await selectSubtitles(item: item)
            guard start == generation else { return }
            selectedAudio = audio
            observe(player: player, item: item)
            state = .ready
        } catch {
            guard start == generation else { return }
            if let error = error as? APIError {
                fail(error)
            } else {
                state = .failed(code: "playback_failed", message: Self.describe(error))
            }
        }
        #if os(tvOS)
        if case .failed = state { DisplayMatching.reset() }
        #endif
    }

    /// The stream the server makes for this device. What does not play after all, or never gets
    /// ready, is asked for once more with less: sound without FLAC, then a picture without HDR.
    private func openStream(language: String?, start: Int) async throws -> (AVPlayer, AVPlayerItem) {
        var device = capabilities
        #if os(iOS) || os(tvOS)
        device.pcmChannels = AVAudioSession.sharedInstance().maximumOutputNumberOfChannels
        #endif
        while true {
            let decision = try await service.startPlayback(
                fileId: file.id, capabilities: device, audioLanguage: language,
                profileIds: profileIds.isEmpty ? nil : profileIds, watchSessionId: watchSessionId
            )
            guard start == generation else {
                await release(decision)
                throw CancellationError()
            }
            self.decision = decision
            if nextFileId == nil { nextFileId = decision.next?.fileId }
            duration = decision.duration
            let less = Self.less(than: device, after: decision.mode)
            do {
                let asset = AVURLAsset(url: try service.streamURL(for: decision))
                return try await open(asset, resume: decision.resumePosition, patience: less == nil ? 30 : 20, start: start)
            } catch {
                // Whoever closed it has given it back.
                guard start == generation else { throw error }
                await release(decision)
                guard let less, start == generation, !Task.isCancelled else { throw error }
                // AVKit would show the failed one crossed out until the next one is there.
                player = nil
                device = less
            }
        }
    }

    /// Frees the server's place, also from a task that was cancelled with its view.
    private func release(_ decision: PlaybackDecision) async {
        let service = service
        await Task { try? await service.stopPlayback(decision.playback) }.value
    }

    /// `nil` when there is nothing left to do without.
    static func less(than device: DeviceCapabilities, after mode: String) -> DeviceCapabilities? {
        var device = device
        if mode == "audio_transcode", device.audio.contains("flac") {
            device.audio.removeAll { $0 == "flac" }
        } else if mode != "video_transcode", device.hdr {
            device.hdr = false
        } else {
            return nil
        }
        return device
    }

    private func open(
        _ asset: AVURLAsset, resume: Double?, patience: TimeInterval = 30, start: Int
    ) async throws -> (AVPlayer, AVPlayerItem) {
        #if os(tvOS)
        displaySwitch = await DisplayMatching.apply(for: asset)
        guard start == generation else {
            if state == .idle { DisplayMatching.reset() }
            throw CancellationError()
        }
        #endif
        let item = AVPlayerItem(asset: asset)
        #if os(tvOS)
        item.externalMetadata = [(.commonIdentifierTitle, title), (.iTunesMetadataTrackSubTitle, subtitle)].compactMap(Self.metadata)
        #endif
        let player = AVPlayer(playerItem: item)
        // The screen stays on while the picture plays and may dim and lock once it is paused,
        // also by AirPods that notice someone fell asleep. The default is off on the Mac.
        player.preventsDisplaySleepDuringVideoPlayback = true
        if let resume, watchSessionId == nil { Self.start(player, at: resume) }
        self.player = player
        try await waitUntilReady(item, patience: patience, start: start)
        return (player, item)
    }

    #if os(tvOS)
    private static func metadata(_ identifier: AVMetadataIdentifier, _ value: String?) -> AVMetadataItem? {
        guard let value else { return nil }
        let item = AVMutableMetadataItem()
        item.identifier = identifier
        item.value = value as NSString
        // Without a language AVKit leaves it out.
        item.extendedLanguageTag = "und"
        return item
    }
    #endif

    /// Resume position asked for before the item is ready: AVPlayer then loads only the segment
    /// there. Seeking after `readyToPlay` loaded the beginning first, one more server cut and
    /// download before the picture came (measured against a local server, 2026-11-19). The plain
    /// seek without a completion handler is the one allowed before the item is ready.
    private static func start(_ player: AVPlayer, at seconds: Double) {
        player.seek(to: CMTime(seconds: seconds, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero)
    }

    /// `domain code: description` down the chain of underlying errors, for diagnosis.
    static func describe(_ error: Error) -> String {
        var parts: [String] = []
        var current: NSError? = error as NSError
        while let ns = current, parts.count < 4 {
            parts.append("\(ns.domain) \(ns.code): \(ns.localizedDescription)")
            current = ns.userInfo[NSUnderlyingErrorKey] as? NSError
        }
        return parts.joined(separator: " <- ")
    }

    /// Starts at once at home: AVPlayer otherwise waits for a segment or two more until it trusts
    /// the connection, although the server sends much faster than the film runs. If the picture
    /// still has to wait later, it goes on by itself as before.
    public func play() {
        if decision?.remote == false {
            player?.playImmediately(atRate: 1)
        } else {
            player?.play()
        }
    }

    public func pause() {
        player?.pause()
    }

    /// Longest a seek may take before it is given up; a transcoded 4K HDR segment takes about
    /// 10 s, AVPlayer's own request timeout is shorter.
    public static let seekTimeout: Duration = .seconds(30)

    /// Exact seek. `false` when it was interrupted, failed or ran into `seekTimeout`: AVPlayer
    /// sometimes never completes a seek on a stream that stalls (M3 phase 4, 4K HDR transcode),
    /// and an endless `await` would freeze every caller.
    @discardableResult
    public func seek(to seconds: Double) async -> Bool {
        guard let player, let item = player.currentItem else { return false }
        programmaticSeek = true
        defer { programmaticSeek = false }
        let watchdog = Task { @MainActor in
            try await Task.sleep(for: Self.seekTimeout)
            // Calls the pending completion handler with `false`.
            item.cancelPendingSeeks()
        }
        defer { watchdog.cancel() }
        return await withCheckedContinuation { continuation in
            player.seek(to: CMTime(seconds: seconds, preferredTimescale: 600), toleranceBefore: .zero,
                        toleranceAfter: .zero) { finished in
                continuation.resume(returning: finished)
            }
        }
    }

    /// Jumps over the opening ("Skip Intro"); watch sessions pass it on like a scrub.
    public func skip(to seconds: Double) async {
        await seek(to: seconds)
        seekRevision += 1
        updatePrompt()
    }

    /// "Watch Credits": no "Next Episode" before the end of the file.
    public func watchCredits() {
        creditsDismissed = true
        updatePrompt()
    }

    /// Saves the position, frees the server's playback slot and the player. `finished` saves
    /// the file as watched to the end, for "Next Episode" during the credits.
    public func stop(finished: Bool = false) async {
        generation += 1
        guard let player else {
            guard state == .loading else { return }
            state = .idle
            if let decision { await release(decision) }
            #if os(tvOS)
            DisplayMatching.reset()
            #endif
            return
        }
        // Before the pause: whoever hears of that one knows the player is closing.
        switch state {
        case .ready, .playing, .paused, .ended:
            stoppedAt = finished || state == .ended ? (duration ?? currentPosition) : currentPosition
        default:
            break
        }
        player.pause()
        countdownTask?.cancel()
        endSleepWatch()
        if finished { state = .ended }
        await saveProgress(force: true)
        if let decision { try? await service.stopPlayback(decision.playback) }
        if let timeObserver { player.removeTimeObserver(timeObserver) }
        if let promptObserver { player.removeTimeObserver(promptObserver) }
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        if let jumpObserver { NotificationCenter.default.removeObserver(jumpObserver) }
        observations.removeAll()
        timeObserver = nil
        promptObserver = nil
        prompt = nil
        endObserver = nil
        jumpObserver = nil
        player.replaceCurrentItem(with: nil)
        self.player = nil
        #if os(tvOS)
        DisplayMatching.reset()
        #endif
        if case .failed = state {} else { state = .idle }
    }

    private func waitUntilReady(_ item: AVPlayerItem, patience: TimeInterval, start: Int) async throws {
        let deadline = Date().addingTimeInterval(patience)
        while item.status == .unknown, Date() < deadline, start == generation {
            try await Task.sleep(for: .milliseconds(20))
        }
        guard start == generation else { throw CancellationError() }
        switch item.status {
        case .readyToPlay:
            return
        case .failed:
            throw item.error ?? APIError.transport("player failed")
        default:
            throw APIError.transport("player did not get ready")
        }
    }

    /// HLS from the server carries exactly the track it chose by `audio_language`; a direct file
    /// may carry several, then AVFoundation's selection follows the profile.
    private func selectAudio(item: AVPlayerItem, language: String?) async -> String? {
        guard let group = try? await item.asset.loadMediaSelectionGroup(for: .audible), group.options.count > 1 else {
            return (decision?.audioLanguage ?? (local != nil ? language : nil)).flatMap(AudioLanguage.bcp47)
        }
        if let language, let wanted = AudioLanguage.bcp47(language),
           let option = group.options.first(where: { $0.locale?.language.languageCode?.identifier == wanted }) {
            item.select(option, in: group)
        }
        return item.currentMediaSelection.selectedMediaOption(in: group)?.locale?.language.languageCode?.identifier
    }

    /// What shows without being asked (R12) is the server's choice for the profile, the default
    /// track of the playlist. The system would go by the languages of the device instead: a German
    /// phone puts German subtitles under an English film for someone who knows both. Subtitles
    /// turned on in the player stay on for the next film. Off ends with the film: AVKit itself goes
    /// back to automatic with the next one, whether the app selects a track or not.
    private func selectSubtitles(item: AVPlayerItem) async {
        let choice = captionChoice ?? MACaptionAppearanceGetDisplayType(.user)
        guard choice != .alwaysOn, let group = try? await item.asset.loadMediaSelectionGroup(for: .legible) else { return }
        // A file played as it is brings its own default, whoever set it.
        let fromPlaylist = local.map { $0.url.pathExtension == "movpkg" } ?? (decision?.mode != "direct")
        if !fromPlaylist, decision?.subtitle != nil { return }
        let first = fromPlaylist ? group.defaultOption : nil
        let wanted = choice == .automatic || first?.hasMediaCharacteristic(.containsOnlyForcedSubtitles) == true
        // AVKit picks a track of its own while the film still loads and may name it without ever
        // loading it (#68). Choosing the same one again changes nothing, so it is taken out first.
        item.select(nil, in: group)
        item.select(wanted ? first : nil, in: group)
    }

    private func observe(player: AVPlayer, item: AVPlayerItem) {
        let interval = CMTime(seconds: Self.progressInterval, preferredTimescale: 1)
        timeObserver = player.addPeriodicTimeObserver(forInterval: interval, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.state == .playing else { return }
                Task { await self.saveProgress(force: false) }
            }
        }
        promptObserver = player.addPeriodicTimeObserver(
            forInterval: CMTime(value: 1, timescale: 2), queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.updatePrompt() }
        }
        observations.append(player.observe(\.timeControlStatus, options: [.new]) { [weak self] player, _ in
            let status = player.timeControlStatus
            Task { @MainActor in self?.statusChanged(status) }
        })
        endObserver = NotificationCenter.default.addObserver(
            forName: AVPlayerItem.didPlayToEndTimeNotification, object: item, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.state = .ended
                self.endSleepWatch()
                self.updatePrompt()
                Task { await self.saveProgress(force: true) }
            }
        }
        jumpObserver = NotificationCenter.default.addObserver(
            forName: AVPlayerItem.timeJumpedNotification, object: item, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, !self.programmaticSeek else { return }
                self.seekRevision += 1
            }
        }
    }

    private func updatePrompt() {
        guard player != nil else { return }
        let next = PlayerPrompt.current(
            position: currentPosition, markers: file.markers ?? [],
            hasNext: nextFileId != nil && watchSessionId == nil, ended: state == .ended,
            creditsDismissed: creditsDismissed
        )
        guard next != prompt else { return }
        prompt = next
        countdownTask?.cancel()
        countdown = PlayerPrompt.countdown
        guard next == .nextEpisode else { return }
        countdownTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard let self, !Task.isCancelled else { return }
                guard self.state == .playing || self.state == .ended else { continue }
                self.countdown -= 1
                if self.countdown <= 0 {
                    self.onCountdownEnd?()
                    return
                }
            }
        }
    }

    private func statusChanged(_ status: AVPlayer.TimeControlStatus) {
        switch status {
        case .playing:
            state = .playing
            startSleepWatch()
        case .paused:
            guard state == .playing else { return }
            state = .paused
            endSleepWatch()
            Task { await saveProgress(force: true) }
        default:
            break
        }
    }

    /// "Still watching?" answered: keeps playing and watches again from now on.
    public func keepWatching() {
        endSleepWatch()
        startSleepWatch()
    }

    /// Watches for sleep while the picture plays; never inside a watch session, where a pause
    /// would stop the others too.
    private func startSleepWatch() {
        #if os(iOS) || os(macOS)
        guard watchSessionId == nil, stillWatching == nil else { return }
        sleepWatch.onAsleep = { [weak self] in self?.askStillWatching() }
        sleepWatch.start()
        #endif
    }

    private func endSleepWatch() {
        #if os(iOS) || os(macOS)
        sleepWatch.stop()
        #endif
        stillWatchingTask?.cancel()
        stillWatchingTask = nil
        stillWatching = nil
    }

    /// Counts down while the picture plays, then pauses: the position is saved and the device
    /// may dim and lock. A pause by hand ends the question.
    private func askStillWatching() {
        guard state == .playing else { return }
        stillWatching = Self.stillWatchingSeconds
        stillWatchingTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard let self, !Task.isCancelled, let left = self.stillWatching else { return }
                guard self.state == .playing else { continue }
                if left <= 1 {
                    self.pause()
                    return
                }
                self.stillWatching = left - 1
            }
        }
    }

    /// Off while the profile changes and for good after it: the server files a position under
    /// the profile in use when it arrives.
    @ObservationIgnored public var savesPosition = true

    /// Saves the position now, outside the usual interval.
    public func savePosition() async { await saveProgress(force: true) }

    private func saveProgress(force: Bool) async {
        // Inside a watch session, PUT /api/v1/watch-sessions/{id} is the sole writer so guest
        // visits stay in foreign_view without silently overwriting local progress (issue #79).
        guard savesPosition, watchSessionId == nil, let player, local != nil || decision != nil else { return }
        let position = state == .ended ? (duration ?? player.currentTime().seconds) : player.currentTime().seconds
        guard position.isFinite, position >= 0, force || abs(position - lastSaved) >= 1 else { return }
        lastSaved = position
        if let local {
            await local.report(position, duration)
        } else {
            try? await service.saveProgress(
                fileId: file.id, position: position, duration: duration,
                profileIds: profileIds.isEmpty ? nil : profileIds
            )
            for other in alongside {
                try? await other.service.saveProgress(
                    fileId: file.id, position: position, duration: duration,
                    profileIds: other.profileIds.count > 1 ? other.profileIds : nil
                )
            }
        }
    }

    private func fail(_ error: APIError) {
        switch error {
        case let .server(_, code, message):
            state = .failed(code: code, message: message)
        default:
            state = .failed(code: "playback_failed", message: "\(error)")
        }
    }
}
