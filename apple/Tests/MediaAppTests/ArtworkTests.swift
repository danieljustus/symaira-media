import SwiftUI
import SymmediaKit
import Testing
@testable import MediaApp

/// The size the app asks the server for (`w`): server paths only, and always one of the server's
/// size steps, so every request hits a kept copy instead of making a new one.
struct ArtworkTests {
    @Test func serverPathsCarryTheSizeAndTheDemoStaysAsItIs() {
        #expect(ArtworkCache.sized("/api/v1/titles/1/artwork/poster?v=abc", maxPixels: 960) == "/api/v1/titles/1/artwork/poster?v=abc&w=960")
        #expect(ArtworkCache.sized("/api/v1/titles/1/artwork/poster", maxPixels: 1920) == "/api/v1/titles/1/artwork/poster?w=1920")
        #expect(ArtworkCache.sized("demo:book/cover.jpg", maxPixels: 960) == "demo:book/cover.jpg")
    }

    /// Cards with a label below pass no name; a placeholder standing alone still shows it (#23).
    @MainActor @Test func aPlaceholderShowsItsNameOnlyWhenGivenOne() throws {
        func pixels(_ name: String?) throws -> Data {
            let renderer = ImageRenderer(content: ArtworkPlaceholder(icon: .video, name: name).frame(width: 200, height: 300))
            return try #require(renderer.cgImage?.dataProvider?.data) as Data
        }
        // Two renderings of the same view differ by one step of 255 in a few bytes (rounding), so
        // only a visible difference counts.
        func differ(_ a: Data, _ b: Data) -> Bool {
            a.count != b.count || zip(a, b).contains { abs(Int($0) - Int($1)) > 8 }
        }
        #expect(try differ(pixels("Sintel"), pixels("Tears of Steel")))
        #expect(try differ(pixels("Sintel"), pixels(nil)))
        // The rounding shows up after a few renderings only.
        let plain = try pixels(nil)
        for _ in 0..<10 { #expect(try !differ(plain, pixels(nil))) }
    }

    /// A cover the server did not send is asked for again; only "there is none" is remembered.
    @MainActor @Test func aCoverThatFailedOnceComesBack() async throws {
        let pixel = try #require(Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="))
        let service = FakeService(rights: [])
        func ask(_ path: String) async -> Bool {
            await ArtworkCache.shared.image(path, maxPixels: 960, service: service) != nil
        }
        let away = "/api/v1/titles/1/artwork/poster?v=\(UUID().uuidString)"
        service.pictures = [.failure(.transport("down")), .success(pixel)]
        #expect(await !ask(away))
        #expect(await ask(away))
        let none = "/api/v1/titles/2/artwork/poster?v=\(UUID().uuidString)"
        #expect(await !ask(none))
        #expect(await !ask(none))
        #expect(service.calls.count == 3, "asked once for the one that does not exist")
    }

    @Test func everyKindAsksForAServerStep() {
        // `SIZE_STEPS` in crates/symmedia/src/artwork.rs.
        let steps: Set<Int> = [320, 640, 960, 1280, 1920, 2560]
        let kinds: [ArtworkView<EmptyView>.Kind] = [.poster, .still, .backdrop, .logo]
        for kind in kinds {
            #expect(steps.contains(kind.maxPixels), "\(kind)")
        }
    }
}
