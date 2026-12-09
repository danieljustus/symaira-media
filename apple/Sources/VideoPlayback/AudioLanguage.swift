import Foundation
import SymmediaKit

/// Audio language choice (R12): the profile's languages in order, against what the file has.
/// The server and ffprobe speak ISO 639-2 (`ger`, `eng`); AVFoundation speaks BCP 47 (`de`).
public enum AudioLanguage {
    /// First preferred language the file has, as the server expects it; nil leaves the choice to
    /// the server (first track).
    public static func choose(preferred: [String], available: [String]) -> String? {
        let have = Set(available.map(normalized))
        return preferred.first { have.contains(normalized($0)) }
    }

    /// `ger` and `deu` are the same language; compare on the terminology code.
    public static func normalized(_ code: String) -> String {
        let lower = code.lowercased()
        return bibliographic[lower] ?? lower
    }

    /// BCP 47 primary language (`de`) for an ISO 639-2 code, to match media selection options.
    public static func bcp47(_ code: String) -> String? {
        let terminology = normalized(code)
        if terminology.count == 2 { return terminology }
        return Locale.LanguageCode(terminology).identifier(.alpha2)
    }

    /// ISO 639-2/B codes that differ from the terminology (/T) codes.
    static let bibliographic: [String: String] = [
        "alb": "sqi", "arm": "hye", "baq": "eus", "bur": "mya", "chi": "zho", "cze": "ces",
        "dut": "nld", "fre": "fra", "geo": "kat", "ger": "deu", "gre": "ell", "ice": "isl",
        "mac": "mkd", "mao": "mri", "may": "msa", "per": "fas", "rum": "ron", "slo": "slk",
        "tib": "bod", "wel": "cym"
    ]
}
