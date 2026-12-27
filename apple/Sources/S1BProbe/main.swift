// S1b measurement on the product's playback code (M3 phase 4, 05 M3 "S1b-Messung in der
// Produkt-App"): pairs with a real server like the app, plays every title through
// `PlaybackSession` and measures start, audio choice, decoded frames and 20 exact seeks, as the
// spike harness did (research/spikes/s1/harness). Limits: no audio/video offset, macOS decoder
// (not Apple TV), server on the same machine.
//
//   swift run --package-path apple s1b-probe <state.json> <result.json> [--sdr]
//
// `--sdr` announces a screen without HDR, so HDR files take the tone-mapped transcode.
import Foundation
import S1Measure
import SymmediaKit
import VideoPlayback

struct State: Decodable {
    var base: URL
    var owner: String
    var password: String
}

@MainActor
func run() async throws {
    let arguments = CommandLine.arguments
    guard arguments.count == 3 || (arguments.count == 4 && arguments[3] == "--sdr") else {
        FileHandle.standardError.write(Data("usage: s1b-probe <state.json> <result.json> [--sdr]\n".utf8))
        exit(2)
    }
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    let state = try decoder.decode(State.self, from: Data(contentsOf: URL(fileURLWithPath: arguments[1])))
    let capabilities = arguments.count == 4 ? DeviceCapabilities.current(hdr: false) : .current
    // Progress per title on stderr, so a stuck run shows where it stands.
    let results = try await measureLibrary(
        server: state.base, owner: state.owner, password: state.password, deviceName: "s1b-probe", platform: "macos",
        capabilities: capabilities
    ) { FileHandle.standardError.write(Data("\($0)\n".utf8)) }
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    try encoder.encode(results).write(to: URL(fileURLWithPath: arguments[2]))
    for r in results {
        print("\(r.title): \(r.mode) start \(Int(r.startupMs)) ms (ready \(Int(r.readyMs))), \(r.videoFormat) \(r.audioFormat), audio \(r.selectedAudio ?? "-") (want \(r.expectedAudio ?? "-")), "
            + "frames5s \(r.frames5s), max seek dev \(String(format: "%.3f", r.maxSeekDeviation)) s, "
            + "seeks without frames \(r.seeksWithoutFrames), unfinished \(r.seeksUnfinished), resume saved \(r.resumeSaved), errors \(r.errors.count)")
    }
}

do {
    try await run()
} catch {
    FileHandle.standardError.write(Data("s1b-probe: \(error)\n".utf8))
    exit(1)
}
