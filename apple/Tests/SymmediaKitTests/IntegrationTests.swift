import Foundation
import Testing
@testable import SymmediaKit

/// Against a real `symmedia serve` started by `tests/apple/integration.sh` (`make apple-integration`).
/// Skipped unless `SYMMEDIA_TEST_STATE` names its state file.
struct ServerState: Decodable {
    var base: URL
    var owner: String
    var password: String
    var pairingCode: String
    var invitation: String

    static let current: ServerState? = {
        guard let path = ProcessInfo.processInfo.environment["SYMMEDIA_TEST_STATE"],
              let data = FileManager.default.contents(atPath: path) else { return nil }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try? decoder.decode(ServerState.self, from: data)
    }()
}

let mac = DeviceCapabilities(containers: ["mp4", "mov"], video: ["h264", "hevc"], audio: ["aac", "ac3", "eac3"], hls: true, hdr: true)

@Suite("Real server", .enabled(if: ServerState.current != nil), .serialized)
struct IntegrationTests {
    let state = ServerState.current!

    func ownerDevice(_ name: String) async throws -> (StoredServer, LiveMediaService) {
        let stored = try await Pairing.pair(
            server: state.base, method: .password(name: state.owner, password: state.password, totp: nil),
            deviceName: name, platform: "macos"
        )
        return (stored, LiveMediaService(server: stored))
    }

    @Test func pairWithTheCodeFromTheWebAndWatch() async throws {
        let info = try await Pairing.discovery(at: state.base)
        let stored = try await Pairing.pair(
            server: state.base, method: .code(state.pairingCode.lowercased()), deviceName: "Swift-Test",
            platform: "macos", expectedServerId: info.serverId
        )
        #expect(stored.token.hasPrefix("smd_"))
        let service = LiveMediaService(server: stored)
        let titles = try await service.titles(query: nil, kind: .movie)
        #expect(titles.count == 5)
        let bunny = try #require(titles.first { $0.name == "Big Buck Bunny" })
        let detail = try await service.title(id: bunny.id)
        let file = try #require(detail.files.first)
        let decision = try await service.startPlayback(fileId: file.id, capabilities: mac, audioLanguage: nil)
        #expect(decision.mode == "remux")
        let (playlist, response) = try await URLSession.shared.data(from: try service.streamURL(for: decision))
        #expect((response as? HTTPURLResponse)?.statusCode == 200)
        #expect(String(decoding: playlist, as: UTF8.self).hasPrefix("#EXTM3U"))
        try await service.saveProgress(fileId: file.id, position: 30, duration: decision.duration)
        let resumed = try await service.continueWatching()
        #expect(resumed.contains { $0.fileId == file.id && $0.position == 30 })
        try await service.stopPlayback(decision.playback)
        // The code worked once.
        await #expect(throws: APIError.self) {
            _ = try await Pairing.pair(server: state.base, method: .code(state.pairingCode), deviceName: "x", platform: "macos")
        }
    }

    @Test func directFileForAnMP4() async throws {
        let (_, service) = try await ownerDevice("Swift-Direct")
        let sintel = try #require(try await service.titles(query: "Sintel", kind: .movie).first)
        let file = try #require(try await service.title(id: sintel.id).files.first)
        let decision = try await service.startPlayback(fileId: file.id, capabilities: mac, audioLanguage: nil)
        #expect(decision.mode == "direct")
        var request = URLRequest(url: try service.streamURL(for: decision))
        request.setValue("bytes=0-1023", forHTTPHeaderField: "Range")
        let (bytes, response) = try await URLSession.shared.data(for: request)
        #expect((response as? HTTPURLResponse)?.statusCode == 206)
        #expect(bytes.count == 1024)
        try await service.stopPlayback(decision.playback)
    }

    @Test func managementIsRefusedForDevices() async throws {
        let (_, service) = try await ownerDevice("Swift-Rights")
        do {
            let _: Discovery = try await service.client.get("/api/v1/settings")
            Issue.record("settings must be refused")
        } catch let error as APIError {
            #expect(error.code == "device_not_allowed")
        }
    }

    @Test func guestAcceptsTheInvitationRequestsAndDeletesTheAccount() async throws {
        let info = try await Pairing.invitation(at: state.base, token: state.invitation)
        #expect(info.adminVisibility.watchHistory == "only_with_your_consent")
        let stored = try await Pairing.acceptInvitation(
            at: state.base, token: state.invitation, name: "Swift-Gast", password: "gast-passwort-1",
            deviceName: "Gast-Mac", platform: "macos"
        )
        let service = LiveMediaService(server: stored)
        let me = try await service.me()
        #expect(me.account.kind == "guest")
        #expect(me.canDeleteAccount)
        let hits = try await service.discover(query: "Cosmos Laundromat", kind: nil)
        let hit = try #require(hits.first { $0.wikidataId == "Q20968125" })
        let wish = try await service.request(kind: hit.kind, wikidataId: hit.wikidataId, tvmazeId: nil, format: nil, note: "")
        // The guest template needs approval, so the wish waits for a person (ADR 0003).
        #expect(wish.state == "proposed")
        #expect(try await service.requests().contains { $0.id == wish.id })
        try await service.deleteAccount()
        do {
            _ = try await service.me()
            Issue.record("the deleted account must be signed out")
        } catch let error as APIError {
            #expect(error.isSignedOut)
        }
    }

    @Test func signingOutEndsTheDevice() async throws {
        let (_, service) = try await ownerDevice("Swift-Signout")
        _ = try await service.profiles()
        try await service.signOut()
        do {
            _ = try await service.me()
            Issue.record("token must be dead")
        } catch let error as APIError {
            #expect(error.isSignedOut)
        }
    }

    @Test(.enabled(if: ProcessInfo.processInfo.environment["SYMMEDIA_TEST_BONJOUR"] == "1"))
    func bonjourFindsAndResolvesTheServer() async throws {
        let info = try await Pairing.discovery(at: state.base)
        let browser = await ServerBrowser()
        await browser.start()
        var found: FoundServer?
        for _ in 0..<50 {
            found = await browser.servers.first { $0.serverId == info.serverId }
            if found != nil { break }
            try await Task.sleep(for: .milliseconds(200))
        }
        let failure = await browser.failure
        await browser.stop()
        let server = try #require(found, "no _symmedia._tcp with id \(info.serverId); failure: \(failure ?? "none")")
        let url = try await ServerBrowser.resolve(server)
        let again = try await Pairing.discovery(at: url)
        #expect(again.serverId == info.serverId)
    }
}
