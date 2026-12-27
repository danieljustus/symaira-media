import ImageIO
import SwiftUI
import SymairaTheme
import SymmediaKit

/// Cover art from the server (posters and backdrops), decoded small and kept in memory, so a
/// wall of posters on the TV scrolls without stutter. Paths carry a version (`?v=`), so a cached
/// image never goes stale. The server scales to the size asked for (`w`), so a 4K fan art or a
/// 2000 px poster never crosses the network for a tile.
@MainActor
final class ArtworkCache {
    static let shared = ArtworkCache()

    /// Decoded bytes kept in memory: a few screens of posters and backdrops. Without a bound
    /// 400 posters could hold close to a gigabyte and push the Apple TV into memory pressure.
    static let memoryBudget = 256 << 20

    private let images = NSCache<NSString, CGImageBox>()
    /// Paths the server answered without an image; asked again after the next start.
    private var missing: Set<String> = []
    private var running: [String: Task<CGImage?, any Error>] = [:]

    private init() {
        images.countLimit = 400
        images.totalCostLimit = Self.memoryBudget
    }

    /// The downloaded images survive a restart: `Cache-Control: immutable` with the version in
    /// the path lets the system answer from disk. The default shared cache (20 MB on the Mac)
    /// stores no answer above a twentieth of its size, so large posters and backdrops were
    /// loaded again on every start. Read once at launch (`MediaAppScene`).
    nonisolated static let diskCache: Void = {
        #if os(tvOS)
        let disk = 128 << 20
        #else
        let disk = 256 << 20
        #endif
        URLCache.shared = URLCache(memoryCapacity: 8 << 20, diskCapacity: disk)
    }()

    /// The server path with the long side the image is shown at (`w`, scaled by the server; an
    /// older server ignores it). Paths that are not the server's (the demo) stay as they are.
    nonisolated static func sized(_ path: String, maxPixels: Int) -> String {
        guard path.hasPrefix("/") else { return path }
        return path + (path.contains("?") ? "&" : "?") + "w=\(maxPixels)"
    }

    private static func key(_ path: String, _ maxPixels: Int) -> String { "\(maxPixels) \(path)" }

    func cached(_ path: String, maxPixels: Int) -> CGImage? {
        images.object(forKey: Self.key(path, maxPixels) as NSString)?.image
    }

    /// The decoded image, at most `maxPixels` on its long side; nil without one, or when the
    /// server did not send it this time.
    func image(_ path: String, maxPixels: Int, service: MediaService) async -> CGImage? {
        if let hit = cached(path, maxPixels: maxPixels) { return hit }
        if missing.contains(path) { return nil }
        let key = Self.key(path, maxPixels)
        if let task = running[key] { return try? await task.value }
        let request = Self.sized(path, maxPixels: maxPixels)
        let task = Task<CGImage?, any Error> {
            let data = try await service.artwork(path: request)
            return await Task.detached(priority: .userInitiated) { Self.decode(data, maxPixels: maxPixels) }.value
        }
        running[key] = task
        defer { running[key] = nil }
        do {
            guard let image = try await task.value else {
                missing.insert(path)
                return nil
            }
            images.setObject(CGImageBox(image), forKey: key as NSString, cost: image.bytesPerRow * image.height)
            return image
        } catch {
            // Only "there is none" stays true; a server that was away or busy has it next time.
            switch error as? APIError {
            case .server(status: 404, _, _), .invalidURL: missing.insert(path)
            default: break
            }
            return nil
        }
    }

    /// Downsampled while decoding: a 4K backdrop never sits in memory at full size.
    nonisolated static func decode(_ data: Data, maxPixels: Int) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixels,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }
}

final class CGImageBox {
    let image: CGImage
    init(_ image: CGImage) { self.image = image }
}

/// A poster or backdrop that fills its frame; the placeholder stays until the image is there
/// and for titles without one.
struct ArtworkView<Placeholder: View>: View {
    enum Kind {
        case poster, still, backdrop, logo

        /// Long side in pixels, one of the server's size steps: posters for a grid tile, stills
        /// for a continue tile, backdrops for the whole TV screen, logos for a title page.
        var maxPixels: Int {
            switch self {
            case .poster: 960
            case .still: 1280
            case .backdrop: 1920
            case .logo: 960
            }
        }
    }

    let path: String?
    let kind: Kind
    @ViewBuilder let placeholder: () -> Placeholder
    @Environment(AppModel.self) private var model
    @State private var image: CGImage?

    var body: some View {
        // A tile that scrolls back into a lazy row shows its cached image in the first frame,
        // instead of the placeholder and then a fade (two renders per tile while scrolling).
        let shown = path.flatMap { ArtworkCache.shared.cached($0, maxPixels: kind.maxPixels) } ?? image
        Rectangle()
            .fill(.clear)
            .overlay {
                if let shown {
                    Image(decorative: shown, scale: 1)
                        .resizable()
                        .aspectRatio(contentMode: .fill)
                        .transition(.opacity)
                } else {
                    placeholder()
                }
            }
            .clipped()
            // A cover that did not come is asked for again when the pages reload.
            .task(id: Request(path: path, reload: shown == nil ? model.reloadToken : nil)) { await load() }
    }

    private struct Request: Equatable {
        var path: String?
        var reload: Int?
    }

    private func load() async {
        guard let path, let service = model.service else {
            image = nil
            return
        }
        if let hit = ArtworkCache.shared.cached(path, maxPixels: kind.maxPixels) {
            if image !== hit { image = hit }
            return
        }
        let loaded = await ArtworkCache.shared.image(path, maxPixels: kind.maxPixels, service: service)
        guard !Task.isCancelled else { return }
        withAnimation(.easeOut(duration: 0.2)) { image = loaded }
    }
}

/// A cover in its own shape (books 2:3, audiobooks square), standing on the bottom of a 2:3 slot
/// like on a shelf, so a wall of mixed covers keeps even rows (Apple Books). Rounded on the image.
struct CoverArt: View {
    let path: String?
    let aspect: CGFloat
    let icon: SymairaIcon
    var name: String? = nil
    var radius: CGFloat = SymairaRadius.control
    var slot: CGFloat? = 2 / 3

    var body: some View {
        let cover = ArtworkView(path: path, kind: .poster) { ArtworkPlaceholder(icon: icon, name: name) }
            .aspectRatio(aspect, contentMode: .fit)
            .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
        if let slot {
            Color.clear
                .aspectRatio(slot, contentMode: .fit)
                .overlay(alignment: .bottom) { cover }
        } else {
            cover
        }
    }
}

extension Format {
    /// The shape of a title's cover: audiobooks without an e-book are square, everything else a
    /// 2:3 poster.
    static func coverAspect(_ title: TitleSummary) -> CGFloat {
        if let aspect = title.posterAspect, aspect > 0 { return min(max(aspect, 0.5), 1.5) }
        return title.kind == .book && title.has(.audiobook) && !title.has(.ebook) ? 1 : 2 / 3
    }
}

/// The title's logo where the server has one, fitted and aligned left like on the TV app's
/// product pages; the name in large type otherwise and while the logo loads.
struct TitleLogo: View {
    let path: String?
    let name: String
    @Environment(AppModel.self) private var model
    @State private var image: CGImage?

    private static let maxPixels = ArtworkView<EmptyView>.Kind.logo.maxPixels

    var body: some View {
        // A cached logo is there in the first frame: no name that swaps to the logo.
        let shown = path.flatMap { ArtworkCache.shared.cached($0, maxPixels: Self.maxPixels) } ?? image
        Group {
            if let shown {
                Image(decorative: shown, scale: 1)
                    .resizable()
                    .aspectRatio(contentMode: .fit)
                    .frame(maxWidth: 360 * SymairaMetrics.platformScale, maxHeight: 110 * SymairaMetrics.platformScale, alignment: .leading)
                    .accessibilityLabel(name)
                    .accessibilityAddTraits(.isHeader)
            } else {
                Text(name).symairaText(.display).foregroundStyle(SymairaTokens.ink)
                    .accessibilityAddTraits(.isHeader)
            }
        }
        .task(id: path) {
            guard let path, let service = model.service else { image = nil; return }
            image = await ArtworkCache.shared.image(path, maxPixels: Self.maxPixels, service: service)
        }
    }
}

/// What a tile shows without cover art: the kind's symbol on a quiet surface and, where given,
/// the name, so a wall of posters never shows an empty tile.
struct ArtworkPlaceholder: View {
    let icon: SymairaIcon
    var name: String? = nil

    var body: some View {
        ZStack {
            SymairaTokens.raised
            VStack(spacing: SymairaSpacing.small) {
                SymairaIconView(icon, size: 40 * SymairaMetrics.platformScale).foregroundStyle(SymairaTokens.ink3)
                if let name {
                    Text(name).symairaText(.heading).foregroundStyle(SymairaTokens.ink2)
                        .multilineTextAlignment(.center).lineLimit(3)
                }
            }
            .padding(SymairaSpacing.medium)
        }
        // In light appearance the raised fill is close to the canvas; the outline keeps the tile
        // visible (#61). Same radius as the clip of every tile it sits in.
        .overlay { RoundedRectangle(cornerRadius: Self.radius, style: .continuous).strokeBorder(SymairaTokens.line, lineWidth: 1) }
        .accessibilityHidden(true)
    }

    private static var radius: CGFloat {
        #if os(tvOS)
        TVTile.radius
        #else
        SymairaRadius.control
        #endif
    }
}
