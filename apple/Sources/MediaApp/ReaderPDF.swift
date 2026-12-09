#if !os(tvOS)
import PDFKit
import SwiftUI
import SymmediaKit

/// One entry of a PDF's own contents (its outline).
struct PDFContentsEntry: Identifiable, Hashable {
    var id: Int
    var title: String
    var page: Int
    var level: Int
}

/// Drives the PDF view: page, selection and the highlights drawn as PDF annotations (in memory
/// only; the file on the server stays as it is).
@MainActor
@Observable
final class PDFReaderController {
    private(set) var page = 0
    private(set) var pageCount = 0
    private(set) var selection: ReaderSelection?
    private(set) var contents: [PDFContentsEntry] = []

    @ObservationIgnored var onTap: (@MainActor () -> Void)?
    @ObservationIgnored var onAnnotation: (@MainActor (String, CGRect) -> Void)?
    @ObservationIgnored var menu: (@MainActor () -> [ReaderMenuAction])?
    @ObservationIgnored weak var view: ReaderPDFView?
    @ObservationIgnored private(set) var document: PDFDocument?
    @ObservationIgnored private var drawn: [String: [PDFAnnotation]] = [:]
    @ObservationIgnored private var annotations: [BookAnnotation] = []
    @ObservationIgnored private var observers: [NSObjectProtocol] = []
    @ObservationIgnored private(set) var paged = true

    static let prefix = "symmedia:"

    func configure(document: PDFDocument, page start: Int) {
        self.document = document
        pageCount = document.pageCount
        page = min(max(start, 0), max(document.pageCount - 1, 0))
        contents = Self.outline(document)
    }

    var fraction: Double { pageCount > 0 ? Double(page + 1) / Double(pageCount) : 0 }

    /// The last outline entry at or before the current page.
    var chapterTitle: String? { contents.last { $0.page <= page }?.title }

    func go(page index: Int) {
        guard let document, let target = document.page(at: min(max(index, 0), max(document.pageCount - 1, 0))) else { return }
        view?.go(to: target)
    }

    func next() { view?.canGoToNextPage == true ? view?.goToNextPage(nil) : () }
    func previous() { view?.canGoToPreviousPage == true ? view?.goToPreviousPage(nil) : () }

    func setPaged(_ value: Bool) {
        paged = value
        guard let view else { return }
        Self.applyMode(view, paged: value)
    }

    static func applyMode(_ view: PDFView, paged: Bool) {
        let current = view.currentPage
        #if os(iOS)
        view.usePageViewController(paged, withViewOptions: nil)
        view.displayDirection = paged ? .horizontal : .vertical
        view.displayMode = paged ? .singlePage : .singlePageContinuous
        #else
        view.displayMode = paged ? .singlePage : .singlePageContinuous
        #endif
        view.autoScales = true
        if let current { view.go(to: current) }
    }

    func make() -> ReaderPDFView {
        let view = ReaderPDFView()
        view.controller = self
        view.document = document
        view.autoScales = true
        #if os(iOS)
        view.backgroundColor = .clear
        view.pageShadowsEnabled = true
        #endif
        Self.applyMode(view, paged: paged)
        if let target = document?.page(at: page) { view.go(to: target) }
        self.view = view
        observers = [
            NotificationCenter.default.addObserver(forName: .PDFViewPageChanged, object: view, queue: .main) { [weak self, weak view] _ in
                MainActor.assumeIsolated {
                    guard let view, let current = view.currentPage, let index = view.document?.index(for: current) else { return }
                    self?.page = index
                }
            },
            NotificationCenter.default.addObserver(forName: .PDFViewSelectionChanged, object: view, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.selectionChanged() }
            },
        ]
        redraw()
        return view
    }

    private func selectionChanged() {
        guard let view, let current = view.currentSelection, let first = current.pages.first, let document = view.document,
              let text = current.string, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            selection = nil
            return
        }
        let range = current.range(at: 0, on: first)
        guard range.location != NSNotFound, range.length > 0 else {
            selection = nil
            return
        }
        let bounds = view.convert(current.bounds(for: first), from: first)
        selection = ReaderSelection(spine: nil, page: document.index(for: first), start: range.location, end: range.location + range.length,
                                    text: String(text.prefix(4000)), rect: bounds)
    }

    func clearSelection() {
        view?.clearSelection()
        selection = nil
    }

    // MARK: Highlights

    func setAnnotations(_ list: [BookAnnotation]) {
        annotations = list.filter { !$0.deleted && $0.kind == .highlight }
        redraw()
    }

    private func redraw() {
        guard let document else { return }
        for (_, marks) in drawn { for mark in marks { mark.page?.removeAnnotation(mark) } }
        drawn = [:]
        for entry in annotations {
            guard let index = entry.locator.page, let start = entry.locator.start, let end = entry.locator.end, end > start,
                  let page = document.page(at: index), let found = page.selection(for: NSRange(location: start, length: end - start)) else { continue }
            let color = entry.color ?? .yellow
            var marks: [PDFAnnotation] = []
            for line in found.selectionsByLine() {
                let mark = PDFAnnotation(bounds: line.bounds(for: page), forType: .highlight, withProperties: nil)
                mark.color = Self.platformColor(color)
                mark.setValue(Self.prefix + entry.id, forAnnotationKey: .name)
                if entry.hasNote { mark.contents = entry.note }
                page.addAnnotation(mark)
                marks.append(mark)
            }
            drawn[entry.id] = marks
        }
    }

    static func platformColor(_ color: HighlightColor) -> PlatformColor {
        PlatformColor(red: color.rgb.0, green: color.rgb.1, blue: color.rgb.2, alpha: 0.45)
    }

    /// The annotation of ours under a point of the view, if any.
    func annotation(at point: CGPoint) -> (String, CGRect)? {
        guard let view, let page = view.page(for: point, nearest: false) else { return nil }
        let inPage = view.convert(point, to: page)
        guard let mark = page.annotation(at: inPage), let name = mark.value(forAnnotationKey: .name) as? String, name.hasPrefix(Self.prefix) else { return nil }
        return (String(name.dropFirst(Self.prefix.count)), view.convert(mark.bounds, from: page))
    }

    /// Outline titles without control characters: PDF tools pad labels with NUL and the like.
    nonisolated static func cleanTitle(_ title: String) -> String {
        String(String.UnicodeScalarView(title.unicodeScalars.map { $0.properties.generalCategory == .control ? " " : $0 }))
            .split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }

    static func outline(_ document: PDFDocument) -> [PDFContentsEntry] {
        var list: [PDFContentsEntry] = []
        func walk(_ item: PDFOutline, level: Int) {
            for index in 0..<item.numberOfChildren {
                guard let child = item.child(at: index) else { continue }
                let label = Self.cleanTitle(child.label ?? "")
                if !label.isEmpty, let page = child.destination?.page {
                    list.append(PDFContentsEntry(id: list.count, title: label, page: document.index(for: page), level: level))
                }
                // The contents sheet folds deep sections, so the whole outline can come.
                if level < 8 { walk(child, level: level + 1) }
            }
        }
        if let root = document.outlineRoot { walk(root, level: 0) }
        return list
    }
}

#if os(macOS)
typealias PlatformColor = NSColor
#else
typealias PlatformColor = UIColor
#endif

/// The PDF view with the reader's entries in the selection menu, taps on highlights and a
/// tap in the middle for the controls.
final class ReaderPDFView: PDFView {
    weak var controller: PDFReaderController?

    #if os(iOS)
    private lazy var tap: UITapGestureRecognizer = {
        let recognizer = UITapGestureRecognizer(target: self, action: #selector(tapped(_:)))
        recognizer.cancelsTouchesInView = false
        return recognizer
    }()

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil, !(gestureRecognizers ?? []).contains(tap) { addGestureRecognizer(tap) }
    }

    @objc private func tapped(_ recognizer: UITapGestureRecognizer) {
        let point = recognizer.location(in: self)
        guard let controller else { return }
        if let (id, rect) = controller.annotation(at: point) {
            controller.onAnnotation?(id, rect)
            return
        }
        guard currentSelection == nil || currentSelection?.string?.isEmpty != false else { return }
        // As in the EPUB reader and Apple Books: the outer edges turn, the middle shows the controls.
        switch ReaderTapZone(x: point.x, width: bounds.width, paged: controller.paged) {
        case .previous: controller.previous()
        case .next: controller.next()
        case .controls: controller.onTap?()
        }
    }

    override func buildMenu(with builder: any UIMenuBuilder) {
        super.buildMenu(with: builder)
        let actions = controller?.menu?() ?? []
        guard !actions.isEmpty else { return }
        let items = actions.map { entry in UIAction(title: entry.title) { _ in MainActor.assumeIsolated { entry.action() } } }
        builder.insertChild(UIMenu(title: "", options: .displayInline, children: items), atStartOfMenu: .root)
    }
    #else
    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        if event.clickCount == 1, let controller, let (id, rect) = controller.annotation(at: point) {
            controller.onAnnotation?(id, rect)
            return
        }
        super.mouseDown(with: event)
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        let menu = super.menu(for: event) ?? NSMenu()
        let actions = controller?.menu?() ?? []
        guard !actions.isEmpty else { return menu }
        menu.insertItem(.separator(), at: 0)
        for entry in actions.reversed() { menu.insertItem(ClosureMenuItem(title: entry.title, action: entry.action), at: 0) }
        return menu
    }
    #endif
}

#if os(macOS)
struct PDFKitView: NSViewRepresentable {
    let controller: PDFReaderController
    func makeNSView(context: Context) -> ReaderPDFView { controller.make() }
    func updateNSView(_ view: ReaderPDFView, context: Context) {}
}
#else
struct PDFKitView: UIViewRepresentable {
    let controller: PDFReaderController
    func makeUIView(context: Context) -> ReaderPDFView { controller.make() }
    func updateUIView(_ view: ReaderPDFView, context: Context) {}
}
#endif
#endif
