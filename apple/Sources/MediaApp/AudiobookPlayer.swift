import AVFoundation
#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Foundation
import MediaPlayer
import Observation
import SymmediaKit

/// The audiobook format of a work as one stream (Stufe 2, R27): its files one after another with
/// one position across them, chapters, speed, 30-second steps, a sleep timer, the lock screen
/// and Control Center. Progress goes to the server every 10 s, on pause and at the end.
@MainActor
@Observable
public final class AudiobookPlayer {
    public struct Item: Equatable, Sendable {
        public var titleId: Int
        public var title: String
        public var authors: [String]
        public var poster: String? = nil
        public var format: WorkFormat
    }

    public enum SleepTimer: Equatable, Sendable {
        case off
        case at(Date)
        case endOfChapter(Int)
    }

    public private(set) var item: Item?
    /// Seconds within the whole format.
    public private(set) var position: Double = 0
    public private(set) var isPlaying = false
    public private(set) var isLoading = false
    public private(set) var failure: String?
    /// Changes only after persistence, so shelves never reload ahead of a pending save.
    public private(set) var progressRevision = 0
    public private(set) var sleep: SleepTimer = .off
    public var rate: Float = AudiobookPlayer.savedRate {
        didSet {
            UserDefaults.standard.set(rate, forKey: Self.rateKey)
            if isPlaying { player.rate = rate }
            updateNowPlaying()
        }
    }

    public static let rates: [Float] = [0.75, 1, 1.25, 1.5, 1.75, 2]
    public static let step: Double = 30
    static let saveInterval: Double = 10
    private static let rateKey = "media_audiobook_rate"
    private static var savedRate: Float {
        let value = UserDefaults.standard.float(forKey: rateKey)
        return rates.contains(value) ? value : 1
    }

    @ObservationIgnored private var service: MediaService?
    @ObservationIgnored private let player = AVPlayer()
    @ObservationIgnored private var current = -1
    @ObservationIgnored private var urls: [Int: URL] = [:]
    @ObservationIgnored private var timeObserver: Any?
    @ObservationIgnored private var endObserver: NSObjectProtocol?
    @ObservationIgnored private var lastSaved = Date.distantPast
    /// Lock screen and headphone commands, registered only while an audiobook is open: left
    /// behind, they answer a pause meant for a video ("Pause Media When Falling Asleep" on
    /// AirPods) with success while the video plays on.
    @ObservationIgnored private var commandTargets: [(command: MPRemoteCommand, target: Any)] = []
    #if os(iOS) || os(tvOS)
    private static let audioSessionQueue = DispatchQueue(label: "com.symaira.media.audiobook-audio-session")
    @ObservationIgnored private var pendingPlay: Task<Void, Never>?
    #endif
    /// The cover on the lock screen and in Control Center.
    @ObservationIgnored private var artwork: MPMediaItemArtwork?

    /// Set by the app model: a downloaded file instead of the server's (R31), and reading and
    /// saving the position through the model, which keeps it on the device when offline.
    @ObservationIgnored var localFile: (@MainActor (Int) -> URL?)?
    @ObservationIgnored var loadReading: (@MainActor (Int) async throws -> Reading?)?
    @ObservationIgnored var storeReading: (@MainActor (Int, Int, ReadingLocator, Int?, Double, Bool) async -> Bool)?
    /// Off while the profile changes: the server files a position under the one in use.
    @ObservationIgnored var savesPosition = true

    public init() {}

    public var duration: Double { item?.format.duration ?? 0 }
    public var chapter: Int? { item?.format.chapter(at: position) }
    public var chapterTitle: String? { chapter.flatMap { item?.format.chapters[$0].title } }

    /// Opens the audiobook of a work, at `from` seconds or where the profile stopped.
    public func open(service: MediaService, titleId: Int, title: String, authors: [String], poster: String? = nil,
                     format: WorkFormat, from: Double?, play: Bool) async {
        if let item, item.titleId == titleId, item.format == format, from == nil, failure == nil {
            if play { self.play() }
            return
        }
        await stop()
        self.service = service
        failure = nil
        item = Item(titleId: titleId, title: title, authors: authors, poster: poster, format: format)
        configureCommands()
        if let poster { Task { await loadArtwork(poster, service: service, titleId: titleId) } }
        let opened = item
        var start = from ?? 0
        if from == nil {
            do {
                let reading = if let loadReading { try await loadReading(titleId) } else { try await service.reading(titleId: titleId) }
                if let saved = reading?.progress(for: .audiobook), !saved.finished, let at = saved.locator.position { start = at }
            } catch {
                // From the beginning it would lose the place within seconds; only a download may.
                guard item == opened else { return }
                guard format.files.first.flatMap({ localFile?($0) }) != nil else {
                    failure = (error as? APIError).map(Self.message) ?? L("The audiobook could not be loaded.")
                    return
                }
            }
        }
        // Another audiobook was opened in the meantime.
        guard item == opened else { return }
        await seek(to: start)
        guard item == opened else { return }
        if play { self.play() }
    }

    public func play() {
        guard item != nil, failure == nil else { return }
        #if os(iOS) || os(tvOS)
        guard pendingPlay == nil else { return }
        pendingPlay = Task { [weak self] in
            // Keep the blocking configuration off the main actor on older OS versions too.
            await withCheckedContinuation { (ready: CheckedContinuation<Void, Never>) in
                Self.audioSessionQueue.async {
                    let session = AVAudioSession.sharedInstance()
                    if session.category != .playback || session.mode != .spokenAudio {
                        try? session.setCategory(.playback, mode: .spokenAudio)
                    }
                    try? session.setActive(true)
                    ready.resume()
                }
            }
            guard !Task.isCancelled, let self else { return }
            pendingPlay = nil
            guard item != nil, failure == nil else { return }
            startPlayback()
        }
        #else
        startPlayback()
        #endif
    }

    private func startPlayback() {
        player.playImmediately(atRate: rate)
        isPlaying = true
        updateNowPlaying()
    }

    public func pause() {
        #if os(iOS) || os(tvOS)
        pendingPlay?.cancel()
        pendingPlay = nil
        #endif
        player.pause()
        isPlaying = false
        updateNowPlaying()
        Task { await save() }
    }

    public func togglePlay() {
        if failure != nil, let item, let service {
            // Pressed again after a failure: once more, from the place.
            Task {
                await open(service: service, titleId: item.titleId, title: item.title, authors: item.authors, poster: item.poster,
                           format: item.format, from: nil, play: true)
            }
            return
        }
        #if os(iOS) || os(tvOS)
        if pendingPlay != nil { pause(); return }
        #endif
        isPlaying ? pause() : play()
    }

    public func skip(by seconds: Double) async {
        await seek(to: min(max(position + seconds, 0), max(duration - 0.5, 0)))
    }

    public func play(chapter index: Int) async {
        guard let chapter = item?.format.chapters[safe: index] else { return }
        // "At the end of the chapter" means the one that plays; the old one would jump back to it.
        if case .endOfChapter = sleep { sleep = .endOfChapter(index) }
        await seek(to: chapter.offset ?? 0)
        play()
    }

    /// Jumps to `seconds` of the whole format, loading the right file first.
    public func seek(to seconds: Double) async {
        guard let item, let service else { return }
        let (index, within) = item.format.file(at: seconds)
        if index != current {
            isLoading = true
            defer { isLoading = false }
            do {
                let fileId = item.format.files[index]
                let url: URL
                if let local = localFile?(fileId) {
                    url = local
                } else if let known = urls[fileId] {
                    url = known
                } else {
                    let opened = try await service.openBook(fileId: fileId)
                    guard self.item == item else { return }
                    url = try service.serverURL(path: opened.url)
                    urls[fileId] = url
                }
                let next = AVPlayerItem(url: url)
                next.audioTimePitchAlgorithm = .timeDomain
                observe(next)
                player.replaceCurrentItem(with: next)
                current = index
            } catch {
                guard self.item == item else { return }
                failure = (error as? APIError).map(Self.message) ?? L("The audiobook could not be loaded.")
                isPlaying = false
                return
            }
        }
        _ = await withCheckedContinuation { continuation in
            player.seek(to: CMTime(seconds: within, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero) {
                continuation.resume(returning: $0)
            }
        }
        position = seconds
        if isPlaying { player.rate = rate }
        updateNowPlaying()
    }

    public func setSleep(minutes: Int) {
        sleep = .at(Date().addingTimeInterval(Double(minutes) * 60))
    }

    public func setSleepAtChapterEnd() {
        sleep = chapter.map(SleepTimer.endOfChapter) ?? .off
    }

    public func cancelSleep() { sleep = .off }

    /// Saves, stops and forgets the audiobook.
    public func stop() async {
        guard item != nil else { return }
        player.pause()
        await save()
        close()
    }

    /// Stops and forgets it without saving: whoever listened is no longer the one signed in.
    func close() {
        savesPosition = true
        guard item != nil else { return }
        #if os(iOS) || os(tvOS)
        pendingPlay?.cancel()
        pendingPlay = nil
        #endif
        player.pause()
        isPlaying = false
        player.replaceCurrentItem(with: nil)
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        endObserver = nil
        item = nil
        current = -1
        urls = [:]
        position = 0
        sleep = .off
        artwork = nil
        for (command, target) in commandTargets { command.removeTarget(target) }
        commandTargets = []
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
    }

    /// Whether the audiobook answers lock screen and headphone commands right now.
    var handlesRemoteCommands: Bool { !commandTargets.isEmpty }

    private func loadArtwork(_ path: String, service: MediaService, titleId: Int) async {
        // 960: the poster step of the server.
        guard let image = await ArtworkCache.shared.image(path, maxPixels: 960, service: service),
              item?.titleId == titleId else { return }
        artwork = Self.artwork(image)
        updateNowPlaying()
    }

    /// Built outside the main actor: MediaPlayer calls the handler on its own queue, and a
    /// handler isolated to the main actor traps there (seen in the iPhone simulator).
    nonisolated private static func artwork(_ image: CGImage) -> MPMediaItemArtwork {
        let size = CGSize(width: image.width, height: image.height)
        #if os(macOS)
        nonisolated(unsafe) let picture = NSImage(cgImage: image, size: size)
        #else
        let picture = UIImage(cgImage: image)
        #endif
        return MPMediaItemArtwork(boundsSize: size) { @Sendable _ in picture }
    }

    private static func message(_ error: APIError) -> String {
        if let code = error.code { return AppModel.text(forCode: code) }
        return L("The audiobook could not be loaded.")
    }

    private func observe(_ next: AVPlayerItem) {
        if timeObserver == nil {
            timeObserver = player.addPeriodicTimeObserver(forInterval: CMTime(seconds: 0.5, preferredTimescale: 600), queue: .main) { [weak self] time in
                MainActor.assumeIsolated { self?.tick(time.seconds) }
            }
        }
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        endObserver = NotificationCenter.default.addObserver(forName: AVPlayerItem.didPlayToEndTimeNotification, object: next, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.fileEnded() }
        }
    }

    private func tick(_ seconds: Double) {
        guard let item, current >= 0, seconds.isFinite, isPlaying else { return }
        let offsets = item.format.fileOffsets
        position = offsets[current] + seconds
        switch sleep {
        case let .at(date) where Date() >= date:
            sleep = .off
            pause()
        case let .endOfChapter(index) where (chapter ?? index) != index:
            sleep = .off
            pause()
            Task { await seek(to: item.format.chapters[safe: index + 1]?.offset ?? position) }
        default:
            break
        }
        if Date().timeIntervalSince(lastSaved) >= Self.saveInterval {
            lastSaved = Date()
            Task { await save() }
        }
    }

    private func fileEnded() {
        guard let item else { return }
        if current + 1 < item.format.files.count {
            Task {
                await seek(to: item.format.fileOffsets[current + 1])
                play()
            }
        } else {
            isPlaying = false
            position = duration
            sleep = .off
            updateNowPlaying()
            Task { await save(finished: true) }
        }
    }

    func save(finished: Bool = false) async {
        guard savesPosition, let item, let service, current >= 0 else { return }
        lastSaved = Date()
        let fraction = finished ? 1 : (duration > 0 ? min(position / duration, 1) : 0)
        if let storeReading {
            let locator = ReadingLocator(position: (position * 10).rounded() / 10)
            if await storeReading(item.titleId, item.format.files[current], locator, chapter, fraction, finished) { progressRevision += 1 }
            return
        }
        do {
            try await service.saveReading(
                titleId: item.titleId, fileId: item.format.files[current],
                locator: ReadingLocator(position: (position * 10).rounded() / 10),
                chapter: chapter, fraction: fraction, finished: finished
            )
            progressRevision += 1
        } catch {
            // Keep playback available; the next periodic save or pause retries.
        }
    }

    // MARK: Lock screen and Control Center

    private func updateNowPlaying() {
        guard let item else { return }
        var info: [String: Any] = [
            MPMediaItemPropertyAlbumTitle: item.title,
            MPMediaItemPropertyTitle: chapterTitle ?? item.title,
            MPMediaItemPropertyArtist: item.authors.joined(separator: ", "),
            MPMediaItemPropertyPlaybackDuration: duration,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: position,
            MPNowPlayingInfoPropertyPlaybackRate: isPlaying ? Double(rate) : 0,
            MPNowPlayingInfoPropertyDefaultPlaybackRate: Double(rate),
            MPNowPlayingInfoPropertyMediaType: MPNowPlayingInfoMediaType.audio.rawValue,
        ]
        if let chapter { info[MPNowPlayingInfoPropertyChapterNumber] = chapter }
        if let artwork { info[MPMediaItemPropertyArtwork] = artwork }
        info[MPNowPlayingInfoPropertyChapterCount] = item.format.chapters.count
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
        #if os(macOS)
        MPNowPlayingInfoCenter.default().playbackState = isPlaying ? .playing : .paused
        #endif
    }

    private func configureCommands() {
        guard commandTargets.isEmpty else { return }
        let center = MPRemoteCommandCenter.shared()
        func on(_ command: MPRemoteCommand, _ handler: @escaping (MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus) {
            commandTargets.append((command, command.addTarget(handler: handler)))
        }
        on(center.playCommand) { [weak self] _ in
            MainActor.assumeIsolated { self?.play() }
            return .success
        }
        on(center.pauseCommand) { [weak self] _ in
            MainActor.assumeIsolated { self?.pause() }
            return .success
        }
        on(center.togglePlayPauseCommand) { [weak self] _ in
            MainActor.assumeIsolated { self?.togglePlay() }
            return .success
        }
        center.skipForwardCommand.preferredIntervals = [NSNumber(value: Self.step)]
        on(center.skipForwardCommand) { [weak self] _ in
            MainActor.assumeIsolated { _ = Task { await self?.skip(by: Self.step) } }
            return .success
        }
        center.skipBackwardCommand.preferredIntervals = [NSNumber(value: Self.step)]
        on(center.skipBackwardCommand) { [weak self] _ in
            MainActor.assumeIsolated { _ = Task { await self?.skip(by: -Self.step) } }
            return .success
        }
        on(center.changePlaybackPositionCommand) { [weak self] event in
            guard let event = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
            let target = event.positionTime
            MainActor.assumeIsolated { _ = Task { await self?.seek(to: target) } }
            return .success
        }
        center.changePlaybackRateCommand.supportedPlaybackRates = Self.rates.map { NSNumber(value: $0) }
        on(center.changePlaybackRateCommand) { [weak self] event in
            guard let event = event as? MPChangePlaybackRateCommandEvent else { return .commandFailed }
            let value = event.playbackRate
            MainActor.assumeIsolated { self?.rate = value }
            return .success
        }
        // Chapters: next and previous track jump between them.
        on(center.nextTrackCommand) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, let index = self.chapter else { return }
                Task { await self.play(chapter: index + 1) }
            }
            return .success
        }
        on(center.previousTrackCommand) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, let index = self.chapter, let item = self.item else { return }
                // Within the first seconds of a chapter: the one before; otherwise its start.
                let start = item.format.chapters[index].offset ?? 0
                Task { await self.play(chapter: self.position - start < 3 ? max(index - 1, 0) : index) }
            }
            return .success
        }
    }
}

extension Array {
    subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}
