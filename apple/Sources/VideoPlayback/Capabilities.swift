import AVFoundation
import Foundation
import SymmediaKit
#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

public extension DeviceCapabilities {
    /// What AVPlayer on this device plays without help: MP4/MOV directly, HLS with fMP4, H.264 and
    /// HEVC, AAC, AC-3, E-AC-3, MP3, ALAC and FLAC, which the server makes of DTS and TrueHD. HDR
    /// only when the screen can show it (otherwise the server tone-maps, ADR 0002).
    @MainActor
    static var current: DeviceCapabilities {
        current(hdr: screenShowsHDR)
    }

    /// Same, with HDR decided by the caller (`s1b-probe --sdr` measures the tone-mapped path).
    static func current(hdr: Bool) -> DeviceCapabilities {
        var device = DeviceCapabilities(
            containers: ["mp4", "mov"],
            video: ["h264", "hevc"],
            audio: ["aac", "ac3", "eac3", "mp3", "alac", "flac"],
            hls: true,
            hdr: hdr
        )
        device.subtitles = .all
        return device
    }

    @MainActor
    private static var screenShowsHDR: Bool {
        #if canImport(AppKit)
        // `main` is the screen with the key window; before a window exists (and in tools) it is
        // nil, then the first screen decides.
        let screen = NSScreen.main ?? NSScreen.screens.first
        return (screen?.maximumPotentialExtendedDynamicRangeColorComponentValue ?? 1) > 1
        #elseif os(tvOS)
        // The Apple TV menu runs in SDR when the output follows the content (the default), so the
        // screen reports no headroom although the TV plays HDR; AVPlayer knows (G-S1 on a real
        // Apple TV 4K: headroom 1.0, eligible true).
        return AVPlayer.eligibleForHDRPlayback
        #elseif canImport(UIKit)
        return UIScreen.main.potentialEDRHeadroom > 1
        #else
        return false
        #endif
    }
}
