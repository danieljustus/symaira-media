import SwiftUI
import SymmediaKit

// Appearance of the reader (D91): theme, font, size, spacing, pages or scrolling. The page
// colours are content, like a book's own colours or a poster, not interface roles: Apple Books
// and Kindle offer the same paper tones. They live here and nowhere else; every control around
// the page keeps the Symaira roles under the theme's colour scheme.

enum ReaderTheme: String, CaseIterable, Identifiable {
    case automatic, light, sepia, dark

    var id: String { rawValue }

    var label: String {
        switch self {
        case .automatic: L("Automatic")
        case .light: L("Light")
        case .sepia: L("Sepia")
        case .dark: L("Dark")
        }
    }

    /// Automatic follows the system.
    func resolved(_ scheme: ColorScheme) -> ReaderTheme {
        self == .automatic ? (scheme == .dark ? .dark : .light) : self
    }

    var colorScheme: ColorScheme { self == .dark ? .dark : .light }

    /// Paper and ink as CSS for the page, and as colours for the frame around it.
    var paperRGB: (Double, Double, Double) {
        switch self {
        case .automatic, .light: (1, 1, 1)
        case .sepia: (0.973, 0.945, 0.890)
        case .dark: (0.106, 0.106, 0.110)
        }
    }

    var inkRGB: (Double, Double, Double) {
        switch self {
        case .automatic, .light: (0.11, 0.11, 0.118)
        case .sepia: (0.31, 0.22, 0.14)
        case .dark: (0.86, 0.86, 0.86)
        }
    }

    var paper: Color { Color(.sRGB, red: paperRGB.0, green: paperRGB.1, blue: paperRGB.2) }

    static func css(_ rgb: (Double, Double, Double)) -> String {
        "rgb(\(Int(rgb.0 * 255)), \(Int(rgb.1 * 255)), \(Int(rgb.2 * 255)))"
    }
}

enum ReaderFont: String, CaseIterable, Identifiable {
    case original, newYork, georgia, iowan, system

    var id: String { rawValue }

    /// Font names are proper names and stay untranslated, except the book's own.
    var label: String {
        switch self {
        case .original: L("Book's Font")
        case .newYork: "New York"
        case .georgia: "Georgia"
        case .iowan: "Iowan"
        case .system: "San Francisco"
        }
    }

    var css: String? {
        switch self {
        case .original: nil
        case .newYork: "ui-serif, \"New York\", Georgia, serif"
        case .georgia: "Georgia, \"Times New Roman\", serif"
        case .iowan: "\"Iowan Old Style\", Palatino, Georgia, serif"
        case .system: "-apple-system, system-ui, \"Helvetica Neue\", sans-serif"
        }
    }
}

enum ReaderSpacing: String, CaseIterable, Identifiable {
    case compact, normal, relaxed

    var id: String { rawValue }

    var label: String {
        switch self {
        case .compact: L("Compact")
        case .normal: L("Normal")
        case .relaxed: L("Relaxed")
        }
    }

    var lineHeight: Double {
        switch self {
        case .compact: 1.35
        case .normal: 1.55
        case .relaxed: 1.8
        }
    }
}

extension HighlightColor {
    var label: String {
        switch self {
        case .yellow: L("Yellow")
        case .green: L("Green")
        case .blue: L("Blue")
        case .pink: L("Pink")
        case .purple: L("Purple")
        }
    }

    /// Marker tones of the page, half transparent so the text stays readable on every paper.
    var rgb: (Double, Double, Double) {
        switch self {
        case .yellow: (1.0, 0.80, 0.0)
        case .green: (0.30, 0.78, 0.35)
        case .blue: (0.20, 0.55, 1.0)
        case .pink: (1.0, 0.33, 0.50)
        case .purple: (0.68, 0.40, 0.90)
        }
    }

    var alpha: Double { self == .yellow ? 0.45 : 0.33 }

    var swatch: Color { Color(.sRGB, red: rgb.0, green: rgb.1, blue: rgb.2) }
}

/// Everything that decides how a document is laid out.
struct ReaderStyle: Equatable {
    var theme: ReaderTheme = .light
    var font: ReaderFont = .original
    /// Percent of the book's size (`media_reader_font`, kept from Stufe 2).
    var size = 100
    var spacing: ReaderSpacing = .normal
    var justify = false
    var paged = true

    static let sizes = 70...200

    func css() -> String {
        let paper = ReaderTheme.css(theme.paperRGB)
        let ink = ReaderTheme.css(theme.inkRGB)
        var rules = """
        :root { color-scheme: \(theme == .dark ? "dark" : "light"); font-size: \(size)% !important; -webkit-text-size-adjust: none !important; }
        html, body { background: \(paper) !important; }
        body { color: \(ink) !important; line-height: \(spacing.lineHeight) !important; overflow-wrap: break-word; }
        p, li, blockquote, dd, dt, td, th, figcaption { line-height: inherit !important; }
        """
        // Books in their own font keep it; a book without one reads in New York as in Apple Books,
        // not in WebKit's default. On the root, so a font of the book's body still wins.
        rules += "\n:root { font-family: \(ReaderFont.newYork.css ?? "serif"); -webkit-hyphens: auto; hyphens: auto; }"
        if let family = font.css {
            rules += "\nbody { font-family: \(family) !important; }"
            rules += "\nbody *:not(code):not(pre):not(kbd):not(samp):not(tt):not(code *):not(pre *) { font-family: inherit !important; }"
        }
        if justify {
            rules += "\np, li, blockquote, dd { text-align: justify !important; -webkit-hyphens: auto !important; hyphens: auto !important; }"
        }
        if theme == .sepia || theme == .dark {
            // A book's own black text would vanish on dark paper.
            rules += "\nbody *:not(img):not(svg):not(svg *):not(mark):not(image) { color: inherit !important; background-color: transparent !important; border-color: currentColor; }"
            rules += "\na, a * { color: \(theme == .dark ? "rgb(120, 170, 255)" : "rgb(140, 80, 30)") !important; }"
        }
        rules += "\nmark.symmedia-hl { color: inherit !important; border-radius: 0.15em; padding: 0 !important; }"
        for color in HighlightColor.allCases {
            let c = color.rgb
            let alpha = theme == .dark ? min(color.alpha + 0.12, 0.6) : color.alpha
            rules += "\nmark.symmedia-hl.c-\(color.rawValue) { background-color: rgba(\(Int(c.0 * 255)), \(Int(c.1 * 255)), \(Int(c.2 * 255)), \(alpha)) !important; }"
        }
        rules += "\nmark.symmedia-hl.has-note { text-decoration: underline !important; text-decoration-thickness: 2px !important; text-underline-offset: 0.18em !important; }"
        return rules
    }
}

/// Page geometry from the size of the reading area.
struct ReaderLayout: Equatable {
    var margin: Double
    var top: Double
    var bottom: Double
    var columns: Int
    var touch: Bool

    /// Margins grow with the width; two pages side by side from about 1000 points in a wide
    /// area, as in Apple Books on the Mac and the iPad in landscape. A large iPad in portrait
    /// (1032 points wide) keeps one page.
    static func make(size: CGSize, safeTop: Double, safeBottom: Double, touch: Bool, spread: Bool) -> ReaderLayout {
        let width = Double(size.width), height = Double(size.height)
        let columns = spread && width >= 1000 && height >= 500 && width > height ? 2 : 1
        // Lines stay readable (about 70 characters): a page is at most `measure` wide, the rest
        // goes into the margins.
        let measure = 680.0
        let margin = max(min(max(width * 0.06, 22), 64), (width / Double(columns) - measure) / 2)
        return ReaderLayout(margin: margin.rounded(), top: (safeTop + 44).rounded(), bottom: (safeBottom + 44).rounded(), columns: columns, touch: touch)
    }
}

/// Where a tap on a page lands: the outer 28 % turn back and on when paged (the same split as
/// `tapAt` in reader.js), the middle shows the controls.
enum ReaderTapZone: Equatable {
    case previous, next, controls

    init(x: Double, width: Double, paged: Bool) {
        let share = width > 0 ? x / width : 0.5
        if paged && share < 0.28 { self = .previous } else if paged && share > 0.72 { self = .next } else { self = .controls }
    }
}
