import SwiftUI
import SymairaTheme
import SymmediaKit

/// Sort order and filters of the search in one menu (#61), the same on every device (D88), with
/// a mark and "Reset Filters" while something is chosen.
struct SearchOptionsMenu: View {
    @Binding var options: SearchOptions
    let scope: SearchOptions.Scope
    /// The search of the books area: "Also New" may look in titles or authors only.
    let books: Bool

    var body: some View {
        // Side by side only when both fit, also at accessibility text sizes.
        ViewThatFits(in: .horizontal) {
            HStack(spacing: SymairaSpacing.small) { controls }
            VStack(alignment: .leading, spacing: SymairaSpacing.small) { controls }
        }
        #if os(tvOS)
        .focusSection()
        #endif
    }

    @ViewBuilder private var controls: some View {
        Menu {
            Picker(L("Sort by"), selection: $options.sort) {
                ForEach(SearchOptions.sorts(for: scope), id: \.self) { Text(Self.label($0)).tag($0) }
            }
            .pickerStyle(.menu)
            Picker(L("Years"), selection: years) {
                ForEach(YearSpan.offered, id: \.self) { Text($0.label).tag($0) }
            }
            .pickerStyle(.menu)
            if scope == .alsoNew {
                Picker(L("Original Language"), selection: $options.language) {
                    Text(L("All Languages")).tag(String?.none)
                    ForEach(Self.languages, id: \.code) { Text($0.name).tag(String?.some($0.code)) }
                }
                .pickerStyle(.menu)
                if books {
                    Picker(L("Search in"), selection: $options.match) {
                        Text(L("Title and Author")).tag(SearchOptions.BookMatch.any)
                        Text(L("Title")).tag(SearchOptions.BookMatch.title)
                        Text(L("Author")).tag(SearchOptions.BookMatch.author)
                    }
                    .pickerStyle(.menu)
                }
                Toggle(L("Hide What Is Here or Requested"), isOn: $options.onlyNew)
            }
        } label: {
            Label { Text(Self.summary(options)) } icon: { Image(symairaIcon: .filter) }
                .multilineTextAlignment(.leading)
        }
        .symairaButtonStyle(options.isActive ? .primary : .secondary)
        .accessibilityLabel(L("Sort and Filter"))
        .accessibilityValue(Self.summary(options))
        if options.isActive {
            Button(L("Reset Filters")) { options = SearchOptions() }
                .symairaButtonStyle(.secondary)
        }
    }

    private var years: Binding<YearSpan> {
        Binding(
            get: { YearSpan(from: options.yearFrom, to: options.yearTo) },
            set: { (options.yearFrom, options.yearTo) = ($0.from, $0.to) }
        )
    }

    /// Ranges instead of typed years: they work with the Apple TV remote and in a menu.
    struct YearSpan: Hashable {
        var from: Int?
        var to: Int?

        static let offered: [YearSpan] = [YearSpan(), YearSpan(from: 2020)]
            + stride(from: 2010, through: 1960, by: -10).map { YearSpan(from: $0, to: $0 + 9) }
            + [YearSpan(to: 1959)]

        var label: String {
            switch (from, to) {
            case let (from?, to?): "\(from) – \(to)"
            case let (from?, nil): String(format: L("From the year %@"), String(from))
            case let (nil, to?): String(format: L("Up to %@"), String(to))
            case (nil, nil): L("All Years")
            }
        }
    }

    static func label(_ sort: SearchOptions.Sort) -> String {
        switch sort {
        case .relevance: L("Best Match")
        case .popularity: L("Popularity")
        case .added: L("Recently Added")
        case .newest: L("Newest First")
        case .oldest: L("Oldest First")
        case .name: L("Name")
        }
    }

    /// The original languages worth a place in a menu, named in the device language.
    static var languages: [(code: String, name: String)] {
        ["de", "en", "fr", "es", "it", "pt", "nl", "sv", "da", "no", "pl", "ru", "tr", "ja", "ko", "zh", "hi"]
            .map { (code: $0, name: languageName($0)) }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    static func languageName(_ code: String) -> String {
        Locale.current.localizedString(forLanguageCode: code) ?? code
    }

    /// What is chosen, on the button itself: "Newest First · 1990 – 1999".
    static func summary(_ options: SearchOptions) -> String {
        var parts: [String] = []
        if options.sort != .relevance { parts.append(label(options.sort)) }
        if options.yearFrom != nil || options.yearTo != nil {
            parts.append(YearSpan(from: options.yearFrom, to: options.yearTo).label)
        }
        if let language = options.language { parts.append(languageName(language)) }
        switch options.match {
        case .any: break
        case .title: parts.append(L("Title"))
        case .author: parts.append(L("Author"))
        }
        if options.onlyNew { parts.append(L("Only New")) }
        return parts.isEmpty ? L("Sort and Filter") : parts.joined(separator: " · ")
    }
}
