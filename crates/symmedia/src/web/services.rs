//! "Dienste" page (D103): every outside service with what it is for, what is missing without
//! it and its last real answer; the TMDB key is entered here. Acquisition adapters and outside
//! media servers show their state and lead to the page where they are set up.

use axum::response::Response;
use maud::{Html, html};

use super::pages::{api_form, field};
use super::{Ctx, Head, Nav, PageError, icon, shell, time};
use crate::services::{Condition, Entry, Group};

pub struct SvcTexts {
    pub nav: &'static str,
    pub subtitle: &'static str,
    pub attention_label: &'static str,
    pub attention_notice: &'static str,
    pub sources_heading: &'static str,
    pub sources_hint: &'static str,
    pub col_service: &'static str,
    pub col_for: &'static str,
    pub col_without: &'static str,
    pub col_state: &'static str,
    pub key_needed: &'static str,
    pub no_key_needed: &'static str,
    pub state_ok: &'static str,
    pub state_unknown: &'static str,
    pub state_missing_key: &'static str,
    pub state_rejected: &'static str,
    pub state_unreachable: &'static str,
    pub state_disabled: &'static str,
    pub since: &'static str,
    pub last_answer: &'static str,
    pub rejected_hint: &'static str,
    pub get_key: &'static str,
    pub adapters_heading: &'static str,
    pub adapters_hint: &'static str,
    pub adapters_none: &'static str,
    pub group_indexers: &'static str,
    pub group_downloads: &'static str,
    pub group_foreign: &'static str,
    pub edit: &'static str,
    pub storage_heading: &'static str,
    pub storage_hint: &'static str,
    pub storage_free: &'static str,
    pub storage_of: &'static str,
    pub storage_reserve: &'static str,
    pub state_low_space: &'static str,
    pub low_space_hint: &'static str,
    pub reserve_label: &'static str,
    pub reserve_hint: &'static str,
    pub save: &'static str,
    /// Per source: what for, what is missing without it.
    pub tmdb: (&'static str, &'static str),
    pub wikidata: (&'static str, &'static str),
    pub tvmaze: (&'static str, &'static str),
    pub openlibrary: (&'static str, &'static str),
    pub wikipedia: (&'static str, &'static str),
    pub commons: (&'static str, &'static str),
}

pub const DE: SvcTexts = SvcTexts {
    nav: "Dienste",
    subtitle: "Externe Dienste, wofür der Server sie braucht und ob sie gerade antworten.",
    attention_label: "braucht einen Blick",
    attention_notice: "Mindestens ein Dienst braucht einen Blick. Was ohne ihn fehlt, steht in seiner Zeile.",
    sources_heading: "Bilder, Beschreibungen und Fakten",
    sources_hint: "Der Zustand ist die letzte echte Antwort bei einer Abfrage des Servers. Für diese Seite fragt er nichts zusätzlich ab.",
    col_service: "Dienst",
    col_for: "Wofür",
    col_without: "Ohne diesen Dienst",
    col_state: "Zustand",
    key_needed: "eigener Schlüssel nötig",
    no_key_needed: "ohne Schlüssel",
    state_ok: "Antwortet",
    state_unknown: "Noch nicht gefragt",
    state_missing_key: "Kein Schlüssel",
    state_rejected: "Schlüssel abgelehnt",
    state_unreachable: "Nicht erreichbar",
    state_disabled: "Aus",
    since: "seit",
    last_answer: "zuletzt",
    rejected_hint: "TMDB hat den gespeicherten Schlüssel abgelehnt. Trag unten einen gültigen ein; danach sucht der Server die fehlenden Bilder erneut.",
    get_key: "Schlüssel bei themoviedb.org anlegen (kostenloses Konto)",
    adapters_heading: "Erwerb und fremde Server",
    adapters_hint: "Eingerichtet werden sie auf ihren eigenen Seiten; hier steht nur, ob der letzte Aufruf geklappt hat.",
    adapters_none: "Keine Indexer, Download-Wege oder fremden Server eingerichtet.",
    group_indexers: "Indexer",
    group_downloads: "Download",
    group_foreign: "Fremder Server",
    edit: "Öffnen",
    storage_heading: "Speicher",
    storage_hint: "Laufwerke, auf die der Server schreibt. Die eingebauten Downloads lassen die Reserve frei: Ein neuer Download beginnt erst, wenn er samt Entpacken darüber Platz hat, ein laufender wartet an der Reserve, bis wieder Platz ist.",
    storage_free: "frei",
    storage_of: "von",
    storage_reserve: "Reserve",
    state_low_space: "Speicher knapp",
    low_space_hint: "Weniger frei als die Reserve: Die eingebauten Downloads warten. Platz schaffen (Papierkorb leeren, Downloads entfernen) oder die Reserve senken.",
    reserve_label: "Reserve in GB",
    reserve_hint: "Platz, den die eingebauten Downloads nie belegen. Für Entpacken, Importe und Cover. 0 schaltet die Reserve aus.",
    save: "Reserve speichern",
    tmdb: (
        "Cover, Hintergrundbilder und Beschreibungen für Filme und Serien (nur Anzeige, nie an Agenten)",
        "Filme ohne Bilddatei neben dem Film bleiben ohne Cover, Beschreibungen fehlen öfter",
    ),
    wikidata: (
        "Erkennt Filme; Jahr, Genres, Besetzung, Altersfreigaben und Trailer",
        "Neue Filme werden nicht erkannt, Fakten und Trailer fehlen",
    ),
    tvmaze: (
        "Erkennt Serien und Folgen; Serienbilder",
        "Neue Serien und Folgen werden nicht erkannt",
    ),
    openlibrary: (
        "Erkennt Bücher und Hörbücher; Buchcover",
        "Neue Bücher bleiben ohne Daten und Cover",
    ),
    wikipedia: (
        "Kritikerstimmen auf der Titelseite",
        "Die Titelseite zeigt keine Kritiken",
    ),
    commons: ("Porträts der Besetzung", "Besetzung ohne Fotos"),
};

pub const EN: SvcTexts = SvcTexts {
    nav: "Services",
    subtitle: "Outside services, what the server needs them for and whether they answer.",
    attention_label: "needs a look",
    attention_notice: "At least one service needs a look. Its row says what is missing without it.",
    sources_heading: "Pictures, descriptions and facts",
    sources_hint: "The state is the last real answer to one of the server's lookups. This page asks nothing extra.",
    col_service: "Service",
    col_for: "For",
    col_without: "Without it",
    col_state: "State",
    key_needed: "own key needed",
    no_key_needed: "no key",
    state_ok: "Answers",
    state_unknown: "Not asked yet",
    state_missing_key: "No key",
    state_rejected: "Key refused",
    state_unreachable: "Unreachable",
    state_disabled: "Off",
    since: "since",
    last_answer: "last",
    rejected_hint: "TMDB refused the stored key. Enter a valid one below; the server then looks for the missing pictures again.",
    get_key: "Get a key at themoviedb.org (free account)",
    adapters_heading: "Acquisition and outside servers",
    adapters_hint: "They are set up on their own pages; this only shows whether the last call worked.",
    adapters_none: "No indexers, download ways or outside servers set up.",
    group_indexers: "Indexer",
    group_downloads: "Download",
    group_foreign: "Outside server",
    edit: "Open",
    storage_heading: "Storage",
    storage_hint: "Drives the server writes to. The built-in downloads leave the reserve free: a new download starts only when it and its unpacking fit above it, a running one waits at the reserve until there is space again.",
    storage_free: "free",
    storage_of: "of",
    storage_reserve: "reserve",
    state_low_space: "Storage low",
    low_space_hint: "Less free than the reserve: the built-in downloads wait. Make room (empty the trash, remove downloads) or lower the reserve.",
    reserve_label: "Reserve in GB",
    reserve_hint: "Space the built-in downloads never take. For unpacking, imports and covers. 0 turns the reserve off.",
    save: "Save reserve",
    tmdb: (
        "Covers, backdrops and descriptions of movies and series (display only, never to agents)",
        "Movies without a picture file next to them have no cover, descriptions are missing more often",
    ),
    wikidata: (
        "Recognizes movies; year, genres, cast, age ratings and trailers",
        "New movies are not recognized, facts and trailers are missing",
    ),
    tvmaze: (
        "Recognizes series and episodes; series pictures",
        "New series and episodes are not recognized",
    ),
    openlibrary: (
        "Recognizes books and audiobooks; book covers",
        "New books stay without data and covers",
    ),
    wikipedia: (
        "Critics' voices on the title page",
        "The title page shows no reviews",
    ),
    commons: ("Portraits of the cast", "Cast without photos"),
};

fn purpose(s: &SvcTexts, id: &str) -> (&'static str, &'static str) {
    match id {
        "tmdb" => s.tmdb,
        "wikidata" => s.wikidata,
        "tvmaze" => s.tvmaze,
        "openlibrary" => s.openlibrary,
        "wikipedia" => s.wikipedia,
        _ => s.commons,
    }
}

fn badge(s: &SvcTexts, e: &Entry) -> Html {
    let (label, tone) = match e.state {
        Condition::Ok => (s.state_ok, "positive"),
        Condition::Unknown => (s.state_unknown, "neutral"),
        Condition::MissingKey => (s.state_missing_key, "warning"),
        Condition::Rejected => (s.state_rejected, "critical"),
        Condition::Unreachable if e.attention => (s.state_unreachable, "critical"),
        Condition::Unreachable => (s.state_unreachable, "warning"),
        Condition::Disabled => (s.state_disabled, "neutral"),
        Condition::LowSpace => (s.state_low_space, "critical"),
        Condition::Error => ("", "critical"),
    };
    html! {
        @if e.state == Condition::Error {
            span.badge.tone-critical { (icon("warning")) (e.detail.as_deref().unwrap_or("")) }
        } @else {
            span.badge class=(format!("tone-{tone}")) {
                @if e.attention { (icon("warning")) }
                (label)
            }
            @if let Some(since) = e.since.filter(|_| e.state != Condition::Ok) {
                p.caption { (s.since) " " (time(since)) @if let Some(d) = &e.detail { " · " (d) } }
            } @else if let Some(at) = e.checked_at {
                p.caption { (s.last_answer) " " (time(at)) }
            }
        }
    }
}

pub(crate) async fn page(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t;
    let s = t.svc;
    let state = ctx.state.clone();
    let entries = ctx.store(|store| crate::services::current(&state, store))?;
    let (sources, rest): (Vec<&Entry>, Vec<&Entry>) =
        entries.iter().partition(|e| e.group == Group::Metadata);
    let (drives, adapters): (Vec<&Entry>, Vec<&Entry>) =
        rest.into_iter().partition(|e| e.group == Group::Storage);
    let reserve_gb = ctx.store(|st| st.disk_reserve_gb())?;
    let may_set_reserve = ctx.has(symmedia_domain::permissions::Permission::AcquisitionManage);
    let tmdb = sources.iter().find(|e| e.id == "tmdb");
    let key_set = tmdb.and_then(|e| e.key).unwrap_or(false);
    let content = html! {
        @if entries.iter().any(|e| e.attention) {
            p.notice { (icon("warning")) (s.attention_notice) }
        }
        section.card {
            h2.card-heading { (s.sources_heading) }
            p.caption { (s.sources_hint) }
            table.list.wrapping.sources {
                thead { tr { th { (s.col_service) } th { (s.col_for) } th { (s.col_without) } th { (s.col_state) } } }
                tbody {
                    @for e in &sources {
                        @let (what, without) = purpose(s, &e.id);
                        tr data-service=(e.id) {
                            td {
                                @if e.id == "tmdb" { a href="#tmdb" { strong { (e.name) } } } @else { strong { (e.name) } }
                                p.caption { (if e.key.is_some() { s.key_needed } else { s.no_key_needed }) }
                            }
                            td data-label=(s.col_for) { (what) }
                            td data-label=(s.col_without) { (without) }
                            td { (badge(s, e)) }
                        }
                    }
                }
            }
        }
        section.card #tmdb {
            h2.card-heading { (icon("key")) " TMDB" }
            @if tmdb.is_some_and(|e| e.state == Condition::Rejected) {
                p.notice { (icon("warning")) (s.rejected_hint) }
            } @else if tmdb.is_some_and(|e| e.attention) {
                p.notice { (icon("warning")) (t.posters_missing_notice) }
            }
            p { (t.artwork_text) }
            p.caption { (if key_set { t.artwork_key_set } else { t.artwork_key_unset }) }
            p { a href="https://www.themoviedb.org/settings/api" rel="noopener noreferrer" target="_blank" { (s.get_key) } }
            (api_form("/api/v1/settings", "PATCH", "reload", html! {
                (field(t.artwork_key, Some(t.artwork_key_hint), html! {
                    input type="password" name="tmdb_api_key" maxlength="2048" autocomplete="off" spellcheck="false";
                }))
                @if key_set {
                    label.check { input type="checkbox" name="clear_tmdb_api_key"; span { (t.artwork_key_clear) } }
                }
                div.actions { button.btn.primary type="submit" { (t.save_settings) } }
            }))
            p.caption { (t.artwork_footer) }
        }
        section.card #storage {
            h2.card-heading { (s.storage_heading) }
            p.caption { (s.storage_hint) }
            @if drives.iter().any(|e| e.attention) {
                p.notice { (icon("warning")) (s.low_space_hint) }
            }
            table.list.wrapping {
                tbody {
                    @for e in &drives {
                        tr data-service=(e.id) {
                            td { span.code { (e.name) } }
                            td {
                                @if let Some(v) = &e.storage {
                                    (bytes(v.free_bytes)) " " (s.storage_free) " " (s.storage_of) " " (bytes(v.total_bytes))
                                    p.caption { (s.storage_reserve) " " (bytes(v.reserve_bytes)) }
                                }
                            }
                            td { (badge(s, e)) }
                        }
                    }
                }
            }
            @if may_set_reserve {
                (api_form("/api/v1/acquisition/settings", "PUT", "reload", html! {
                    (field(s.reserve_label, Some(s.reserve_hint), html! {
                        input type="number" name="disk_reserve_gb" min="0" max="100000" step="1" value=(reserve_gb) data-type="int";
                    }))
                    div.actions { button.btn.primary type="submit" { (s.save) } }
                }))
            }
        }
        section.card {
            h2.card-heading { (s.adapters_heading) }
            p.caption { (s.adapters_hint) }
            @if adapters.is_empty() {
                p { (s.adapters_none) }
            } @else {
                table.list.wrapping {
                    thead { tr { th { (s.col_service) } th { (s.col_state) } th {} } }
                    tbody {
                        @for e in &adapters {
                            @let (kind, href) = match e.group {
                                Group::Indexers => (s.group_indexers, "/manage/acquisition"),
                                Group::Foreign => (s.group_foreign, "/manage/cleanup"),
                                _ => (s.group_downloads, "/manage/acquisition"),
                            };
                            tr data-service=(e.id) {
                                td { strong { (e.name) } p.caption { (kind) } }
                                td { (badge(s, e)) }
                                td { a href=(href) { (s.edit) } }
                            }
                        }
                    }
                }
            }
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: s.nav,
            subtitle: Some(s.subtitle),
            nav: Nav::Services,
            scripts: &[],
        },
        content,
    ))
}

/// Decimal units as drives are sold: "33 MB", "4.6 TB".
fn bytes(b: u64) -> String {
    const UNITS: [(&str, u64); 4] = [
        ("TB", 1_000_000_000_000),
        ("GB", 1_000_000_000),
        ("MB", 1_000_000),
        ("kB", 1_000),
    ];
    for (unit, size) in UNITS {
        if b >= size {
            let v = b as f64 / size as f64;
            return if v < 10.0 {
                format!("{v:.1} {unit}")
            } else {
                format!("{v:.0} {unit}")
            };
        }
    }
    format!("{b} B")
}
