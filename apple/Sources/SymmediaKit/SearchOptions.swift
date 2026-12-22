import Foundation

/// Sort order and filters of a search (#61): the same the web offers. The server applies them to
/// every hit; the library knows the orders and years, "Also New" all of it.
public struct SearchOptions: Equatable, Hashable, Sendable {
    public enum Sort: String, CaseIterable, Sendable {
        case relevance, popularity, added, newest, oldest, name
    }

    public enum BookMatch: String, CaseIterable, Sendable {
        case any, title, author
    }

    /// Where the search looks; "Also New" shows the library on top (D66).
    public enum Scope: Sendable {
        case library, alsoNew
    }

    public var sort: Sort = .relevance
    /// Both inclusive; titles without a known year are left out.
    public var yearFrom: Int?
    public var yearTo: Int?
    /// Original language, ISO 639-1. "Also New" only.
    public var language: String?
    /// Neither in the library nor requested. "Also New" only.
    public var onlyNew = false
    /// Books in "Also New" only.
    public var match: BookMatch = .any

    public init() {}

    /// The orders a scope has: only the server's own titles know when they were added, only the
    /// open sources how well known a title is.
    public static func sorts(for scope: Scope) -> [Sort] {
        switch scope {
        case .library: [.relevance, .added, .newest, .oldest, .name]
        case .alsoNew: [.relevance, .popularity, .newest, .oldest, .name]
        }
    }

    /// Filters that hide hits; a sort order alone hides nothing.
    public var filters: Bool {
        yearFrom != nil || yearTo != nil || language != nil || onlyNew || match != .any
    }

    public var isActive: Bool { self != SearchOptions() }

    /// Drops what the scope does not have, so nothing looks active without an effect.
    public func adapted(to scope: Scope, books: Bool) -> SearchOptions {
        var options = self
        if !Self.sorts(for: scope).contains(sort) { options.sort = .relevance }
        if scope == .library {
            options.language = nil
            options.onlyNew = false
        }
        if scope == .library || !books { options.match = .any }
        return options
    }

    private var years: [URLQueryItem] {
        [("year_from", yearFrom), ("year_to", yearTo)].compactMap { name, year in
            year.map { URLQueryItem(name: name, value: String($0)) }
        }
    }

    /// Parameters of `GET /api/v1/titles`; an order only "Also New" has counts as the default.
    var libraryQuery: [URLQueryItem] {
        let known = sort != .relevance && Self.sorts(for: .library).contains(sort)
        return (known ? [URLQueryItem(name: "sort", value: sort.rawValue)] : []) + years
    }

    /// Parameters of `GET /api/v1/discover` for one kind.
    func discoverQuery(kind: TitleKind?) -> [URLQueryItem] {
        var items: [URLQueryItem] = []
        if sort != .relevance, Self.sorts(for: .alsoNew).contains(sort) {
            items.append(URLQueryItem(name: "sort", value: sort == .name ? "title" : sort.rawValue))
        }
        items += years
        if let language { items.append(URLQueryItem(name: "language", value: language)) }
        if onlyNew { items.append(URLQueryItem(name: "status", value: "new")) }
        if match != .any, kind == .book { items.append(URLQueryItem(name: "match", value: match.rawValue)) }
        return items
    }

    /// The same rules for the demo, which has no server.
    func demo<T>(_ items: [T], name: (T) -> String, year: (T) -> Int?) -> [T] {
        let kept = items.filter { item in
            guard yearFrom != nil || yearTo != nil else { return true }
            guard let year = year(item) else { return false }
            return year >= yearFrom ?? .min && year <= yearTo ?? .max
        }
        switch sort {
        case .relevance, .popularity, .added: return kept
        case .newest: return kept.sorted { (year($0) ?? .min) > (year($1) ?? .min) }
        case .oldest: return kept.sorted { (year($0) ?? .max) < (year($1) ?? .max) }
        case .name: return kept.sorted { name($0).localizedStandardCompare(name($1)) == .orderedAscending }
        }
    }
}

/// Hits of "Also New" and how many a year or language filter left out because the sources do not
/// know the value.
public struct Discovered: Equatable, Sendable {
    public var hits: [DiscoverHit]
    public var leftOutUnknown: Int

    public init(hits: [DiscoverHit], leftOutUnknown: Int = 0) {
        self.hits = hits
        self.leftOutUnknown = leftOutUnknown
    }
}
