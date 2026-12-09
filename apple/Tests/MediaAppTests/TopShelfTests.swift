import Foundation
import Testing
import TopShelfKit

/// Top Shelf of the Apple TV app: links round-trip, links from elsewhere are refused, and the
/// store keeps only the images its snapshot names.
@MainActor @Suite struct TopShelfTests {
    @Test func linksRoundTripAndRefuseOthers() {
        for link in [TopShelfLink.play(titleId: 7, fileId: 42), .title(7)] {
            #expect(TopShelfLink(url: link.url) == link)
        }
        #expect(TopShelfLink(url: URL(string: "symmedia://play?title=7")!) == nil)
        #expect(TopShelfLink(url: URL(string: "symmedia://play?title=-1&file=2")!) == nil)
        #expect(TopShelfLink(url: URL(string: "symmedia://pair?server=http://a:1&code=X")!) == nil)
        #expect(TopShelfLink(url: URL(string: "https://play?title=1&file=2")!) == nil)
    }

    @Test func storeKeepsOnlyNamedImages() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = TopShelfStore(directory: dir)
        let item = { (image: String?) in
            TopShelfSnapshot.Item(titleId: 1, fileId: 2, title: "Iron Man", subtitle: nil, progress: 0.4, image: image)
        }
        try store.write(TopShelfSnapshot(sectionTitle: "Weiterschauen", items: [item("a.jpg")]), images: ["a.jpg": Data([1])])
        let next = TopShelfSnapshot(sectionTitle: "Weiterschauen", items: [item("b.jpg")])
        try store.write(next, images: ["b.jpg": Data([2])])
        #expect(store.read() == next)
        #expect(!FileManager.default.fileExists(atPath: store.imageURL("a.jpg").path))
        #expect(FileManager.default.fileExists(atPath: store.imageURL("b.jpg").path))
        store.clear()
        #expect(store.read() == nil)
    }
}
