//! "Übernahme" page (M2a phase 8; R07, D23): read Sonarr, Radarr, Prowlarr or Mediarium, look at
//! the preview, choose what to take over, enter hidden keys. The source key goes in once and
//! stays in the secret store until the takeover.

use axum::response::Response;
use maud::{Markup, html};
use serde_json::Value;

use super::pages::{api_form, field};
use super::{Ctx, Head, Nav, PageError, icon, shell};
use crate::audiobookshelf::Server;
use crate::importer::Preview;

pub struct TakeoverTexts {
    pub nav: &'static str,
    pub subtitle: &'static str,
    pub read_heading: &'static str,
    pub read_hint: &'static str,
    pub source: &'static str,
    pub url: &'static str,
    pub api_key: &'static str,
    pub read: &'static str,
    pub preview_heading: &'static str,
    pub wishes: &'static str,
    pub indexers: &'static str,
    pub clients: &'static str,
    pub blocklist: &'static str,
    pub language: &'static str,
    pub folders: &'static str,
    pub notes: &'static str,
    pub key_needed: &'static str,
    pub key_present: &'static str,
    pub shadow: &'static str,
    pub shadow_hint: &'static str,
    pub apply: &'static str,
    pub apply_confirm: &'static str,
    pub applied: &'static str,
    pub discard: &'static str,
    pub none: &'static str,
    pub abs_heading: &'static str,
    pub abs_hint: &'static str,
    pub abs_name: &'static str,
    pub abs_token: &'static str,
    pub abs_token_hint: &'static str,
    pub abs_add: &'static str,
    pub abs_read: &'static str,
    pub abs_not_read: &'static str,
    pub abs_libraries: &'static str,
    pub abs_items: &'static str,
    pub abs_path: &'static str,
    pub abs_path_hint: &'static str,
    pub abs_ebook_path: &'static str,
    pub abs_create: &'static str,
    pub abs_users: &'static str,
    pub abs_profile: &'static str,
    pub abs_unmapped: &'static str,
    pub abs_save: &'static str,
    pub abs_import: &'static str,
    pub abs_import_confirm: &'static str,
    pub abs_report: &'static str,
    pub abs_delete_confirm: &'static str,
}

pub const DE: TakeoverTexts = TakeoverTexts {
    nav: "Übernahme",
    subtitle: "Wünsche, Indexer, Download-Wege und Sperrliste aus Sonarr, Radarr, Prowlarr oder Mediarium; Bibliotheken und Hörfortschritt aus Audiobookshelf",
    read_heading: "Quelle lesen",
    read_hint: "Das Programm liest nur (GET) und ändert an der Quelle nichts. Versteckte Schlüssel trägst du bei der Übernahme ein; sie landen nur im Geheimnisspeicher.",
    source: "Quelle",
    url: "Adresse",
    api_key: "API-Schlüssel der Quelle",
    read: "Lesen und Vorschau zeigen",
    preview_heading: "Vorschau",
    wishes: "Wünsche (überwacht, ohne Datei)",
    indexers: "Indexer",
    clients: "Download-Wege",
    blocklist: "Sperrliste",
    language: "Pflichtsprache für alle Bibliotheken",
    folders: "Ordner der Quelle (als Bibliothek hier anlegen)",
    notes: "Hinweise",
    key_needed: "Schlüssel nötig",
    key_present: "Schlüssel kommt mit",
    shadow: "Schattenbetrieb: suchen und entscheiden, aber nichts herunterladen, bis du umschaltest",
    shadow_hint: "Empfohlen, solange die Quelle weiterläuft. Umschalten auf der Seite Erwerb.",
    apply: "Übernehmen",
    apply_confirm: "Die gewählten Teile übernehmen? Indexer und Download-Wege ohne Schlüssel bleiben aus.",
    applied: "Übernommen",
    discard: "Verwerfen",
    none: "Noch keine Vorschau.",
    abs_heading: "Audiobookshelf",
    abs_hint: "Bibliotheken und Hörfortschritt je Nutzer, nur lesend (GET) über die API; Audiobookshelf bleibt unverändert. Der Token eines Administrators liegt verschlüsselt im Geheimnisspeicher. Eine Calibre-Bibliothek brauchst du nicht zu übernehmen: leg ihren Ordner unter Medienordner als Bibliothek „Bücher“ an, die Datei metadata.opf neben jedem Buch wird gelesen.",
    abs_name: "Name",
    abs_token: "API-Token",
    abs_token_hint: "Audiobookshelf, Einstellungen, Benutzer, Administrator: der Token",
    abs_add: "Server eintragen",
    abs_read: "Bibliotheken und Nutzer lesen",
    abs_not_read: "Noch nicht gelesen.",
    abs_libraries: "Bibliotheken",
    abs_items: "Einträge",
    abs_path: "Ordner hier",
    abs_path_hint: "Derselbe Ordner, den Audiobookshelf liest, wie ihn dieser Server sieht",
    abs_ebook_path: "Ordner der E-Books (nur wenn sie getrennt liegen)",
    abs_create: "Bibliothek anlegen",
    abs_users: "Nutzer und Profile",
    abs_profile: "Profil",
    abs_unmapped: "nicht übernehmen",
    abs_save: "Speichern",
    abs_import: "Hörfortschritt übernehmen",
    abs_import_confirm: "Den Fortschritt der zugeordneten Nutzer übernehmen? Neuerer Fortschritt hier bleibt erhalten.",
    abs_report: "Ergebnis",
    abs_delete_confirm: "Server entfernen? Schon übernommener Fortschritt bleibt.",
};

pub const EN: TakeoverTexts = TakeoverTexts {
    nav: "Takeover",
    subtitle: "Wishes, indexers, download ways and blocklist from Sonarr, Radarr, Prowlarr or Mediarium; libraries and listening progress from Audiobookshelf",
    read_heading: "Read a source",
    read_hint: "The program only reads (GET) and changes nothing at the source. Hidden keys are entered at the takeover; they land only in the secret store.",
    source: "Source",
    url: "Address",
    api_key: "API key of the source",
    read: "Read and preview",
    preview_heading: "Preview",
    wishes: "Wishes (monitored, no file)",
    indexers: "Indexers",
    clients: "Download ways",
    blocklist: "Blocklist",
    language: "Required language for all libraries",
    folders: "Folders of the source (add them as libraries here)",
    notes: "Notes",
    key_needed: "key needed",
    key_present: "key comes along",
    shadow: "Shadow mode: search and decide, but download nothing until you switch",
    shadow_hint: "Recommended while the source keeps running. Switch on the Acquisition page.",
    apply: "Take over",
    apply_confirm: "Take over the chosen parts? Indexers and download ways without a key stay off.",
    applied: "Taken over",
    discard: "Discard",
    none: "No preview yet.",
    abs_heading: "Audiobookshelf",
    abs_hint: "Libraries and listening progress per user, read only (GET) through the API; Audiobookshelf stays unchanged. An administrator's token is kept encrypted in the secret store. A Calibre library needs no takeover: add its folder under media folders as a \"Books\" library, the metadata.opf beside each book is read.",
    abs_name: "Name",
    abs_token: "API token",
    abs_token_hint: "Audiobookshelf, settings, users, administrator: the token",
    abs_add: "Add server",
    abs_read: "Read libraries and users",
    abs_not_read: "Not read yet.",
    abs_libraries: "Libraries",
    abs_items: "items",
    abs_path: "Folder here",
    abs_path_hint: "The same folder Audiobookshelf reads, as this server sees it",
    abs_ebook_path: "E-book folder (only when kept apart)",
    abs_create: "Add library",
    abs_users: "Users and profiles",
    abs_profile: "Profile",
    abs_unmapped: "do not take over",
    abs_save: "Save",
    abs_import: "Take over listening progress",
    abs_import_confirm: "Take over the progress of the mapped users? Newer progress here is kept.",
    abs_report: "Result",
    abs_delete_confirm: "Remove this server? Progress already taken over stays.",
};

fn list(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn preview_card(ctx: &Ctx, p: &Preview) -> Markup {
    let t = ctx.t.imp;
    let s = &p.snapshot;
    let wishes = list(&s["wishes"]);
    let indexers = list(&s["indexers"]);
    let clients = list(&s["clients"]);
    let blocklist = list(&s["blocklist"]);
    let folders = list(&s["folders"]);
    let notes = list(&s["notes"]);
    let language = s["language"].as_str();
    html! {
        article.card.preview data-preview=(p.id) {
            h3 { (t.preview_heading) " · " (p.kind.as_str()) " · " span.code { (p.url) } " · " time data-ts=(p.created_at) {} }
            @if let Some(at) = p.applied_at {
                p { span.badge.tone-positive { (icon("success")) (t.applied) " " time data-ts=(at) {} } }
                @if let Some(r) = &p.result { pre.code.small { (serde_json::to_string_pretty(r).unwrap_or_default()) } }
            } @else {
                (api_form(&format!("/api/v1/importer/previews/{}/apply", p.id), "POST", "reload", html! {
                    fieldset {
                        label.check { input type="checkbox" name="wishes" checked[!wishes.is_empty()]; span { (t.wishes) " · " (wishes.len()) } }
                        ul.compact { @for w in wishes.iter().take(50) { li { (w["name"].as_str().unwrap_or("?")) @if let Some(y) = w["year"].as_i64() { " (" (y) ")" } " · " (w["kind"].as_str().unwrap_or("")) } } }
                    }
                    fieldset {
                        label.check { input type="checkbox" name="indexers" checked[!indexers.is_empty()]; span { (t.indexers) " · " (indexers.len()) } }
                        @for (n, ix) in indexers.iter().enumerate() {
                            div.row data-indexer=(ix["name"].as_str().unwrap_or("")) {
                                span { strong { (ix["name"].as_str().unwrap_or("?")) } " · " (ix["protocol"].as_str().unwrap_or("")) " · " span.code { (ix["url"].as_str().unwrap_or("")) } }
                                @if ix["needs_key"].as_bool() == Some(true) {
                                    (field(t.key_needed, None, html! { input type="password" name=(format!("key_{n}")) maxlength="500" autocomplete="off"; }))
                                } @else {
                                    span.badge.tone-positive { (t.key_present) }
                                }
                            }
                        }
                    }
                    fieldset {
                        label.check { input type="checkbox" name="clients" checked[!clients.is_empty()]; span { (t.clients) " · " (clients.len()) } }
                        ul.compact { @for c in &clients { li { (c["name"].as_str().unwrap_or("?")) " · " (c["kind"].as_str().unwrap_or("")) " · " span.code { (c["url"].as_str().unwrap_or("")) } } } }
                    }
                    label.check { input type="checkbox" name="blocklist" checked[!blocklist.is_empty()]; span { (t.blocklist) " · " (blocklist.len()) } }
                    @if let Some(l) = language {
                        label.check { input type="checkbox" name="language" checked; span { (t.language) ": " (l) } }
                    }
                    label.check { input type="checkbox" name="shadow" checked; span { (t.shadow) } }
                    p.field-hint { (t.shadow_hint) }
                    @if !folders.is_empty() {
                        p.caption { (t.folders) ": " @for f in &folders { span.code { (f.as_str().unwrap_or("")) } " " } }
                    }
                    @if !notes.is_empty() {
                        p.caption { (t.notes) ": " @for n in &notes { (n.as_str().unwrap_or("")) br; } }
                    }
                    button.btn.primary type="submit" data-confirm=(t.apply_confirm) { (icon("confirm")) (t.apply) }
                }))
            }
            form data-api=(format!("/api/v1/importer/previews/{}", p.id)) data-method="DELETE" data-next="reload" {
                button.btn.small type="submit" { (icon("delete")) (t.discard) }
                p.form-status role="status" aria-live="polite" {}
            }
        }
    }
}

fn abs_server_card(ctx: &Ctx, s: &Server, profiles: &[(i64, String)]) -> Markup {
    let t = ctx.t.imp;
    let libraries = list(&s.libraries);
    html! {
        article.card data-abs=(s.name) {
            h3 { (s.name) " · " span.code { (s.url) } @if let Some(at) = s.read_at { " · " time data-ts=(at) {} } }
            @if let Some(e) = &s.last_error { p.tone-critical { (e) } }
            (api_form(&format!("/api/v1/audiobookshelf/{}/read", s.id), "POST", "reload", html! {
                button.btn type="submit" { (icon("refresh")) (t.abs_read) }
            }))
            @if s.read_at.is_none() { p.caption { (t.abs_not_read) } }
            @if !libraries.is_empty() {
                h4 { (t.abs_libraries) }
                @for l in &libraries {
                    @let audio = l["audiobooks"].as_u64().unwrap_or(0);
                    @let ebooks = l["ebooks"].as_u64().unwrap_or(0);
                    @let folders: Vec<&str> = l["folders"].as_array().map(|f| f.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                    (api_form(&format!("/api/v1/audiobookshelf/{}/libraries", s.id), "POST", "reload", html! {
                        p { strong { (l["name"].as_str().unwrap_or("?")) } " · " (l["items"].as_u64().unwrap_or(0)) " " (t.abs_items)
                            " · " (audio) " audio · " (ebooks) " epub"
                            @for f in &folders { " " span.code { (f) } } }
                        input type="hidden" name="abs_library_id" value=(l["id"].as_str().unwrap_or(""));
                        div.row {
                            (field(t.abs_path, Some(t.abs_path_hint), html! { input type="text" name="path" value=[folders.first()] maxlength="500" required spellcheck="false"; }))
                            @if audio > 0 && ebooks > 0 {
                                (field(t.abs_ebook_path, None, html! { input type="text" name="ebook_path" maxlength="500" spellcheck="false"; }))
                            }
                        }
                        button.btn type="submit" { (icon("folder-add")) (t.abs_create) }
                    }))
                }
            }
            @if !s.users.is_empty() {
                h4 { (t.abs_users) }
                @for u in &s.users {
                    (api_form(&format!("/api/v1/audiobookshelf/{}/users/{}", s.id, u.abs_id), "PUT", "reload", html! {
                        div.row {
                            (field(&u.name, None, html! {
                                select name="profile_id" data-type="int" aria-label=(t.abs_profile) {
                                    option value="" selected[u.profile_id.is_none()] { (t.abs_unmapped) }
                                    @for (id, name) in profiles { option value=(id) selected[u.profile_id == Some(*id)] { (name) } }
                                }
                            }))
                            button.btn.small type="submit" { (t.abs_save) }
                        }
                    }))
                }
                form data-api=(format!("/api/v1/audiobookshelf/{}/import", s.id)) data-method="POST" data-next="reload"
                    data-confirm=(t.abs_import_confirm) novalidate {
                    button.btn.primary type="submit" { (icon("confirm")) (t.abs_import) }
                    p.form-status role="status" aria-live="polite" {}
                }
            }
            @if let Some(r) = &s.last_report {
                h4 { (t.abs_report) @if let Some(at) = s.imported_at { " · " time data-ts=(at) {} } }
                pre.code.small { (serde_json::to_string_pretty(r).unwrap_or_default()) }
            }
            form data-api=(format!("/api/v1/audiobookshelf/{}", s.id)) data-method="DELETE" data-next="reload"
                data-confirm=(t.abs_delete_confirm) {
                button.btn.small type="submit" { (icon("delete")) (t.discard) }
                p.form-status role="status" aria-live="polite" {}
            }
        }
    }
}

fn abs_section(ctx: &Ctx, servers: &[Server], profiles: &[(i64, String)]) -> Markup {
    let t = ctx.t.imp;
    html! {
        section.card aria-labelledby="abs-heading" #audiobookshelf {
            h2.card-heading #abs-heading { (t.abs_heading) }
            p.caption { (t.abs_hint) }
            (api_form("/api/v1/audiobookshelf", "POST", "reload", html! {
                div.row {
                    (field(t.abs_name, None, html! { input type="text" name="name" maxlength="80" required; }))
                    (field(t.url, None, html! { input type="text" name="url" placeholder="http://127.0.0.1:13378" maxlength="500" required spellcheck="false"; }))
                    (field(t.abs_token, Some(t.abs_token_hint), html! { input type="password" name="token" maxlength="2000" autocomplete="off" required; }))
                }
                button.btn.primary type="submit" { (icon("link")) (t.abs_add) }
            }))
        }
        @for s in servers { (abs_server_card(ctx, s, profiles)) }
    }
}

pub(crate) async fn page(ctx: Ctx) -> Result<Response, PageError> {
    let t = ctx.t.imp;
    let (previews, abs, profiles) =
        ctx.store(|s| Ok((s.importer_previews()?, s.abs_servers()?, s.abs_profiles()?)))?;
    let content = html! {
        section.card aria-labelledby="read-heading" {
            h2.card-heading #read-heading { (t.read_heading) }
            p.caption { (t.read_hint) }
            (api_form("/api/v1/importer/previews", "POST", "reload", html! {
                div.row {
                    (field(t.source, None, html! {
                        select name="kind" {
                            option value="mediarium" { "Mediarium" }
                            option value="radarr" { "Radarr" }
                            option value="sonarr" { "Sonarr" }
                            option value="prowlarr" { "Prowlarr" }
                        }
                    }))
                    (field(t.url, None, html! { input type="text" name="url" placeholder="http://127.0.0.1:7878" maxlength="500" required spellcheck="false"; }))
                    (field(t.api_key, None, html! { input type="password" name="api_key" maxlength="500" autocomplete="off" required; }))
                }
                button.btn.primary type="submit" { (icon("search")) (t.read) }
            }))
        }
        @if previews.is_empty() { p.caption { (t.none) } }
        @for p in &previews { (preview_card(&ctx, p)) }
        (abs_section(&ctx, &abs, &profiles))
    };
    Ok(shell(
        &ctx,
        Head {
            title: t.nav,
            subtitle: Some(t.subtitle),
            nav: Nav::Takeover,
            scripts: &[],
        },
        content,
    ))
}
