import Foundation
import SymmediaKit

/// What the player offers over the picture (D96): "Skip Intro" while the opening runs, "Next
/// Episode" from the start of the credits, or at the end of a file whose credits are unknown.
/// The next-episode button counts down and then presses itself.
public enum PlayerPrompt: Equatable, Sendable {
    /// Jumps to the end of the opening.
    case skipIntro(to: Double)
    case nextEpisode

    /// Seconds "Next Episode" counts down before it plays the next episode by itself.
    public static let countdown = 10

    /// The prompt for a position. `creditsDismissed`: the person chose to watch the credits, so
    /// "Next Episode" waits for the end of the file.
    public static func current(
        position: Double, markers: [MediaMarker], hasNext: Bool, ended: Bool, creditsDismissed: Bool
    ) -> PlayerPrompt? {
        if hasNext {
            if ended { return .nextEpisode }
            if !creditsDismissed, let credits = markers.first(where: { $0.kind == MediaMarker.credits }),
               position >= credits.start {
                return .nextEpisode
            }
        }
        // Hidden in the last half second, so the jump never lands where the button still shows.
        if !ended, let intro = markers.first(where: { $0.kind == MediaMarker.intro }),
           position >= intro.start, position < intro.end - 0.5 {
            return .skipIntro(to: intro.end)
        }
        return nil
    }
}
