import XCTest

/// Sets up and reads back what a UI test needs on the test server named by `SIGNIN_*`
/// (`tests/apple/server.py`, for some tests behind `tests/apple/proxy.py`).
@MainActor
struct TestServer {
    let base: URL
    private var token = ""

    /// Skips the test without `TEST_RUNNER_SIGNIN_BASE`, `_NAME` and `_PASSWORD`.
    static func signedIn() async throws -> TestServer {
        let env = ProcessInfo.processInfo.environment
        guard let base = env["SIGNIN_BASE"].flatMap(URL.init(string:)), let name = env["SIGNIN_NAME"],
              let password = env["SIGNIN_PASSWORD"] else { throw XCTSkip("no SIGNIN_* environment") }
        var server = TestServer(base: base)
        let answer = try await server.call("POST", "/api/v1/auth/pair", [
            "device_name": "UI test", "platform": "ios", "name": name, "password": password,
        ])
        server.token = try XCTUnwrap(answer["token"] as? String, "\(answer)")
        return server
    }

    @discardableResult
    func call(_ method: String, _ path: String, _ body: [String: Any]? = nil) async throws -> [String: Any] {
        var request = URLRequest(url: try XCTUnwrap(URL(string: path, relativeTo: base)))
        request.httpMethod = method
        request.timeoutInterval = 60
        if !token.isEmpty { request.setValue("Bearer \(token)", forHTTPHeaderField: "authorization") }
        if let body {
            request.setValue("application/json", forHTTPHeaderField: "content-type")
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
        }
        let (data, response) = try await URLSession.shared.data(for: request)
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        XCTAssertLessThan(status, 300, "\(method) \(path): \(String(decoding: data, as: UTF8.self))")
        return data.isEmpty ? [:] : (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    /// The id of the library title of this name.
    func title(_ name: String) async throws -> Int {
        let titles = try await call("GET", "/api/v1/titles")["titles"] as? [[String: Any]] ?? []
        return try XCTUnwrap(titles.first { $0["name"] as? String == name }?["id"] as? Int, "no title \(name)")
    }

    /// Puts exactly these titles on the watchlist, whatever earlier tests left there.
    func watchlist(only names: [String]) async throws {
        let items = try await call("GET", "/api/v1/watchlist")["items"] as? [[String: Any]] ?? []
        for id in items.compactMap({ $0["title_id"] as? Int }) {
            try await call("DELETE", "/api/v1/watchlist/\(id)")
        }
        for name in names {
            let id = try await title(name)
            try await call("PUT", "/api/v1/watchlist/\(id)")
        }
    }

    /// Empties "Continue", so that Home shows the same rows in every run.
    func forgetPlaces() async throws {
        let items = try await call("GET", "/api/v1/continue")["items"] as? [[String: Any]] ?? []
        for file in items.compactMap({ $0["file_id"] as? Int }) {
            try await call("DELETE", "/api/v1/continue/\(file)")
        }
    }

    /// Marks a title that is not in the library as seen elsewhere, once, with these stars.
    /// Returns the server's id of it.
    @discardableResult
    func seenElsewhere(wikidataId: String, stars: Double) async throws -> Int {
        let body: [String: Any] = ["kind": "movie", "wikidata_id": wikidataId]
        let marked = try await call("POST", "/api/v1/history/manual", body)
        let id = try XCTUnwrap(marked["title_id"] as? Int)
        try await call("DELETE", "/api/v1/history/manual/\(id)")
        try await call("POST", "/api/v1/history/manual", body)
        try await call("PUT", "/api/v1/titles/\(id)/stars", ["stars": stars])
        return id
    }

    /// The Wikidata id of the discover hit of this name.
    func discovered(_ name: String) async throws -> String {
        var query = URLComponents()
        query.queryItems = [URLQueryItem(name: "q", value: name)]
        let hits = try await call("GET", "/api/v1/discover?\(query.percentEncodedQuery ?? "")")["results"] as? [[String: Any]] ?? []
        return try XCTUnwrap(hits.first { $0["name"] as? String == name }?["wikidata_id"] as? String, "\(hits)")
    }

    /// How many views the history names for a title.
    func views(of id: Int) async throws -> Int {
        let items = try await call("GET", "/api/v1/history")["items"] as? [[String: Any]] ?? []
        return items.first { $0["title_id"] as? Int == id }?["views"] as? Int ?? 0
    }

    /// Switches the test proxy and reads its counters. Skips without the proxy.
    @discardableResult
    func proxy(_ query: String = "") async throws -> [String: Int] {
        let url = try XCTUnwrap(URL(string: "/__proxy?\(query)", relativeTo: base))
        let (data, response) = try await URLSession.shared.data(from: url)
        guard (response as? HTTPURLResponse)?.statusCode == 200,
              let counters = try? JSONDecoder().decode([String: Int].self, from: data) else {
            throw XCTSkip("no test proxy in front of the server")
        }
        return counters
    }
}

extension XCUIScreenshot {
    /// The share of clearly coloured pixels. The covers of the test library are flat colours
    /// (`make_library.py --posters`), the placeholders grey, so it tells whether they are there.
    var colourShare: Double {
        guard let image = image.cgImage else { return 0 }
        let side = 200
        var pixels = [UInt8](repeating: 0, count: side * side * 4)
        pixels.withUnsafeMutableBytes { buffer in
            let context = CGContext(data: buffer.baseAddress, width: side, height: side, bitsPerComponent: 8,
                                    bytesPerRow: side * 4, space: CGColorSpaceCreateDeviceRGB(),
                                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
            context?.draw(image, in: CGRect(x: 0, y: 0, width: side, height: side))
        }
        let coloured = stride(from: 0, to: pixels.count, by: 4).count { start in
            let rgb = pixels[start..<start + 3]
            return Int(rgb.max() ?? 0) - Int(rgb.min() ?? 0) > 60
        }
        return Double(coloured) / Double(side * side)
    }
}
