import Foundation
import SwiftUI
import Testing
import UniformTypeIdentifiers
@testable import MediaApp
@testable import SymmediaKit

/// Rules of the reader that need no web view (D91).
struct ReaderTests {
    @Test func progressFollowsTheAmountOfText() {
        // A long middle chapter: halfway through it is more than halfway through the book.
        let sizes: [Int?] = [1_000, 8_000, 1_000]
        #expect(EpubPosition(spine: 1, within: 0.5).fraction(sizes: sizes, count: 3) == 0.5)
        #expect(EpubPosition(spine: 2, within: 0).fraction(sizes: sizes, count: 3) == 0.9)
        // An older server without sizes: equal slices as before.
        #expect(EpubPosition(spine: 2, within: 0).fraction(sizes: [nil, nil, nil], count: 3) == 2.0 / 3.0)
    }

    @Test func theScrubberFindsDocumentAndShare() {
        let sizes: [Int?] = [1_000, 8_000, 1_000]
        let place = EpubPosition.locate(fraction: 0.5, sizes: sizes, count: 3)
        #expect(place.spine == 1 && abs(place.within - 0.5) < 0.0001)
        #expect(EpubPosition.locate(fraction: 1, sizes: sizes, count: 3).spine == 2)
        #expect(EpubPosition.locate(fraction: 0, sizes: [nil, nil], count: 2) == (0, 0))
    }

    @Test func pagedChaptersCountFromTheirFirstPage() {
        let toc = [EpubTocItem(title: "I.", spine: 0, fragment: nil), EpubTocItem(title: "II.", spine: 0, fragment: "ii")]
        // Anchors are page numbers when paged: chapter II starts on page 4.
        #expect(EpubPosition.chapter(toc: toc, spine: 0, tops: [0: 0, 1: 4], scrollTop: 3, slack: 0) == 0)
        #expect(EpubPosition.chapter(toc: toc, spine: 0, tops: [0: 0, 1: 4], scrollTop: 4, slack: 0) == 1)
    }

    @Test func epubDocumentsGoOutAsXhtmlOnlyWhenTheyParse() {
        // Project Gutenberg writes `<div class="pgmonospaced"/>` into `.htm.html` files.
        let xhtml = Data(#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><div class="m"/><p>Text</p></body></html>"#.utf8)
        #expect(BookResourceCache.contentType("OEBPS/a.htm.html", data: xhtml) == "application/xhtml+xml")
        let sloppy = Data(#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Text<br></body></html>"#.utf8)
        #expect(BookResourceCache.contentType("OEBPS/b.xhtml", data: sloppy) == "text/html")
        #expect(BookResourceCache.contentType("c.html", data: Data("<html><body>x</body></html>".utf8)) == "text/html")
        #expect(BookResourceCache.contentType("cover.jpg", data: Data([0xFF, 0xD8])) == "image/jpeg")
    }

    @Test func contentsFoldLikeKindle() {
        func entries(_ levels: [Int]) -> [ReaderContentsEntry] {
            levels.enumerated().map { ReaderContentsEntry(id: $0.offset, title: "e\($0.offset)", level: $0.element) }
        }
        // A book with parts and chapters (Patriot): chapters fit the budget, the dates do not.
        let parts = ReaderContentsOutline(entries([0, 1, 1, 2, 0, 1, 1]))
        #expect(parts.visible(expanded: parts.defaultExpanded(current: nil)).count == 7)
        let open = parts.defaultExpanded(current: nil, budget: 6)
        #expect(open == [0, 4])
        #expect(parts.visible(expanded: open) == [0, 1, 2, 4, 5, 6])
        #expect(parts.hasChildren(2) && !parts.hasChildren(1))
        // Reading the date under chapter 2 opens its way and heads the page with the chapter.
        #expect(parts.defaultExpanded(current: 3, budget: 6) == [0, 2, 4])
        #expect(parts.heading(for: 3) == "e2")
        #expect(parts.heading(for: 4) == "e4")
        // A lexicon (2,368 entries under "A–Z"): only the top shows, folded.
        let lexicon = ReaderContentsOutline(entries([0, 0] + Array(repeating: 1, count: 2_366)))
        let folded = lexicon.defaultExpanded(current: nil)
        #expect(folded.isEmpty)
        #expect(lexicon.visible(expanded: folded) == [0, 1])
        #expect(lexicon.visible(expanded: [1]).count == 2_368)
        // PDF outline titles lose NUL padding but keep soft hyphens.
        #expect(PDFReaderController.cleanTitle("Vorwort zur 2. Auflage\u{0}\u{0}\u{4}") == "Vorwort zur 2. Auflage")
        #expect(PDFReaderController.cleanTitle("Geschäfts\u{AD}modelle") == "Geschäfts\u{AD}modelle")
    }

    @Test func edgesTurnAndTheMiddleShowsTheControls() {
        #expect(ReaderTapZone(x: 20, width: 400, paged: true) == .previous)
        #expect(ReaderTapZone(x: 390, width: 400, paged: true) == .next)
        #expect(ReaderTapZone(x: 200, width: 400, paged: true) == .controls)
        #expect(ReaderTapZone(x: 390, width: 400, paged: false) == .controls)
    }

    @Test func handoffOpensOnlyBooksOfTheSameServer() {
        let request = ReadRequest(titleId: 4, fileId: 9)
        let info = ReaderHandoff.userInfo(request: request, server: "srv-1", locator: ReadingLocator(spine: 2, fraction: 0.3, offset: 120))
        let back = ReaderHandoff.request(from: info, server: "srv-1")
        #expect(back?.titleId == 4 && back?.fileId == 9 && back?.resume?.offset == 120 && back?.resume?.spine == 2)
        #expect(ReaderHandoff.request(from: info, server: "other") == nil)
        #expect(ReaderHandoff.request(from: ["titleId": 1], server: "srv-1") == nil)
    }

    @Test func styleCarriesFontSpacingThemeAndHighlights() {
        let css = ReaderStyle(theme: .dark, font: .georgia, size: 120, spacing: .relaxed, justify: true, paged: true).css()
        #expect(css.contains("font-size: 120%"))
        #expect(css.contains("Georgia"))
        #expect(css.contains("line-height: 1.8"))
        #expect(css.contains("text-align: justify"))
        #expect(css.contains("color-scheme: dark"))
        for color in HighlightColor.allCases { #expect(css.contains("mark.symmedia-hl.c-\(color.rawValue)")) }
        // The book's own font stays unless one is chosen: no rule on its body, only a fallback
        // on the root for books without a font.
        let original = ReaderStyle().css()
        #expect(!original.contains("body { font-family"))
        #expect(original.contains(":root { font-family: ui-serif"))
        #expect(original.contains("hyphens: auto"))
    }

    @Test func automaticThemeFollowsTheSystem() {
        #expect(ReaderTheme.automatic.resolved(.dark) == .dark)
        #expect(ReaderTheme.automatic.resolved(.light) == .light)
        #expect(ReaderTheme.sepia.resolved(.dark) == .sepia)
    }

    @Test func wideWindowsShowTwoPages() {
        #expect(ReaderLayout.make(size: CGSize(width: 1200, height: 800), safeTop: 0, safeBottom: 0, touch: false, spread: true).columns == 2)
        #expect(ReaderLayout.make(size: CGSize(width: 390, height: 844), safeTop: 59, safeBottom: 34, touch: true, spread: true).columns == 1)
        let portrait = ReaderLayout.make(size: CGSize(width: 1032, height: 1376), safeTop: 24, safeBottom: 20, touch: true, spread: true)
        #expect(portrait.columns == 1 && portrait.margin == 176)
        let phone = ReaderLayout.make(size: CGSize(width: 390, height: 844), safeTop: 59, safeBottom: 34, touch: true, spread: true)
        #expect(phone.top == 103 && phone.bottom == 78 && phone.margin == 23)
    }

    /// EPUB and PDF to read, M4B, M4A and MP3 to listen to (plan buch-zu-hoerbuch, phase 7).
    @MainActor @Test func bookTypesAreEbooksAndAudiobooks() {
        #expect(AppModel.bookTypes.map(\.identifier) == [
            "org.idpf.epub-container", "com.adobe.pdf", "com.apple.protected-mpeg-4-audio-b", "public.mpeg-4-audio", "public.mp3",
        ])
        // Every type the picker offers is an ending the import takes.
        for ext in ["epub", "pdf", "m4b", "m4a", "mp3"] {
            let type = UTType(filenameExtension: ext)
            #expect(type.map { t in AppModel.bookTypes.contains { t.conforms(to: $0) } } == true, "\(ext)")
            #expect(AppModel.bookExtensions.contains(ext))
        }
        #expect(AppModel.audiobookExtensions == ["m4b", "m4a", "mp3"])
    }
}
