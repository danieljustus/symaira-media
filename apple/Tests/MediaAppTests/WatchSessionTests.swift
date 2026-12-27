import Foundation
@testable import MediaApp
@testable import SymmediaKit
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

private final class StubCredStore: CredentialStore, @unchecked Sendable {
    private var stored: StoredServer?
    init(server: StoredServer? = nil) { stored = server }
    func load() throws -> StoredServer? { stored }
    func save(_ server: StoredServer) throws { stored = server }
    func clear() throws { stored = nil }
}

private struct StubWatchService: MediaService {
    let session: WatchSession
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
        throw APIError.transport("stub")
    }
    func streamURL(for decision: PlaybackDecision) throws -> URL { throw APIError.transport("stub") }
    func saveProgress(fileId: Int, position: Double, duration: Double?) async throws {}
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
    func watchSession(id: Int, newCode: Bool) async throws -> WatchSessionResponse {
        WatchSessionResponse(session: session, joinCode: newCode ? "NEW123" : nil)
    }
    func leaveWatchSession(id: Int) async throws {}
}
