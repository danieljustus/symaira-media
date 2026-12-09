import Foundation

// Highlights, notes and bookmarks in e-books (D91): one list per profile and work, synced through
// the server so a passage marked on the Mac shows on the iPhone. Pure data and rules; the app's
// reader paints them and the store below keeps them on the device between syncs.

public enum AnnotationKind: String, Codable, Sendable, Hashable {
    /// Marked text, with or without a note.
    case highlight
    /// A page to come back to.
    case bookmark
}

/// The five highlight colours of Apple Books and Kindle.
public enum HighlightColor: String, Codable, Sendable, Hashable, CaseIterable {
    case yellow, green, blue, pink, purple
}

/// Where an annotation sits. EPUB: `spine` and the characters of that document's text
/// (`start`..`end` for marked text, `offset` for a bookmark); PDF: `page` with characters of the
/// page text (`start`..`end`), or only `page` for a bookmark.
public struct AnnotationLocator: Codable, Sendable, Hashable {
    public var spine: Int?
    public var page: Int?
    public var start: Int?
    public var end: Int?
    public var offset: Int?

    public init(spine: Int? = nil, page: Int? = nil, start: Int? = nil, end: Int? = nil, offset: Int? = nil) {
        self.spine = spine
        self.page = page
        self.start = start
        self.end = end
        self.offset = offset
    }

    /// Order in the book: document or page first, then the characters.
    public var sortKey: [Int] { [spine ?? page ?? 0, start ?? offset ?? 0] }
}

public struct BookAnnotation: Codable, Sendable, Hashable, Identifiable {
    /// Lowercase UUID made by the device that created it; the same on every device.
    public var id: String
    public var fileId: Int?
    public var kind: AnnotationKind
    public var locator: AnnotationLocator
    public var quote: String?
    public var note: String?
    public var color: HighlightColor?
    public var chapter: Int?
    /// Milliseconds since 1970, set by the device (changes made offline keep their time).
    public var createdAt: Int64
    public var updatedAt: Int64
    /// Deleted on some device; kept so the others learn about it.
    public var deleted: Bool

    public init(id: String = UUID().uuidString.lowercased(), fileId: Int?, kind: AnnotationKind, locator: AnnotationLocator,
                quote: String? = nil, note: String? = nil, color: HighlightColor? = nil, chapter: Int? = nil,
                createdAt: Int64 = BookAnnotation.now(), updatedAt: Int64? = nil, deleted: Bool = false) {
        self.id = id
        self.fileId = fileId
        self.kind = kind
        self.locator = locator
        self.quote = quote
        self.note = note
        self.color = color
        self.chapter = chapter
        self.createdAt = createdAt
        self.updatedAt = updatedAt ?? createdAt
        self.deleted = deleted
    }

    public static func now() -> Int64 { Int64((Date().timeIntervalSince1970 * 1000).rounded()) }

    /// A note is a highlight with text.
    public var hasNote: Bool { !(note ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    /// The same annotation, changed now. `updatedAt` always moves forward, even when the
    /// device clock is behind the last change.
    public func edited(_ change: (inout BookAnnotation) -> Void, at time: Int64 = BookAnnotation.now()) -> BookAnnotation {
        var copy = self
        change(&copy)
        copy.updatedAt = max(time, updatedAt + 1)
        return copy
    }
}

/// Last writer wins per annotation, by `updatedAt`, as on the server.
public enum AnnotationSync {
    /// The union of both lists; for the same id the newer one wins. `push` are local entries the
    /// server does not have in that version yet.
    public static func merge(local: [BookAnnotation], server: [BookAnnotation]) -> (merged: [BookAnnotation], push: [BookAnnotation]) {
        var byId: [String: BookAnnotation] = [:]
        for entry in server { byId[entry.id] = entry }
        var push: [BookAnnotation] = []
        for entry in local {
            if let remote = byId[entry.id] {
                if entry.updatedAt > remote.updatedAt {
                    byId[entry.id] = entry
                    push.append(entry)
                }
            } else {
                byId[entry.id] = entry
                push.append(entry)
            }
        }
        return (sorted(Array(byId.values)), sorted(push))
    }

    /// Book order, then creation.
    public static func sorted(_ list: [BookAnnotation]) -> [BookAnnotation] {
        list.sorted { a, b in
            if a.locator.sortKey != b.locator.sortKey { return a.locator.sortKey.lexicographicallyPrecedes(b.locator.sortKey) }
            return (a.createdAt, a.id) < (b.createdAt, b.id)
        }
    }

    /// The annotations of a book as plain text to share: chapter headings, quotes and notes.
    public static func export(title: String, authors: [String], annotations: [BookAnnotation], chapterTitle: (Int?) -> String?) -> String {
        var lines = [title]
        if !authors.isEmpty { lines.append(authors.joined(separator: ", ")) }
        var first = true
        var lastChapter: String?
        for entry in sorted(annotations) where !entry.deleted && entry.kind == .highlight {
            let chapter = chapterTitle(entry.chapter)
            if first || lastChapter != chapter {
                lines.append("")
                if let chapter { lines.append("## \(chapter)") }
                lastChapter = chapter
                first = false
            }
            lines.append("")
            if let quote = entry.quote, !quote.isEmpty { lines.append("> " + quote.replacingOccurrences(of: "\n", with: "\n> ")) }
            if entry.hasNote, let note = entry.note { lines.append(note) }
        }
        return lines.joined(separator: "\n") + "\n"
    }
}

/// Annotations of one work on this device, with the ones the server has not taken yet.
public struct StoredAnnotations: Codable, Sendable, Hashable {
    public var annotations: [BookAnnotation] = []
    /// Ids changed on this device and not yet confirmed by the server.
    public var pending: Set<String> = []

    public init(annotations: [BookAnnotation] = [], pending: Set<String> = []) {
        self.annotations = annotations
        self.pending = pending
    }
}

/// Keeps annotations as one small JSON file per server, profile and work, so the reader shows
/// them at once and changes made without the server reach it later. The app deletes the folder
/// when the device is signed out (like downloads, D87).
public struct AnnotationStore: Sendable {
    public let folder: URL

    public init(folder: URL) {
        self.folder = folder
    }

    public func file(server: String, profile: Int?, titleId: Int) -> URL {
        let safe = server.unicodeScalars.map { CharacterSet.alphanumerics.contains($0) ? String($0) : "-" }.joined()
        return folder.appending(path: "\(safe)-\(profile ?? 0)", directoryHint: .isDirectory).appending(path: "\(titleId).json")
    }

    public func load(server: String, profile: Int?, titleId: Int) -> StoredAnnotations {
        guard let data = try? Data(contentsOf: file(server: server, profile: profile, titleId: titleId)),
              let stored = try? JSONDecoder().decode(StoredAnnotations.self, from: data) else { return StoredAnnotations() }
        return stored
    }

    public func save(_ stored: StoredAnnotations, server: String, profile: Int?, titleId: Int) throws {
        let url = file(server: server, profile: profile, titleId: titleId)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONEncoder().encode(stored).write(to: url, options: [.atomic, .completeFileProtection])
    }

    /// Works with changes the server has not taken yet, for the sync after a reconnect.
    public func pendingWorks(server: String, profile: Int?) -> [Int] {
        let dir = file(server: server, profile: profile, titleId: 0).deletingLastPathComponent()
        let names = (try? FileManager.default.contentsOfDirectory(atPath: dir.path)) ?? []
        return names.compactMap { name -> Int? in
            guard name.hasSuffix(".json"), let id = Int(name.dropLast(5)) else { return nil }
            return load(server: server, profile: profile, titleId: id).pending.isEmpty ? nil : id
        }.sorted()
    }

    public func removeAll() {
        try? FileManager.default.removeItem(at: folder)
    }
}

/// A book added from a file (D91): the work and file it became on the server.
public struct UploadedBook: Codable, Sendable, Hashable {
    public var titleId: Int
    public var fileId: Int
    /// The same file was already in the library; nothing was copied.
    public var existing: Bool

    public init(titleId: Int, fileId: Int, existing: Bool) {
        self.titleId = titleId
        self.fileId = fileId
        self.existing = existing
    }
}
