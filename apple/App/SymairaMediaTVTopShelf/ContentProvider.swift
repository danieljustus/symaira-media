import TopShelfKit
import TVServices

/// Top Shelf of the Apple TV app: the continue-watching row the app left in the App Group
/// container. Without one (not signed in, nothing started, locked profile) the system shows the
/// static Top Shelf image.
final class ContentProvider: TVTopShelfContentProvider {
    override func loadTopShelfContent(completionHandler: @escaping (TVTopShelfContent?) -> Void) {
        guard let store = TopShelfStore.shared, let snapshot = store.read(), !snapshot.items.isEmpty else {
            completionHandler(nil)
            return
        }
        let items = snapshot.items.map { entry in
            let item = TVTopShelfSectionedItem(identifier: "\(entry.fileId)")
            item.title = entry.subtitle.map { "\(entry.title) · \($0)" } ?? entry.title
            item.imageShape = .hdtv
            if let image = entry.image {
                let url = store.imageURL(image)
                item.setImageURL(url, for: .screenScale1x)
                item.setImageURL(url, for: .screenScale2x)
            }
            if let progress = entry.progress { item.playbackProgress = progress }
            item.playAction = TVTopShelfAction(url: TopShelfLink.play(titleId: entry.titleId, fileId: entry.fileId).url)
            item.displayAction = TVTopShelfAction(url: TopShelfLink.title(entry.titleId).url)
            return item
        }
        let section = TVTopShelfItemCollection(items: items)
        section.title = snapshot.sectionTitle
        completionHandler(TVTopShelfSectionedContent(sections: [section]))
    }
}
