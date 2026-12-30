import AVFoundation
import Foundation
@testable import MediaApp
@testable import SymmediaKit
import Synchronization
import Testing
import VideoPlayback

@MainActor @Suite("Multi-device watch sessions and guest visits (issues #78, #79)")
struct WatchSessionTests {
    @Test func appLinkParsesHouseholdAndGuestWatchLinks() throws {
        let householdURL = try #require(URL(string: "symmedia://watch?server=http%3A%2F%2Fhome.local%3A8096&session=42&code=ABC123"))
        let household = AppLink(url: householdURL)
        #expect(household == .watch(
            server: URL(string: "http://home.local:8096")!,
            sessionId: 42,
            code: "ABC123",
            guest: false
        ))

        let guestURL = try #require(URL(string: "symmedia://watch?server=https%3A%2F%2Fmedia.example&session=7&code=XYZ987&guest=1"))
        let guest = AppLink(url: guestURL)
        #expect(guest == .watch(
            server: URL(string: "https://media.example")!,
            sessionId: 7,
            code: "XYZ987",
            guest: true
        ))

        let missingCode = try #require(URL(string: "symmedia://watch?server=http%3A%2F%2Fhome.local%3A8096&session=42"))
        #expect(AppLink(url: missingCode) == nil)
    }

    @Test func decodesGuestInviteForeignViewAndResumeResponses() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase

        let inviteJSON = Data("""
        {
          "session_id": 12,
          "code": "K7P3M9",
          "expires_at": 1700000600,
          "host_label": "Family Server",
          "host_server_id": "srv-123",
          "qr_content": "symmedia://watch?server=http%3A%2F%2Fhost.local&session=12&code=K7P3M9&guest=1",
          "notice": "Your watch history stays on this server."
        }
        """.utf8)
        let invite = try decoder.decode(GuestInvite.self, from: inviteJSON)
        #expect(invite.sessionId == 12)
        #expect(invite.code == "K7P3M9")
        #expect(invite.hostLabel == "Family Server")

        let viewJSON = Data("""
        {
          "id": 9,
          "profile_id": 4,
          "title_id": 22,
          "name": "Inception",
          "kind": "movie",
          "year": 2010,
          "episode_id": null,
          "season": null,
          "episode": null,
          "file_id": 101,
          "file_size": 4096,
          "host_server_id": "srv-123",
          "host_label": "Family Server",
          "position": 1820.5,
          "duration": 8880.0,
          "watched_at": 1700000500,
          "in_library": true,
          "version_mismatch": false
        }
        """.utf8)
        let view = try decoder.decode(ForeignView.self, from: viewJSON)
        #expect(view.id == 9)
        #expect(view.hostLabel == "Family Server")
        #expect(view.inLibrary)
        #expect(!view.versionMismatch)

        let mismatchJSON = Data("""
        {
          "status": "version_mismatch",
          "title_id": 22,
          "file_id": 105,
          "position": 1820.5,
          "foreign_duration": 8880.0,
          "local_duration": 9400.0,
          "host_label": "Family Server"
        }
        """.utf8)
        let resume = try decoder.decode(ForeignViewResume.self, from: mismatchJSON)
        #expect(resume.status == "version_mismatch")
        #expect(resume.localDuration == 9400.0)
        #expect(resume.foreignDuration == 8880.0)
    }

    @Test func historyFormatsTogetherGuestEntries() {
        let item = HistoryItem(
            titleId: 5, name: "Arrival", kind: .movie, year: 2016,
            lastWatchedAt: 1700000000, views: 1, sources: [HistorySource.together],
            stars: nil, rating: nil, onWatchlist: false, inLibrary: true,
            poster: nil, formats: nil, hostLabel: "Daniels Server"
        )
        #expect(Format.finished(item).contains("Daniels Server"))
        #expect(!Format.source(HistorySource.together).isEmpty)
    }

    @Test func watchSessionSyncTracksCompanionsAndDisconnectedMembers() async throws {
        let session = WatchSession(
            id: 3, fileId: 1, titleId: 1, hostProfileId: 10, state: "playing",
            position: 42.0, duration: 120.0, playing: true, updatedAt: 100, expiresAt: 500,
            members: [
                WatchSessionMember(profileId: 10, name: "Host", deviceId: 1, connected: true),
                WatchSessionMember(profileId: 11, name: "Partner", deviceId: 2, connected: false),
                WatchSessionMember(profileId: 12, name: "Guest", deviceId: 3, connected: true, kind: "guest", anonymous: true),
            ]
        )
        let server = StoredServer(
            url: URL(string: "http://127.0.0.1:8484")!,
            serverId: "srv-test",
            name: "Test Server",
            token: "tok-test",
            deviceId: 1,
            accountName: "Host"
        )
        let store = StubCredStore(server: server)
        let stub = StubWatchService(session: session)
        let model = AppModel(
            store: store,
            makeService: { _ in stub },
            offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-ws-\(UUID().uuidString)")
        )
        await model.start()

        let file = MediaFile(
            id: 1, episodeId: nil, container: "mp4", duration: 120, relPath: "movie.mp4", streams: []
        )
        let playback = PlaybackSession(
            service: stub, file: file, preferredLanguages: ["en"],
            capabilities: DeviceCapabilities(containers: ["mp4"], video: ["h264"], audio: ["aac"], hls: true, hdr: false)
        )
        let sync = WatchSessionSync()
        await sync.attach(sessionId: 3, playback: playback, model: model)
        #expect(playback.watchSessionId == 3)
        #expect(sync.synced)
        #expect(sync.companionNames(excluding: 10) == ["Partner", "Guest"])
        #expect(sync.disconnectedNames == ["Partner"])
        #expect(WatchSessionSync.driftThreshold == 1.5)
        await sync.leave(model: model)
        #expect(sync.session == nil)
        #expect(!sync.synced)
    }

    @Test func expectedPositionExtrapolatesPlayingAndStaysStaticWhenPaused() {
        let playing = WatchSession(
            id: 1, fileId: 1, titleId: 1, hostProfileId: 10, state: "playing",
            position: 40.0, duration: 120.0, playing: true, updatedAt: 1000, serverNow: 1005,
            expiresAt: 2000, members: []
        )
        #expect(WatchSessionSync.expectedPosition(for: playing) == 45.0)

        let clamped = WatchSession(
            id: 1, fileId: 1, titleId: 1, hostProfileId: 10, state: "playing",
            position: 118.0, duration: 120.0, playing: true, updatedAt: 1000, serverNow: 1010,
            expiresAt: 2000, members: []
        )
        #expect(WatchSessionSync.expectedPosition(for: clamped) == 120.0)

        let paused = WatchSession(
            id: 1, fileId: 1, titleId: 1, hostProfileId: 10, state: "paused",
            position: 40.0, duration: 120.0, playing: false, updatedAt: 1000, serverNow: 1050,
            expiresAt: 2000, members: []
        )
        #expect(WatchSessionSync.expectedPosition(for: paused) == 40.0)
    }
}

/// Issue #72. A real player on a clip without a sound track, a server that keeps one session, and
/// the sync with its own polling. Nothing here can be heard.
@MainActor @Suite("A watch session with a running player (#72)", .serialized)
struct WatchSessionPlaybackTests {
    @Test func aPauseBetweenTwoPollsReachesTheServerAndStays() async throws {
        let room = try await Room(serverPlaying: true)
        try await room.until { room.playback.state == .playing }
        // Just after a poll that had nothing to change.
        let reads = room.stub.reads
        try await room.until { room.stub.reads > reads }
        try await Task.sleep(for: .milliseconds(100))

        room.playback.pause()
        try await room.until { room.playback.state == .paused }
        await room.viewSawTheState()

        #expect(room.stub.updates.last?.playing == false)
        try await room.polls(2)
        #expect(!room.wantsToPlay, "the next poll must not start the film again")
        #expect(!room.stub.playing)
        await room.close()
    }

    @Test func playBetweenTwoPollsReachesTheServerAndStays() async throws {
        let room = try await Room(serverPlaying: false)
        try await room.polls(1)
        try await Task.sleep(for: .milliseconds(100))

        room.playback.play()
        try await room.until { room.playback.state == .playing }
        await room.viewSawTheState()

        #expect(room.stub.updates.last?.playing == true)
        try await room.polls(2)
        #expect(room.wantsToPlay, "the next poll must not pause the film again")
        await room.close()
    }

    @Test func anAnswerThatWasOnItsWayDoesNotUndoAPause() async throws {
        let room = try await Room(serverPlaying: true)
        try await room.until { room.playback.state == .playing }
        // The server has answered "playing", the answer is still on its way.
        room.stub.holdAnswers()
        try await room.until { room.stub.waiting }
        room.playback.pause()
        try await room.until { room.playback.state == .paused }
        await room.viewSawTheState()
        room.stub.releaseAnswers()
        try await Task.sleep(for: .milliseconds(300))

        #expect(!room.wantsToPlay)
        try await room.polls(2)
        #expect(!room.wantsToPlay)
        #expect(!room.stub.playing)
        await room.close()
    }

    @Test func aPollThatBeganWhileAPauseWasBeingSentDoesNotUndoIt() async throws {
        let room = try await Room(serverPlaying: true)
        try await room.until { room.playback.state == .playing }
        room.stub.holdUpdates()
        room.playback.pause()
        try await room.until { room.playback.state == .paused }
        async let seen: Void = room.viewSawTheState()
        // The poll reads "playing" before the pause gets there, and answers after it.
        room.stub.holdAnswers()
        try await room.until { room.stub.waiting }
        room.stub.releaseUpdates()
        await seen
        #expect(room.stub.updates.last?.playing == false)
        room.stub.releaseAnswers()
        try await Task.sleep(for: .milliseconds(300))

        #expect(!room.wantsToPlay)
        await room.close()
    }

    @Test func aJumpThatDidNotReachTheServerIsSentAgain() async throws {
        let room = try await Room(serverPlaying: false)
        try await room.polls(1)
        room.stub.refuseUpdates(true)
        await room.playback.skip(to: 40)
        await room.sync.pushJump(playback: room.playback, model: room.model)
        try await room.polls(2)
        #expect(abs(room.playback.currentPosition - 40) < 1, "back at \(room.playback.currentPosition)")

        room.stub.refuseUpdates(false)
        try await room.until { !room.stub.updates.isEmpty }
        try await room.polls(2)
        #expect(room.stub.updates.map(\.position) == [40])
        #expect(abs(room.playback.currentPosition - 40) < 1)
        await room.close()
    }

    @Test func whatComesFromTheServerIsNotSentBack() async throws {
        let room = try await Room(serverPlaying: true)
        try await room.until { room.playback.state == .playing }

        room.stub.someoneElse(playing: false, position: 30)
        try await room.until { room.playback.state == .paused }
        await room.viewSawTheState()
        room.stub.someoneElse(playing: true, position: 45)
        try await room.until { room.playback.state == .playing }
        await room.viewSawTheState()
        try await room.polls(2)

        #expect(room.stub.updates.isEmpty, "\(room.stub.updates)")
        await room.close()
    }

    @Test func closingThePlayerSendsThePlaceThatWasReached() async throws {
        let room = try await Room(serverPlaying: true)
        try await room.until { room.playback.state == .playing }
        try await room.until { room.playback.currentPosition > 8 }
        let reached = room.playback.currentPosition

        // What `PlayerView` and then the window do when the player closes.
        await room.playback.stop()
        await room.sync.push(playback: room.playback, model: room.model, force: true)
        await room.sync.leave(model: room.model)

        let last = try #require(room.stub.updates.last)
        #expect(abs(last.position - reached) < 1, "\(last.position) instead of \(reached)")
        #expect(last.playing, "leaving does not pause the others")
    }

    @Test func theHostReportsTheFilmWhileItRuns() async throws {
        let room = try await Room(host: true)
        room.playback.play()
        try await room.until { room.playback.state == .playing }
        await room.viewSawTheState()
        let sent = room.stub.updates.count

        // No pause, no jump: forty minutes like this must not be forty minutes lost.
        try await room.until(seconds: 20) { room.stub.updates.count > sent }

        let report = try #require(room.stub.updates.last)
        #expect(report.playing && report.position > 8, "\(report)")
        await room.close()
    }

    @Test(arguments: [false, true])
    func afterLeavingProgressIsSavedAgain(downloaded: Bool) async throws {
        let room = try await Room(serverPlaying: true, downloaded: downloaded)
        try await room.until { room.playback.state == .playing }
        try await room.until { room.playback.currentPosition > 6 }
        await room.playback.savePosition()
        #expect(room.stub.saved.isEmpty, "inside the session only the session is written")

        // "Leave Session" in the sheet; the film goes on in the same player.
        await room.sync.leave(model: room.model)
        await room.playback.savePosition()

        #expect((room.stub.saved.last ?? 0) > 5, "\(room.stub.saved)")
        #expect(room.playback.watchSessionId == nil)
        await room.playback.stop()
    }

    @Test(arguments: [false, true])
    func afterTheHostEndedProgressIsSavedAgain(downloaded: Bool) async throws {
        let room = try await Room(serverPlaying: true, downloaded: downloaded)
        try await room.until { room.playback.state == .playing }
        try await room.until { room.playback.currentPosition > 6 }

        room.stub.end()
        try await room.until { room.sync.endedByHost }
        try await room.until { room.playback.state == .paused }
        room.playback.play()
        try await room.until { room.playback.state == .playing }
        await room.playback.savePosition()

        #expect((room.stub.saved.last ?? 0) > 5, "\(room.stub.saved)")
        await room.playback.stop()
        await room.sync.leave(model: room.model)
    }
}

/// One device in a session: signed in, the player ready, the sync attached or hosting.
@MainActor
private struct Room {
    let stub: StubWatchService
    let model: AppModel
    let playback: PlaybackSession
    let sync = WatchSessionSync()

    init(serverPlaying: Bool = false, host: Bool = false, downloaded: Bool = false) async throws {
        let clip = try await SilentClip.url.value
        let stub = StubWatchService(clip: clip, playing: serverPlaying, position: 5)
        self.stub = stub
        let server = StoredServer(
            url: URL(string: "http://127.0.0.1:8484")!, serverId: "srv-test", name: "Test Server",
            token: "tok-test", deviceId: 1, accountName: "Host"
        )
        model = AppModel(
            store: StubCredStore(server: server), makeService: { _ in stub },
            offlineFolder: FileManager.default.temporaryDirectory.appending(path: "offline-ws-\(UUID().uuidString)")
        )
        await model.start()
        let file = MediaFile(id: 1, episodeId: nil, container: "mp4", duration: 60, relPath: "clip.mp4", streams: [])
        playback = PlaybackSession(
            service: stub, file: file, preferredLanguages: [],
            capabilities: DeviceCapabilities(containers: ["mp4"], video: ["h264"], audio: ["aac"], hls: true, hdr: false),
            local: downloaded ? model.localPlayback(fileId: 1, url: clip, resume: nil) : nil,
            watchSessionId: host ? nil : 3
        )
        await playback.prepare()
        #expect(playback.state == .ready, "\(playback.state)")
        playback.player?.isMuted = true
        if host {
            await sync.startHosting(fileId: 1, playback: playback, model: model)
        } else {
            await sync.attach(sessionId: 3, playback: playback, model: model)
        }
        #expect(sync.synced)
    }

    var wantsToPlay: Bool { playback.player?.timeControlStatus != .paused }

    /// What `PlayerWindow` does when the playback state changes.
    func viewSawTheState() async { await sync.push(playback: playback, model: model) }

    func polls(_ count: Int) async throws {
        let reads = stub.reads
        try await until { stub.reads >= reads + count }
        try await Task.sleep(for: .milliseconds(200))
    }

    func until(seconds: Double = 10, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition() {
            try #require(Date() < deadline, "not in \(seconds) s: \(playback.state) at \(playback.currentPosition)")
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    func close() async {
        await sync.leave(model: model)
        await playback.stop()
    }
}

/// Sixty seconds of black without a sound track.
private enum SilentClip {
    static let url = Task {
        let url = FileManager.default.temporaryDirectory.appending(path: "silent-\(UUID().uuidString).mp4")
        let writer = try AVAssetWriter(outputURL: url, fileType: .mp4)
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: 64, AVVideoHeightKey: 64,
        ])
        let frames = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: 64, kCVPixelBufferHeightKey as String: 64,
        ])
        writer.add(input)
        guard writer.startWriting() else { throw writer.error ?? CocoaError(.fileWriteUnknown) }
        writer.startSession(atSourceTime: .zero)
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, 64, 64, kCVPixelFormatType_32BGRA, nil, &buffer)
        let black = try #require(buffer)
        for frame in 0..<600 {
            while !input.isReadyForMoreMediaData { try await Task.sleep(for: .milliseconds(1)) }
            frames.append(black, withPresentationTime: CMTime(value: CMTimeValue(frame), timescale: 10))
        }
        input.markAsFinished()
        writer.endSession(atSourceTime: CMTime(value: 60, timescale: 1))
        await writer.finishWriting()
        return url
    }
}

private final class StubCredStore: CredentialStore, @unchecked Sendable {
    private var stored: StoredServer?
    init(server: StoredServer? = nil) { stored = server }
    func load() throws -> StoredServer? { stored }
    func save(_ server: StoredServer) throws { stored = server }
    func clear() throws { stored = nil }
}

/// A server with one watch session, as far as a player sees it.
private final class StubWatchService: MediaService, @unchecked Sendable {
    struct Update: Sendable { var position: Double; var playing: Bool }
    private struct Kept {
        var state = "open"
        var position = 0.0
        var playing = false
        var updatedAt = 0
        var reads = 0
        var hold = false
        var waiting = false
        var holdUpdates = false
        var refuse = false
        var updates: [Update] = []
        var saved: [Double] = []
    }
    private let kept: Mutex<Kept>
    private let fixed: WatchSession?
    private let clip: URL?

    init(session: WatchSession) {
        fixed = session
        clip = nil
        kept = Mutex(Kept())
    }

    init(clip: URL, playing: Bool, position: Double) {
        fixed = nil
        self.clip = clip
        kept = Mutex(Kept(state: playing ? "playing" : "paused", position: position, playing: playing, updatedAt: Self.now))
    }

    private static var now: Int { Int(Date().timeIntervalSince1970) }
    var reads: Int { kept.withLock { $0.reads } }
    var waiting: Bool { kept.withLock { $0.waiting } }
    var playing: Bool { kept.withLock { $0.playing } }
    var updates: [Update] { kept.withLock { $0.updates } }
    var saved: [Double] { kept.withLock { $0.saved } }
    func holdAnswers() { kept.withLock { $0.hold = true } }
    func releaseAnswers() { kept.withLock { $0.hold = false } }
    func holdUpdates() { kept.withLock { $0.holdUpdates = true } }
    func releaseUpdates() { kept.withLock { $0.holdUpdates = false } }
    func refuseUpdates(_ refuse: Bool) { kept.withLock { $0.refuse = refuse } }
    func end() { kept.withLock { $0.state = "ended"; $0.playing = false } }

    /// Another device pauses, plays or jumps.
    func someoneElse(playing: Bool, position: Double) {
        kept.withLock {
            $0.playing = playing
            $0.state = playing ? "playing" : "paused"
            $0.position = position
            $0.updatedAt = Self.now
        }
    }

    private var session: WatchSession {
        if let fixed { return fixed }
        return kept.withLock {
            WatchSession(
                id: 3, fileId: 1, titleId: 1, hostProfileId: 10, state: $0.state, position: $0.position,
                duration: 60, playing: $0.playing, updatedAt: $0.updatedAt, serverNow: Self.now, expiresAt: Self.now + 600
            )
        }
    }

    func me() async throws -> Me {
        Me(
            account: AccountInfo(id: 1, name: "Host", kind: "owner"),
            profileId: 10,
            permissions: Permissions(rights: ["play"], maxAge: nil, streamsMax: nil, quotas: []),
            mediaKinds: ["movie"]
        )
    }
    func profiles() async throws -> ProfileList {
        ProfileList(activeProfileId: 10, profiles: [
            Profile(id: 10, name: "Host", isChild: false, maxAge: nil, hasPin: false, languages: ["eng"])
        ])
    }
    func switchProfile(id: Int, pin: String?, password: String?) async throws {}
    func titles(query: String?, kind: TitleKind?) async throws -> [TitleSummary] { [] }
    func title(id: Int) async throws -> TitleDetail { throw APIError.transport("stub") }
    func continueWatching() async throws -> [ContinueItem] { [] }
    func startPlayback(fileId: Int, capabilities: DeviceCapabilities, audioLanguage: String?) async throws -> PlaybackDecision {
        guard let clip else { throw APIError.transport("stub") }
        return PlaybackDecision(playback: "p1", mode: "direct", reason: "", url: clip.absoluteString, duration: 60,
                                audioStream: nil, audioTracks: [], resume: nil, remote: false)
    }
    func streamURL(for decision: PlaybackDecision) throws -> URL {
        try #require(URL(string: decision.url))
    }
    func saveProgress(fileId: Int, position: Double, duration: Double?) async throws {
        kept.withLock { $0.saved.append(position) }
    }
    func stopPlayback(_ playback: String) async throws {}
    func discover(query: String, kind: TitleKind?) async throws -> [DiscoverHit] { [] }
    func request(kind: TitleKind, wikidataId: String?, tvmazeId: Int?, format: BookFormat?, note: String) async throws -> WishRequest {
        throw APIError.transport("stub")
    }
    func requests() async throws -> [WishRequest] { [] }
    func history() async throws -> [HistoryItem] { [] }
    func openHistory() async throws -> [OpenHistoryGroup] { [] }
    func resolveHistory(key: String, titleId: Int?) async throws {}
    func markSeen(titleId: Int?, kind: TitleKind?, wikidataId: String?, tvmazeId: Int?) async throws -> Int { 0 }
    func unmarkSeen(titleId: Int) async throws {}
    func setStars(titleId: Int, stars: Double?) async throws {}
    func setReview(titleId: Int, review: Review) async throws {}
    func watchlist() async throws -> [WatchlistItem] { [] }
    func setWatchlist(titleId: Int, listed: Bool) async throws {}
    func tonight(profileIds: [Int], kind: TitleKind?) async throws -> Tonight { Tonight(profiles: [], maxAge: nil, candidates: []) }
    func deleteAccount() async throws {}
    func signOut() async throws {}
    func createWatchSession(fileId: Int, position: Double, duration: Double?) async throws -> WatchSessionResponse {
        WatchSessionResponse(session: session, joinCode: "ABC123")
    }
    func watchSession(id: Int, newCode: Bool) async throws -> WatchSessionResponse {
        // The answer is what the session was when the server read it.
        let read = session
        kept.withLock { $0.reads += 1 }
        while kept.withLock({ $0.hold }) {
            kept.withLock { $0.waiting = true }
            try await Task.sleep(for: .milliseconds(10))
        }
        return WatchSessionResponse(session: read, joinCode: newCode ? "NEW123" : nil)
    }
    func updateWatchSession(id: Int, position: Double, duration: Double?, playing: Bool, updatedAt: Int?) async throws -> WatchSession {
        while kept.withLock({ $0.holdUpdates }) { try await Task.sleep(for: .milliseconds(10)) }
        if kept.withLock({ $0.refuse }) { throw APIError.transport("stub") }
        kept.withLock {
            $0.updates.append(Update(position: position, playing: playing))
            $0.position = position
            $0.playing = playing
            $0.state = playing ? "playing" : "paused"
            $0.updatedAt = Self.now
        }
        return session
    }
    func leaveWatchSession(id: Int) async throws {}
}
