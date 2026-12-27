import Foundation

// Downloads on the device (R31): what is stored for offline use and the progress made while the
// server was out of reach. Pure data and rules; the app's download manager moves the bytes.

public enum OfflineKind: String, Codable, Sendable {
    case video
    case ebook
    case audiobook
}

/// One downloaded film, episode, e-book or audiobook format.
public struct OfflineItem: Codable, Sendable, Hashable, Identifiable {
    public enum State: Codable, Sendable, Hashable {
        case downloading
        case done
        case failed(String)
    }

    public var id: String
    public var kind: OfflineKind
    /// Profile that downloaded it; only that profile sees it (child profiles stay protected
    /// offline, where the server cannot check the age rating).
    public var profileId: Int?
    public var titleId: Int
    public var titleName: String
    public var titleKind: TitleKind
    public var authors: [String] = []
    public var episode: Episode?
    /// Films and episodes: the file as the title page knew it.
    public var file: MediaFile?
    /// Books: the format with its files and chapters.
    public var format: WorkFormat?
    /// E-books: `epub` or `pdf`, and the EPUB's reading order and contents.
    public var container: String?
    public var epub: EpubInfo?
    public var addedAt: Date
    public var state: State = .downloading
    public var bytes: Int64 = 0
    /// Where each file lies, relative to the home folder (the app container moves between
    /// launches on iOS, so absolute paths go stale). EPUBs point at their unpacked folder.
    public var paths: [Int: String] = [:]
    /// Cover image, relative to the home folder.
    public var poster: String?
    /// Server playback slot of a video download, ended once the bytes are here.
    public var playback: String?

    public init(id: String, kind: OfflineKind, profileId: Int?, titleId: Int, titleName: String, titleKind: TitleKind, addedAt: Date = Date()) {
        self.id = id
        self.kind = kind
        self.profileId = profileId
        self.titleId = titleId
        self.titleName = titleName
        self.titleKind = titleKind
        self.addedAt = addedAt
    }

    /// One download per profile and file (or format): two profiles never share one.
    public static func videoId(fileId: Int, profile: Int?) -> String { "video:\(profile ?? 0):\(fileId)" }
    public static func bookId(_ format: WorkFormat, profile: Int?) -> String { "\(format.format.rawValue):\(profile ?? 0):\(format.files.first ?? 0)" }

    /// File name extension AVFoundation and the reader recognise. `container` is what the server
    /// reports, for MP4 and QuickTime ffprobe's format list `mov,mp4,m4a,3gp,3g2,mj2`.
    public static func fileExtension(container: String, kind: OfflineKind) -> String {
        let names = container.lowercased().split(separator: ",").map(String.init)
        if names.contains("mp4") || names.contains("mov") || names.contains("m4b") || names.contains("m4a") {
            return kind == .video ? "mp4" : "m4a"
        }
        return names.first.map { $0.trimmingCharacters(in: .whitespaces) }.flatMap { $0.isEmpty ? nil : $0 } ?? "bin"
    }

    /// Every file of the item that has to arrive.
    public var fileIds: [Int] {
        switch kind {
        case .video: file.map { [$0.id] } ?? []
        case .ebook, .audiobook: format?.files ?? []
        }
    }

    public var isDone: Bool { state == .done }
}

/// Progress of a film or episode saved on the device; `synced` once the server has it.
public struct OfflineWatch: Codable, Sendable, Hashable {
    public var profileId: Int?
    public var profileIds: [Int]?
    public var fileId: Int
    public var position: Double
    public var duration: Double?
    public var at: Date
    public var synced: Bool

    public init(profileId: Int?, fileId: Int, position: Double, duration: Double?, at: Date, synced: Bool, profileIds: [Int]? = nil) {
        self.profileId = profileId
        self.profileIds = profileIds
        self.fileId = fileId
        self.position = position
        self.duration = duration
        self.at = at
        self.synced = synced
    }
}

/// Reading or listening position saved on the device; `synced` once the server has it.
public struct OfflineReading: Codable, Sendable, Hashable {
    public var profileId: Int?
    public var titleId: Int
    public var fileId: Int
    public var format: BookFormat
    public var locator: ReadingLocator
    public var chapter: Int?
    public var fraction: Double
    public var finished: Bool
    public var at: Date
    public var synced: Bool

    public init(profileId: Int?, titleId: Int, fileId: Int, format: BookFormat, locator: ReadingLocator, chapter: Int?,
                fraction: Double, finished: Bool, at: Date, synced: Bool) {
        self.profileId = profileId
        self.titleId = titleId
        self.fileId = fileId
        self.format = format
        self.locator = locator
        self.chapter = chapter
        self.fraction = fraction
        self.finished = finished
        self.at = at
        self.synced = synced
    }
}

/// Everything the device keeps for offline use, stored as one JSON file.
public struct OfflineCatalog: Codable, Sendable, Hashable {
    /// Server the downloads came from; another server makes them useless.
    public var serverId: String?
    /// Last active profile, for the downloads page when the server cannot be asked.
    public var profileId: Int?
    public var items: [OfflineItem] = []
    public var watch: [OfflineWatch] = []
    public var reading: [OfflineReading] = []

    public init() {}

    public func item(_ id: String) -> OfflineItem? { items.first { $0.id == id } }

    public mutating func upsert(_ item: OfflineItem) {
        if let index = items.firstIndex(where: { $0.id == item.id }) { items[index] = item } else { items.append(item) }
    }

    public mutating func remove(_ id: String) {
        items.removeAll { $0.id == id }
    }

    /// Items the profile sees: its own and those of no profile, newest first.
    public func items(for profile: Int?) -> [OfflineItem] {
        items.filter { $0.profileId == nil || $0.profileId == profile }.sorted { $0.addedAt > $1.addedAt }
    }

    /// The finished download holding a file the profile may use.
    public func done(fileId: Int, profile: Int?) -> OfflineItem? {
        items(for: profile).first { $0.isDone && $0.fileIds.contains(fileId) }
    }

    // MARK: Progress

    public mutating func record(_ entry: OfflineWatch) {
        watch.removeAll { $0.profileId == entry.profileId && $0.fileId == entry.fileId }
        watch.append(entry)
    }

    public mutating func record(_ entry: OfflineReading) {
        reading.removeAll { $0.profileId == entry.profileId && $0.titleId == entry.titleId && $0.format == entry.format }
        reading.append(entry)
    }

    public func watch(fileId: Int, profile: Int?) -> OfflineWatch? {
        watch.first { $0.profileId == profile && $0.fileId == fileId }
    }

    /// Progress the server has not heard of yet, for the profile now active.
    public func pendingWatch(profile: Int?) -> [OfflineWatch] { watch.filter { !$0.synced && $0.profileId == profile } }
    public func pendingReading(profile: Int?) -> [OfflineReading] { reading.filter { !$0.synced && $0.profileId == profile } }

    public mutating func markSynced(_ entry: OfflineWatch) {
        if let index = watch.firstIndex(of: entry) { watch[index].synced = true }
    }

    public mutating func markSynced(_ entry: OfflineReading) {
        if let index = reading.firstIndex(of: entry) { reading[index].synced = true }
    }

    /// Where a film or episode starts: the newer of the server's and the device's position,
    /// unless that one was watched to the end. Without the server only the device counts.
    public func resume(fileId: Int, profile: Int?, server: WatchProgress?) -> Double? {
        let local = watch(fileId: fileId, profile: profile)
        // What the server has heard already is no news, whatever the two clocks say.
        if let server, local.map({ $0.synced || Double(server.updatedAt) >= $0.at.timeIntervalSince1970 }) ?? true {
            return server.watched || server.position <= 0 ? nil : server.position
        }
        guard let local, local.position > 0 else { return nil }
        // The server's rule for "watched" (`playback::is_watched`).
        if let duration = local.duration, duration > 0, local.position >= duration * 0.9 { return nil }
        return local.position
    }

    /// The server's reading state with newer device positions laid over it, or the device's
    /// alone when the server could not be asked.
    public func reading(titleId: Int, profile: Int?, server: Reading?) -> Reading? {
        let local = reading.filter { $0.titleId == titleId && $0.profileId == profile && (server == nil || !$0.synced) }
        guard !local.isEmpty else { return server }
        var progress = server?.progress ?? []
        for entry in local {
            let newer = progress.first { $0.format == entry.format }.map { Double($0.updatedAt) < entry.at.timeIntervalSince1970 } ?? true
            guard newer else { continue }
            progress.removeAll { $0.format == entry.format }
            progress.append(BookProgress(format: entry.format, fileId: entry.fileId, locator: entry.locator, chapter: entry.chapter,
                                         fraction: entry.fraction, finished: entry.finished, updatedAt: Int(entry.at.timeIntervalSince1970)))
        }
        return Reading(progress: progress, offers: server?.offers ?? [])
    }
}
