import TopShelfKit
import TVServices

/// Top Shelf of the Apple TV app: the rows the app left in the App Group container (continue
/// watching, watchlist, newly added). Without any (not signed in, empty library, locked profile)
/// the system shows the static Top Shelf image.
final class ContentProvider: TVTopShelfContentProvider {
    override func loadTopShelfContent(completionHandler: @escaping (TVTopShelfContent?) -> Void) {
        guard let store = TopShelfStore.shared, let snapshot = store.read(), !snapshot.isEmpty else {
            completionHandler(nil)
            return
        }
        let sections = snapshot.sections.enumerated().map { index, section in
            let items = section.items.map { entry in
                let item = TVTopShelfSectionedItem(identifier: "\(index)-\(entry.titleId)-\(entry.fileId ?? 0)")
                item.title = entry.subtitle.map { "\(entry.title) · \($0)" } ?? entry.title
                item.imageShape = entry.poster ? .poster : .hdtv
                if let image = entry.image {
                    let url = store.imageURL(image)
                    item.setImageURL(url, for: .screenScale1x)
                    item.setImageURL(url, for: .screenScale2x)
                }
                if let progress = entry.progress { item.playbackProgress = progress }
                let open = TVTopShelfAction(url: TopShelfLink.title(entry.titleId).url)
                item.displayAction = open
                // Play resumes where there is a file; a suggestion opens its page.
                item.playAction = entry.fileId.map { TVTopShelfAction(url: TopShelfLink.play(titleId: entry.titleId, fileId: $0).url) } ?? open
                return item
            }
            let collection = TVTopShelfItemCollection(items: items)
            collection.title = section.title
            return collection
        }
        completionHandler(TVTopShelfSectionedContent(sections: sections))
    }
}
