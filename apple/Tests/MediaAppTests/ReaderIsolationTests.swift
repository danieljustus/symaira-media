#if os(macOS)
import Foundation
import Network
import Testing
import WebKit
@testable import MediaApp
@testable import SymmediaKit

/// Answers on the loopback interface with a small picture and keeps the paths. With `documents`
/// it knows only those and `pictures`, like the server of a book.
private final class PictureServer: @unchecked Sendable {
    /// One black pixel.
    static let png = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGNgAAAAAgABSK+kcQAAAABJRU5ErkJggg==")!

    private let listener: NWListener
    private let lock = NSLock()
    private var seen: [String] = []
    private let documents: [String: String]
    private let pictures: [String]

    var paths: [String] { lock.withLock { seen } }
    var host: String { "127.0.0.1:\(listener.port?.rawValue ?? 0)" }

    init(documents: [String: String] = [:], pictures: [String] = []) async throws {
        self.documents = documents
        self.pictures = pictures
        listener = try NWListener(using: .tcp, on: .any)
        listener.newConnectionHandler = { [weak self] connection in
            connection.start(queue: .global())
            self?.answer(connection)
        }
        try await withCheckedThrowingContinuation { (ready: CheckedContinuation<Void, Error>) in
            listener.stateUpdateHandler = { [listener] state in
                switch state {
                case .ready: ready.resume()
                case let .failed(error): ready.resume(throwing: error)
                default: return
                }
                listener.stateUpdateHandler = nil
            }
            listener.start(queue: .global())
        }
    }

    deinit { listener.cancel() }

    private func answer(_ connection: NWConnection) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, _, _ in
            guard let self, let line = data.flatMap({ String(decoding: $0, as: UTF8.self).components(separatedBy: "\r\n").first }) else { return }
            let path = line.split(separator: " ").dropFirst().first.map(String.init) ?? ""
            lock.withLock { seen.append(path) }
            let known = documents.isEmpty || documents[path] != nil || pictures.contains(path)
            let body = documents[path].map { Data($0.utf8) } ?? Self.png
            let type = documents[path] == nil ? "image/png" : "application/xhtml+xml"
            var reply = Data("HTTP/1.1 \(known ? "200 OK" : "404 Not Found")\r\nContent-Type: \(type)\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n".utf8)
            reply.append(body)
            connection.send(content: reply, completion: .contentProcessed { _ in connection.cancel() })
        }
    }
}

/// A book is a file from somewhere: the reader shows what is in it and asks nobody else, like
/// the web reader behind the server's content policy.
@MainActor
@Suite(.serialized)
struct ReaderIsolationTests {
    private static func page(_ body: String, head: String = "") -> String {
        """
        <?xml version="1.0" encoding="utf-8"?>
        <html xmlns="http://www.w3.org/1999/xhtml"><head><title>T</title>\(head)</head><body><p>Text</p>\(body)</body></html>
        """
    }

    /// Opens `OEBPS/a.xhtml` in the real reader and waits until everything it asked for is
    /// through; returns the width of each picture by its id (0: not shown) and the values of the
    /// style properties `--sheet` and `--inline` (0: not applied).
    private func open(base: URL) async throws -> [String: Int] {
        let controller = EpubController()
        controller.configure(
            epub: EpubInfo(spine: [EpubSpineItem(path: "OEBPS/a.xhtml", url: "OEBPS/a.xhtml", size: 10)], toc: [], language: nil), base: base, cacheFolder: nil
        )
        let bridge = ReaderBridge(controller: controller)
        let view = makeReaderWebView(controller: controller, bridge: bridge)
        view.frame = CGRect(x: 0, y: 0, width: 600, height: 800)
        let script = """
        JSON.stringify(document.readyState !== 'complete' || location.protocol !== 'symbook:' ? null
          : Object.fromEntries([...document.images].map(i => [i.id, i.naturalWidth]).concat(['sheet', 'inline'].map(n =>
              [n, Number(getComputedStyle(document.documentElement).getPropertyValue('--' + n))]))))
        """
        for _ in 0..<200 {
            try await Task.sleep(for: .milliseconds(50))
            guard let text = try? await view.evaluateJavaScript(script, contentWorld: EpubController.world) as? String,
                  let sizes = try? JSONDecoder().decode([String: Int]?.self, from: Data(text.utf8)) else { continue }
            // Late requests would still arrive now.
            try await Task.sleep(for: .milliseconds(300))
            return sizes
        }
        Issue.record("the document did not load")
        return [:]
    }

    @Test func aBookFromTheServerReachesNothingElse() async throws {
        let elsewhere = try await PictureServer()
        let folder = "/api/v1/book/tok/epub/"
        let server = try await PictureServer(documents: [folder + "OEBPS/a.xhtml": Self.page("""
        <img id="own" src="own.png"/>
        <img id="spaced" src="my%20cover.png"/>
        <img id="data" src="data:image/png;base64,\(PictureServer.png.base64EncodedString())"/>
        <img id="direct" src="http://\(elsewhere.host)/direct.png"/>
        <img id="address" src="symbook://book/http:%2F%2F\(elsewhere.host)%2Faddress.png"/>
        <img id="host" src="symbook://book/%2F%2F\(elsewhere.host)%2Fhost.png"/>
        <img id="up" src="symbook://book/..%2F..%2F..%2Fprofiles"/>
        <div style="background-image: url(http://\(elsewhere.host)/inline.png); width: 9px; height: 9px"></div>
        <p class="f">Font</p>
        <video autoplay="autoplay" muted="muted" src="http://\(elsewhere.host)/film.mp4"></video>
        <iframe src="http://\(elsewhere.host)/frame.html"></iframe>
        <object data="http://\(elsewhere.host)/object.svg"></object>
        <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="9" height="9">
          <image xlink:href="http://\(elsewhere.host)/drawing.png" width="9" height="9"/>
        </svg>
        """, head: """
        <link rel="stylesheet" href="own.css"/>
        <link rel="preload" as="image" href="http://\(elsewhere.host)/preload.png"/>
        <link rel="stylesheet" href="http://\(elsewhere.host)/sheet.css"/>
        <style>
          @import url(http://\(elsewhere.host)/import.css);
          @font-face { font-family: f; src: url(http://\(elsewhere.host)/font.woff2); }
          .f { font-family: f; }
          :root { --inline: 3; }
        </style>
        """), folder + "OEBPS/own.css": ":root { --sheet: 7; }"], pictures: [folder + "OEBPS/own.png", folder + "OEBPS/my%20cover.png"])
        let sizes = try await open(base: URL(string: "http://\(server.host)\(folder)")!)
        #expect(elsewhere.paths == [])
        #expect(server.paths.allSatisfy { $0.hasPrefix(folder) }, "\(server.paths)")
        #expect(sizes == ["own": 1, "spaced": 1, "data": 1, "sheet": 7, "inline": 3, "direct": 0, "address": 0, "host": 0, "up": 0])
    }

    /// `<link rel="preconnect">` dials past the content policy, so the page has no way out at all.
    /// Not visible here: addresses of this Mac never go through a proxy.
    @Test func theReaderHasNoNetwork() {
        let controller = EpubController()
        let view = makeReaderWebView(controller: controller, bridge: ReaderBridge(controller: controller))
        #expect(view.configuration.websiteDataStore.proxyConfigurations.count == 1)
    }

    @Test func aDownloadedBookStaysInItsFolder() async throws {
        let elsewhere = try await PictureServer()
        let root = FileManager.default.temporaryDirectory.appending(path: "reader-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let book = root.appending(path: "epub/OEBPS", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: book, withIntermediateDirectories: true)
        try PictureServer.png.write(to: root.appending(path: "outside.png"))
        try PictureServer.png.write(to: book.appending(path: "own.png"))
        try Data(Self.page("""
        <img id="own" src="own.png"/>
        <img id="outside" src="symbook://book/..%2Foutside.png"/>
        <img id="host" src="symbook://book/%2F%2F\(elsewhere.host)%2Fhost.png"/>
        """).utf8).write(to: book.appending(path: "a.xhtml"))
        let sizes = try await open(base: root.appending(path: "epub", directoryHint: .isDirectory))
        #expect(elsewhere.paths == [])
        #expect(sizes == ["own": 1, "outside": 0, "host": 0, "sheet": 0, "inline": 0])
    }
}
#endif
