//! "Aufräumen" page (M2a phase 7; R23, R38, ADR 0004): cleanup rules with their live preview,
//! foreign history sources with completeness and freshness, the trash with restore, and open
//! journal entries. Every action is a form against the API (one authorization path).

use axum::response::Response;
use maud::{Html, html};
use serde_json::Value;
use symmedia_domain::permissions::Libraries;

use super::pages::{api_form, field};
use super::{Ctx, Head, Nav, PageError, icon, shell};
use crate::foreign::Server;
use crate::retention::{JournalEntry, RuleRow, TrashEntry};

pub struct CleanTexts {
    pub nav: &'static str,
    pub subtitle: &'static str,
    pub rules_heading: &'static str,
    pub rules_hint: &'static str,
    pub rules_none: &'static str,
    pub watched_days: &'static str,
    pub max_per_run: &'static str,
    pub fresh_hours: &'static str,
    pub library: &'static str,
    pub all_movie_libraries: &'static str,
    pub automatic: &'static str,
    pub automatic_hint: &'static str,
    pub enabled: &'static str,
    pub save: &'static str,
    pub edit: &'static str,
    pub delete: &'static str,
    pub delete_rule_confirm: &'static str,
    pub add_rule: &'static str,
    pub preview: &'static str,
    pub blocked: &'static str,
    pub nothing_due: &'static str,
    pub over_limit: &'static str,
    pub skipped_keep: &'static str,
    pub skipped_progress: &'static str,
    pub run: &'static str,
    pub run_confirm: &'static str,
    pub last_run: &'static str,
    pub watched: &'static str,
    pub foreign_heading: &'static str,
    pub foreign_hint: &'static str,
    pub foreign_none: &'static str,
    pub kind: &'static str,
    pub url: &'static str,
    pub token: &'static str,
    pub token_hint: &'static str,
    pub complete_at: &'static str,
    pub never_complete: &'static str,
    pub items: &'static str,
    pub sync: &'static str,
    pub add_foreign: &'static str,
    pub delete_foreign_confirm: &'static str,
    pub trash_heading: &'static str,
    pub trash_hint: &'static str,
    pub trash_none: &'static str,
    pub deletable_after: &'static str,
    pub restore: &'static str,
    pub journal_heading: &'static str,
    pub journal_hint: &'static str,
}

pub const DE: CleanTexts = CleanTexts {
    nav: "Aufräumen",
    subtitle: "Gesehenes nach Regeln in den Papierkorb, wiederherstellbar bis zum Fristende",
    rules_heading: "Regeln",
    rules_hint: "Eine Regel verschiebt gesehene Filme nach ihrer Frist in den Papierkorb. Titel mit „Behalten“ und angefangene Filme bleiben. Nichts geht, solange ein Fremdverlauf unvollständig oder zu alt ist.",
    rules_none: "Noch keine Regel. Ohne Regel räumt das Programm nichts auf.",
    watched_days: "Tage nach dem Ansehen",
    max_per_run: "Höchstens je Lauf",
    fresh_hours: "Fremdverlauf höchstens (Stunden alt)",
    library: "Bibliothek",
    all_movie_libraries: "alle Filmbibliotheken",
    automatic: "Automatisch stündlich ausführen",
    automatic_hint: "Ohne Haken läuft die Regel nur, wenn du sie startest oder einen Vorschlag freigibst.",
    enabled: "Aktiv",
    save: "Speichern",
    edit: "Bearbeiten",
    delete: "Löschen",
    delete_rule_confirm: "Regel löschen? Dateien bleiben unberührt.",
    add_rule: "Regel anlegen",
    preview: "Vorschau",
    blocked: "Gesperrt",
    nothing_due: "Gerade ist nichts fällig.",
    over_limit: "weitere im nächsten Lauf",
    skipped_keep: "mit „Behalten“ geschützt",
    skipped_progress: "angefangen, bleibt",
    run: "Jetzt aufräumen",
    run_confirm: "Die Dateien der Vorschau in den Papierkorb verschieben? Sie bleiben 7 Tage wiederherstellbar.",
    last_run: "Letzter Lauf",
    watched: "gesehen",
    foreign_heading: "Fremdverlauf",
    foreign_hint: "Plex, Jellyfin oder Emby nur lesend: dort Gesehenes zählt beim Aufräumen mit. Jede eingetragene Quelle muss vollständig und frisch abgerufen sein, sonst wird nichts gelöscht.",
    foreign_none: "Keine Quelle eingetragen.",
    kind: "Art",
    url: "Adresse",
    token: "Zugangsschlüssel",
    token_hint: "Plex: X-Plex-Token. Jellyfin und Emby: API-Schlüssel. Leer lassen behält den gespeicherten.",
    complete_at: "Vollständig abgerufen",
    never_complete: "noch nie vollständig",
    items: "gesehene Filme",
    sync: "Jetzt abrufen",
    add_foreign: "Quelle eintragen",
    delete_foreign_confirm: "Quelle entfernen? Ihr Verlauf zählt dann nicht mehr.",
    trash_heading: "Papierkorb",
    trash_hint: "Dateien liegen im Ordner .symmedia-trash ihrer Bibliothek, bis die Frist endet; dann löscht ein Job sie endgültig.",
    trash_none: "Der Papierkorb ist leer.",
    deletable_after: "endgültig gelöscht ab",
    restore: "Wiederherstellen",
    journal_heading: "Offene Journaleinträge",
    journal_hint: "Hier gescheitert heißt: die Datei ist unverändert geblieben. Prüfe den Grund und starte neu.",
};

pub const EN: CleanTexts = CleanTexts {
    nav: "Cleanup",
    subtitle: "Watched files into the trash by rules, restorable until the period ends",
    rules_heading: "Rules",
    rules_hint: "A rule moves watched movies into the trash after its delay. Titles marked “keep” and started movies stay. Nothing goes while a foreign history is incomplete or too old.",
    rules_none: "No rule yet. Without a rule nothing is cleaned up.",
    watched_days: "Days after watching",
    max_per_run: "At most per run",
    fresh_hours: "Foreign history at most (hours old)",
    library: "Library",
    all_movie_libraries: "all movie libraries",
    automatic: "Run automatically every hour",
    automatic_hint: "Unchecked, the rule only runs when you start it or approve a proposal.",
    enabled: "Active",
    save: "Save",
    edit: "Edit",
    delete: "Delete",
    delete_rule_confirm: "Delete this rule? Files stay untouched.",
    add_rule: "Add rule",
    preview: "Preview",
    blocked: "Blocked",
    nothing_due: "Nothing is due right now.",
    over_limit: "more in the next run",
    skipped_keep: "protected by “keep”",
    skipped_progress: "started, stays",
    run: "Clean up now",
    run_confirm: "Move the files of this preview into the trash? They stay restorable for 7 days.",
    last_run: "Last run",
    watched: "watched",
    foreign_heading: "Foreign history",
    foreign_hint: "Plex, Jellyfin or Emby, read only: what was watched there counts for cleanup. Every source must be fetched completely and recently, otherwise nothing is deleted.",
    foreign_none: "No source added.",
    kind: "Kind",
    url: "Address",
    token: "Access key",
    token_hint: "Plex: X-Plex-Token. Jellyfin and Emby: API key. Leave empty to keep the stored one.",
    complete_at: "Fetched completely",
    never_complete: "never complete",
    items: "watched movies",
    sync: "Fetch now",
    add_foreign: "Add source",
    delete_foreign_confirm: "Remove this source? Its history no longer counts.",
    trash_heading: "Trash",
    trash_hint: "Files stay in their library's .symmedia-trash folder until the period ends; then a job deletes them for good.",
    trash_none: "The trash is empty.",
    deletable_after: "deleted for good from",
    restore: "Restore",
    journal_heading: "Open journal entries",
    journal_hint: "Failed here means the file stayed as it was. Check the reason and try again.",
};

pub(super) fn size(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    match b {
        b if b >= 1e12 => format!("{:.1} TB", b / 1e12),
        b if b >= 1e9 => format!("{:.1} GB", b / 1e9),
        b if b >= 1e6 => format!("{:.0} MB", b / 1e6),
        _ => format!("{} KB", (b / 1e3).ceil() as i64),
    }
}

fn rule_fields(ctx: &Ctx, r: Option<&RuleRow>, libraries: &[(i64, String)]) -> Html {
    let c = ctx.t.clean;
    // An account for some libraries only makes rules for those.
    let everywhere = ctx
        .caller()
        .is_ok_and(|c| c.effective.libraries == Libraries::All);
    let d = RuleRow {
        id: 0,
        name: String::new(),
        library_id: None,
        watched_days: 1,
        max_per_run: 50,
        fresh_hours: 48,
        automatic: false,
        enabled: true,
        last_run_at: None,
        last_result: None,
    };
    let r = r.unwrap_or(&d);
    html! {
        div.row {
            (field(ctx.t.name, None, html! { input type="text" name="name" value=(r.name) maxlength="80" required; }))
            (field(c.library, None, html! {
                select name="library_id" data-type="int" {
                    @if everywhere {
                        option value="" selected[r.library_id.is_none()] { (c.all_movie_libraries) }
                    }
                    @for (id, name) in libraries {
                        option value=(id) selected[r.library_id == Some(*id)] { (name) }
                    }
                }
            }))
        }
        div.row {
            (field(c.watched_days, None, html! { input type="number" name="watched_days" data-type="int" min="0" max="3650" value=(r.watched_days); }))
            (field(c.max_per_run, None, html! { input type="number" name="max_per_run" data-type="int" min="1" max="1000" value=(r.max_per_run); }))
            (field(c.fresh_hours, None, html! { input type="number" name="fresh_hours" data-type="int" min="1" max="720" value=(r.fresh_hours); }))
        }
        label.check { input type="checkbox" name="automatic" checked[r.automatic]; span { (c.automatic) } }
        p.field-hint { (c.automatic_hint) }
        label.check { input type="checkbox" name="enabled" checked[r.enabled]; span { (c.enabled) } }
    }
}

fn preview_block(ctx: &Ctx, rule: &RuleRow, preview: &Value) -> Html {
    let c = ctx.t.clean;
    let files = preview["files"].as_array().cloned().unwrap_or_default();
    let blocked: Vec<&str> = preview["blocked"]
        .as_array()
        .map(|b| b.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let skipped = preview["skipped"].as_array().cloned().unwrap_or_default();
    let count = |r: &str| skipped.iter().filter(|s| s["reason"] == r).count();
    let over = preview["over_limit"].as_u64().unwrap_or(0);
    let shown: Value = files.iter().map(|f| f["file"].clone()).collect();
    html! {
        div.preview data-rule=(rule.id) {
            h3 { (c.preview) " · " (files.len()) " · " (size(preview["bytes"].as_i64().unwrap_or(0))) }
            @if !blocked.is_empty() {
                div.notice.tone-critical role="status" {
                    (icon("lock")) strong { (c.blocked) ": " }
                    @for b in &blocked { span.blocked-reason { (b) } br; }
                }
            }
            @if files.is_empty() {
                p.caption { (c.nothing_due) }
            } @else {
                table.list {
                    tbody {
                        @for f in &files {
                            tr data-file=(f["file_id"]) {
                                td { strong { (f["title"].as_str().unwrap_or("?")) }
                                     @if let Some(y) = f["year"].as_i64() { " (" (y) ")" }
                                     p.caption { span.code { (f["path"].as_str().unwrap_or("")) } } }
                                td { (size(f["size"].as_i64().unwrap_or(0))) }
                                td { (c.watched) " " time data-ts=(f["watched_at"]) {} }
                            }
                        }
                    }
                }
            }
            p.caption {
                @if over > 0 { (over) " " (c.over_limit) " · " }
                (count("keep")) " " (c.skipped_keep) " · " (count("in_progress")) " " (c.skipped_progress)
            }
            @if blocked.is_empty() && !files.is_empty() {
                form data-api=(format!("/api/v1/retention/rules/{}/run", rule.id)) data-method="POST"
                    data-next="reload" data-confirm=(c.run_confirm) {
                    // Only what the person sees here goes, not what becomes due meanwhile.
                    input type="hidden" name="files" data-type="json" value=(shown);
                    button.btn.primary type="submit" { (icon("delete")) (c.run) }
                    p.form-status role="status" aria-live="polite" {}
                }
            }
        }
    }
}

fn rules_section(ctx: &Ctx, rules: &[(RuleRow, Value)], libraries: &[(i64, String)]) -> Html {
    let c = ctx.t.clean;
    html! {
        section.card aria-labelledby="rules-heading" {
            h2.card-heading #rules-heading { (c.rules_heading) " · " (rules.len()) }
            p.caption { (c.rules_hint) }
            @if rules.is_empty() { p.caption { (c.rules_none) } }
            @for (rule, preview) in rules {
                article.rule data-rule-name=(rule.name) {
                    h3 { (rule.name) @if !rule.enabled { " · –" } @if rule.automatic { " · " span.badge { (c.automatic) } } }
                    p.caption {
                        (c.watched_days) ": " (rule.watched_days) " · " (c.max_per_run) ": " (rule.max_per_run)
                        " · " (c.fresh_hours) ": " (rule.fresh_hours)
                    }
                    @if let (Some(at), Some(result)) = (rule.last_run_at, &rule.last_result) {
                        p.caption { (c.last_run) ": " time data-ts=(at) {} " · "
                            @if let Some(e) = result["error"].as_str() { span.tone-critical { (e) } }
                            @else { (result["trashed"]) " → " (size(result["bytes"].as_i64().unwrap_or(0))) }
                        }
                    }
                    (preview_block(ctx, rule, preview))
                    details {
                        summary { (c.edit) }
                        (api_form(&format!("/api/v1/retention/rules/{}", rule.id), "PUT", "reload", html! {
                            (rule_fields(ctx, Some(rule), libraries))
                            button.btn.primary type="submit" { (icon("confirm")) (c.save) }
                        }))
                        form data-api=(format!("/api/v1/retention/rules/{}", rule.id)) data-method="DELETE"
                            data-next="reload" data-confirm=(c.delete_rule_confirm) {
                            button.btn.small type="submit" { (icon("delete")) (c.delete) }
                            p.form-status role="status" aria-live="polite" {}
                        }
                    }
                }
            }
            details #add-rule {
                summary { (c.add_rule) }
                (api_form("/api/v1/retention/rules", "POST", "reload", html! {
                    (rule_fields(ctx, None, libraries))
                    button.btn.primary type="submit" { (icon("confirm")) (c.add_rule) }
                }))
            }
        }
    }
}

fn foreign_fields(ctx: &Ctx, f: Option<&Server>) -> Html {
    let c = ctx.t.clean;
    let kind = f.map_or("jellyfin", |f| f.kind.as_str());
    html! {
        div.row {
            (field(ctx.t.name, None, html! { input type="text" name="name" value=[f.map(|f| f.name.as_str())] maxlength="80" required; }))
            (field(c.kind, None, html! {
                select name="kind" {
                    option value="plex" selected[kind == "plex"] { "Plex" }
                    option value="jellyfin" selected[kind == "jellyfin"] { "Jellyfin" }
                    option value="emby" selected[kind == "emby"] { "Emby" }
                }
            }))
        }
        div.row {
            (field(c.url, None, html! { input type="text" name="url" value=[f.map(|f| f.url.as_str())] placeholder="http://127.0.0.1:8096" maxlength="500" required spellcheck="false"; }))
            (field(c.token, Some(c.token_hint), html! { input type="password" name="secret" maxlength="500" autocomplete="off"; }))
        }
        label.check { input type="checkbox" name="enabled" checked[f.is_none_or(|f| f.enabled)]; span { (c.enabled) } }
    }
}

fn foreign_section(ctx: &Ctx, servers: &[Server]) -> Html {
    let c = ctx.t.clean;
    html! {
        section.card aria-labelledby="foreign-heading" {
            h2.card-heading #foreign-heading { (c.foreign_heading) " · " (servers.len()) }
            p.caption { (c.foreign_hint) }
            @if servers.is_empty() {
                p.caption { (c.foreign_none) }
            } @else {
                table.list #foreign {
                    tbody {
                        @for f in servers {
                            tr data-foreign=(f.name) {
                                td { strong { (f.name) } p.caption { (f.kind.as_str()) " · " span.code { (f.url) } } }
                                td {
                                    @if let Some(at) = f.last_complete_at {
                                        span.badge.tone-positive { (c.complete_at) " " time data-ts=(at) {} }
                                        p.caption { (f.items) " " (c.items) }
                                    } @else {
                                        span.badge.tone-critical { (icon("warning")) (c.never_complete) }
                                    }
                                    @if let Some(e) = &f.last_error { p.caption.tone-critical { (e) } }
                                }
                                td {
                                    div.actions {
                                        (api_form(&format!("/api/v1/foreign-servers/{}/sync", f.id), "POST", "reload", html! {
                                            button.btn.small type="submit" { (icon("refresh")) (c.sync) }
                                        }))
                                        form data-api=(format!("/api/v1/foreign-servers/{}", f.id)) data-method="DELETE"
                                            data-next="reload" data-confirm=(c.delete_foreign_confirm) {
                                            button.btn.small type="submit" { (icon("delete")) (c.delete) }
                                            p.form-status role="status" aria-live="polite" {}
                                        }
                                    }
                                    details {
                                        summary { (c.edit) }
                                        (api_form(&format!("/api/v1/foreign-servers/{}", f.id), "PUT", "reload", html! {
                                            (foreign_fields(ctx, Some(f)))
                                            button.btn.primary type="submit" { (icon("confirm")) (c.save) }
                                        }))
                                    }
                                }
                            }
                        }
                    }
                }
            }
            details #add-foreign {
                summary { (c.add_foreign) }
                (api_form("/api/v1/foreign-servers", "POST", "reload", html! {
                    (foreign_fields(ctx, None))
                    button.btn.primary type="submit" { (icon("confirm")) (c.add_foreign) }
                }))
            }
        }
    }
}

fn trash_section(ctx: &Ctx, items: &[TrashEntry]) -> Html {
    let c = ctx.t.clean;
    html! {
        section.card aria-labelledby="trash-heading" {
            h2.card-heading #trash-heading { (c.trash_heading) " · " (items.len()) " · " (size(items.iter().map(|i| i.size).sum())) }
            p.caption { (c.trash_hint) }
            @if items.is_empty() {
                p.caption { (c.trash_none) }
            } @else {
                table.list #trash {
                    tbody {
                        @for i in items {
                            tr data-journal=(i.journal_id) {
                                td { strong { (i.title.as_deref().unwrap_or("–")) } p.caption { span.code { (i.origin) } } }
                                td { (size(i.size)) p.caption { (c.deletable_after) " " time data-ts=(i.deletable_after) {} } }
                                td {
                                    (api_form(&format!("/api/v1/trash/{}/restore", i.journal_id), "POST", "reload", html! {
                                        button.btn.small type="submit" { (icon("refresh")) (c.restore) }
                                    }))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn journal_section(ctx: &Ctx, open: &[JournalEntry]) -> Html {
    let c = ctx.t.clean;
    html! {
        @if !open.is_empty() {
            section.card aria-labelledby="journal-heading" {
                h2.card-heading #journal-heading { (icon("warning")) (c.journal_heading) " · " (open.len()) }
                p.caption { (c.journal_hint) }
                table.list #journal {
                    tbody {
                        @for j in open {
                            tr {
                                td { (j.operation) " · " time data-ts=(j.created_at) {} p.caption { span.code { (j.source) } } }
                                td.tone-critical { (j.error.as_deref().unwrap_or("")) }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn page(ctx: Ctx) -> Result<Response, PageError> {
    let c = ctx.t.clean;
    let scope = ctx.caller()?.effective.libraries.clone();
    let (rules, libraries, servers, trash, open) = ctx.store(|s| {
        let mut rules = Vec::new();
        for r in s.retention_rules_in(&scope)? {
            let p = crate::retention::preview_json(s, &r)?;
            rules.push((r, p));
        }
        let mut st = s
            .conn()
            .prepare("SELECT id, name FROM library WHERE kind = 'movie' ORDER BY name")?;
        let libraries: Vec<(i64, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok((
            rules,
            libraries
                .into_iter()
                .filter(|(id, _)| scope.allows(*id))
                .collect::<Vec<_>>(),
            s.foreign_servers()?,
            s.trash_items_in(&scope, Some("trashed"))?,
            s.journal_in(&scope, Some("open"))?,
        ))
    })?;
    let content = html! {
        (journal_section(&ctx, &open))
        (rules_section(&ctx, &rules, &libraries))
        (foreign_section(&ctx, &servers))
        (trash_section(&ctx, &trash))
    };
    Ok(shell(
        &ctx,
        Head {
            title: c.nav,
            subtitle: Some(c.subtitle),
            nav: Nav::Cleanup,
            scripts: &[],
        },
        content,
    ))
}
