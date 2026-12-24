//! Languages by ISO 639-1 code, for the original language of a film, series or book (#58):
//! Wikidata names it by item (P364, P407), TVmaze by its English name.

struct Language {
    code: &'static str,
    wikidata: &'static str,
    english: &'static str,
    german: &'static str,
}

const fn language(
    code: &'static str,
    wikidata: &'static str,
    english: &'static str,
    german: &'static str,
) -> Language {
    Language {
        code,
        wikidata,
        english,
        german,
    }
}

/// Every Wikidata item with an ISO 639-1 code (P218), read on 2026-12-22, without the withdrawn
/// codes `bh` and `mo`.
const LANGUAGES: &[Language] = &[
    language("aa", "Q27811", "Afar", "Afar"),
    language("ab", "Q5111", "Abkhaz", "Abchasisch"),
    language("ae", "Q29572", "Avestan", "Avestisch"),
    language("af", "Q14196", "Afrikaans", "Afrikaans"),
    language("ak", "Q28026", "Akan", "Akan"),
    language("am", "Q28244", "Amharic", "Amharisch"),
    language("an", "Q8765", "Aragonese", "Aragonesisch"),
    language("ar", "Q13955", "Arabic", "Arabisch"),
    language("as", "Q29401", "Assamese", "Assamesisch"),
    language("av", "Q29561", "Avar", "Awarisch"),
    language("ay", "Q4627", "Aymara", "Aymara"),
    language("az", "Q9292", "Azerbaijani", "Aserbaidschanisch"),
    language("ba", "Q13389", "Bashkir", "Baschkirisch"),
    language("be", "Q9091", "Belarusian", "Belarussisch"),
    language("bg", "Q7918", "Bulgarian", "Bulgarisch"),
    language("bi", "Q35452", "Bislama", "Bislama"),
    language("bm", "Q33243", "Bambara", "Bambara"),
    language("bn", "Q9610", "Bengali", "Bengalisch"),
    language("bo", "Q34271", "Tibetan", "Tibetisch"),
    language("br", "Q12107", "Breton", "Bretonisch"),
    language("bs", "Q9303", "Bosnian", "Bosnisch"),
    language("ca", "Q7026", "Catalan", "Katalanisch"),
    language("ce", "Q33350", "Chechen", "Tschetschenisch"),
    language("ch", "Q33262", "Chamorro", "Chamorro"),
    language("co", "Q33111", "Corsican", "Korsisch"),
    language("cr", "Q33390", "Cree", "Cree"),
    language("cs", "Q9056", "Czech", "Tschechisch"),
    language("cu", "Q33251", "Church Slavonic", "Kirchenslawisch"),
    language("cv", "Q33348", "Chuvash", "Tschuwaschisch"),
    language("cy", "Q9309", "Welsh", "Walisisch"),
    language("da", "Q9035", "Danish", "Dänisch"),
    language("de", "Q188", "German", "Deutsch"),
    language("dv", "Q32656", "Maldivian", "Dhivehi"),
    language("dz", "Q33081", "Dzongkha", "Dzongkha"),
    language("ee", "Q30005", "Ewe", "Ewe"),
    language("el", "Q36510", "Greek", "Griechisch"),
    language("en", "Q1860", "English", "Englisch"),
    language("eo", "Q143", "Esperanto", "Esperanto"),
    language("es", "Q1321", "Spanish", "Spanisch"),
    language("et", "Q9072", "Estonian", "Estnisch"),
    language("eu", "Q8752", "Basque", "Baskisch"),
    language("fa", "Q9168", "Persian", "Persisch"),
    language("ff", "Q33454", "Fula", "Fulfulde"),
    language("fi", "Q1412", "Finnish", "Finnisch"),
    language("fj", "Q33295", "Fijian", "Fidschi"),
    language("fo", "Q25258", "Faroese", "Färöisch"),
    language("fr", "Q150", "French", "Französisch"),
    language("fy", "Q27175", "West Frisian", "Friesisch"),
    language("ga", "Q9142", "Irish", "Irisch"),
    language("gd", "Q9314", "Scottish Gaelic", "Schottisch-Gälisch"),
    language("gl", "Q9307", "Galician", "Galicisch"),
    language("gn", "Q35876", "Guarani", "Guaraní"),
    language("gu", "Q5137", "Gujarati", "Gujarati"),
    language("gv", "Q12175", "Manx", "Manx"),
    language("ha", "Q56475", "Hausa", "Hausa"),
    language("he", "Q9288", "Hebrew", "Hebräisch"),
    language("hi", "Q1568", "Hindi", "Hindi"),
    language("ho", "Q33617", "Hiri Motu", "Hiri Motu"),
    language("hr", "Q6654", "Croatian", "Kroatisch"),
    language("ht", "Q33491", "Haitian Creole", "Haitianisch-Kreolisch"),
    language("hu", "Q9067", "Hungarian", "Ungarisch"),
    language("hy", "Q8785", "Armenian", "Armenisch"),
    language("hz", "Q33315", "Herero", "Herero"),
    language("ia", "Q35934", "Interlingua", "Interlingua"),
    language("id", "Q9240", "Indonesian", "Indonesisch"),
    language("ie", "Q35850", "Interlingue", "Interlingue"),
    language("ig", "Q33578", "Igbo", "Igbo"),
    language("ii", "Q34235", "Nuosu", "Nuosu"),
    language("ik", "Q27183", "Iñupiaq", "Inupiaq"),
    language("io", "Q35224", "Ido", "Ido"),
    language("is", "Q294", "Icelandic", "Isländisch"),
    language("it", "Q652", "Italian", "Italienisch"),
    language("iu", "Q29921", "Inuktitut", "Inuktitut"),
    language("ja", "Q5287", "Japanese", "Japanisch"),
    language("jv", "Q33549", "Javanese", "Javanisch"),
    language("ka", "Q8108", "Georgian", "Georgisch"),
    language("kg", "Q33702", "Kongo", "Kongo"),
    language("ki", "Q33587", "Gikuyu", "Kikuyu"),
    language("kj", "Q1405077", "Kwanyama", "Kwanyama"),
    language("kk", "Q9252", "Kazakh", "Kasachisch"),
    language("kl", "Q25355", "Greenlandic", "Grönländisch"),
    language("km", "Q9205", "Khmer", "Khmer"),
    language("kn", "Q33673", "Kannada", "Kannada"),
    language("ko", "Q9176", "Korean", "Koreanisch"),
    language("kr", "Q36094", "Kanuri", "Kanuri"),
    language("ks", "Q33552", "Kashmiri", "Kashmiri"),
    language("ku", "Q36368", "Kurdish", "Kurdisch"),
    language("kv", "Q36126", "Komi", "Komi"),
    language("kw", "Q25289", "Cornish", "Kornisch"),
    language("ky", "Q9255", "Kyrgyz", "Kirgisisch"),
    language("la", "Q397", "Latin", "Latein"),
    language("lb", "Q9051", "Luxembourgish", "Luxemburgisch"),
    language("lg", "Q33368", "Luganda", "Luganda"),
    language("li", "Q102172", "Limburgish", "Limburgisch"),
    language("ln", "Q36217", "Lingala", "Lingala"),
    language("lo", "Q9211", "Lao", "Laotisch"),
    language("lt", "Q9083", "Lithuanian", "Litauisch"),
    language("lu", "Q36157", "Luba-Katanga", "Kiluba"),
    language("lv", "Q9078", "Latvian", "Lettisch"),
    language("mg", "Q7930", "Malagasy", "Malagasy"),
    language("mh", "Q36280", "Marshallese", "Marshallesisch"),
    language("mi", "Q36451", "Māori", "Māori"),
    language("mk", "Q9296", "Macedonian", "Mazedonisch"),
    language("ml", "Q36236", "Malayalam", "Malayalam"),
    language("mn", "Q9246", "Mongolian", "Mongolisch"),
    language("mr", "Q1571", "Marathi", "Marathi"),
    language("ms", "Q9237", "Malay", "Malaiisch"),
    language("mt", "Q9166", "Maltese", "Maltesisch"),
    language("my", "Q9228", "Burmese", "Birmanisch"),
    language("na", "Q13307", "Nauruan", "Nauruisch"),
    language("nb", "Q25167", "Norwegian Bokmål", "Bokmål"),
    language("nd", "Q35613", "Northern Ndebele", "Nord-Ndebele"),
    language("ne", "Q33823", "Nepali", "Nepali"),
    language("ng", "Q33900", "Ndonga", "Ndonga"),
    language("nl", "Q7411", "Dutch", "Niederländisch"),
    language("nn", "Q25164", "Norwegian Nynorsk", "Nynorsk"),
    language("no", "Q9043", "Norwegian", "Norwegisch"),
    language("nr", "Q36785", "Southern Ndebele", "Süd-Ndebele"),
    language("nv", "Q13310", "Navajo", "Navajo"),
    language("ny", "Q33273", "Chewa", "Chichewa"),
    language("oc", "Q14185", "Occitan", "Okzitanisch"),
    language("oj", "Q33875", "Ojibwe", "Ojibwe"),
    language("om", "Q33864", "Oromo", "Oromo"),
    language("or", "Q33810", "Odia", "Oriya"),
    language("os", "Q2585922", "Ossetian", "Ossetisch"),
    language("pa", "Q58635", "Panjabi", "Panjabi"),
    language("pi", "Q36727", "Pali", "Pali"),
    language("pl", "Q809", "Polish", "Polnisch"),
    language("ps", "Q58680", "Pashto", "Paschtu"),
    language("pt", "Q5146", "Portuguese", "Portugiesisch"),
    language("qu", "Q5218", "Quechua", "Quechua"),
    language("rm", "Q13199", "Romansh", "Bündnerromanisch"),
    language("rn", "Q33583", "Kirundi", "Kirundi"),
    language("ro", "Q7913", "Romanian", "Rumänisch"),
    language("ru", "Q7737", "Russian", "Russisch"),
    language("rw", "Q33573", "Kinyarwanda", "Kinyarwanda"),
    language("sa", "Q11059", "Sanskrit", "Sanskrit"),
    language("sc", "Q33976", "Sardinian", "Sardisch"),
    language("sd", "Q33997", "Sindhi", "Sindhi"),
    language("se", "Q33947", "Northern Sami", "Nordsamisch"),
    language("sg", "Q33954", "Sango", "Sango"),
    language("sh", "Q9301", "Serbo-Croatian", "Serbokroatisch"),
    language("si", "Q13267", "Sinhala", "Singhalesisch"),
    language("sk", "Q9058", "Slovak", "Slowakisch"),
    language("sl", "Q9063", "Slovene", "Slowenisch"),
    language("sm", "Q34011", "Samoan", "Samoanisch"),
    language("sn", "Q34004", "Shona", "Shona"),
    language("so", "Q13275", "Somali", "Somali"),
    language("sq", "Q8748", "Albanian", "Albanisch"),
    language("sr", "Q9299", "Serbian", "Serbisch"),
    language("ss", "Q34014", "Swazi", "Swazi"),
    language("st", "Q34340", "Sesotho", "Sesotho"),
    language("su", "Q34002", "Sundanese", "Sundanesisch"),
    language("sv", "Q9027", "Swedish", "Schwedisch"),
    language("sw", "Q7838", "Swahili", "Swahili"),
    language("ta", "Q5885", "Tamil", "Tamil"),
    language("te", "Q8097", "Telugu", "Telugu"),
    language("tg", "Q9260", "Tajik", "Tadschikisch"),
    language("th", "Q9217", "Thai", "Thailändisch"),
    language("ti", "Q34124", "Tigrinya", "Tigrinya"),
    language("tk", "Q9267", "Turkmen", "Turkmenisch"),
    language("tl", "Q34057", "Tagalog/Filipino", "Tagalog/Filipino"),
    language("tn", "Q34137", "Tswana", "Tswana"),
    language("to", "Q34094", "Tongan", "Tongaisch"),
    language("tr", "Q256", "Turkish", "Türkisch"),
    language("ts", "Q34327", "Tsonga", "Tsonga"),
    language("tt", "Q25285", "Tatar", "Tatarisch"),
    language("tw", "Q36850", "Twi", "Twi"),
    language("ty", "Q34128", "Tahitian", "Tahitianisch"),
    language("ug", "Q13263", "Uyghur", "Uigurisch"),
    language("uk", "Q8798", "Ukrainian", "Ukrainisch"),
    language("ur", "Q1617", "Urdu", "Urdu"),
    language("uz", "Q9264", "Uzbek", "Usbekisch"),
    language("ve", "Q32704", "Venda", "Venda"),
    language("vi", "Q9199", "Vietnamese", "Vietnamesisch"),
    language("vo", "Q36986", "Volapük", "Volapük"),
    language("wa", "Q34219", "Walloon", "Wallonisch"),
    language("wo", "Q34257", "Wolof", "Wolof"),
    language("xh", "Q13218", "Xhosa", "Xhosa"),
    language("yi", "Q8641", "Yiddish", "Jiddisch"),
    language("yo", "Q34311", "Yoruba", "Yoruba"),
    language("za", "Q13216", "Zhuang", "Zhuang"),
    language("zh", "Q7850", "Chinese", "Chinesisch"),
    language("zu", "Q10179", "Zulu", "Zulu"),
];

/// Items real films use for a variety of a language above.
const VARIETIES: &[(&str, &str)] = &[
    ("ar", "Q29919"),    // Egyptian Arabic
    ("ar", "Q56426"),    // Moroccan Arabic
    ("ar", "Q56499"),    // Algerian Arabic
    ("ar", "Q56240"),    // Tunisian Arabic
    ("de", "Q387066"),   // Swiss German
    ("de", "Q306626"),   // Austrian German
    ("el", "Q9129"),     // Greek
    ("en", "Q7976"),     // American English
    ("en", "Q7979"),     // British English
    ("en", "Q44676"),    // Canadian English
    ("es", "Q616620"),   // Mexican Spanish
    ("fa", "Q178440"),   // Dari
    ("fr", "Q979914"),   // Quebec French
    ("fr", "Q1450506"),  // Canadian French
    ("fr", "Q3083196"),  // French of France
    ("ms", "Q15065"),    // Standard Malay
    ("nl", "Q34147"),    // Flemish Dutch
    ("no", "Q25167"),    // Bokmål
    ("no", "Q25164"),    // Nynorsk
    ("pt", "Q750553"),   // Brazilian Portuguese
    ("tl", "Q33298"),    // Filipino
    ("zh", "Q9186"),     // Cantonese
    ("zh", "Q727694"),   // Standard Chinese
    ("zh", "Q9192"),     // Mandarin
    ("zh", "Q262828"),   // Taiwanese Mandarin
    ("zh", "Q24841726"), // Putonghua
    ("zh", "Q7033959"),  // Yue Chinese
    ("zh", "Q36778"),    // Taiwanese Hokkien
    ("zh", "Q1048980"),  // Singaporean Mandarin
];

/// What the web offers to choose from; the API takes every code.
const OFFERED: &[&str] = &[
    "ar", "bg", "bn", "ca", "cs", "da", "de", "el", "en", "es", "et", "eu", "fa", "fi", "fr", "ga",
    "he", "hi", "hr", "hu", "id", "is", "it", "ja", "ka", "ko", "la", "lt", "lv", "ml", "ms", "nl",
    "no", "pl", "pt", "ro", "ru", "sk", "sl", "sq", "sr", "sv", "ta", "te", "th", "tl", "tr", "uk",
    "ur", "vi", "zh",
];

/// ISO 639-2 codes media files use, both variants where two exist, with the ISO 639-1 code.
const THREE_LETTERS: &[(&str, &str)] = &[
    ("afr", "af"),
    ("alb", "sq"),
    ("ara", "ar"),
    ("arm", "hy"),
    ("aze", "az"),
    ("baq", "eu"),
    ("bel", "be"),
    ("ben", "bn"),
    ("bos", "bs"),
    ("bul", "bg"),
    ("cat", "ca"),
    ("ces", "cs"),
    ("chi", "zh"),
    ("cze", "cs"),
    ("dan", "da"),
    ("deu", "de"),
    ("dut", "nl"),
    ("ell", "el"),
    ("eng", "en"),
    ("est", "et"),
    ("eus", "eu"),
    ("fas", "fa"),
    ("fil", "tl"),
    ("fin", "fi"),
    ("fra", "fr"),
    ("fre", "fr"),
    ("geo", "ka"),
    ("ger", "de"),
    ("gle", "ga"),
    ("glg", "gl"),
    ("gre", "el"),
    ("heb", "he"),
    ("hin", "hi"),
    ("hrv", "hr"),
    ("hun", "hu"),
    ("hye", "hy"),
    ("ice", "is"),
    ("ind", "id"),
    ("isl", "is"),
    ("ita", "it"),
    ("jpn", "ja"),
    ("kan", "kn"),
    ("kat", "ka"),
    ("kaz", "kk"),
    ("khm", "km"),
    ("kor", "ko"),
    ("kur", "ku"),
    ("lao", "lo"),
    ("lat", "la"),
    ("lav", "lv"),
    ("lit", "lt"),
    ("mac", "mk"),
    ("mal", "ml"),
    ("mar", "mr"),
    ("may", "ms"),
    ("mkd", "mk"),
    ("mon", "mn"),
    ("msa", "ms"),
    ("nld", "nl"),
    ("nob", "nb"),
    ("nor", "no"),
    ("per", "fa"),
    ("pol", "pl"),
    ("por", "pt"),
    ("ron", "ro"),
    ("rum", "ro"),
    ("rus", "ru"),
    ("slk", "sk"),
    ("slo", "sk"),
    ("slv", "sl"),
    ("spa", "es"),
    ("sqi", "sq"),
    ("srp", "sr"),
    ("swe", "sv"),
    ("tam", "ta"),
    ("tel", "te"),
    ("tgl", "tl"),
    ("tha", "th"),
    ("tur", "tr"),
    ("ukr", "uk"),
    ("urd", "ur"),
    ("vie", "vi"),
    ("zho", "zh"),
];

/// A language as media files and their names write it (`ger`, `de`, `pt-BR`, `en_US`) as a
/// BCP 47 tag; an unknown code stays, `und` and anything that is no code is `None`.
pub fn tag(input: &str) -> Option<String> {
    let (primary, rest) = input.split_once(['-', '_']).unwrap_or((input, ""));
    let primary = primary.to_ascii_lowercase();
    let is_code = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric());
    if primary == "und" || !(2..=3).contains(&primary.len()) || !is_code(&primary) {
        return None;
    }
    let short = THREE_LETTERS
        .iter()
        .find(|(three, _)| *three == primary)
        .map_or(primary.as_str(), |(_, two)| two);
    let region = rest.replace('_', "-");
    Some(if region.is_empty() || !region.split('-').all(is_code) {
        short.to_owned()
    } else {
        format!("{short}-{region}")
    })
}

/// The stored form of an ISO 639-1 code, if it is one.
pub fn code(input: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|l| l.code.eq_ignore_ascii_case(input))
        .map(|l| l.code)
}

/// Codes of a Wikidata language item; Bokmål counts as itself and as Norwegian.
pub fn of_wikidata(item: &str) -> impl Iterator<Item = &'static str> {
    let own = LANGUAGES
        .iter()
        .find(|l| l.wikidata == item)
        .map(|l| l.code);
    let variety = VARIETIES.iter().find(|(_, q)| *q == item).map(|(c, _)| *c);
    own.into_iter().chain(variety)
}

/// The code for an English name such as TVmaze's "Japanese".
pub fn of_english_name(name: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|l| l.english.split('/').any(|n| n.eq_ignore_ascii_case(name)))
        .map(|l| l.code)
}

/// The name in the page language.
pub fn name(code: &str, german: bool) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|l| l.code == code)
        .map(|l| if german { l.german } else { l.english })
}

/// The languages to choose from with their names, sorted by name.
pub fn offered(german: bool) -> Vec<(&'static str, &'static str)> {
    let mut all: Vec<_> = OFFERED
        .iter()
        .filter_map(|c| name(c, german).map(|n| (*c, n)))
        .collect();
    all.sort_by_key(|(_, n)| symmedia_domain::matching::norm(n));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_resolve_from_every_source() {
        assert_eq!(code("DE"), Some("de"));
        assert_eq!(code("deu"), None);
        assert_eq!(of_wikidata("Q188").collect::<Vec<_>>(), ["de"]);
        assert_eq!(of_wikidata("Q7979").collect::<Vec<_>>(), ["en"], "British");
        assert_eq!(of_wikidata("Q25167").collect::<Vec<_>>(), ["nb", "no"]);
        assert_eq!(of_wikidata("Q22282939").count(), 0, "no linguistic content");
        assert_eq!(of_english_name("Japanese"), Some("ja"));
        assert_eq!(of_english_name("Tagalog"), Some("tl"));
        assert_eq!(offered(true).len(), OFFERED.len(), "each has a name");
        for (variety, _) in VARIETIES {
            assert!(code(variety).is_some(), "{variety}");
        }
        for (three, two) in THREE_LETTERS {
            assert!(code(two).is_some(), "{three}");
        }
        for (written, expected) in [
            ("ger", Some("de")),
            ("DEU", Some("de")),
            ("en_US", Some("en-US")),
            ("por-BR", Some("pt-BR")),
            ("zh-Hans", Some("zh-Hans")),
            ("gsw", Some("gsw")),
            ("und", None),
            ("", None),
            ("e\"", None),
        ] {
            assert_eq!(tag(written).as_deref(), expected, "{written}");
        }
    }
}
