#if os(tvOS)
import AVFoundation
import AVKit
import UIKit

/// "Match Content" on the Apple TV: the screen switches to the stream's dynamic range and frame
/// rate. It has to happen before the player item opens: with the menu in SDR, tvOS refuses an
/// HLS master playlist that announces `VIDEO-RANGE=PQ` (CoreMedia -17223), and
/// AVPlayerViewController only applies the criteria of an item that is already ready
/// (G-S1 on a real Apple TV 4K, 2026-11-14).
@MainActor
enum DisplayMatching {
    private static var manager: AVDisplayManager? {
        UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.windows.first }.first?.avDisplayManager
    }

    /// Asks for the asset's display mode and waits until the switch is done; returns the seconds
    /// spent. A switch takes about 3 s on an Apple TV 4K; one still running (the previous title
    /// switching back) is waited for first, a new request during it kept the manager busy for
    /// more than 15 s.
    static func apply(for asset: AVURLAsset) async -> Double {
        guard let manager, manager.isDisplayCriteriaMatchingEnabled,
              let criteria = try? await asset.load(.preferredDisplayCriteria) else { return 0 }
        let start = Date()
        await settle(manager, limit: 10)
        manager.preferredDisplayCriteria = criteria
        // The switch starts a moment after the criteria are set, or not at all when the screen
        // is already in that mode.
        let asked = Date()
        while !manager.isDisplayModeSwitchInProgress, Date().timeIntervalSince(asked) < 0.5 {
            try? await Task.sleep(for: .milliseconds(25))
        }
        await settle(manager, limit: 10)
        return Date().timeIntervalSince(start)
    }

    private static func settle(_ manager: AVDisplayManager, limit: Double) async {
        let start = Date()
        while manager.isDisplayModeSwitchInProgress, Date().timeIntervalSince(start) < limit {
            try? await Task.sleep(for: .milliseconds(50))
        }
    }

    /// Back to the menu's mode.
    static func reset() {
        manager?.preferredDisplayCriteria = nil
    }
}
#endif
