import Foundation
import Testing
@testable import SymmediaKit

@Suite("Offline catalog")
struct OfflineCatalogTests {
    func item(_ id: String, profile: Int?, fileId: Int, done: Bool = true) -> OfflineItem {
        var item = OfflineItem(id: id, kind: .video, profileId: profile, titleId: 1, titleName: "Film", titleKind: .movie)
        item.file = MediaFile(id: fileId, container: "mp4", duration: 100, streams: [])
        item.state = done ? .done : .downloading
        return item
    }

    @Test func aProfileSeesOnlyItsOwnDownloads() {
        var catalog = OfflineCatalog()
        catalog.upsert(item("a", profile: 1, fileId: 10))
        catalog.upsert(item("b", profile: 2, fileId: 11))
        catalog.upsert(item("c", profile: nil, fileId: 12))
        #expect(Set(catalog.items(for: 1).map(\.id)) == ["a", "c"])
        #expect(catalog.done(fileId: 11, profile: 1) == nil)
        #expect(catalog.done(fileId: 11, profile: 2)?.id == "b")
        catalog.upsert(item("d", profile: 1, fileId: 13, done: false))
        #expect(catalog.done(fileId: 13, profile: 1) == nil)
    }

    @Test func offlineProgressWaitsForTheServerPerProfile() {
        var catalog = OfflineCatalog()
        let entry = OfflineWatch(profileId: 1, fileId: 10, position: 30, duration: 100, at: Date(), synced: false)
        catalog.record(entry)
        catalog.record(OfflineWatch(profileId: 1, fileId: 10, position: 40, duration: 100, at: Date(), synced: false))
        #expect(catalog.watch.count == 1)
        #expect(catalog.pendingWatch(profile: 2).isEmpty)
        let pending = catalog.pendingWatch(profile: 1)
        #expect(pending.map(\.position) == [40])
        catalog.markSynced(pending[0])
        #expect(catalog.pendingWatch(profile: 1).isEmpty)
        // Synced positions stay for resuming without the server.
        #expect(catalog.resume(fileId: 10, profile: 1, server: nil) == 40)
    }

    @Test func resumeTakesTheNewerPosition() {
        var catalog = OfflineCatalog()
        let now = Date()
        catalog.record(OfflineWatch(profileId: 1, fileId: 10, position: 50, duration: 100, at: now, synced: false))
        let older = WatchProgress(fileId: 10, position: 20, duration: 100, watched: false, updatedAt: Int(now.timeIntervalSince1970) - 60)
        let newer = WatchProgress(fileId: 10, position: 70, duration: 100, watched: false, updatedAt: Int(now.timeIntervalSince1970) + 60)
        #expect(catalog.resume(fileId: 10, profile: 1, server: older) == 50)
        #expect(catalog.resume(fileId: 10, profile: 1, server: newer) == 70)
        // Watched to the end on the device: from the start.
        catalog.record(OfflineWatch(profileId: 1, fileId: 10, position: 95, duration: 100, at: now, synced: false))
        #expect(catalog.resume(fileId: 10, profile: 1, server: older) == nil)
    }

    @Test func newerReadingFromTheDeviceWins() {
        var catalog = OfflineCatalog()
        let now = Date()
        catalog.record(OfflineReading(profileId: 1, titleId: 5, fileId: 50, format: .audiobook, locator: ReadingLocator(position: 600),
                                      chapter: 2, fraction: 0.3, finished: false, at: now, synced: false))
        let server = Reading(progress: [
            BookProgress(format: .audiobook, fileId: 50, locator: ReadingLocator(position: 100), chapter: 0, fraction: 0.05,
                         finished: false, updatedAt: Int(now.timeIntervalSince1970) - 60),
            BookProgress(format: .ebook, fileId: 51, locator: ReadingLocator(spine: 3), chapter: 3, fraction: 0.5,
                         finished: false, updatedAt: Int(now.timeIntervalSince1970) - 60),
        ], offers: [])
        let merged = catalog.reading(titleId: 5, profile: 1, server: server)
        #expect(merged?.progress(for: .audiobook)?.locator.position == 600)
        #expect(merged?.progress(for: .ebook)?.locator.spine == 3)
        #expect(catalog.reading(titleId: 5, profile: 1, server: nil)?.progress(for: .audiobook)?.chapter == 2)
        #expect(catalog.reading(titleId: 5, profile: 2, server: nil) == nil)
    }

    /// A device whose clock is ahead: what the server has heard already never beats a place
    /// another device reached later, and what was forgotten there stays forgotten.
    @Test func whatTheServerHasHeardIsNoNews() {
        var catalog = OfflineCatalog()
        let ahead = Date().addingTimeInterval(3600)
        let now = Int(Date().timeIntervalSince1970)
        catalog.record(OfflineWatch(profileId: 1, fileId: 10, position: 50, duration: 100, at: ahead, synced: true))
        catalog.record(OfflineReading(profileId: 1, titleId: 5, fileId: 50, format: .ebook, locator: ReadingLocator(spine: 1),
                                      chapter: 1, fraction: 0.1, finished: false, at: ahead, synced: true))
        let film = WatchProgress(fileId: 10, position: 70, duration: 100, watched: false, updatedAt: now)
        let book = BookProgress(format: .ebook, fileId: 50, locator: ReadingLocator(spine: 7), chapter: 7, fraction: 0.7, finished: false, updatedAt: now)
        #expect(catalog.resume(fileId: 10, profile: 1, server: film) == 70)
        #expect(catalog.reading(titleId: 5, profile: 1, server: Reading(progress: [book], offers: []))?.progress(for: .ebook)?.locator.spine == 7)
        #expect(catalog.reading(titleId: 5, profile: 1, server: Reading(progress: [], offers: []))?.progress.isEmpty == true)
        #expect(catalog.reading(titleId: 5, profile: 1, server: nil)?.progress(for: .ebook)?.locator.spine == 1)
    }

    @Test func filesGetAnExtensionThePlayerKnows() {
        let mp4 = "mov,mp4,m4a,3gp,3g2,mj2"
        #expect(OfflineItem.fileExtension(container: mp4, kind: .video) == "mp4")
        #expect(OfflineItem.fileExtension(container: mp4, kind: .audiobook) == "m4a")
        #expect(OfflineItem.fileExtension(container: "mp3", kind: .audiobook) == "mp3")
        #expect(OfflineItem.fileExtension(container: "epub", kind: .ebook) == "epub")
        #expect(OfflineItem.fileExtension(container: "pdf", kind: .ebook) == "pdf")
        #expect(OfflineItem.fileExtension(container: "", kind: .ebook) == "bin")
    }

    @Test func catalogSurvivesJSON() throws {
        var catalog = OfflineCatalog()
        var failed = item("x", profile: 1, fileId: 10)
        failed.state = .failed("boom")
        failed.paths = [10: "Library/x.mp4"]
        catalog.upsert(failed)
        let back = try JSONDecoder().decode(OfflineCatalog.self, from: JSONEncoder().encode(catalog))
        #expect(back == catalog)
    }
}

@Suite("EPUB unpacking")
struct ZipArchiveTests {
    func zip(_ files: [String: String], store: Bool) throws -> (URL, URL) {
        let root = FileManager.default.temporaryDirectory.appending(path: "zip-\(UUID().uuidString)")
        let source = root.appending(path: "src")
        for (name, text) in files {
            let url = source.appending(path: name)
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data(text.utf8).write(to: url)
        }
        let archive = root.appending(path: "book.epub")
        let zip = Process()
        zip.executableURL = URL(fileURLWithPath: "/usr/bin/zip")
        zip.currentDirectoryURL = source
        zip.arguments = ["-q", "-X", "-r", store ? "-0" : "-9", archive.path] + files.keys.sorted()
        try zip.run()
        zip.waitUntilExit()
        #expect(zip.terminationStatus == 0)
        return (archive, root.appending(path: "out"))
    }

    @Test(arguments: [true, false])
    func unpacksStoredAndDeflatedEntries(store: Bool) throws {
        let long = String(repeating: "Kapitel eins. ", count: 500)
        let (archive, out) = try zip(["mimetype": "application/epub+zip", "OEBPS/text/ch1.xhtml": long, "OEBPS/img/a.svg": "<svg/>"], store: store)
        try ZipArchive.extract(archive, to: out)
        #expect(try String(contentsOf: out.appending(path: "OEBPS/text/ch1.xhtml"), encoding: .utf8) == long)
        #expect(try String(contentsOf: out.appending(path: "mimetype"), encoding: .utf8) == "application/epub+zip")
    }

    @Test func refusesNamesThatLeaveTheFolder() {
        #expect(ZipArchive.safePath("../evil") == nil)
        #expect(ZipArchive.safePath("a/../../evil") == nil)
        #expect(ZipArchive.safePath("/etc/passwd") == nil)
        #expect(ZipArchive.safePath("a\\b") == nil)
        #expect(ZipArchive.safePath("OEBPS/") == "OEBPS")
        #expect(ZipArchive.safePath("OEBPS/ch1.xhtml") == "OEBPS/ch1.xhtml")
    }

    @Test func refusesWhatIsNoZip() throws {
        let url = FileManager.default.temporaryDirectory.appending(path: "nozip-\(UUID().uuidString)")
        try Data("plain text".utf8).write(to: url)
        #expect(throws: ZipArchive.Failure.notAZip) { try ZipArchive.extract(url, to: url.appendingPathExtension("out")) }
    }
}
