import Foundation
import Testing
@testable import SymmediaKit

/// Highlights, notes and bookmarks (D91): merge rules, the device store and the export.
struct AnnotationTests {
    private func entry(_ id: String, updated: Int64, deleted: Bool = false, note: String? = nil, spine: Int = 0, start: Int = 0) -> BookAnnotation {
        BookAnnotation(id: id, fileId: 7, kind: .highlight, locator: AnnotationLocator(spine: spine, start: start, end: start + 5),
                       quote: "Gregor", note: note, color: .yellow, chapter: 0, createdAt: 1_000, updatedAt: updated, deleted: deleted)
    }

    @Test func theNewerVersionWinsOnBothSides() {
        let server = [entry("a", updated: 2_000, note: "server"), entry("b", updated: 5_000)]
        let local = [entry("a", updated: 3_000, note: "local"), entry("b", updated: 4_000, note: "old")]
        let (merged, push) = AnnotationSync.merge(local: local, server: server)
        #expect(merged.first { $0.id == "a" }?.note == "local")
        #expect(merged.first { $0.id == "b" }?.note == nil)
        #expect(push.map(\.id) == ["a"])
    }

    @Test func entriesOnlyOnOneSideAreKeptAndLocalOnesSent() {
        let (merged, push) = AnnotationSync.merge(local: [entry("new", updated: 10)], server: [entry("srv", updated: 10, start: 50)])
        #expect(Set(merged.map(\.id)) == ["new", "srv"])
        #expect(push.map(\.id) == ["new"])
    }

    @Test func aNewerDeletionFromAnotherDeviceRemovesTheHighlight() {
        let (merged, push) = AnnotationSync.merge(local: [entry("a", updated: 1_500)], server: [entry("a", updated: 2_000, deleted: true)])
        #expect(merged.first?.deleted == true)
        #expect(push.isEmpty)
    }

    @Test func editsAlwaysMoveTheTimeForward() {
        let base = entry("a", updated: 9_999_999_999_999)
        let edited = base.edited({ $0.note = "x" }, at: 5)
        #expect(edited.updatedAt == 10_000_000_000_000)
        #expect(edited.note == "x")
    }

    @Test func listsFollowTheBook() {
        let list = AnnotationSync.sorted([entry("c", updated: 1, spine: 2, start: 0), entry("a", updated: 1, spine: 0, start: 90), entry("b", updated: 1, spine: 0, start: 100)])
        #expect(list.map(\.id) == ["a", "b", "c"])
    }

    @Test func theExportHasChaptersQuotesAndNotes() {
        var first = entry("a", updated: 1, note: "Wichtig")
        first.quote = "Als Gregor Samsa eines Morgens"
        var second = entry("b", updated: 1, spine: 1)
        second.chapter = 1
        second.quote = "Zweites Zitat"
        let removed = entry("c", updated: 1, deleted: true, spine: 2)
        let text = AnnotationSync.export(title: "Die Verwandlung", authors: ["Franz Kafka"], annotations: [second, first, removed]) { $0.map { "Kapitel \($0 + 1)" } }
        #expect(text == "Die Verwandlung\nFranz Kafka\n\n## Kapitel 1\n\n> Als Gregor Samsa eines Morgens\nWichtig\n\n## Kapitel 2\n\n> Zweites Zitat\n")
    }

    @Test func theStoreKeepsPendingChangesPerServerProfileAndWork() throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: "annotations-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: folder) }
        let store = AnnotationStore(folder: folder)
        try store.save(StoredAnnotations(annotations: [entry("a", updated: 1)], pending: ["a"]), server: "srv:1", profile: 2, titleId: 40)
        try store.save(StoredAnnotations(annotations: [entry("b", updated: 1)], pending: []), server: "srv:1", profile: 2, titleId: 41)
        #expect(store.load(server: "srv:1", profile: 2, titleId: 40).pending == ["a"])
        #expect(store.load(server: "srv:1", profile: 3, titleId: 40).annotations.isEmpty)
        #expect(store.pendingWorks(server: "srv:1", profile: 2) == [40])
        store.removeAll()
        #expect(!FileManager.default.fileExists(atPath: folder.path))
    }

    @Test func annotationsTravelInTheServersSnakeCase() throws {
        let json = """
        {"id":"0f8f2b8e-6a51-4c3b-9b39-2f1e0c9d7a11","file_id":7,"kind":"highlight","locator":{"spine":2,"start":10,"end":30},
         "quote":"Gregor","note":null,"color":"green","chapter":1,"created_at":1764590000000,"updated_at":1764590000500,"deleted":false}
        """
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let decoded = try decoder.decode(BookAnnotation.self, from: Data(json.utf8))
        #expect(decoded.fileId == 7 && decoded.color == .green && decoded.locator.end == 30 && decoded.updatedAt == 1_764_590_000_500)
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let text = String(decoding: try encoder.encode(decoded), as: UTF8.self)
        #expect(text.contains("\"file_id\":7") && text.contains("\"updated_at\":1764590000500") && text.contains("\"created_at\""))
    }
}
