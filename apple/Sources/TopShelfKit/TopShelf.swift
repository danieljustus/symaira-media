import Foundation

/// What the Apple TV shows above the app on the Home Screen ("Top Shelf"): rows of the active
/// profile like Netflix or Prime Video, continue watching first, then watchlist, suggestions and
/// newly added, so the shelf shows titles even when nothing is started. The app writes it into the shared App
/// Group container whenever Home loads; the Top Shelf extension only reads it, so it needs
/// neither the device token nor the network (artwork on the server needs a signed-in device).
public struct TopShelfSnapshot: Codable, Equatable, Sendable {
    public struct Item: Codable, Equatable, Sendable {
        public var titleId: Int
        /// The file Play resumes; suggestions have none and open the title page.
        public var fileId: Int?
        public var title: String
        /// Episode or resume time, already localized by the app.
        public var subtitle: String?
        /// 0...1 when the duration is known.
        public var progress: Double?
        /// File name of the image in the shared container, when there is one.
        public var image: String?
        /// The image is a 2:3 poster; otherwise a 16:9 still.
        public var poster: Bool

        public init(titleId: Int, fileId: Int?, title: String, subtitle: String?, progress: Double?, image: String?, poster: Bool = false) {
            self.titleId = titleId
            self.fileId = fileId
            self.title = title
            self.subtitle = subtitle
            self.progress = progress
            self.image = image
            self.poster = poster
        }
    }

    public struct Section: Codable, Equatable, Sendable {
        /// Row heading, localized by the app (the extension carries no strings).
        public var title: String
        public var items: [Item]

        public init(title: String, items: [Item]) {
            self.title = title
            self.items = items
        }
    }

    /// Rows with at least one item, in display order.
    public var sections: [Section]

    public init(sections: [Section]) {
        self.sections = sections.filter { !$0.items.isEmpty }
    }

    public var isEmpty: Bool { sections.isEmpty }
}

/// Links the Top Shelf opens: `symmedia://play?title=…&file=…` resumes, `symmedia://title?id=…`
/// opens the title page. Same scheme as the pairing links, own hosts.
public enum TopShelfLink: Equatable, Sendable {
    case play(titleId: Int, fileId: Int)
    case title(Int)

    public var url: URL {
        var components = URLComponents()
        components.scheme = "symmedia"
        switch self {
        case let .play(titleId, fileId):
            components.host = "play"
            components.queryItems = [URLQueryItem(name: "title", value: String(titleId)), URLQueryItem(name: "file", value: String(fileId))]
        case let .title(id):
            components.host = "title"
            components.queryItems = [URLQueryItem(name: "id", value: String(id))]
        }
        return components.url!
    }

    public init?(url: URL) {
        guard url.scheme?.lowercased() == "symmedia",
              let components = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        let number = { (name: String) in
            components.queryItems?.first { $0.name == name }?.value.flatMap(Int.init).flatMap { $0 > 0 ? $0 : nil }
        }
        switch components.host?.lowercased() {
        case "play":
            guard let title = number("title"), let file = number("file") else { return nil }
            self = .play(titleId: title, fileId: file)
        case "title":
            guard let id = number("id") else { return nil }
            self = .title(id)
        default:
            return nil
        }
    }
}

/// The snapshot and its images in the App Group container.
public struct TopShelfStore: Sendable {
    public static let appGroup = "group.com.symaira.media"

    public let directory: URL

    public init(directory: URL) {
        self.directory = directory
    }

    /// Where the rows lie in the shared container. An Apple TV lets apps write only below
    /// `Library/Caches` there; beside it every write failed on the device and none in the simulator
    /// (D130). The system may empty the folder while the app is closed: the next start fills it.
    public init(container: URL) {
        directory = container.appendingPathComponent("Library/Caches/TopShelf", isDirectory: true)
    }

    /// The shared container; nil when the App Group entitlement is missing (tests, unsigned builds).
    public static var shared: TopShelfStore? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: appGroup).map(TopShelfStore.init(container:))
    }

    private var file: URL { directory.appendingPathComponent("snapshot.json") }

    /// A snapshot of an older shape (one row) reads as none until the app writes the next one.
    public func read() -> TopShelfSnapshot? {
        guard let data = try? Data(contentsOf: file) else { return nil }
        return try? JSONDecoder().decode(TopShelfSnapshot.self, from: data)
    }

    public func imageURL(_ name: String) -> URL {
        directory.appendingPathComponent(name)
    }

    /// Replaces snapshot and images; images no longer named by the snapshot are removed.
    public func write(_ snapshot: TopShelfSnapshot, images: [String: Data]) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        for (name, data) in images {
            try data.write(to: imageURL(name), options: .atomic)
        }
        try JSONEncoder().encode(snapshot).write(to: file, options: .atomic)
        let keep = Set(snapshot.sections.flatMap(\.items).compactMap(\.image) + ["snapshot.json"])
        for name in (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? [] where !keep.contains(name) {
            try? FileManager.default.removeItem(at: imageURL(name))
        }
    }

    /// Signed out or a locked profile: the Top Shelf falls back to the static image.
    public func clear() {
        try? FileManager.default.removeItem(at: directory)
    }
}
