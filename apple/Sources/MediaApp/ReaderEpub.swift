import Foundation
import SwiftUI
import SymmediaKit
#if canImport(UIKit)
import UIKit
#elseif canImport(AppKit)
import AppKit
#endif
#if !os(tvOS)
import Network
import WebKit
#endif

/// Where an EPUB reader stands; pure, so the rules are testable without a web view.
struct EpubPosition: Equatable {
    var spine: Int
    /// Share of the current document before the screen (page share when paged).
    var within: Double
    /// Characters of the document's text before the first one on screen (D91).
    var offset: Int?

    init(spine: Int, within: Double, offset: Int? = nil) {
        self.spine = spine
        self.within = within
        self.offset = offset
    }

    /// Share of the whole book, one equal slice per document.
    func fraction(of count: Int) -> Double {
        guard count > 0 else { return 0 }
        return min(max((Double(spine) + within) / Double(count), 0), 1)
    }

    /// Share of the whole book by amount of text when every document has a size (D91), else
    /// one equal slice per document.
    func fraction(sizes: [Int?], count: Int) -> Double {
        let known = sizes.compactMap { $0 }
        guard known.count == count, count > 0, spine < count else { return fraction(of: count) }
        let total = Double(known.reduce(0, +))
        guard total > 0 else { return fraction(of: count) }
        let before = Double(known.prefix(spine).reduce(0, +))
        return min(max((before + within * Double(known[spine])) / total, 0), 1)
    }

    /// The document and share in it for a share of the whole book (the scrubber).
    static func locate(fraction: Double, sizes: [Int?], count: Int) -> (spine: Int, within: Double) {
        guard count > 0 else { return (0, 0) }
        let share = min(max(fraction, 0), 1)
        let known = sizes.compactMap { $0 }
        let weights = known.count == count && known.reduce(0, +) > 0 ? known.map(Double.init) : Array(repeating: 1, count: count)
        let total = weights.reduce(0, +)
        var start = 0.0
        for (index, weight) in weights.enumerated() {
            let end = start + weight / total
            if share < end || index == count - 1 {
                return (index, weight > 0 ? min(max((share - start) / (weight / total), 0), 1) : 0)
            }
            start = end
        }
        return (count - 1, 1)
    }

    /// The last contents entry at or above the position: entries of earlier documents, or of
    /// this one whose anchor (`tops`, page index or document offset) is not past the reading
    /// line. `slack` lets a heading just below the top count (scrolling); pages need none.
    static func chapter(toc: [EpubTocItem], spine: Int, tops: [Int: Double], scrollTop: Double, slack: Double = 48) -> Int? {
        var current: Int?
        for (index, entry) in toc.enumerated() {
            guard let s = entry.spine else { continue }
            if s < spine { current = index }
            if s == spine && (tops[index] ?? 0) <= scrollTop + slack { current = index }
        }
        return current
    }
}

#if !os(tvOS)

/// What the reader script reports (reader.js).
struct ReaderMessage: Decodable {
    struct Rect: Decodable {
        var x: Double
        var y: Double
        var w: Double
        var h: Double
        var cg: CGRect { CGRect(x: x, y: y, width: w, height: h) }
    }

    var type: String
    var page: Int?
    var pages: Int?
    var within: Double?
    var offset: Int?
    var position: Double?
    var anchors: [String: Double]?
    var bookmarked: Bool?
    var dir: String?
    var text: String?
    var start: Int?
    var end: Int?
    var rect: Rect?
    var id: String?
}

/// Selected text in a document (EPUB: `spine`; PDF: `page`), in the reader's coordinates.
struct ReaderSelection: Equatable {
    var spine: Int?
    var page: Int?
    var start: Int
    var end: Int
    var text: String
    var rect: CGRect
}

/// An action in the system's selection menu (Markieren, Notiz).
struct ReaderMenuAction {
    var title: String
    var action: @MainActor () -> Void
}

/// Drives the web view: which document is open, how it is laid out, the position, the
/// selection and the highlights painted on it.
@MainActor
@Observable
final class EpubController {
    private(set) var toc: [EpubTocItem] = []
    private(set) var count = 0
    private(set) var spine = 0
    private(set) var chapter: Int?
    private(set) var page = 0
    private(set) var pages = 1
    private(set) var within = 0.0
    private(set) var offset: Int?
    private(set) var bookmarked = false
    /// The page is hidden while a document loads and lays out, so it never flashes unstyled.
    private(set) var isLoading = true
    private(set) var selection: ReaderSelection?
    /// The last page of the last document was turned.
    private(set) var reachedEnd = false

    @ObservationIgnored var onTap: (@MainActor () -> Void)?
    @ObservationIgnored var onAnnotation: (@MainActor (String, CGRect) -> Void)?
    @ObservationIgnored var menu: (@MainActor () -> [ReaderMenuAction])?
    @ObservationIgnored private(set) var paths: [String] = []
    @ObservationIgnored private(set) var sizes: [Int?] = []
    @ObservationIgnored var base: URL?
    @ObservationIgnored let cache = BookResourceCache()
    @ObservationIgnored weak var webView: ReaderWebView?
    @ObservationIgnored private(set) var style = ReaderStyle()
    @ObservationIgnored private(set) var layout = ReaderLayout(margin: 24, top: 48, bottom: 48, columns: 1, touch: false)
    @ObservationIgnored private var pending: Target = .start
    @ObservationIgnored private var annotations: [BookAnnotation] = []
    @ObservationIgnored private var revealTask: Task<Void, Never>?
    @ObservationIgnored private var anchorTops: [Int: Double] = [:]
    @ObservationIgnored private var language: String?

    enum Target: Equatable {
        case start
        case end
        case offset(Int)
        case within(Double, floor: String?)
        case fragment(String)
    }

    static let scheme = "symbook"
    static let world = WKContentWorld.world(name: "symmedia-reader")

    func configure(epub: EpubInfo, base: URL, cacheFolder: URL?) {
        toc = epub.toc
        language = epub.language
        paths = epub.spine.map(\.path)
        sizes = epub.spine.map(\.size)
        count = paths.count
        self.base = base
        cache.folder = cacheFolder
    }

    var position: EpubPosition { EpubPosition(spine: spine, within: within, offset: offset) }

    var fraction: Double { position.fraction(sizes: sizes, count: count) }

    // MARK: Moving

    func go(chapter index: Int) {
        guard let entry = toc[safe: index], let s = entry.spine else { return }
        chapter = index
        go(spine: s, to: entry.fragment.map(Target.fragment) ?? .start)
    }

    /// `floor`: contents entry the position must not be before. The share of a document differs
    /// with the screen size, so on another device the saved share alone can land a little earlier.
    func resume(spine index: Int, offset: Int?, within: Double, floor saved: Int?) {
        let s = min(max(index, 0), max(count - 1, 0))
        if let offset {
            go(spine: s, to: .offset(offset))
        } else {
            let floor = saved.flatMap { toc[safe: $0] }.flatMap { $0.spine == s ? $0.fragment : nil }
            if saved != nil, floor != nil { chapter = saved }
            go(spine: s, to: within > 0 ? .within(within, floor: floor) : .start)
        }
    }

    func go(spine index: Int, to target: Target) {
        guard !paths.isEmpty else { return }
        let s = min(max(index, 0), paths.count - 1)
        reachedEnd = false
        selection = nil
        if s == spine, !isLoading, webView?.url != nil {
            apply(target)
            return
        }
        spine = s
        pending = target
        load()
    }

    /// The scrubber: a share of the whole book.
    func go(fraction: Double) {
        let place = EpubPosition.locate(fraction: fraction, sizes: sizes, count: count)
        go(spine: place.spine, to: .within(place.within, floor: nil))
    }

    func next() { run("window.__symReader && window.__symReader.next()") }
    func previous() { run("window.__symReader && window.__symReader.prev()") }

    func go(annotation: BookAnnotation) {
        guard let s = annotation.locator.spine else { return }
        go(spine: s, to: .offset(annotation.locator.start ?? annotation.locator.offset ?? 0))
    }

    func load() {
        guard let webView, let url = URL(string: "\(Self.scheme)://book/\(paths[safe: spine] ?? "")") else { return }
        isLoading = true
        webView.load(URLRequest(url: url))
        revealTask?.cancel()
        // A document without the script's answer (broken markup) still shows after a moment.
        revealTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            guard let self, !Task.isCancelled, self.isLoading else { return }
            self.isLoading = false
        }
    }

    private func apply(_ target: Target) {
        switch target {
        case .start: run("window.__symReader.goPage(0, false)")
        case .end: run("window.__symReader.goEnd()")
        case let .offset(offset): run("window.__symReader.goOffset(\(offset))")
        case let .within(share, floor):
            var script = "window.__symReader.goWithin(\(share));"
            if let floor { script += " window.__symReader.goFloor(\(Self.quote(floor)));" }
            run(script)
        case let .fragment(fragment): run("window.__symReader.goFragment(\(Self.quote(fragment)))")
        }
    }

    // MARK: Style

    /// Applies a new look; the first sentence on screen stays first.
    func setStyle(_ style: ReaderStyle, layout: ReaderLayout) {
        guard style != self.style || layout != self.layout else { return }
        self.style = style
        self.layout = layout
        webView?.installScript(config: configJSON)
        run("window.__symReader && window.__symReader.configure(\(configJSON))")
        #if os(iOS)
        webView?.scrollView.isScrollEnabled = !style.paged
        webView?.scrollView.bounces = !style.paged
        #endif
    }

    var configJSON: String {
        var config: [String: Any] = [
            "paged": style.paged, "css": style.css(), "margin": layout.margin, "top": layout.top, "bottom": layout.bottom,
            "columns": style.paged ? layout.columns : 1, "animate": !ReaderMotion.reduced, "touch": layout.touch, "keys": true,
        ]
        if let language { config["lang"] = language }
        let data = (try? JSONSerialization.data(withJSONObject: config)) ?? Data("{}".utf8)
        return String(decoding: data, as: UTF8.self)
    }

    // MARK: Highlights

    /// All annotations of the book; the open document's highlights are painted.
    func setAnnotations(_ list: [BookAnnotation]) {
        annotations = list.filter { !$0.deleted }
        guard !isLoading else { return }
        paint()
        sendBookmarks()
    }

    private func paint() {
        let entries: [[String: Any]] = annotations.compactMap { entry in
            guard entry.kind == .highlight, entry.locator.spine == spine, let start = entry.locator.start, let end = entry.locator.end, end > start else { return nil }
            var item: [String: Any] = ["id": entry.id, "start": start, "end": end, "color": (entry.color ?? .yellow).rawValue, "note": entry.hasNote]
            if let quote = entry.quote { item["quote"] = quote }
            return item
        }
        guard let data = try? JSONSerialization.data(withJSONObject: entries) else { return }
        run("window.__symReader.paint(\(String(decoding: data, as: UTF8.self)))")
    }

    private func sendBookmarks() {
        let offsets = annotations.filter { $0.kind == .bookmark && $0.locator.spine == spine }.compactMap { $0.locator.offset }
        run("window.__symReader.setBookmarks(\(offsets))")
    }

    func clearSelection() {
        selection = nil
        run("window.__symReader && window.__symReader.clearSelection()")
    }

    // MARK: Script messages

    func receive(_ text: String) {
        guard let data = text.data(using: .utf8), let message = try? JSONDecoder().decode(ReaderMessage.self, from: data) else { return }
        switch message.type {
        case "ready":
            ready()
        case "state":
            page = message.page ?? page
            pages = max(message.pages ?? pages, 1)
            within = message.within ?? within
            if let o = message.offset { offset = o }
            bookmarked = message.bookmarked ?? false
            var tops: [Int: Double] = [:]
            for (key, value) in message.anchors ?? [:] { if let index = Int(key) { tops[index] = value } }
            anchorTops = tops
            chapter = EpubPosition.chapter(toc: toc, spine: spine, tops: tops, scrollTop: message.position ?? 0, slack: style.paged ? 0 : 48) ?? chapter
        case "edge":
            if message.dir == "next" {
                if spine + 1 < count { go(spine: spine + 1, to: .start) } else { reachedEnd = true }
            } else if spine > 0 {
                go(spine: spine - 1, to: .end)
            }
        case "tap":
            onTap?()
        case "annotation":
            if let id = message.id { onAnnotation?(id, message.rect?.cg ?? .zero) }
        case "selection":
            if let text = message.text, let start = message.start, let end = message.end {
                selection = ReaderSelection(spine: spine, start: start, end: end, text: text, rect: message.rect?.cg ?? .zero)
            } else {
                selection = nil
            }
        default:
            break
        }
    }

    /// The document is laid out: contents anchors, highlights, target, then show it.
    private func ready() {
        let anchors = toc.enumerated().filter { $0.element.spine == spine }.map { "[\($0.offset), \(Self.quote($0.element.fragment ?? ""))]" }
        run("window.__symReader.setAnchors([\(anchors.joined(separator: ","))])")
        isLoading = false
        paint()
        apply(pending)
        pending = .start
        sendBookmarks()
        revealTask?.cancel()
        if let base, let next = paths[safe: spine + 1] { cache.prefetch(path: next, base: base) }
    }

    /// Follows a link inside the book to its document and anchor.
    func follow(_ url: URL) {
        let path = String(url.path.dropFirst()).removingPercentEncoding ?? String(url.path.dropFirst())
        guard let index = paths.firstIndex(where: { $0 == path || $0.removingPercentEncoding == path }) else { return }
        go(spine: index, to: url.fragment.map(Target.fragment) ?? .start)
    }

    private func run(_ script: String) {
        webView?.evaluateJavaScript(script, in: nil, in: Self.world, completionHandler: nil)
    }

    static func quote(_ text: String) -> String {
        let data = (try? JSONSerialization.data(withJSONObject: [text])) ?? Data("[\"\"]".utf8)
        return String(String(decoding: data, as: UTF8.self).dropFirst().dropLast())
    }

    /// The reader script with the start configuration, run at the end of each document.
    static let runtime: String = {
        guard let url = Bundle.module.url(forResource: "reader", withExtension: "js"), let source = try? String(contentsOf: url, encoding: .utf8) else { return "" }
        return source
    }()
}

enum ReaderMotion {
    @MainActor static var reduced: Bool {
        #if os(macOS)
        NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        #else
        UIAccessibility.isReduceMotionEnabled
        #endif
    }
}

// MARK: - Resources

/// Documents and images of the open book: in memory for this session, on the device's cache
/// for the next one (removed with the sign-out like downloads, D87), the next document fetched
/// ahead so turning into it is instant.
@MainActor
final class BookResourceCache {
    var folder: URL?
    private var memory: [String: Data] = [:]
    private var order: [String] = []
    private var running: [String: Task<Data, Error>] = [:]

    /// Folder of one book under the app's cache (`AppModel.bookCache`), per server.
    static func folder(root: URL, server: String?, fileId: Int) -> URL? {
        guard let server else { return nil }
        let safe = server.unicodeScalars.map { CharacterSet.alphanumerics.contains($0) ? String($0) : "-" }.joined()
        return root.appending(path: "\(safe)/\(fileId)", directoryHint: .isDirectory)
    }

    func data(path: String, base: URL) async throws -> Data {
        if let hit = memory[path] { return hit }
        if let task = running[path] { return try await task.value }
        let disk = diskURL(path)
        let remote = try Self.remoteURL(path: path, base: base)
        let task = Task.detached(priority: .userInitiated) { () throws -> Data in
            if let disk, let data = try? Data(contentsOf: disk) { return data }
            let (data, response) = try await URLSession.shared.data(from: remote)
            if let http = response as? HTTPURLResponse, http.statusCode != 200 { throw URLError(.fileDoesNotExist) }
            if !remote.isFileURL, let disk {
                try? FileManager.default.createDirectory(at: disk.deletingLastPathComponent(), withIntermediateDirectories: true)
                try? data.write(to: disk, options: .atomic)
            }
            return data
        }
        running[path] = task
        defer { running[path] = nil }
        let data = try await task.value
        remember(path, data)
        return data
    }

    func prefetch(path: String, base: URL) {
        guard memory[path] == nil, running[path] == nil else { return }
        Task { _ = try? await data(path: path, base: base) }
    }

    private func remember(_ path: String, _ data: Data) {
        memory[path] = data
        order.removeAll { $0 == path }
        order.append(path)
        while order.count > 48 { memory[order.removeFirst()] = nil }
    }

    private func diskURL(_ path: String) -> URL? {
        guard let folder else { return nil }
        let name = path.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? path
        return folder.appending(path: name)
    }

    /// The file in the book an address `symbook://book/<path>` means; `nil` when it leads out of
    /// the book. WebKit resolves `../` itself, so one that is left came in as `..%2F`.
    static func entry(_ url: URL) -> String? {
        ZipArchive.safePath(String(url.path.dropFirst()))
    }

    static func remoteURL(path: String, base: URL) throws -> URL {
        guard let encoded = path.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed), let url = URL(string: encoded, relativeTo: base) else {
            throw URLError(.badURL)
        }
        return url
    }

    /// The content type a document is served with. EPUB documents are XHTML even when named
    /// `.html`; read as HTML, `<div class="x"/>` stays open and swallows the rest of the chapter.
    /// Only a document that parses as XML goes out as XHTML, so a sloppy book still shows.
    nonisolated static func contentType(_ path: String, data: Data) -> String {
        let plain = mime(path)
        guard plain == "text/html" || plain == "application/xhtml+xml" else { return plain }
        let head = String(decoding: data.prefix(2048), as: UTF8.self)
        guard head.contains("http://www.w3.org/1999/xhtml") else { return "text/html" }
        return XMLParser(data: data).parse() ? "application/xhtml+xml" : "text/html"
    }

    nonisolated static func mime(_ path: String) -> String {
        switch (path as NSString).pathExtension.lowercased() {
        case "xhtml", "xht": "application/xhtml+xml"
        case "html", "htm": "text/html"
        case "css": "text/css"
        case "jpg", "jpeg": "image/jpeg"
        case "png": "image/png"
        case "gif": "image/gif"
        case "svg": "image/svg+xml"
        case "webp": "image/webp"
        case "ttf": "font/ttf"
        case "otf": "font/otf"
        case "woff": "font/woff"
        case "woff2": "font/woff2"
        case "xml", "ncx", "opf": "application/xml"
        default: "application/octet-stream"
        }
    }
}

/// Serves `symbook://book/<path>` from the cache, the server (book token in `base`) or the
/// unpacked download. Answers carry no server headers, and the web view runs no page script
/// (`allowsContentJavaScript = false`), so only the app's own script in its world runs.
@MainActor
final class EpubSchemeHandler: NSObject, WKURLSchemeHandler {
    /// A book shows what is in it and loads nothing else, or its publisher would learn when and
    /// where somebody reads; the same rule as the server's `EPUB_CSP` for the web reader.
    static let policy = "default-src \(EpubController.scheme): data:; script-src 'none'; object-src 'none'; frame-src 'none'; style-src \(EpubController.scheme): data: 'unsafe-inline'"

    weak var controller: EpubController?
    private var tasks: [ObjectIdentifier: Task<Void, Never>] = [:]

    init(controller: EpubController) {
        self.controller = controller
    }

    func webView(_ webView: WKWebView, start task: any WKURLSchemeTask) {
        guard let url = task.request.url, let path = BookResourceCache.entry(url), let controller, let base = controller.base else {
            task.didFailWithError(URLError(.badURL))
            return
        }
        let key = ObjectIdentifier(task)
        tasks[key] = Task { [weak self] in
            let result: Result<Data, Error>
            do { result = .success(try await controller.cache.data(path: path, base: base)) } catch { result = .failure(error) }
            // A stopped task must not hear from us again.
            guard let self, self.tasks.removeValue(forKey: key) != nil else { return }
            switch result {
            case let .failure(error):
                task.didFailWithError(error)
            case let .success(data):
                let headers = ["Content-Type": BookResourceCache.contentType(path, data: data), "Content-Security-Policy": Self.policy]
                task.didReceive(HTTPURLResponse(url: url, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: headers)!)
                task.didReceive(data)
                task.didFinish()
            }
        }
    }

    func webView(_ webView: WKWebView, stop task: any WKURLSchemeTask) {
        tasks.removeValue(forKey: ObjectIdentifier(task))?.cancel()
    }
}

/// Messages from the reader script; weak, so the web view does not keep the controller alive.
final class ReaderBridge: NSObject, WKScriptMessageHandler, WKNavigationDelegate {
    weak var controller: EpubController?

    init(controller: EpubController) {
        self.controller = controller
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard let text = message.body as? String else { return }
        MainActor.assumeIsolated { controller?.receive(text) }
    }

    /// Links inside the book move the reader; links to the web open nowhere.
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url, url.scheme == EpubController.scheme else {
            decisionHandler(.cancel)
            return
        }
        if action.navigationType == .linkActivated {
            decisionHandler(.cancel)
            MainActor.assumeIsolated { controller?.follow(url) }
        } else {
            decisionHandler(.allow)
        }
    }
}

/// The web view of the reader, with the reader's entries in the system's selection menu.
final class ReaderWebView: WKWebView {
    var menuActions: (@MainActor () -> [ReaderMenuAction])?

    func installScript(config: String) {
        let controller = configuration.userContentController
        controller.removeAllUserScripts()
        let source = EpubController.runtime + "\nwindow.__symReader.configure(\(config));\nwindow.__symReader.ready();"
        controller.addUserScript(WKUserScript(source: source, injectionTime: .atDocumentEnd, forMainFrameOnly: true, in: EpubController.world))
    }

    #if os(iOS)
    override func buildMenu(with builder: any UIMenuBuilder) {
        super.buildMenu(with: builder)
        let actions = MainActor.assumeIsolated { menuActions?() ?? [] }
        guard !actions.isEmpty else { return }
        let items = actions.map { entry in UIAction(title: entry.title) { _ in MainActor.assumeIsolated { entry.action() } } }
        builder.insertChild(UIMenu(title: "", options: .displayInline, children: items), atStartOfMenu: .root)
    }
    #else
    override func willOpenMenu(_ menu: NSMenu, with event: NSEvent) {
        super.willOpenMenu(menu, with: event)
        let actions = menuActions?() ?? []
        guard !actions.isEmpty else { return }
        menu.insertItem(.separator(), at: 0)
        for entry in actions.reversed() { menu.insertItem(ClosureMenuItem(title: entry.title, action: entry.action), at: 0) }
    }
    #endif
}

#if os(macOS)
/// A menu item that runs a closure.
@MainActor
final class ClosureMenuItem: NSMenuItem {
    private let run: @MainActor () -> Void

    init(title: String, action: @escaping @MainActor () -> Void) {
        run = action
        super.init(title: title, action: #selector(fire), keyEquivalent: "")
        target = self
    }

    required init(coder: NSCoder) { fatalError("not used") }

    @objc private func fire() { run() }
}
#endif

@MainActor
func makeReaderWebView(controller: EpubController, bridge: ReaderBridge) -> ReaderWebView {
    let configuration = WKWebViewConfiguration()
    configuration.setURLSchemeHandler(EpubSchemeHandler(controller: controller), forURLScheme: EpubController.scheme)
    configuration.defaultWebpagePreferences.allowsContentJavaScript = false
    configuration.websiteDataStore = .nonPersistent()
    // A book needs no network, everything comes from the scheme handler. Its policy stops
    // requests, but `<link rel="preconnect">` still dials; a proxy that is not there ends that.
    configuration.websiteDataStore.proxyConfigurations = [ProxyConfiguration(httpCONNECTProxy: .hostPort(host: "127.0.0.1", port: 9))]
    configuration.userContentController.add(bridge, contentWorld: EpubController.world, name: "reader")
    #if os(iOS)
    configuration.dataDetectorTypes = []
    #endif
    let view = ReaderWebView(frame: .zero, configuration: configuration)
    view.navigationDelegate = bridge
    view.menuActions = { [weak controller] in controller?.menu?() ?? [] }
    view.installScript(config: controller.configJSON)
    #if os(iOS)
    view.isOpaque = false
    view.backgroundColor = .clear
    view.scrollView.backgroundColor = .clear
    view.scrollView.contentInsetAdjustmentBehavior = .never
    view.scrollView.isScrollEnabled = !controller.style.paged
    view.scrollView.bounces = !controller.style.paged
    #else
    view.underPageBackgroundColor = .clear
    view.setValue(false, forKey: "drawsBackground")
    #endif
    controller.webView = view
    controller.load()
    return view
}

#if os(macOS)
struct EpubWebView: NSViewRepresentable {
    let controller: EpubController
    func makeCoordinator() -> ReaderBridge { ReaderBridge(controller: controller) }
    func makeNSView(context: Context) -> ReaderWebView { makeReaderWebView(controller: controller, bridge: context.coordinator) }
    func updateNSView(_ view: ReaderWebView, context: Context) {}
}
#else
struct EpubWebView: UIViewRepresentable {
    let controller: EpubController
    func makeCoordinator() -> ReaderBridge { ReaderBridge(controller: controller) }
    func makeUIView(context: Context) -> ReaderWebView { makeReaderWebView(controller: controller, bridge: context.coordinator) }
    func updateUIView(_ view: ReaderWebView, context: Context) {}
}
#endif
#endif
