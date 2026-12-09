import SwiftUI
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

    @Test func everyKindAsksForAServerStep() {
        // `SIZE_STEPS` in crates/symmedia/src/artwork.rs.
        let steps: Set<Int> = [320, 640, 960, 1280, 1920, 2560]
        let kinds: [ArtworkView<EmptyView>.Kind] = [.poster, .still, .backdrop, .logo]
        for kind in kinds {
            #expect(steps.contains(kind.maxPixels), "\(kind)")
        }
    }
}
