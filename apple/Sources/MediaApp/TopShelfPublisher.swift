#if os(tvOS)
import Foundation
import ImageIO
import SymmediaKit
import TopShelfKit
import TVServices
import UniformTypeIdentifiers

/// Hands the rows above the app on the Home Screen to the Top Shelf extension, like Netflix and
/// Prime Video: continue watching, then the watchlist and newly added films and series, so the
/// shelf shows titles even when nothing is started. Runs whenever Home has loaded them; a profile
/// with a PIN and the demo publish nothing, so the Home Screen never shows a locked profile.
@MainActor
enum TopShelfPublisher {
    /// The Top Shelf shows short rows; more would only cost downloads.
    static let limit = 10
    /// Long side of the stored images: the hdtv shape is 1096×616 points at 2x at most.
    nonisolated static let maxPixels = 1280

    private static var running: Task<Void, Never>?

    /// Publishes in the background; a newer set of rows replaces a publication still downloading.
    static func schedule(watching: [ContinueItem], watchlist: [TitleSummary], recent: [TitleSummary], model: AppModel) {
        running?.cancel()
        running = Task { await publish(watching: watching, watchlist: watchlist, recent: recent, model: model) }
    }

    /// The rows without images: continue watching, then watchlist and newly added films and
    /// series; a title shows once, in its first row.
    static func rows(watching: [ContinueItem], watchlist: [TitleSummary], recent: [TitleSummary]) -> [(String, [Entry])] {
        var seen = Set<Int>()
        let resume = watching.prefix(limit).map { item in
            seen.insert(item.titleId)
            let subtitle = Format.episode(season: item.season, number: item.episode, name: item.episodeName)
                ?? String(format: L("Resume at %@"), Format.time(item.position))
            return Entry(titleId: item.titleId, fileId: item.fileId, title: item.title, subtitle: subtitle,
                         progress: item.fraction, artwork: item.backdrop ?? item.poster, poster: false)
        }
        let suggestions = { (titles: [TitleSummary]) -> [Entry] in
            titles.filter { $0.kind != .book && seen.insert($0.id).inserted }.prefix(limit).map {
                Entry(titleId: $0.id, fileId: nil, title: $0.name, subtitle: nil, progress: nil, artwork: $0.poster, poster: true)
            }
        }
        return [(L("Continue Watching"), Array(resume)), (L("Watchlist"), suggestions(watchlist)),
                (L("Newly Added"), suggestions(recent))].filter { !$0.1.isEmpty }
    }

    struct Entry: Equatable {
        var titleId: Int
        var fileId: Int?
        var title: String
        var subtitle: String?
        var progress: Double?
        var artwork: String?
        var poster: Bool
    }

    static func publish(watching: [ContinueItem], watchlist: [TitleSummary], recent: [TitleSummary], model: AppModel) async {
        guard let store = TopShelfStore.shared else { return }
        guard !model.isDemo, let service = model.service, model.profiles?.active?.hasPin != true else {
            clear()
            return
        }
        var images: [String: Data] = [:]
        var sections: [TopShelfSnapshot.Section] = []
        for (heading, entries) in rows(watching: watching, watchlist: watchlist, recent: recent) {
            var items: [TopShelfSnapshot.Item] = []
            for entry in entries {
                var name: String?
                if let path = entry.artwork {
                    let candidate = imageName(titleId: entry.titleId, path: path)
                    if images[candidate] != nil || FileManager.default.fileExists(atPath: store.imageURL(candidate).path) {
                        name = candidate
                    } else if let data = try? await service.artwork(path: ArtworkCache.sized(path, maxPixels: maxPixels)),
                              // Decoding and encoding a still took the main thread for every new
                              // item while Home appeared; the remote stuttered meanwhile.
                              let jpeg = await Task.detached(priority: .utility, operation: { still(from: data) }).value {
                        images[candidate] = jpeg
                        name = candidate
                    }
                }
                items.append(.init(titleId: entry.titleId, fileId: entry.fileId, title: entry.title, subtitle: entry.subtitle,
                                   progress: entry.progress, image: name, poster: entry.poster))
            }
            sections.append(.init(title: heading, items: items))
        }
        // Newer rows are on their way; an interrupted download must not write rows without images.
        guard !Task.isCancelled else { return }
        let snapshot = TopShelfSnapshot(sections: sections)
        guard !snapshot.isEmpty else {
            clear()
            return
        }
        guard snapshot != store.read() || !images.isEmpty else { return }
        do {
            try store.write(snapshot, images: images)
            TVTopShelfContentProvider.topShelfContentDidChange()
        } catch {
            // The Top Shelf keeps its last rows; the app works without it.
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
