@testable import MediaApp
import Testing

/// The brightness slider of the player (D138, TestFlight feedback ADnoIn669pIl3vpBaLtU6lo).
@MainActor @Suite struct PlayerBrightnessTests {
    private final class Screen { var brightness = 0.6 }

    private func player(_ screen: Screen) -> ScreenBrightness {
        ScreenBrightness(read: { screen.brightness }, write: { screen.brightness = $0 })
    }

    @Test func theScreenIsAsBeforeAfterTheVideo() {
        let screen = Screen()
        let brightness = player(screen)
        brightness.leave()
        #expect(screen.brightness == 0.6, "untouched")
        brightness.set(-1)
        #expect(screen.brightness == 0 && brightness.value == 0)
        brightness.set(0.2)
        // Another app in between: the usual brightness there, the chosen one back in the film.
        brightness.leave()
        #expect(screen.brightness == 0.6)
        brightness.comeBack()
        #expect(screen.brightness == 0.2 && brightness.value == 0.2)
        // iOS follows the light in the room a little.
        screen.brightness = 0.25
        brightness.leave()
        #expect(screen.brightness == 0.6)
    }

    @Test func theControlCenterWins() {
        let screen = Screen()
        let brightness = player(screen)
        brightness.set(0.1)
        screen.brightness = 0.9
        brightness.follow()
        #expect(brightness.value == 0.9)
        brightness.leave()
        brightness.comeBack()
        #expect(screen.brightness == 0.9, "set by hand since")
    }
}
