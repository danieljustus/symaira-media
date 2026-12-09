#if os(tvOS)
import Foundation
import ImageIO
import SymmediaKit
import TopShelfKit
import TVServices
import UniformTypeIdentifiers

/// Hands the continue-watching row to the Top Shelf extension (Netflix-style row above the app on
/// the Home Screen). Runs whenever Home has loaded it; a profile with a PIN and the demo publish
/// nothing, so the Home Screen never shows what a locked profile watches.
@MainActor
enum TopShelfPublisher {
    /// The Top Shelf shows a short row; more would only cost downloads.
    static let limit = 10
    /// Long side of the stored stills: the hdtv shape is 1096×616 points at 2x at most.
    nonisolated static let maxPixels = 1280

    private static var running: Task<Void, Never>?

    /// Publishes in the background; a newer row replaces a publication still downloading.
    static func schedule(_ items: [ContinueItem], model: AppModel) {
        running?.cancel()
        running = Task { await publish(items, model: model) }
    }

    static func publish(_ items: [ContinueItem], model: AppModel) async {
        guard let store = TopShelfStore.shared else { return }
        guard !model.isDemo, let service = model.service, model.profiles?.active?.hasPin != true else {
            clear()
            return
        }
        var images: [String: Data] = [:]
        var entries: [TopShelfSnapshot.Item] = []
        for item in items.prefix(limit) {
            var name: String?
            if let path = item.backdrop ?? item.poster {
                let candidate = imageName(titleId: item.titleId, path: path)
                if FileManager.default.fileExists(atPath: store.imageURL(candidate).path) {
                    name = candidate
                } else if let data = try? await service.artwork(path: ArtworkCache.sized(path, maxPixels: maxPixels)),
                          // Decoding and encoding a still took the main thread for every new
                          // item while Home appeared; the remote stuttered meanwhile.
                          let jpeg = await Task.detached(priority: .utility, operation: { still(from: data) }).value {
                    images[candidate] = jpeg
                    name = candidate
                }
            }
            let subtitle = Format.episode(season: item.season, number: item.episode, name: item.episodeName)
                ?? String(format: L("Resume at %@"), Format.time(item.position))
            entries.append(.init(titleId: item.titleId, fileId: item.fileId, title: item.title, subtitle: subtitle,
                                 progress: item.fraction, image: name))
        }
        // A newer row is on its way; an interrupted download must not write a row without stills.
        guard !Task.isCancelled else { return }
        let snapshot = TopShelfSnapshot(sectionTitle: L("Continue Watching"), items: entries)
        guard snapshot != store.read() || !images.isEmpty else { return }
        do {
            try store.write(snapshot, images: images)
            TVTopShelfContentProvider.topShelfContentDidChange()
        } catch {
            // The Top Shelf keeps its last row; the app works without it.
        }
    }

    static func clear() {
        // A publication still downloading must not bring the row back after a sign-out.
        running?.cancel()
        running = nil
        guard let store = TopShelfStore.shared, store.read() != nil else { return }
        store.clear()
        TVTopShelfContentProvider.topShelfContentDidChange()
    }

    /// Stable per artwork version (the path carries `?v=`), so a new image gets a new name and the
    /// system's image cache never shows an old one.
    static func imageName(titleId: Int, path: String) -> String {
        var hash: UInt64 = 0xcbf2_9ce4_8422_2325
        for byte in path.utf8 {
            hash = (hash ^ UInt64(byte)) &* 0x100_0000_01b3
        }
        return "\(titleId)-\(String(hash, radix: 16)).jpg"
    }

    nonisolated private static func still(from data: Data) -> Data? {
        guard let image = ArtworkCache.decode(data, maxPixels: maxPixels) else { return nil }
        let out = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(out, UTType.jpeg.identifier as CFString, 1, nil) else { return nil }
        CGImageDestinationAddImage(destination, image, [kCGImageDestinationLossyCompressionQuality: 0.85] as CFDictionary)
        return CGImageDestinationFinalize(destination) ? out as Data : nil
    }
}
#endif
