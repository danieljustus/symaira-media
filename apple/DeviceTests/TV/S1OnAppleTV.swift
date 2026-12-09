import AVFoundation
import AVKit
import Foundation
import S1Measure
import UIKit
import XCTest

/// Gate G-S1 on a real Apple TV: the S1 measurement of `s1b-probe` with the Apple TV's own decoder
/// and capabilities, over the network to a real server with the S1 test files. Not part of
/// `make apple-check`; needs a paired Apple TV and a reachable server, passed in by xcodebuild:
///
///     TEST_RUNNER_S1_BASE=http://<mac>:<port> TEST_RUNNER_S1_OWNER=… TEST_RUNNER_S1_PASSWORD=… \
///         xcodebuild test -scheme SymairaMediaTVDevice -destination id=<apple tv>
///
/// The results go into the result bundle as `s1-appletv.json` (same shape as `s1b-probe`).
@MainActor
final class S1OnAppleTV: XCTestCase {
    func testS1FilesPlayOnTheAppleTV() async throws {
        let env = ProcessInfo.processInfo.environment
        guard let base = env["S1_BASE"].flatMap(URL.init(string:)), let owner = env["S1_OWNER"],
              let password = env["S1_PASSWORD"] else {
            throw XCTSkip("S1_BASE, S1_OWNER and S1_PASSWORD are not set")
        }
        let results = try await measureLibrary(
            server: base, owner: owner, password: password, deviceName: "S1 Apple TV", platform: "tvos"
        ) { print("S1 \($0)") }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let attachment = XCTAttachment(data: try encoder.encode(results), uniformTypeIdentifier: "public.json")
        attachment.name = "s1-appletv.json"
        attachment.lifetime = XCTAttachment.Lifetime.keepAlways
        add(attachment)
        XCTAssertFalse(results.isEmpty, "the server has titles")
        for r in results {
            print("S1 \(r.title): \(r.mode) start \(Int(r.startupMs)) ms, audio \(r.selectedAudio ?? "-") (want \(r.expectedAudio ?? "-")), "
                + "frames5s \(r.frames5s), max seek dev \(String(format: "%.3f", r.maxSeekDeviation)) s, "
                + "unfinished \(r.seeksUnfinished), no frames \(r.seeksWithoutFrames), errors \(r.errors)")
        }
    }

    /// What the Apple TV says about HDR: the screen's headroom (the menu runs in SDR when the
    /// output follows the content) and whether AVPlayer can play HDR to the connected display.
    func testHDRSignals() {
        let signals = "potentialEDRHeadroom \(UIScreen.main.potentialEDRHeadroom) "
            + "currentEDRHeadroom \(UIScreen.main.currentEDRHeadroom) "
            + "eligibleForHDRPlayback \(AVPlayer.eligibleForHDRPlayback)"
        let attachment = XCTAttachment(string: signals)
        attachment.name = "hdr-signals.txt"
        attachment.lifetime = XCTAttachment.Lifetime.keepAlways
        add(attachment)
    }

    /// Diagnostics for "Match Content": when a display mode switch starts and ends after the
    /// criteria of each URL in `S1_URLS` are set, and after they are reset.
    func testDisplaySwitchTiming() async throws {
        guard let list = ProcessInfo.processInfo.environment["S1_URLS"] else { throw XCTSkip("S1_URLS is not set") }
        guard let manager = UIApplication.shared.connectedScenes
            .compactMap({ ($0 as? UIWindowScene)?.windows.first }).first?.avDisplayManager else {
            throw XCTSkip("no window")
        }
        final class Log: @unchecked Sendable {
            let t0 = Date()
            var lines: [String] = []
            func stamp(_ text: String) { lines.append(String(format: "%7.2f ", Date().timeIntervalSince(t0)) + text) }
        }
        let log = Log()
        let stamp = log.stamp
        stamp("matching \(manager.isDisplayCriteriaMatchingEnabled)")
        let center = NotificationCenter.default
        let tokens = [
            center.addObserver(forName: .AVDisplayManagerModeSwitchStart, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated { stamp("notification start") }
            },
            center.addObserver(forName: .AVDisplayManagerModeSwitchEnd, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated { stamp("notification end") }
            },
        ]
        func watch(_ seconds: Double) async throws {
            var last = manager.isDisplayModeSwitchInProgress
            stamp("in progress \(last)")
            let end = Date().addingTimeInterval(seconds)
            while Date() < end {
                try await Task.sleep(for: .milliseconds(50))
                if manager.isDisplayModeSwitchInProgress != last {
                    last.toggle()
                    stamp("in progress \(last)")
                }
            }
        }
        for raw in list.split(separator: ",") {
            guard let url = URL(string: String(raw)) else { continue }
            let asset = AVURLAsset(url: url)
            let criteria = try? await asset.load(.preferredDisplayCriteria)
            stamp("set \(url.deletingLastPathComponent().deletingLastPathComponent().lastPathComponent) criteria \(criteria != nil)")
            manager.preferredDisplayCriteria = criteria
            try await watch(12)
            stamp("reset")
            manager.preferredDisplayCriteria = nil
            try await watch(8)
        }
        tokens.forEach(center.removeObserver)
        let attachment = XCTAttachment(string: log.lines.joined(separator: "\n"))
        attachment.name = "display-switch.txt"
        attachment.lifetime = XCTAttachment.Lifetime.keepAlways
        add(attachment)
    }
}
