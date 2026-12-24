import AVFoundation
import AVKit
import Foundation
import Testing
import SymmediaKit
@testable import VideoPlayback

@Suite("Audio language (R12)")
struct AudioLanguageTests {
    @Test func profileOrderWinsOverFileOrder() {
        #expect(AudioLanguage.choose(preferred: ["ger", "eng"], available: ["eng", "ger"]) == "ger")
        #expect(AudioLanguage.choose(preferred: ["eng", "ger"], available: ["ger", "eng"]) == "eng")
        #expect(AudioLanguage.choose(preferred: ["fre"], available: ["ger", "eng"]) == nil)
        #expect(AudioLanguage.choose(preferred: [], available: ["ger"]) == nil)
    }

    @Test func bibliographicAndTerminologyCodesMatch() {
        #expect(AudioLanguage.choose(preferred: ["deu"], available: ["ger"]) == "deu")
        #expect(AudioLanguage.choose(preferred: ["ger"], available: ["deu"]) == "ger")
        #expect(AudioLanguage.normalized("FRE") == "fra")
    }

    @Test func bcp47ForMediaSelection() {
        #expect(AudioLanguage.bcp47("ger") == "de")
        #expect(AudioLanguage.bcp47("eng") == "en")
        #expect(AudioLanguage.bcp47("fre") == "fr")
        #expect(AudioLanguage.bcp47("jpn") == "ja")
        #expect(AudioLanguage.bcp47("de") == "de")
    }
}

@Suite("Skip Intro and Next Episode (D96)")
struct PlayerPromptTests {
    let markers = [
        MediaMarker(kind: MediaMarker.intro, start: 60, end: 120),
        MediaMarker(kind: MediaMarker.credits, start: 2500, end: 2600),
    ]

    func prompt(_ position: Double, next: Bool = true, ended: Bool = false, dismissed: Bool = false,
                markers: [MediaMarker]? = nil) -> PlayerPrompt? {
        PlayerPrompt.current(position: position, markers: markers ?? self.markers, hasNext: next, ended: ended,
                             creditsDismissed: dismissed)
    }

    @Test func skipIntroOnlyWhileTheOpeningRuns() {
        #expect(prompt(59) == nil)
        #expect(prompt(60) == .skipIntro(to: 120))
        #expect(prompt(119.4) == .skipIntro(to: 120))
        #expect(prompt(119.6) == nil, "gone just before the end, so the jump never lands on the button")
        #expect(prompt(130) == nil)
    }

    @Test func nextEpisodeFromTheCredits() {
        #expect(prompt(2499) == nil)
        #expect(prompt(2500) == .nextEpisode)
        #expect(prompt(2500, next: false) == nil, "films and the last episode")
        #expect(prompt(2550, dismissed: true) == nil, "Watch Credits")
        #expect(prompt(2600, ended: true, dismissed: true) == .nextEpisode, "the end offers it again")
    }

    @Test func withoutCreditsOnlyTheEnd() {
        let intro = [MediaMarker(kind: MediaMarker.intro, start: 0, end: 30)]
        #expect(prompt(2590, markers: intro) == nil)
        #expect(prompt(2600, ended: true, markers: intro) == .nextEpisode)
        #expect(prompt(2600, next: false, ended: true, markers: []) == nil)
    }
}

/// Against the real server of `make apple-integration`.
struct PlaybackState: Decodable {
    var base: URL
    var owner: String
    var password: String

    static let current: PlaybackState? = {
        guard let path = ProcessInfo.processInfo.environment["SYMMEDIA_TEST_STATE"],
              let data = FileManager.default.contents(atPath: path) else { return nil }
        return try? JSONDecoder().decode(PlaybackState.self, from: data)
    }()
}

@Suite("Playback session on a real server", .enabled(if: PlaybackState.current != nil), .serialized)
@MainActor
struct PlaybackSessionTests {
    let state = PlaybackState.current!

    func service() async throws -> LiveMediaService {
        let stored = try await Pairing.pair(
            server: state.base, method: .password(name: state.owner, password: state.password, totp: nil),
            deviceName: "PlaybackTests", platform: "macos"
        )
        return LiveMediaService(server: stored)
    }

    func file(_ name: String, _ service: LiveMediaService) async throws -> MediaFile {
        let title = try #require(try await service.titles(query: name, kind: .movie).first)
        return try #require(try await service.title(id: title.id).files.first)
    }

    @Test func remuxPlaysGermanAndSavesProgressOnStop() async throws {
        let service = try await service()
        let file = try await file("Big Buck Bunny", service)
        let session = PlaybackSession(service: service, file: file, preferredLanguages: ["ger", "eng"], capabilities: .current)
        await session.prepare()
        #expect(session.state == .ready)
        #expect(session.decision?.mode == "remux")
        #expect(session.selectedAudio == "de")
        session.play()
        for _ in 0..<200 where session.state != .playing { try await Task.sleep(for: .milliseconds(20)) }
        #expect(session.state == .playing)
        await session.seek(to: 25)
        try await Task.sleep(for: .milliseconds(500))
        await session.stop()
        let saved = try #require(try await service.continueWatching().first { $0.fileId == file.id })
        #expect(saved.position >= 25 && saved.position < 30)
    }

    @Test func englishProfileGetsEnglishAndResumes() async throws {
        let service = try await service()
        let file = try await file("Elephants Dream", service)
        try await service.saveProgress(fileId: file.id, position: 40, duration: 60)
        let session = PlaybackSession(service: service, file: file, preferredLanguages: ["eng"], capabilities: .current)
        await session.prepare()
        #expect(session.decision?.resumePosition == 40)
        #expect(session.selectedAudio == "en")
        let position = try #require(session.player?.currentTime().seconds)
        #expect(abs(position - 40) < 0.1)
        await session.stop()
    }

    /// Subtitles inside a film and in a file beside it are offered and stand on the picture at
    /// their second, also after a seek (R12). Their text names the second.
    @Test(arguments: ["Big Buck Bunny", "Tears of Steel"])
    func subtitlesShowAtTheirTime(name: String) async throws {
        let service = try await service()
        let session = PlaybackSession(service: service, file: try await file(name, service),
                                      preferredLanguages: ["ger"], capabilities: .current)
        session.captionChoice = .automatic
        await session.prepare()
        #expect(session.state == .ready, "\(session.state)")
        session.player?.isMuted = true
        let item = try #require(session.item)
        let group = try #require(try await item.asset.loadMediaSelectionGroup(for: .legible))
        // German sound for a profile that knows German: nothing shows by itself.
        #expect(item.currentMediaSelection.selectedMediaOption(in: group) == nil)
        let german = try #require(group.options.first { $0.locale?.language.languageCode?.identifier == "de" })
        item.select(german, in: group)
        let shown = ShownTexts()
        let output = AVPlayerItemLegibleOutput()
        output.setDelegate(shown, queue: .main)
        item.add(output)
        await session.seek(to: 28.5)
        session.play()
        for _ in 0..<600 where session.currentPosition < 40 { try await Task.sleep(for: .milliseconds(20)) }
        await session.stop()
        let starts = shown.texts.compactMap { at, text in Double(text.split(separator: " ").dropFirst().first ?? "").map { (at, $0) } }
        #expect(Set(starts.map(\.1)).isSuperset(of: [30, 34, 38]), "\(shown.texts)")
        #expect(starts.allSatisfy { abs($0.0 - $0.1) <= 0.3 }, "\(starts)")
        #expect(shown.texts.contains { $0.text.contains("Größe & Maß") })
    }

    /// Sound the profile does not understand: its first subtitle language stands on the picture by
    /// itself (D118). In AVKit's view as in the app, and more than once: while the film loads, the
    /// view picks a track of its own, names it as chosen and at times never loads it (#68).
    @Test func foreignSoundBringsItsSubtitles() async throws {
        let service = try await service()
        let file = try await file("Sprite Fright", service)
        for _ in 0..<4 {
            let session = PlaybackSession(service: service, file: file, preferredLanguages: ["ger", "eng"], capabilities: .current)
            session.captionChoice = .automatic
            let view = AVPlayerView()
            let attach = Task { @MainActor in
                for _ in 0..<2000 where session.player == nil { try await Task.sleep(for: .milliseconds(5)) }
                view.player = session.player
            }
            await session.prepare()
            try await attach.value
            #expect(session.state == .ready, "\(session.state)")
            session.player?.isMuted = true
            let shown = ShownTexts()
            let output = AVPlayerItemLegibleOutput()
            output.setDelegate(shown, queue: .main)
            try #require(session.item).add(output)
            // Each round goes on where the last one stopped; four seconds always hold a line.
            let start = session.currentPosition
            session.play()
            for _ in 0..<750 where session.currentPosition < start + 4 { try await Task.sleep(for: .milliseconds(20)) }
            view.player = nil
            await session.stop()
            #expect(shown.texts.contains { $0.text.hasPrefix("ger ") }, "\(shown.texts)")
        }
    }

    @Test func directFileForMP4() async throws {
        let service = try await service()
        let session = PlaybackSession(service: service, file: try await file("Sintel", service),
                                      preferredLanguages: ["ger", "eng"], capabilities: .current)
        session.captionChoice = .automatic
        await session.prepare()
        #expect(session.decision?.mode == "direct")
        #expect(session.state == .ready, "\(session.state)")
        // The file marks its English subtitles as default; who knows English gets them on request.
        let item = try #require(session.item)
        let group = try #require(try await item.asset.loadMediaSelectionGroup(for: .legible))
        #expect(!group.options.isEmpty && item.currentMediaSelection.selectedMediaOption(in: group) == nil)
        await session.stop()
    }
}

/// The texts AVFoundation puts on the picture and when; called on the main queue only.
private final class ShownTexts: NSObject, AVPlayerItemLegibleOutputPushDelegate, @unchecked Sendable {
    var texts: [(at: Double, text: String)] = []

    func legibleOutput(_ output: AVPlayerItemLegibleOutput, didOutputAttributedStrings strings: [NSAttributedString],
                       nativeSampleBuffers: [Any], forItemTime itemTime: CMTime) {
        texts += strings.map { (itemTime.seconds, $0.string) }
    }
}
