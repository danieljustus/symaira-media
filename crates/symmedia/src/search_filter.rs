//! Filters and order of the searches: "Entdecken" (#58) applies them to every candidate of the
//! open sources before the cut, the library search (#60) shares the year range. Empty values
//! count as not given, since an HTML form sends every field.

use serde::Deserialize;
use symmedia_domain::matching;
use symmedia_domain::permissions::RequestKind;

use crate::metadata::Found;

fn given(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

/// Years from and to, both inclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Years {
    pub from: Option<i32>,
    pub to: Option<i32>,
}

impl Years {
    pub fn parse(from: &Option<String>, to: &Option<String>) -> Result<Self, &'static str> {
        let year = |v: &Option<String>| match given(v) {
            None => Ok(None),
            Some(v) => match v.parse::<i32>() {
                Ok(y) if (1..=9999).contains(&y) => Ok(Some(y)),
                _ => Err("year_from and year_to must be years from 1 to 9999"),
            },
        };
        let years = Self {
            from: year(from)?,
            to: year(to)?,
        };
        match (years.from, years.to) {
            (Some(from), Some(to)) if from > to => Err("year_from must not be after year_to"),
            _ => Ok(years),
        }
    }

    pub fn is_set(&self) -> bool {
        self.from.is_some() || self.to.is_some()
    }

    fn contains(&self, year: i32) -> bool {
        self.from.is_none_or(|from| year >= from) && self.to.is_none_or(|to| year <= to)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Relevance,
    Popularity,
    Newest,
    Oldest,
    Title,
}

impl Sort {
    pub const ALL: [(&'static str, Self); 5] = [
        ("relevance", Self::Relevance),
        ("popularity", Self::Popularity),
        ("newest", Self::Newest),
        ("oldest", Self::Oldest),
        ("title", Self::Title),
    ];
}

/// Orders of the library search (#60).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleSort {
    Relevance,
    Added,
    Newest,
    Oldest,
    Name,
}

impl TitleSort {
    pub const ALL: [(&'static str, Self); 5] = [
        ("relevance", Self::Relevance),
        ("added", Self::Added),
        ("newest", Self::Newest),
        ("oldest", Self::Oldest),
        ("name", Self::Name),
    ];
}

/// `sort: None` is relevance with a search text and name without one. Titles without a year are
/// left out by a year range and come last when sorting by year.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TitleFilter {
    pub sort: Option<TitleSort>,
    pub years: Years,
}

impl TitleFilter {
    pub fn parse(
        sort: &Option<String>,
        year_from: &Option<String>,
        year_to: &Option<String>,
    ) -> Result<Self, &'static str> {
        let sort = given(sort)
            .map(|v| {
                TitleSort::ALL
                    .iter()
                    .find(|(name, _)| *name == v)
                    .map(|(_, s)| *s)
                    .ok_or("sort must be relevance, added, newest, oldest or name")
            })
            .transpose()?;
        Ok(Self {
            sort,
            years: Years::parse(year_from, year_to)?,
        })
    }
}

/// Where a book search must have matched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchIn {
    #[default]
    Any,
    Title,
    Author,
}

/// The query parameters as they arrive.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct DiscoverInput {
    pub sort: Option<String>,
    pub year_from: Option<String>,
    pub year_to: Option<String>,
    #[serde(rename = "match")]
    pub match_in: Option<String>,
    pub language: Option<String>,
    pub status: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiscoverFilter {
    pub sort: Sort,
    pub years: Years,
    pub match_in: MatchIn,
    /// Original language, ISO 639-1.
    pub language: Option<&'static str>,
    /// Only what is neither in the library nor requested; a book while a format is free.
    pub only_new: bool,
}

impl DiscoverFilter {
    pub fn parse(input: &DiscoverInput, kind: RequestKind) -> Result<Self, &'static str> {
        let sort = match given(&input.sort) {
            None => Sort::default(),
            Some(v) => Sort::ALL
                .iter()
                .find(|(name, _)| *name == v)
                .map(|(_, s)| *s)
                .ok_or("sort must be relevance, popularity, newest, oldest or title")?,
        };
        let match_in = match given(&input.match_in) {
            None | Some("any") => MatchIn::Any,
            Some("title" | "author") if kind != RequestKind::Book => {
                return Err("match works for books only");
            }
            Some("title") => MatchIn::Title,
            Some("author") => MatchIn::Author,
            Some(_) => return Err("match must be any, title or author"),
        };
        let language = match given(&input.language) {
            None => None,
            Some(v) => Some(crate::languages::code(v).ok_or("language must be an ISO 639-1 code")?),
        };
        let only_new = match given(&input.status) {
            None | Some("any") => false,
            Some("new") => true,
            Some(_) => return Err("status must be any or new"),
        };
        Ok(Self {
            sort,
            years: Years::parse(&input.year_from, &input.year_to)?,
            match_in,
            language,
            only_new,
        })
    }

    /// Whether a filter needs something the sources may not know.
    pub fn needs_facts(&self) -> bool {
        self.years.is_set() || self.language.is_some()
    }

    /// Filters and sorts candidates that arrive by relevance. Also returns how many were left
    /// out only because their year or language is unknown.
    pub fn apply(&self, found: Vec<Found>) -> (Vec<Found>, usize) {
        let mut unknown = 0;
        let mut kept: Vec<Found> = found
            .into_iter()
            .filter(|f| {
                let matched = match self.match_in {
                    MatchIn::Any => true,
                    MatchIn::Title => f.extra.by_title,
                    MatchIn::Author => f.extra.by_author,
                };
                let year = match f.year {
                    _ if !self.years.is_set() => Some(true),
                    year => year.map(|y| self.years.contains(y)),
                };
                let language = match self.language {
                    None => Some(true),
                    Some(_) if f.extra.languages.is_empty() => None,
                    Some(code) => Some(f.extra.languages.contains(&code)),
                };
                if !matched || year == Some(false) || language == Some(false) {
                    return false;
                }
                let known = year.is_some() && language.is_some();
                unknown += usize::from(!known);
                known
            })
            .collect();
        // Stable sorts: equal hits keep their order by relevance.
        match self.sort {
            Sort::Relevance => {}
            Sort::Popularity => kept.sort_by_key(|f| std::cmp::Reverse(f.extra.popularity)),
            Sort::Newest => kept.sort_by_key(|f| (f.year.is_none(), std::cmp::Reverse(f.year))),
            Sort::Oldest => kept.sort_by_key(|f| (f.year.is_none(), f.year)),
            Sort::Title => kept.sort_by_cached_key(|f| matching::norm(&f.name)),
        }
        (kept, unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{Extra, Kind};

    fn found(name: &str, year: Option<i32>, languages: &[&'static str], popularity: u32) -> Found {
        Found {
            kind: Kind::Book,
            name: name.into(),
            year,
            wikidata_id: None,
            tvmaze_id: None,
            authors: Vec::new(),
            extra: Extra {
                languages: languages.to_vec(),
                popularity,
                by_title: name != "Anna",
                by_author: name == "Anna",
                ..Extra::default()
            },
        }
    }

    fn hits() -> Vec<Found> {
        vec![
            found("Zebra", Some(2001), &["de"], 5),
            found("Ähre", None, &["en", "fr"], 9),
            found("Birke", Some(1990), &[], 9),
            found("Anna", Some(2001), &["en"], 1),
        ]
    }

    fn run(pairs: &[(&str, &str)]) -> (Vec<String>, usize) {
        let value: serde_json::Map<String, serde_json::Value> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).into()))
            .collect();
        let input: DiscoverInput = serde_json::from_value(value.into()).unwrap();
        let filter = DiscoverFilter::parse(&input, RequestKind::Book).unwrap();
        let (found, unknown) = filter.apply(hits());
        (found.into_iter().map(|f| f.name).collect(), unknown)
    }

    #[test]
    fn every_sort_order_is_stable_and_puts_unknown_years_last() {
        assert_eq!(run(&[]).0, ["Zebra", "Ähre", "Birke", "Anna"]);
        assert_eq!(run(&[("sort", "")]).0, run(&[("sort", "relevance")]).0);
        let sorted = |by: &str| run(&[("sort", by)]).0;
        assert_eq!(sorted("popularity"), ["Ähre", "Birke", "Zebra", "Anna"]);
        assert_eq!(sorted("newest"), ["Zebra", "Anna", "Birke", "Ähre"]);
        assert_eq!(sorted("oldest"), ["Birke", "Zebra", "Anna", "Ähre"]);
        assert_eq!(sorted("title"), ["Ähre", "Anna", "Birke", "Zebra"]);
    }

    #[test]
    fn filters_leave_out_unknown_values_and_count_them() {
        let years = [("year_from", "1995"), ("year_to", "2001")];
        assert_eq!(run(&years), (vec!["Zebra".into(), "Anna".into()], 1));
        assert_eq!(run(&[("year_to", "1990")]), (vec!["Birke".into()], 1));
        assert_eq!(
            run(&[("language", "en")]),
            (vec!["Ähre".into(), "Anna".into()], 1)
        );
        // Without a year and in the wrong language: not left out for the missing year.
        assert_eq!(
            run(&[("language", "de"), ("year_from", "1995")]),
            (vec!["Zebra".into()], 0)
        );
        assert_eq!(run(&[("match", "author")]), (vec!["Anna".into()], 0));
        assert_eq!(run(&[("match", "title")]).0.len(), 3);
    }

    #[test]
    fn wrong_values_are_refused() {
        for (key, value, kind) in [
            ("sort", "best", RequestKind::Book),
            ("year_from", "x", RequestKind::Book),
            ("year_to", "0", RequestKind::Book),
            ("match", "both", RequestKind::Book),
            ("match", "title", RequestKind::Movie),
            ("language", "deu", RequestKind::Book),
            ("status", "old", RequestKind::Book),
        ] {
            let input = serde_json::from_value(serde_json::json!({ key: value })).unwrap();
            let refused = DiscoverFilter::parse(&input, kind);
            assert!(refused.unwrap_err().contains(key), "{key}={value}");
        }
        let turned = Years::parse(&Some("2001".into()), &Some("2000".into()));
        assert!(turned.is_err());
    }
}
