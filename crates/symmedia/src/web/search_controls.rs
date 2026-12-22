//! Sort and filter controls of the searches (#59, #60). All state lives in the address: a plain
//! GET form and links, so reload, Back and a browser without JavaScript show the same view.

use maud::{Html, html};

use super::pages::field;
use super::{Ctx, Lang, icon};
use crate::search_filter::{DiscoverFilter, MatchIn, Sort, TitleFilter, TitleSort, Years};

/// The current address: a path and its non-empty parameters.
pub(super) struct Address {
    path: &'static str,
    params: Vec<(&'static str, String)>,
}

impl Address {
    pub fn new(path: &'static str, params: &[(&'static str, Option<&str>)]) -> Self {
        Self {
            path,
            params: params
                .iter()
                .filter_map(|(k, v)| {
                    let v = v.map(str::trim).filter(|v| !v.is_empty())?;
                    Some((*k, v.to_owned()))
                })
                .collect(),
        }
    }

    /// This address with `changes`; `None` drops a parameter.
    pub fn with(&self, changes: &[(&'static str, Option<&str>)]) -> String {
        let kept = self
            .params
            .iter()
            .filter(|(k, _)| !changes.iter().any(|(c, _)| c == k))
            .map(|(k, v)| (*k, v.as_str()));
        let set = changes.iter().filter_map(|(k, v)| Some((*k, (*v)?)));
        let query: Vec<String> = set
            .chain(kept)
            .map(|(k, v)| format!("{k}={}", crate::access::encode_component(v)))
            .collect();
        if query.is_empty() {
            self.path.to_owned()
        } else {
            format!("{}?{}", self.path, query.join("&"))
        }
    }
}

/// One active filter: its text and the parameters it stands for.
pub(super) type Active = (String, &'static [&'static str]);

fn de(ctx: &Ctx) -> bool {
    ctx.lang == Lang::De
}

fn years_text(ctx: &Ctx, years: Years) -> Option<Active> {
    let de = de(ctx);
    let text = match (years.from, years.to) {
        (Some(from), Some(to)) if from == to => from.to_string(),
        (Some(from), Some(to)) => format!("{from} – {to}"),
        (Some(from), None) => format!("{} {from}", if de { "Ab" } else { "From" }),
        (None, Some(to)) => format!("{} {to}", if de { "Bis" } else { "Up to" }),
        (None, None) => return None,
    };
    Some((text, &["year_from", "year_to"]))
}

fn year_fields(ctx: &Ctx, years: Years) -> Html {
    let input = |name: &str, value: Option<i32>| {
        html! { input type="number" name=(name) min="1" max="9999" step="1" value=[value]; }
    };
    html! {
        (field(if de(ctx) { "Jahr von" } else { "Year from" }, None, input("year_from", years.from)))
        (field(if de(ctx) { "Jahr bis" } else { "Year to" }, None, input("year_to", years.to)))
    }
}

fn apply_button(ctx: &Ctx) -> Html {
    html! { button.btn.secondary type="submit" { (if de(ctx) { "Anwenden" } else { "Apply" }) } }
}

fn options(all: &[(&str, &str)], current: &str) -> Html {
    html! {
        @for (value, label) in all {
            option value=(value) selected[*value == current] { (label) }
        }
    }
}

/// "Sort by" and the closed filter section of the Discover form; `books` adds where to search.
pub(super) fn discover(ctx: &Ctx, filter: &DiscoverFilter, books: bool, active: bool) -> Html {
    let de = de(ctx);
    let name = |s: Sort| match (s, de) {
        (Sort::Relevance, true) => "Beste Treffer",
        (Sort::Relevance, false) => "Best match",
        (Sort::Popularity, true) => "Bekanntheit",
        (Sort::Popularity, false) => "Popularity",
        (Sort::Newest, true) => "Neueste zuerst",
        (Sort::Newest, false) => "Newest first",
        (Sort::Oldest, true) => "Älteste zuerst",
        (Sort::Oldest, false) => "Oldest first",
        (Sort::Title, true) => "Titel",
        (Sort::Title, false) => "Title",
    };
    let sorts =
        Sort::ALL.map(|(value, s)| (if s == Sort::Relevance { "" } else { value }, name(s)));
    let sort = Sort::ALL
        .iter()
        .find(|(_, s)| *s == filter.sort && *s != Sort::Relevance)
        .map_or("", |(value, _)| value);
    let match_in = match filter.match_in {
        MatchIn::Any => "",
        MatchIn::Title => "title",
        MatchIn::Author => "author",
    };
    html! {
        div.search-options {
            (field(if de { "Sortieren nach" } else { "Sort by" }, None, html! {
                select name="sort" { (options(&sorts, sort)) }
            }))
            details open[active] {
                summary { "Filter" }
                div.filter-fields {
                    (year_fields(ctx, filter.years))
                    (field(if de { "Originalsprache" } else { "Original language" }, None, html! {
                        select name="language" {
                            option value="" { (if de { "Alle" } else { "All" }) }
                            // A code from the address that is not offered stays chosen.
                            @let offered = crate::languages::offered(de);
                            @if let Some(code) = filter.language && !offered.iter().any(|(c, _)| *c == code) {
                                option value=(code) selected { (language_name(code, de)) }
                            }
                            (options(&offered, filter.language.unwrap_or_default()))
                        }
                    }))
                    @if books {
                        (field(if de { "Suchen in" } else { "Search in" }, None, html! {
                            select name="match" {
                                (options(&if de {
                                    [("", "Titel und Autor"), ("title", "Titel"), ("author", "Autor")]
                                } else {
                                    [("", "Title and author"), ("title", "Title"), ("author", "Author")]
                                }, match_in))
                            }
                        }))
                    }
                    label.check {
                        input type="checkbox" name="status" value="new" checked[filter.only_new];
                        span { (hide_known(de)) }
                    }
                    (apply_button(ctx))
                }
            }
        }
    }
}

fn hide_known(de: bool) -> &'static str {
    if de {
        "Vorhandenes und Angefragtes ausblenden"
    } else {
        "Hide what is here or requested"
    }
}

fn language_name(code: &'static str, de: bool) -> &'static str {
    crate::languages::name(code, de).unwrap_or(code)
}

pub(super) fn discover_active(ctx: &Ctx, filter: &DiscoverFilter) -> Vec<Active> {
    let de = de(ctx);
    let mut active: Vec<Active> = years_text(ctx, filter.years).into_iter().collect();
    if let Some(code) = filter.language {
        let label = if de {
            "Originalsprache"
        } else {
            "Original language"
        };
        active.push((
            format!("{label}: {}", language_name(code, de)),
            &["language"],
        ));
    }
    let within = match (filter.match_in, de) {
        (MatchIn::Any, _) => None,
        (MatchIn::Title, true) => Some("Nur im Titel"),
        (MatchIn::Title, false) => Some("Title only"),
        (MatchIn::Author, true) => Some("Nur beim Autor"),
        (MatchIn::Author, false) => Some("Author only"),
    };
    active.extend(within.map(|text| (text.to_owned(), &["match"][..])));
    if filter.only_new {
        active.push((hide_known(de).to_owned(), &["status"]));
    }
    active
}

/// The library search keeps both in one closed section, so the first titles stay in view.
pub(super) fn library(ctx: &Ctx, filter: &TitleFilter, searching: bool) -> Html {
    let de = de(ctx);
    let name = |s: TitleSort| match (s, de) {
        (TitleSort::Relevance, true) => "Beste Treffer",
        (TitleSort::Relevance, false) => "Best match",
        (TitleSort::Added, true) => "Zuletzt hinzugefügt",
        (TitleSort::Added, false) => "Recently added",
        (TitleSort::Newest, true) => "Neueste zuerst",
        (TitleSort::Newest, false) => "Newest first",
        (TitleSort::Oldest, true) => "Älteste zuerst",
        (TitleSort::Oldest, false) => "Oldest first",
        (TitleSort::Name, true) => "Name",
        (TitleSort::Name, false) => "Name",
    };
    // The default is the empty value: it changes with the search text.
    let default = if searching {
        TitleSort::Relevance
    } else {
        TitleSort::Name
    };
    let sorts: Vec<(&str, &str)> = TitleSort::ALL
        .iter()
        .filter(|(_, s)| searching || *s != TitleSort::Relevance)
        .map(|(value, s)| (if *s == default { "" } else { value }, name(*s)))
        .collect();
    let sort = TitleSort::ALL
        .iter()
        .find(|(_, s)| Some(*s) == filter.sort && *s != default)
        .map_or("", |(value, _)| value);
    html! {
        details.search-options open[*filter != TitleFilter::default()] {
            summary { (if de { "Sortieren und filtern" } else { "Sort and filter" }) }
            div.filter-fields {
                (field(if de { "Sortieren nach" } else { "Sort by" }, None, html! {
                    select name="sort" { (options(&sorts, sort)) }
                }))
                (year_fields(ctx, filter.years))
                (apply_button(ctx))
            }
        }
    }
}

pub(super) fn library_active(ctx: &Ctx, filter: &TitleFilter) -> Vec<Active> {
    years_text(ctx, filter.years).into_iter().collect()
}

/// The address without any of the active filters.
pub(super) fn reset(address: &Address, active: &[Active]) -> String {
    let dropped: Vec<(&'static str, Option<&str>)> = active
        .iter()
        .flat_map(|(_, names)| names.iter().map(|n| (*n, None)))
        .collect();
    address.with(&dropped)
}

/// Active filters as links that remove them, next to the number of hits.
pub(super) fn chips(ctx: &Ctx, address: &Address, active: &[Active], count: &str) -> Html {
    if active.is_empty() {
        return html! {};
    }
    let de = de(ctx);
    html! {
        div.chips {
            strong { (count) }
            @for (text, names) in active {
                @let dropped: Vec<_> = names.iter().map(|n| (*n, None)).collect();
                a.chip href=(address.with(&dropped))
                    aria-label=(format!("{}: {text}", if de { "Filter entfernen" } else { "Remove filter" })) {
                    (text) (icon("close"))
                }
            }
            a href=(reset(address, active)) { (reset_label(ctx)) }
        }
    }
}

pub(super) fn reset_label(ctx: &Ctx) -> &'static str {
    if de(ctx) {
        "Filter zurücksetzen"
    } else {
        "Reset filters"
    }
}

/// Nothing found with filters: names them and offers to drop them.
pub(super) fn empty_filtered(ctx: &Ctx, address: &Address, active: &[Active]) -> Html {
    let names: Vec<&str> = active.iter().map(|(text, _)| text.as_str()).collect();
    let (title, text) = if de(ctx) {
        ("Kein Treffer mit diesen Filtern", "Aktiv")
    } else {
        ("No hits with these filters", "Active")
    };
    super::pages::empty(
        "search",
        title,
        &format!("{text}: {}.", names.join(", ")),
        Some((&reset(address, active), reset_label(ctx))),
    )
}

/// Shown when the address carries a filter that does not exist; the page then ignores all.
pub(super) fn invalid(ctx: &Ctx) -> Html {
    html! {
        p.notice role="alert" {
            (icon("warning"))
            (if de(ctx) { "Diese Filter gibt es so nicht. Die Treffer sind ungefiltert." }
             else { "These filters are not valid. The hits are not filtered." })
        }
    }
}

/// Hits a filter left out because their year or language is unknown.
pub(super) fn left_out(ctx: &Ctx, unknown: usize) -> Html {
    html! {
        @if unknown > 0 {
            p.caption {
                (match (de(ctx), unknown) {
                    (true, 1) => "1 Treffer fehlt hier, weil Jahr oder Sprache nicht bekannt ist.".to_owned(),
                    (true, n) => format!("{n} Treffer fehlen hier, weil Jahr oder Sprache nicht bekannt ist."),
                    (false, 1) => "1 hit is missing here because its year or language is unknown.".to_owned(),
                    (false, n) => format!("{n} hits are missing here because their year or language is unknown."),
                })
            }
        }
    }
}
