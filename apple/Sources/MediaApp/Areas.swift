import SwiftUI
import SymairaTheme
import SymmediaKit

/// Extensions on `HomeShelf` for media-area visibility, filtering and order (D61, D68, D95).
extension HomeShelf {
    /// E-books need a reader; the Apple TV has none (no WebKit and PDFKit, spike S8, D10).
    static let deviceReads: Bool = {
        #if os(tvOS)
        false
        #else
        true
        #endif
    }()

    /// Path segment of `GET /api/v1/areas/{key}`.
    var areaKey: String { rawValue }

    /// Server `kind` query parameter for `/api/v1/titles` and `/api/v1/discover`.
    var titleKind: TitleKind {
        switch self {
        case .movies: .movie
        case .series: .series
        case .books: .book
        }
    }

    /// Media shelves for the library kinds the server names; older servers name none (films and
    /// series, D61). One books area for e-book and audiobook libraries (D107); without a reader
    /// (Apple TV, S8, D95) only audiobook libraries bring it.
    static func available(mediaKinds: [String]?, reads: Bool = deviceReads) -> [HomeShelf] {
        let kinds = Set(mediaKinds ?? ["movie", "series"])
        var shelves: [HomeShelf] = []
        if kinds.contains("movie") { shelves.append(.movies) }
        if kinds.contains("series") { shelves.append(.series) }
        if (reads && kinds.contains("book")) || kinds.contains("audiobook") { shelves.append(.books) }
        return shelves
    }

    /// Visible media shelves in the saved order, with newly available kinds appended switched on
    /// (D68). When the account has at least one kind, at least one stays visible.
    static func shown(
        mediaKinds: [String]?, order: [HomeShelf], hidden: Set<HomeShelf>, reads: Bool = deviceReads
    ) -> [HomeShelf] {
        let media = available(mediaKinds: mediaKinds, reads: reads)
        guard !media.isEmpty else { return [] }
        let ordered = order.filter(media.contains) + media.filter { !order.contains($0) }
        let visible = ordered.filter { !hidden.contains($0) }
        return visible.isEmpty ? [ordered[0]] : visible
    }

    /// Does a request belong to this media shelf?
    func contains(_ request: WishRequest) -> Bool {
        switch (self, request.title.kind) {
        case (.movies, .movie), (.series, .series): true
        case (.books, .book): request.title.format.map(contains) ?? Self.deviceReads
        default: false
        }
    }

    /// Book formats this area shows on this device: both, on the Apple TV audiobooks only.
    func contains(_ format: BookFormat) -> Bool {
        self == .books && (format == .audiobook || Self.deviceReads)
    }

    func contains(_ hit: DiscoverHit) -> Bool {
        switch (self, hit.kind) {
        case (.movies, .movie), (.series, .series):
            return true
        case (.books, .book):
            guard let formats = hit.formats, !formats.isEmpty else { return true }
            return formats.contains { contains($0.format) }
        default:
            return false
        }
    }

    static func forWish(_ title: WishTitle) -> HomeShelf {
        switch title.kind {
        case .movie: .movies
        case .series: .series
        case .book: .books
        }
    }
}

/// Order and hidden media areas of one profile on this device (D68, D95) and the format filter
/// of the books area (D107); stored in UserDefaults.
struct AreaPreferences: Codable, Equatable {
    var order: [HomeShelf] = HomeShelf.allCases
    var hidden: Set<HomeShelf> = []
    /// Books area: only e-books or only audiobooks; nil shows both.
    var bookFormat: BookFormat?

    init() {}

    /// Reads preferences saved before D107 too (they name an `audiobooks` area): it folds into
    /// books. Hiding only one of the two kept the other's format as the filter, so a profile that
    /// only listened keeps seeing audiobooks only.
    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let order = try container.decodeIfPresent([String].self, forKey: .order) ?? []
        let hidden = Set(try container.decodeIfPresent([String].self, forKey: .hidden) ?? [])
        let shelf = { (raw: String) in HomeShelf(rawValue: raw == "audiobooks" ? "books" : raw) }
        var seen: [HomeShelf] = []
        for case let item? in order.map(shelf) where !seen.contains(item) { seen.append(item) }
        self.order = seen + HomeShelf.allCases.filter { !seen.contains($0) }
        self.hidden = Set(hidden.compactMap(HomeShelf.init))
        bookFormat = try container.decodeIfPresent(BookFormat.self, forKey: .bookFormat)
        guard order.contains("audiobooks") || hidden.contains("audiobooks") else { return }
        switch (hidden.contains("books"), hidden.contains("audiobooks")) {
        case (true, false):
            self.hidden.remove(.books)
            bookFormat = .audiobook
        case (false, true): bookFormat = .ebook
        default: break
        }
    }

    static func key(server: String, profile: Int?) -> String {
        "media_shelves.\(server).\(profile.map(String.init) ?? "none")"
    }

    static func load(_ defaults: UserDefaults, key: String) -> AreaPreferences {
        guard let data = defaults.data(forKey: key),
              let value = try? JSONDecoder().decode(AreaPreferences.self, from: data) else { return AreaPreferences() }
        return value
    }

    func save(_ defaults: UserDefaults, key: String) {
        if let data = try? JSONEncoder().encode(self) { defaults.set(data, forKey: key) }
    }

    mutating func move(_ shelf: HomeShelf, by step: Int) {
        guard let from = order.firstIndex(of: shelf) else { return }
        let to = min(max(from + step, 0), order.count - 1)
        order.remove(at: from)
        order.insert(shelf, at: to)
    }
}

/// Settings: order and visibility of the media areas for one profile on this device (D68, D95).
/// In a child profile only parents change them, from their own profile (D69).
struct AreaSettingsSection: View {
    @Environment(AppModel.self) private var model
    @State private var profileId: Int?
    @State private var prefs = AreaPreferences()

    var body: some View {
        let media = HomeShelf.available(mediaKinds: model.me?.mediaKinds)
        if media.count > 1 {
            let editable = model.profiles?.active?.isChild != true
            let ordered = prefs.order.filter(media.contains) + media.filter { !prefs.order.contains($0) }
            let footerText = editable
                ? forDevice(mac: L("Order and visibility apply to the chosen profile on this Mac."),
                            other: L("Order and visibility apply to the chosen profile on this device."))
                : L("Parents set the areas of this profile from their own profile.")
            #if os(tvOS)
            SymairaCardSection(L("Media Areas"), footer: footerText) {
                if editable, let profiles = model.profiles?.profiles, profiles.count > 1 {
                    SymairaFormRow(L("Profile")) {
                        Picker(L("Profile"), selection: $profileId) {
                            ForEach(profiles) { Text($0.name).tag(Optional($0.id)) }
                        }
                        .labelsHidden()
                        .frame(maxWidth: 200 * SymairaMetrics.platformScale)
                    }
                }
                ForEach(ordered, id: \.self) { shelf in
                    SymairaFormRow(shelf.label) {
                        controls(for: shelf, editable: editable, ordered: ordered)
                    }
                }
            }
            .onAppear { profileId = model.profiles?.activeProfileId; prefs = model.areaPreferences(profile: profileId) }
            .onChange(of: profileId) { _, id in prefs = model.areaPreferences(profile: id) }
            #else
            Section {
                if editable, let profiles = model.profiles?.profiles, profiles.count > 1 {
                    Picker(L("Profile"), selection: $profileId) {
                        ForEach(profiles) { Text($0.name).tag(Optional($0.id)) }
                    }
                }
                ForEach(ordered, id: \.self) { shelf in
                    LabeledContent(shelf.label) {
                        controls(for: shelf, editable: editable, ordered: ordered)
                    }
                }
            } header: {
                Text(L("Media Areas"))
            } footer: {
                Text(footerText)
            }
            .onAppear { profileId = model.profiles?.activeProfileId; prefs = model.areaPreferences(profile: profileId) }
            .onChange(of: profileId) { _, id in prefs = model.areaPreferences(profile: id) }
            #endif
        }
    }

    private func controls(for shelf: HomeShelf, editable: Bool, ordered: [HomeShelf]) -> some View {
        HStack(spacing: SymairaSpacing.small) {
            Button { change { $0.move(shelf, by: -1) } } label: {
                Image(symairaIcon: .collapse).accessibilityLabel(String(format: L("Move %@ up"), shelf.label))
            }
            .symairaButtonStyle(.secondary)
            .disabled(!editable || ordered.first == shelf)
            Button { change { $0.move(shelf, by: 1) } } label: {
                Image(symairaIcon: .expand).accessibilityLabel(String(format: L("Move %@ down"), shelf.label))
            }
            .symairaButtonStyle(.secondary)
            .disabled(!editable || ordered.last == shelf)
            Toggle(L("Show"), isOn: Binding(
                get: { !prefs.hidden.contains(shelf) },
                set: { on in change { if on { $0.hidden.remove(shelf) } else { $0.hidden.insert(shelf) } } }
            ))
            .labelsHidden()
            .tint(SymairaTokens.selected)
            .disabled(!editable || (!prefs.hidden.contains(shelf) && visibleCount(ordered) <= 1))
            .accessibilityLabel(String(format: L("Show %@"), shelf.label))
        }
    }

    /// Media areas still switched on; the last one cannot be switched off (D68).
    private func visibleCount(_ ordered: [HomeShelf]) -> Int {
        ordered.filter { !prefs.hidden.contains($0) }.count
    }

    private func change(_ edit: (inout AreaPreferences) -> Void) {
        edit(&prefs)
        model.setAreaPreferences(prefs, profile: profileId)
    }
}
