// S1 measurement on the product's playback code, shared by `s1b-probe` on the Mac (M3 phase 4)
// and the Apple TV device test (G-S1): plays a title through `PlaybackSession` and measures
// start, audio choice, decoded frames and 20 exact seeks, as the spike harness did
// (research/spikes/s1/harness). No audio/video offset: that stays a visual check.
import AVFoundation
import Foundation
import SymmediaKit
import VideoPlayback

public struct SeekResult: Codable, Sendable {
    public var target: Double
    public var landed: Double
    public var ms: Double
    public var advancedAfter: Double
    public var framesAfter: Int
    /// `false` when the seek was interrupted or ran into `PlaybackSession.seekTimeout`.
    public var finished: Bool
}

public struct FileResult: Codable, Sendable {
    public var title: String
    public var mode = ""
    public var reason = ""
    public var expectedAudio: String?
    public var selectedAudio: String?
    public var startupMs = 0.0
    /// Part of `startupMs` until the player item was ready and its tracks chosen.
    public var readyMs = 0.0
    /// Part of `startupMs` the Apple TV spent switching the screen mode ("Match Content").
    public var displaySwitchMs = 0.0
    public var frames5s = 0
    public var advance5s = 0.0
    public var presentationSize = ""
    /// What AVPlayer decodes: `dvh1`, `hvc1`, `avc1`; `fLaC 8`, `ec-3 6` with the channels.
    public var videoFormat = ""
    public var audioFormat = ""
    public var seeks: [SeekResult] = []
    public var maxSeekDeviation = 0.0
    public var seeksWithoutFrames = 0
    public var seeksUnfinished = 0
    public var resumeSaved = false
    public var errors: [String] = []
}

@MainActor
func countFrames(_ output: AVPlayerItemVideoOutput, seconds: Double) async -> Int {
    var frames = 0
    let end = Date().addingTimeInterval(seconds)
    while Date() < end {
        let time = output.itemTime(forHostTime: CACurrentMediaTime())
        if output.hasNewPixelBuffer(forItemTime: time), output.copyPixelBuffer(forItemTime: time, itemTimeForDisplay: nil) != nil {
            frames += 1
        }
        try? await Task.sleep(for: .milliseconds(5))
    }
    return frames
}

@MainActor
public func measure(_ title: TitleSummary, service: LiveMediaService, languages: [String],
             capabilities: DeviceCapabilities) async -> FileResult {
    var result = FileResult(title: title.name)
    do {
        guard let file = try await service.title(id: title.id).files.first else {
            result.errors.append("no file")
            return result
        }
        // A person looks at the page before pressing Play.
        try await Task.sleep(for: .milliseconds(1500))
        result.expectedAudio = AudioLanguage.choose(preferred: languages, available: file.audioLanguages).flatMap(AudioLanguage.bcp47)
        let session = PlaybackSession(service: service, file: file, preferredLanguages: languages, capabilities: capabilities)
        let started = Date()
        await session.prepare()
        result.readyMs = Date().timeIntervalSince(started) * 1000
        guard session.state == .ready, let item = session.item, let player = session.player else {
            result.errors.append("not ready: \(session.state)")
            return result
        }
        result.mode = session.decision?.mode ?? ""
        result.reason = session.decision?.reason ?? ""
        result.selectedAudio = session.selectedAudio
        result.displaySwitchMs = session.displaySwitch * 1000
        let output = AVPlayerItemVideoOutput(pixelBufferAttributes: nil)
        item.add(output)
        player.isMuted = true
        session.play()
        while player.timeControlStatus != .playing, Date().timeIntervalSince(started) < 15 {
            try await Task.sleep(for: .milliseconds(10))
        }
        result.startupMs = Date().timeIntervalSince(started) * 1000
        let before = player.currentTime().seconds
        result.frames5s = await countFrames(output, seconds: 5)
        result.advance5s = player.currentTime().seconds - before
        result.presentationSize = "\(Int(item.presentationSize.width))x\(Int(item.presentationSize.height))"
        for track in item.tracks {
            for format in (try? await track.assetTrack?.load(.formatDescriptions)) ?? [] {
                let code = format.mediaSubType.description.trimmingCharacters(in: ["'"])
                if format.mediaType == .video {
                    result.videoFormat = code
                } else if let channels = format.audioStreamBasicDescription?.mChannelsPerFrame {
                    result.audioFormat = "\(code) \(channels)"
                }
            }
        }
        let duration = session.decision?.duration ?? 0
        var generator = SystemRandomNumberGenerator()
        for _ in 0..<20 {
            // Up to 85 %: a progress report beyond 90 % marks the file watched for good, and
            // watched files leave "continue watching" (checked below).
            let target = Double.random(in: 5...max(6, duration * 0.85), using: &generator).rounded()
            let t0 = Date()
            let finished = await session.seek(to: target)
            let ms = Date().timeIntervalSince(t0) * 1000
            let landed = player.currentTime().seconds
            let frames = await countFrames(output, seconds: 1.5)
            result.seeks.append(SeekResult(target: target, landed: landed, ms: ms,
                                           advancedAfter: player.currentTime().seconds - landed, framesAfter: frames,
                                           finished: finished))
        }
        result.maxSeekDeviation = result.seeks.map { abs($0.landed - $0.target) }.max() ?? 0
        result.seeksWithoutFrames = result.seeks.filter { $0.framesAfter == 0 }.count
        result.seeksUnfinished = result.seeks.filter { !$0.finished }.count
        if let log = item.errorLog() {
            result.errors += log.events.map { "\($0.errorStatusCode) \($0.errorDomain) \($0.errorComment ?? "")" }
        }
        // "Continue watching" lists positions from 10 s up to 90 %; stop in the middle so a
        // random last seek near either end does not decide the result.
        await session.seek(to: (duration / 2).rounded())
        let position = player.currentTime().seconds
        await session.stop()
        let resumed = try await service.continueWatching()
        result.resumeSaved = resumed.contains { $0.fileId == file.id && abs($0.position - position) < 1 }
    } catch {
        result.errors.append("\(error)")
    }
    return result
}

/// Pairs with a server by name and password and measures every title of the library.
@MainActor
public func measureLibrary(server: URL, owner: String, password: String, deviceName: String, platform: String,
                           capabilities: DeviceCapabilities = .current,
                           progress: (String) -> Void = { _ in }) async throws -> [FileResult] {
    progress("hdr announced: \(capabilities.hdr)")
    let stored = try await Pairing.pair(
        server: server, method: .password(name: owner, password: password, totp: nil),
        deviceName: deviceName, platform: platform
    )
    let service = LiveMediaService(server: stored)
    let languages = try await service.profiles().active?.languages ?? []
    var results: [FileResult] = []
    for title in try await service.titles(query: nil, kind: nil) {
        progress("measuring \(title.name)")
        results.append(await measure(title, service: service, languages: languages, capabilities: capabilities))
    }
    try? await service.signOut()
    return results
}
