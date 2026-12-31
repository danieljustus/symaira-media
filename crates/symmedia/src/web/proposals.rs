//! "Proposals" page (#80, ADR 0003): open proposals to clean up, remove, retry or grab, with
//! their reason and what they would change. Approving and rejecting are the command endpoints;
//! who sees what is decided in `commands`. Matches and wishes have their own pages.

use axum::extract::Query;
use axum::response::Response;
use maud::{Html, html};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::Value;

use super::cleanup::size;
use super::{Ctx, Head, Nav, PageError, icon, shell, time};
use crate::commands::Command;
use crate::remove::ProposedFile;
use crate::retention::unchanged;
use crate::store::{Store, StoreError};

/// Longer file lists start folded.
const FILES_OPEN: usize = 10;

pub struct ProposalTexts {
    pub nav: &'static str,
    pub subtitle: &'static str,
    pub none: &'static str,
    pub cleanup: &'static str,
    pub remove: &'static str,
    pub retry: &'static str,
    pub grab: &'static str,
    pub file_one: &'static str,
    pub files: &'static str,
    pub cleanup_change: &'static str,
    pub remove_change: &'static str,
    pub retry_change: &'static str,
    pub grab_change: &'static str,
    pub for_wish: &'static str,
    pub cleanup_confirm: &'static str,
    pub remove_confirm: &'static str,
    pub retry_confirm: &'static str,
    pub grab_confirm: &'static str,
    pub staying: &'static str,
    pub outdated: &'static str,
    pub done: &'static str,
    pub rejected: &'static str,
    pub failed: &'static str,
    pub stayed: &'static str,
    pub waits_one: &'static str,
    pub waits: &'static str,
    pub open: &'static str,
}

pub const DE: ProposalTexts = ProposalTexts {
    nav: "Vorschläge",
    subtitle: "Was Agenten oder andere Konten vorschlagen. Ohne deine Freigabe passiert nichts.",
    none: "Keine offenen Vorschläge.",
    cleanup: "Aufräumen",
    remove: "Entfernen",
    retry: "Erneut versuchen",
    grab: "Trotzdem holen",
    file_one: "Datei",
    files: "Dateien",
    cleanup_change: "Verschiebt diese Dateien in den Papierkorb:",
    remove_change: "Verschiebt diese Dateien in den Papierkorb:",
    retry_change: "Startet die Suche oder Aufgabe noch einmal.",
    grab_change: "Holt diese Veröffentlichung, obwohl Regeln dagegen sprechen:",
    for_wish: "Für den Wunsch",
    cleanup_confirm: "Die Dateien dieses Vorschlags in den Papierkorb verschieben? Sie bleiben 7 Tage wiederherstellbar.",
    remove_confirm: "Die Dateien dieses Titels in den Papierkorb verschieben? Sie bleiben 7 Tage wiederherstellbar.",
    retry_confirm: "Jetzt noch einmal versuchen?",
    grab_confirm: "Diese Veröffentlichung trotz der Regeln holen?",
    staying: "Dateien haben sich seit dem Vorschlag geändert oder sind nicht mehr fällig; sie bleiben liegen.",
    outdated: "Dieser Vorschlag passt nicht mehr zum aktuellen Stand. Lehne ihn ab und lass ihn bei Bedarf neu vorschlagen.",
    done: "Der Vorschlag wurde ausgeführt.",
    rejected: "Der Vorschlag wurde abgelehnt.",
    failed: "Der Vorschlag wurde nicht ausgeführt. Lass ihn neu vorschlagen, wenn er noch nötig ist.",
    stayed: "Dateien konnten nicht verschoben werden und liegen noch an ihrem Platz.",
    waits_one: "1 Vorschlag wartet auf dich.",
    waits: "Vorschläge warten auf dich.",
    open: "Ansehen",
};

pub const EN: ProposalTexts = ProposalTexts {
    nav: "Proposals",
    subtitle: "What agents or other accounts propose. Nothing happens without your approval.",
    none: "No open proposals.",
    cleanup: "Clean up",
    remove: "Remove",
    retry: "Try again",
    grab: "Grab anyway",
    file_one: "file",
    files: "files",
    cleanup_change: "Moves these files into the trash:",
    remove_change: "Moves these files into the trash:",
    retry_change: "Runs the search or task once more.",
    grab_change: "Grabs this release although rules speak against it:",
    for_wish: "For the wish",
    cleanup_confirm: "Move the files of this proposal into the trash? They stay restorable for 7 days.",
    remove_confirm: "Move the files of this title into the trash? They stay restorable for 7 days.",
    retry_confirm: "Try once more now?",
    grab_confirm: "Grab this release despite the rules?",
    staying: "files have changed since the proposal or are no longer due; they stay.",
    outdated: "This proposal no longer fits how things are. Reject it and have it proposed again if needed.",
    done: "The proposal was carried out.",
    rejected: "The proposal was rejected.",
    failed: "The proposal was not carried out. Have it proposed again if it is still needed.",
    stayed: "files could not be moved and are still in place.",
    waits_one: "1 proposal waits for you.",
    waits: "proposals wait for you.",
    open: "View",
};

/// What approving a proposal would do, as far as the server can say now.
#[derive(Default)]
struct Change {
    /// What it is about: rule, title, wish, task or release.
    subject: String,
    files: Vec<ProposedFile>,
    /// Files of the proposal that an approval would leave where they are.
    staying: usize,
    size: Option<i64>,
    release: Option<String>,
    wish: Option<String>,
    /// Why a rule is blocked, which rules a release breaks or what a task failed with.
    details: Vec<String>,
    /// Approving would fail or change nothing; only rejecting is offered.
    outdated: bool,
}

fn proposed_files(payload: &Value) -> Option<Vec<ProposedFile>> {
    serde_json::from_value(payload["files"].clone()).ok()
}

fn text(s: &Store, sql: &str, id: i64) -> Result<Option<String>, StoreError> {
    Ok(s.conn().query_row(sql, [id], |r| r.get(0)).optional()?)
}

fn describe(ctx: &Ctx, s: &Store, command: &Command) -> Result<Change, StoreError> {
    let payload = &command.payload;
    let id = |key: &str| payload[key].as_i64();
    let mut change = Change::default();
    match command.kind.as_str() {
        "cleanup" => {
            let rule = s.retention_rule(id("rule_id").unwrap_or(-1))?;
            change.subject = rule.as_ref().map(|r| r.name.clone()).unwrap_or_default();
            change.files = proposed_files(payload).unwrap_or_default();
            let mut moving = 0;
            if let Some(rule) = rule {
                let plan = s.retention_plan(&rule)?;
                moving = unchanged(s, &change.files)?
                    .iter()
                    .filter(|f| plan.selected.iter().any(|p| p.file_id == **f))
                    .count();
                change.details = plan.blocked;
            }
            change.staying = change.files.len() - moving;
            change.outdated = moving == 0;
        }
        "remove" => {
            let title = id("title_id").unwrap_or(-1);
            change.subject =
                text(s, "SELECT name FROM title WHERE id = ?1", title)?.unwrap_or_default();
            if let Some(episode) = id("episode_id")
                && let Some(number) = text(
                    s,
                    "SELECT printf('S%02dE%02d', season, number) FROM episode WHERE id = ?1",
                    episode,
                )?
            {
                change.subject = format!("{} {number}", change.subject);
            }
            change.files = proposed_files(payload).unwrap_or_default();
            let moving = unchanged(s, &change.files)?.len();
            change.staying = change.files.len() - moving;
            change.outdated = moving == 0;
        }
        "retry" => {
            if let Some(wish) = id("wanted_id") {
                change.subject =
                    text(s, "SELECT name FROM wanted WHERE id = ?1", wish)?.unwrap_or_default();
            } else if let Some(job) = id("job_id") {
                change.subject = text(s, "SELECT key FROM job WHERE id = ?1", job)?
                    .unwrap_or_else(|| format!("#{job}"));
                let error = text(
                    s,
                    "SELECT coalesce(last_error, '') FROM job WHERE id = ?1",
                    job,
                )?;
                change.details = error.filter(|e| !e.is_empty()).into_iter().collect();
            }
            change.outdated = crate::commands::retry_payload(s, payload).is_err();
        }
        _ => {
            let decision = id("decision_id").unwrap_or(-1);
            change.release = payload["name"].as_str().map(str::to_owned);
            change.wish = text(
                s,
                "SELECT w.name FROM release_decision d JOIN wanted w ON w.id = d.wanted_id
                 WHERE d.id = ?1",
                decision,
            )?;
            change.size = s
                .conn()
                .query_row(
                    "SELECT size_mb FROM release_decision WHERE id = ?1",
                    [decision],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten()
                .map(|mb| mb.saturating_mul(1024 * 1024));
            change.details = payload["rules"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|rule| ctx.t.acq.rule(rule))
                .collect();
            change.outdated = crate::downloads::grab_payload(s, decision).is_err();
        }
    }
    Ok(change)
}

/// One proposal as a card: reason, what it changes and the two decisions.
fn card(ctx: &Ctx, command: &Command, change: &Change) -> Html {
    let t = ctx.t;
    let p = t.prop;
    let (kind, effect, confirm) = match command.kind.as_str() {
        "cleanup" => (p.cleanup, p.cleanup_change, p.cleanup_confirm),
        "remove" => (p.remove, p.remove_change, p.remove_confirm),
        "retry" => (p.retry, p.retry_change, p.retry_confirm),
        _ => (p.grab, p.grab_change, p.grab_confirm),
    };
    let next = format!("/manage/proposals?decided={}", command.id);
    let heading = format!("proposal-{}", command.id);
    let total: i64 = change.files.iter().map(|f| f.size).sum();
    let count = change.files.len();
    html! {
        section.card data-proposal=(command.id) data-kind=(command.kind) aria-labelledby=(heading) {
            h2.card-heading id=(heading) {
                (kind)
                @if !change.subject.is_empty() { " · " (change.subject) }
            }
            p { (command.reason) }
            p.caption {
                (t.proposed_by) " " (command.proposed_by.as_deref().unwrap_or("–"))
                @if command.via_agent { " · " (t.via_agent) }
                " · " (time(command.created_at))
            }
            p { (effect) }
            @if let Some(release) = &change.release {
                p { (super::acquisition::release_name(release)) }
                p.caption {
                    @if let Some(wish) = &change.wish { (p.for_wish) " " (wish) }
                    @if let Some(bytes) = change.size { " · " (size(bytes)) }
                }
            }
            @if count > 0 {
                details open[count <= FILES_OPEN] {
                    summary {
                        (count) " " (if count == 1 { p.file_one } else { p.files }) " · " (size(total))
                    }
                    ul.plain.proposal-files {
                        @for file in &change.files {
                            li { span.code { (file.rel_path) } " " span.caption { (size(file.size)) } }
                        }
                    }
                }
            }
            @for detail in &change.details { p.caption { (detail) } }
            @if change.outdated {
                p.notice role="status" { (icon("warning")) (p.outdated) }
            } @else if change.staying > 0 {
                p.notice.tone-info role="status" { (change.staying) " " (p.staying) }
            }
            div.actions {
                @if !change.outdated {
                    form data-api=(format!("/api/v1/commands/{}/approve", command.id)) data-method="POST"
                        data-next=(next) data-confirm=(confirm) {
                        button.btn.primary type="submit" { (icon("confirm")) (t.proposal_approve) }
                        p.form-status role="status" aria-live="polite" {}
                    }
                }
                (super::pages::api_form(&format!("/api/v1/commands/{}/reject", command.id), "POST", &next, html! {
                    button.btn.secondary type="submit" { (icon("close")) (t.proposal_reject) }
                }))
            }
        }
    }
}

/// How the proposal the person just decided ended; a failed one says so and why.
fn outcome(ctx: &Ctx, command: &Command) -> Html {
    let p = ctx.t.prop;
    let result = command.result.as_ref();
    let stayed = result
        .and_then(|r| r["failed"].as_array())
        .map_or(0, Vec::len);
    let why = result.and_then(|r| r["message"].as_str());
    html! {
        @match command.state.as_str() {
            "executed" if stayed == 0 => {
                p.notice.tone-info #outcome role="status" { (icon("success")) (p.done) }
            }
            "executed" | "failed" => {
                div.notice #outcome role="alert" {
                    (icon("warning"))
                    (if command.state == "failed" { p.failed } else { p.done })
                    @if stayed > 0 { " " (stayed) " " (p.stayed) }
                    @if let Some(why) = why { br; span.code { (why) } }
                }
            }
            "rejected" => { p.notice.tone-info #outcome role="status" { (p.rejected) } }
            _ => {}
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Decided {
    decided: Option<String>,
}

pub(crate) async fn page(ctx: Ctx, Query(q): Query<Decided>) -> Result<Response, PageError> {
    let p = ctx.t.prop;
    let caller = ctx.caller()?;
    let decided: Option<i64> = q.decided.and_then(|d| d.parse().ok());
    let (open, last) = ctx.store(|s| {
        let mut open = Vec::new();
        for command in crate::commands::open_decisions(s, caller)? {
            let change = describe(&ctx, s, &command)?;
            open.push((command, change));
        }
        let mut last = None;
        if let Some(id) = decided
            && let Some(command) = s.command(id)?
            && crate::commands::may_decide(s, caller, &command)?
        {
            last = Some(command);
        }
        Ok((open, last))
    })?;
    let content = html! {
        @if let Some(command) = &last { (outcome(&ctx, command)) }
        @if open.is_empty() {
            div.card { p { (icon("success")) (p.none) } }
        }
        @for (command, change) in &open {
            (card(&ctx, command, change))
        }
    };
    Ok(shell(
        &ctx,
        Head {
            title: p.nav,
            subtitle: Some(p.subtitle),
            nav: Nav::Proposals,
            scripts: &[],
        },
        content,
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use axum::Router;
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use symmedia_domain::permissions::{Libraries, Permission, Template};

    use crate::accounts::AccountKind;
    use crate::server::testing::*;
    use crate::server::{AppState, router};

    /// Two movie libraries with one watched film each, a cleanup rule for the first one, a
    /// monitored wish, a dead task and a rejected release.
    struct Fixture {
        _data: tempfile::TempDir,
        media: tempfile::TempDir,
        state: AppState,
        app: Router,
        owner: String,
        agent: String,
    }

    async fn fixture() -> Fixture {
        let (data, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        for file in ["one/Alpha.mkv", "two/Beta.mkv"] {
            std::fs::create_dir_all(media.path().join(file).parent().unwrap()).unwrap();
            write_old(media.path().join(file), "film");
        }
        let root = media.path().display().to_string();
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES
                       (1, 'One', 'movie', '{root}/one', 0), (2, 'Two', 'movie', '{root}/two', 0);
                     INSERT INTO title (id, kind, name, year, created_at, updated_at) VALUES
                       (1, 'movie', 'Alpha', 2001, 0, 0), (2, 'movie', 'Beta', 2002, 0, 0);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, added_at, scanned_at, title_id)
                       VALUES (1, 1, 'Alpha.mkv', 4, 0, 0, 0, 1), (2, 2, 'Beta.mkv', 4, 0, 0, 0, 2);
                     INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                       SELECT MIN(id), 1, 100, 100, 1, 1 FROM profile;
                     INSERT INTO wanted (id, kind, wikidata_id, name, year, created_at, updated_at)
                       VALUES (7, 'movie', 'Q7', 'Gamma Wish', 2003, 0, 0);
                     INSERT INTO job (id, kind, key, payload, state, run_after, last_error, created_at, updated_at)
                       VALUES (5, 'scan', 'scan:1', '{{\"library_id\":1}}', 'dead', 0, 'disk unreadable', 0, 0),
                              (6, 'scan', 'scan:2', '{{\"library_id\":2}}', 'dead', 0, 'second disk gone', 0, unixepoch()),
                              (8, 'artwork_sweep', 'artwork:all', '{{\"library_id\":null}}', 'dead', 0, 'no space', 0, 0);
                     INSERT INTO release_decision
                       (id, wanted_id, run_id, indexer, name, size_mb, outcome, rules, score, created_at)
                       VALUES (9, 7, 'r', 'ix', 'Gamma.Wish.2003.2160p', 2048, 'rejected',
                               '[{{\"rule\":\"resolution_too_high\",\"values\":{{}}}}]', 0, 0);"
                ))
            })
            .unwrap()
            .unwrap();
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/retention/rules",
                Some(&owner),
                json!({"name": "Seen films", "library_id": 1, "watched_days": 0}),
            ),
        )
        .await;
        assert!(status.is_success(), "{body}");
        let (_, agent) = state
            .with_store(|s| s.create_agent_key(1, "bot"))
            .unwrap()
            .unwrap()
            .unwrap();
        Fixture {
            _data: data,
            media,
            state,
            app,
            owner,
            agent,
        }
    }

    impl Fixture {
        async fn propose(&self, mut body: Value, reason: &str) -> i64 {
            body["reason"] = json!(reason);
            let (status, out) = send(
                &self.app,
                request("POST", "/api/v1/commands", Some(&self.agent), body),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{out}");
            out["command"]["id"].as_i64().unwrap()
        }

        fn rule(&self) -> i64 {
            self.state
                .with_store(|s| s.retention_rules().unwrap()[0].id)
                .unwrap()
        }

        /// One proposal of every kind this page decides: cleanup, remove, retry (wish and
        /// task) and grab.
        async fn all_kinds(&self) -> [i64; 5] {
            [
                self.propose(
                    json!({"kind": "cleanup", "rule_id": self.rule()}),
                    "Disk is filling up",
                )
                .await,
                self.propose(
                    json!({"kind": "remove", "title_id": 2, "scope": "files"}),
                    "Nobody likes this one",
                )
                .await,
                self.propose(json!({"kind": "retry", "wanted_id": 7}), "Search once more")
                    .await,
                self.propose(json!({"kind": "retry", "job_id": 5}), "Drive is back")
                    .await,
                self.propose(
                    json!({"kind": "grab", "decision_id": 9}),
                    "Only copy there is",
                )
                .await,
            ]
        }

        /// An account with these rights on top of watching, limited to the first library if
        /// asked; returns its session.
        fn account(&self, name: &str, rights: &[Permission], first_library_only: bool) -> String {
            let mut set = Template::WatchAndRequest.permission_set();
            set.rights.extend(rights.iter().copied());
            if first_library_only {
                set.libraries = Libraries::Only([1].into());
            }
            let token = crate::auth::new_token().unwrap();
            self.state
                .with_store(|s| {
                    let id = s
                        .create_account(name, AccountKind::Household, "x", &set)
                        .unwrap();
                    s.create_session(id, &token).unwrap();
                })
                .unwrap();
            token
        }

        async fn page_in(&self, language: &str, uri: &str, token: &str) -> (StatusCode, String) {
            let mut req = request("GET", uri, Some(token), Value::Null);
            req.headers_mut()
                .insert("accept-language", language.parse().unwrap());
            let response = send_raw(&self.app, req).await;
            let status = response.status();
            let bytes = http_body_util::BodyExt::collect(response.into_body())
                .await
                .unwrap()
                .to_bytes();
            (status, String::from_utf8_lossy(&bytes).into_owned())
        }

        /// The page a decision leads to.
        async fn proposals_after(&self, id: i64) -> String {
            let uri = format!("/manage/proposals?decided={id}");
            let (status, html) = self.page_in("en", &uri, &self.owner).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            html
        }

        async fn proposals(&self, token: &str) -> String {
            let (status, html) = self.page_in("en", "/manage/proposals", token).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            html
        }
    }

    /// The card of one proposal.
    fn card(html: &str, id: i64) -> &str {
        let from = html
            .find(&format!(r#"data-proposal="{id}""#))
            .unwrap_or_else(|| panic!("no card {id}: {html}"));
        &html[from..from + html[from..].find("</section>").unwrap()]
    }

    fn approve(id: i64) -> String {
        format!(r#"data-api="/api/v1/commands/{id}/approve""#)
    }

    fn reject(id: i64) -> String {
        format!(r#"data-api="/api/v1/commands/{id}/reject""#)
    }

    #[tokio::test]
    async fn each_kind_shows_its_reason_and_what_it_would_change() {
        let f = fixture().await;
        let [cleanup, remove, search, task, grab] = f.all_kinds().await;
        let html = f.proposals(&f.owner).await;
        for (id, expected) in [
            (
                cleanup,
                &[
                    "Clean up",
                    "Seen films",
                    "Disk is filling up",
                    "Alpha.mkv",
                    "1 file · 1 KB",
                ][..],
            ),
            (
                remove,
                &[
                    "Remove",
                    "Beta",
                    "Nobody likes this one",
                    "Beta.mkv",
                    "1 file · 1 KB",
                ][..],
            ),
            (search, &["Try again", "Gamma Wish", "Search once more"][..]),
            (
                task,
                &["Try again", "scan:1", "Drive is back", "disk unreadable"][..],
            ),
            (
                grab,
                &[
                    "Grab anyway",
                    "Gamma.<wbr>Wish.<wbr>2003",
                    "Gamma Wish",
                    "Only copy there is",
                    "2.1 GB",
                    "resolution too high",
                ][..],
            ),
        ] {
            let card = card(&html, id);
            for text in expected {
                assert!(card.contains(text), "{text}: {card}");
            }
            assert!(card.contains("bot") || card.contains("via agent"), "{card}");
            assert!(
                card.contains(&approve(id)) && card.contains(&reject(id)),
                "{card}"
            );
            assert!(card.contains("data-confirm="), "{card}");
        }

        let (_, german) = f.page_in("de", "/manage/proposals", &f.owner).await;
        for text in [
            "Aufräumen",
            "Entfernen",
            "Erneut versuchen",
            "Trotzdem holen",
            "1 Datei · 1 KB",
            "Freigeben",
            "Ablehnen",
        ] {
            assert!(german.contains(text), "{text}");
        }
    }

    /// Approving and rejecting go through the command endpoints the page names; the page then
    /// says how it went, and a decided proposal leaves the list.
    #[tokio::test]
    async fn approving_and_rejecting_each_kind_says_how_it_went() {
        let f = fixture().await;
        let [cleanup, remove, search, task, grab] = f.all_kinds().await;
        for (id, action) in [
            (cleanup, "approve"),
            (remove, "approve"),
            (search, "approve"),
            (task, "reject"),
            (grab, "reject"),
        ] {
            let uri = format!("/api/v1/commands/{id}/{action}");
            let (status, body) =
                send(&f.app, request("POST", &uri, Some(&f.owner), Value::Null)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let done = f.proposals_after(id).await;
            let said = if action == "approve" {
                "The proposal was carried out."
            } else {
                "The proposal was rejected."
            };
            assert!(done.contains(said), "{said}: {done}");
            assert!(
                !done.contains(&format!(r#"data-proposal="{id}""#)),
                "{done}"
            );
        }
        assert!(!f.media.path().join("one/Alpha.mkv").exists());
        assert!(!f.media.path().join("two/Beta.mkv").exists());
        assert!(
            f.proposals(&f.owner).await.contains("No open proposals."),
            "all decided"
        );
    }

    /// A proposal that no longer fits says so and cannot be approved; one that fails on approval
    /// says why.
    #[tokio::test]
    async fn outdated_and_failed_proposals_are_said_in_words() {
        let f = fixture().await;
        let [cleanup, remove, search, task, grab] = f.all_kinds().await;
        // The files changed, the wish arrived, the task ran and the release was taken meanwhile.
        f.state
            .with_store(|s| {
                s.conn().execute_batch(
                    "UPDATE media_file SET size = 9;
                     UPDATE wanted SET state = 'available';
                     UPDATE job SET state = 'done';
                     UPDATE release_decision SET grabbed_at = 1;",
                )
            })
            .unwrap()
            .unwrap();
        let html = f.proposals(&f.owner).await;
        for id in [cleanup, remove, search, task, grab] {
            let card = card(&html, id);
            assert!(card.contains("no longer fits"), "{card}");
            assert!(
                !card.contains(&approve(id)) && card.contains(&reject(id)),
                "{card}"
            );
        }

        // Approved through an old page all the same: the answer is a failed command.
        let uri = format!("/api/v1/commands/{search}/approve");
        let (_, body) = send(&f.app, request("POST", &uri, Some(&f.owner), Value::Null)).await;
        assert_eq!(body["command"]["state"], "failed", "{body}");
        let after = f.proposals_after(search).await;
        assert!(
            after.contains("The proposal was not carried out."),
            "{after}"
        );
        assert!(after.contains("this wish is not monitored"), "{after}");
    }

    #[tokio::test]
    async fn only_who_may_decide_sees_proposals_and_the_hint() {
        let f = fixture().await;
        let ids = f.all_kinds().await;
        let [cleanup, remove, search, task, grab] = ids;
        let notice = r#"id="open-proposals-notice""#;
        let (_, home) = f.page_in("en", "/", &f.owner).await;
        assert!(
            home.contains(notice) && home.contains("5 proposals wait for you."),
            "{home}"
        );
        assert!(home.contains(r#"href="/manage/proposals""#), "{home}");
        let (_, german) = f.page_in("de", "/", &f.owner).await;
        assert!(german.contains("5 Vorschläge warten auf dich."), "{german}");

        // Without the right of the commands routes there is no page and no hint.
        let plain = f.account(
            "Guest",
            &[Permission::LibraryDelete, Permission::AcquisitionManage],
            false,
        );
        let (status, _) = f.page_in("en", "/manage/proposals", &plain).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (_, home) = f.page_in("en", "/", &plain).await;
        assert!(!home.contains(notice), "{home}");

        // Editing alone decides none of these kinds.
        let editor = f.account("Editor", &[Permission::LibraryEdit], false);
        let html = f.proposals(&editor).await;
        assert!(html.contains("No open proposals."), "{html}");
        let (_, home) = f.page_in("en", "/", &editor).await;
        assert!(!home.contains(notice), "{home}");

        // Each right shows its kinds only.
        for (name, right, shown) in [
            ("Cleaner", Permission::LibraryDelete, vec![cleanup, remove]),
            (
                "Fetcher",
                Permission::AcquisitionManage,
                vec![search, task, grab],
            ),
        ] {
            let token = f.account(name, &[Permission::LibraryEdit, right], false);
            let html = f.proposals(&token).await;
            for id in ids {
                let listed = html.contains(&format!(r#"data-proposal="{id}""#));
                assert_eq!(listed, shown.contains(&id), "{name} {id}");
            }
            let (_, home) = f.page_in("en", "/", &token).await;
            assert!(
                home.contains(&format!("{} proposals wait for you.", shown.len())),
                "{name}: {home}"
            );
        }

        // Agent keys never get the page and never approve.
        let (status, _) = f.page_in("en", "/manage/proposals", &f.agent).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        for id in ids {
            let uri = format!("/api/v1/commands/{id}/approve");
            let (status, _) =
                send(&f.app, request("POST", &uri, Some(&f.agent), Value::Null)).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn library_limits_apply_to_the_list_the_hint_and_the_outcome() {
        let f = fixture().await;
        let [cleanup, remove, ..] = f.all_kinds().await;
        let limited = f.account(
            "Limited",
            &[Permission::LibraryEdit, Permission::LibraryDelete],
            true,
        );
        // The rule is of the first library, the removal of a film in the second one.
        let html = f.proposals(&limited).await;
        assert!(card(&html, cleanup).contains("Alpha.mkv"), "{html}");
        assert!(
            !html.contains(&format!(r#"data-proposal="{remove}""#)),
            "{html}"
        );
        assert!(!html.contains("Beta"), "{html}");
        let (_, home) = f.page_in("en", "/", &limited).await;
        assert!(home.contains("1 proposal waits for you."), "{home}");

        let uri = format!("/api/v1/commands/{remove}/reject");
        send(&f.app, request("POST", &uri, Some(&f.owner), Value::Null)).await;
        let (_, after) = f
            .page_in(
                "en",
                &format!("/manage/proposals?decided={remove}"),
                &limited,
            )
            .await;
        assert!(!after.contains("The proposal was rejected."), "{after}");
    }

    /// A repeated task belongs to the library it works on: nobody outside sees, proposes or
    /// approves it, also not through the API.
    #[tokio::test]
    async fn library_limits_apply_to_tasks_as_well() {
        let f = fixture().await;
        let retry = |job: i64| json!({"kind": "retry", "job_id": job});
        // An import and a search name only their download or wish; the wish knows the library.
        f.state
            .with_store(|s| {
                s.conn().execute_batch(
                    r#"INSERT INTO wanted (id, kind, wikidata_id, name, year, scope, created_at, updated_at)
                         VALUES (8, 'movie', 'Q8', 'Delta Wish', 2004,
                                 '{"season":1,"episode":null,"episodes":[],"library_id":2}', 0, 0);
                       INSERT INTO library (id, name, kind, path, created_at)
                         VALUES (3, 'Books', 'book', '/books', 0), (4, 'Listen', 'audiobook', '/listen', 0);
                       INSERT INTO wanted (id, kind, wikidata_id, name, format, created_at, updated_at)
                         VALUES (9, 'book', 'Q9', 'Epsilon', 'ebook', 0, 0),
                                (10, 'book', 'Q9', 'Epsilon', 'audiobook', 0, 0);
                       INSERT INTO download (id, wanted_id, client_ref, name, protocol, created_at, updated_at)
                         VALUES (1, 7, 'a', 'Gamma', 'usenet', 0, 0), (2, 8, 'b', 'Delta', 'usenet', 0, 0);
                       INSERT INTO job (id, kind, key, payload, state, run_after, last_error, created_at, updated_at)
                         VALUES (10, 'import', 'import:1', '{"download_id":1}', 'dead', 0, 'one/Gamma: disk full', 0, unixepoch()),
                                (11, 'import', 'import:2', '{"download_id":2}', 'dead', 0, 'two/Delta: disk full', 0, unixepoch()),
                                (12, 'search', 'search:8', '{"wanted_id":8}', 'dead', 0, 'no answer', 0, 0),
                                (13, 'rss', 'rss:1', '{}', 'dead', 0, 'no feed', 0, 0),
                                (14, 'search', 'search:9', '{"wanted_id":9}', 'dead', 0, 'no answer', 0, 0),
                                (15, 'search', 'search:10', '{"wanted_id":10}', 'dead', 0, 'no answer', 0, 0);"#,
                )
            })
            .unwrap()
            .unwrap();
        let mut ids = Vec::new();
        for job in [5, 6, 8, 10, 11, 12, 13] {
            ids.push(f.propose(retry(job), "Drive is back").await);
        }
        let rights = [Permission::LibraryEdit, Permission::AcquisitionManage];
        let limited = f.account("Limited", &rights, true);
        let html = f.proposals(&limited).await;
        assert!(card(&html, ids[0]).contains("disk unreadable"), "{html}");
        for hidden in ["scan:2", "second disk gone", "artwork:all"] {
            assert!(!html.contains(hidden), "{hidden}: {html}");
        }
        assert!(
            card(&html, ids[3]).contains("one/Gamma: disk full"),
            "{html}"
        );
        for hidden in ["import:2", "two/Delta: disk full", "Delta Wish", "rss:1"] {
            assert!(!html.contains(hidden), "{hidden}: {html}");
        }
        let (_, home) = f.page_in("en", "/", &limited).await;
        assert!(home.contains("2 proposals wait for you."), "{home}");
        // A proposal may name the wish itself; an audiobook goes to another library than a book.
        let own = f
            .propose(json!({"kind": "retry", "wanted_id": 7}), "Again")
            .await;
        let foreign = f
            .propose(json!({"kind": "retry", "wanted_id": 8}), "Again")
            .await;
        let html = f.proposals(&limited).await;
        assert!(card(&html, own).contains("Gamma Wish"), "{html}");
        assert!(!html.contains("Delta Wish"), "{html}");
        let reaches = |libraries: &[i64]| {
            let libraries = Libraries::Only(libraries.iter().copied().collect());
            f.state
                .with_store(|s| {
                    [14, 15]
                        .map(|job| crate::commands::job_in_scope(s, &libraries, Some(job)).unwrap())
                })
                .unwrap()
        };
        assert_eq!(reaches(&[3]), [true, false], "book");
        assert_eq!(reaches(&[4]), [false, true], "audiobook");
        ids.push(foreign);
        for id in ids.iter().filter(|id| ![ids[0], ids[3]].contains(id)) {
            let uri = format!("/api/v1/commands/{id}/approve");
            let (status, _) =
                send(&f.app, request("POST", &uri, Some(&limited), Value::Null)).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
        for mut body in [
            retry(6),
            retry(11),
            json!({"kind": "retry", "wanted_id": 8}),
        ] {
            body["reason"] = json!("again");
            let (status, _) = send(
                &f.app,
                request("POST", "/api/v1/commands", Some(&limited), body),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
        let own = json!({"kind": "retry", "wanted_id": 7, "reason": "again"});
        let (status, _) = send(
            &f.app,
            request("POST", "/api/v1/commands", Some(&limited), own),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "their own wish");
        let errors = async |who: &str| {
            let uri = "/api/v1/errors";
            let (_, body) = send(&f.app, request("GET", uri, Some(who), Value::Null)).await;
            body.to_string()
        };
        assert!(errors(&f.owner).await.contains("second disk gone"));
        assert!(errors(&f.owner).await.contains("two/Delta"));
        let seen = errors(&limited).await;
        assert!(!seen.contains("second disk gone") && !seen.contains("two/Delta"));
        assert!(seen.contains("one/Gamma"), "{seen}");
    }

    /// D143: an account limited to some libraries sees and steers only what is loaded for them,
    /// in the queue, in the list of releases, with "grab anyway" and as events. Passwords from
    /// release names stay out of proposals.
    #[tokio::test]
    async fn library_limits_apply_to_downloads_as_well() {
        let f = fixture().await;
        f.state
            .with_store(|s| {
                s.conn().execute_batch(
                    r#"INSERT INTO wanted (id, kind, wikidata_id, name, year, scope, created_at, updated_at)
                         VALUES (8, 'movie', 'Q8', 'Delta Wish', 2004,
                                 '{"season":1,"episode":null,"episodes":[],"library_id":2}', 0, 0);
                       INSERT INTO release_decision
                         (id, wanted_id, run_id, indexer, name, size_mb, outcome, rules, score, created_at)
                         VALUES (10, 8, 'r', 'ix', 'Delta.Wish.2004{{hush}}', 2048, 'rejected',
                                 '[{"rule":"resolution_too_high","values":{}}]', 0, 0);
                       INSERT INTO download (id, wanted_id, client_ref, name, protocol, created_at, updated_at)
                         VALUES (1, 7, 'a', 'Gamma', 'usenet', 0, 0), (2, 8, 'b', 'Delta', 'usenet', 0, 0),
                                (3, NULL, 'c', 'Stray', 'usenet', 0, 0);"#,
                )
            })
            .unwrap()
            .unwrap();
        let rights = [Permission::AcquisitionManage, Permission::LibraryEdit];
        let limited = f.account("Limited", &rights, true);
        let rights = [Permission::AcquisitionManage, Permission::RequestAutoMovie];
        let watcher = f.account("Watcher", &rights, true);
        let rights = [Permission::Approve, Permission::RequestAutoMovie];
        let approver = f.account("Approver", &rights, true);
        let call = async |method: &str, uri: &str, who: &str, body: Value| {
            send(&f.app, request(method, uri, Some(who), body)).await
        };
        for (who, expected) in [(&f.owner, 3), (&limited, 1)] {
            let (_, body) = call("GET", "/api/v1/queue", who, Value::Null).await;
            assert_eq!(body["queue"].as_array().unwrap().len(), expected, "{body}");
        }
        let (_, html) = f.page_in("en", "/manage/acquisition", &limited).await;
        assert!(!html.contains("Delta") && !html.contains("Stray"), "{html}");
        f.state
            .with_store(|s| {
                s.conn()
                    .execute("UPDATE wanted SET state = 'downloading'", [])
            })
            .unwrap()
            .unwrap();
        // The wishes of the household stay one list; the buttons only steer their own downloads.
        let (_, html) = f.page_in("en", "/requests", &limited).await;
        assert!(
            html.contains("/api/v1/queue/1") && !html.contains("/api/v1/queue/2"),
            "{html}"
        );
        let (_, all) = call("GET", "/api/v1/decisions?wanted=8", &f.owner, Value::Null).await;
        assert!(all.to_string().contains("Delta.Wish"), "{all}");
        let (_, none) = call("GET", "/api/v1/decisions?wanted=8", &limited, Value::Null).await;
        assert!(!none.to_string().contains("Delta"), "{none}");
        let grab = json!({"kind": "grab", "decision_id": 10, "reason": "only copy"});
        for (method, uri, body) in [
            ("PATCH", "/api/v1/queue/2", json!({"paused": true})),
            ("DELETE", "/api/v1/queue/2", Value::Null),
            ("DELETE", "/api/v1/queue/3", Value::Null),
            ("POST", "/api/v1/decisions/10/grab", Value::Null),
            ("POST", "/api/v1/decisions/10/override", Value::Null),
            ("POST", "/api/v1/commands", grab.clone()),
        ] {
            let (status, body) = call(method, uri, &limited, body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {body}");
        }

        let (status, body) = call("POST", "/api/v1/commands", &f.agent, grab).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert!(!body.to_string().contains("hush"), "{body}");
        let id = body["command"]["id"].as_i64().unwrap();
        let sql = "SELECT payload FROM command WHERE id = ?1";
        let stored: String = f
            .state
            .with_store(|s| s.conn().query_row(sql, [id], |r| r.get(0)))
            .unwrap()
            .unwrap();
        assert!(
            stored.contains("Delta.Wish") && !stored.contains("hush"),
            "{stored}"
        );
        // One stored before the password was left out.
        f.state
            .with_store(|s| {
                s.conn().execute(
                    "UPDATE command SET payload = json_set(payload, '$.name', 'Delta.Wish.2004{{hush}}')
                     WHERE id = ?1",
                    [id],
                )
            })
            .unwrap()
            .unwrap();
        let uri = format!("/api/v1/commands/{id}");
        let (_, list) = call("GET", "/api/v1/commands", &f.owner, Value::Null).await;
        assert!(list.to_string().contains("Delta.Wish.2004"), "{list}");
        assert!(!list.to_string().contains("hush"), "{list}");
        let (status, _) = call("POST", &format!("{uri}/approve"), &limited, Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // What went wrong is named to them only for their own downloads.
        f.state
            .with_store(|s| {
                s.conn().execute(
                    "UPDATE download SET state = 'failed', error = 'broken', updated_at = unixepoch()",
                    [],
                )
            })
            .unwrap()
            .unwrap();
        let (_, errors) = call("GET", "/api/v1/errors", &f.owner, Value::Null).await;
        assert!(errors.to_string().contains("Stray"), "{errors}");
        let (_, errors) = call("GET", "/api/v1/errors", &limited, Value::Null).await;
        let errors = errors.to_string();
        assert!(errors.contains("Gamma"), "{errors}");
        assert!(
            !errors.contains("Delta") && !errors.contains("Stray"),
            "{errors}"
        );
        // A manager follows the wishes of others only in these libraries.
        for (wish, status) in [(7, StatusCode::OK), (8, StatusCode::NOT_FOUND)] {
            f.state
                .with_store(|s| s.conn().execute("UPDATE wanted SET watch_now = 1", []))
                .unwrap()
                .unwrap();
            let uri = format!("/api/v1/watch-now/{wish}");
            assert_eq!(
                call("GET", &uri, &watcher, Value::Null).await.0,
                status,
                "{uri}"
            );
        }

        for (wish, allowed) in [(8, false), (7, true)] {
            let uri = format!("/api/v1/watch-now/{wish}");
            let (keep, _) = call("POST", &format!("{uri}/keep"), &approver, Value::Null).await;
            assert_eq!(keep == StatusCode::OK, allowed, "{uri}: {keep}");
            if !allowed {
                let (status, _) = call("DELETE", &uri, &approver, Value::Null).await;
                assert_eq!(status, StatusCode::FORBIDDEN);
            }
        }

        // Events: only of their libraries, and none after the account is locked.
        let response = send_raw(
            &f.app,
            request("GET", "/api/v1/events", Some(&limited), Value::Null),
        )
        .await;
        let mut events = response.into_body();
        let mut next = async || {
            let frame = http_body_util::BodyExt::frame(&mut events);
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), frame).await;
            frame
                .expect("an event or the end")
                .map(|f| String::from_utf8(f.unwrap().into_data().unwrap().to_vec()).unwrap())
        };
        assert!(next().await.unwrap().contains("hello"));
        crate::status::emit(
            &f.state,
            "download",
            json!({"wanted_id": 8, "name": "Delta"}),
        );
        crate::status::emit(
            &f.state,
            "import",
            json!({"download_id": 2, "name": "Delta"}),
        );
        crate::status::emit(
            &f.state,
            "import",
            json!({"download_id": 1, "name": "Gamma"}),
        );
        let event = next().await.unwrap();
        assert!(event.contains("Gamma"), "{event}");
        let locked = f
            .state
            .with_store(|s| {
                let sql = "SELECT id FROM account WHERE name = 'Limited'";
                s.conn().query_row(sql, [], |r| r.get::<_, i64>(0))
            })
            .unwrap()
            .unwrap();
        let uri = format!("/api/v1/accounts/{locked}/disable");
        let (status, _) = call("POST", &uri, &f.owner, Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        crate::status::emit(
            &f.state,
            "import",
            json!({"download_id": 1, "name": "Gamma"}),
        );
        assert_eq!(next().await, None, "the stream ended");
    }

    /// Titles that lie only in other libraries look unknown, also by number and on the watchlist.
    #[tokio::test]
    async fn titles_of_other_libraries_are_not_named() {
        let f = fixture().await;
        let limited = f.account("Limited", &[], true);
        f.state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO title (id, kind, name, year, created_at, updated_at)
                       VALUES (3, 'movie', 'Elsewhere', 2003, 0, 0);
                     INSERT OR IGNORE INTO profile (account_id, name)
                       SELECT id, name FROM account WHERE name = 'Limited';
                     INSERT INTO watchlist (profile_id, title_id, added_at)
                       SELECT p.id, t.id, 1 FROM profile p JOIN account a ON a.id = p.account_id, title t
                       WHERE a.name = 'Limited';",
                )
            })
            .unwrap()
            .unwrap();
        let call = async |method: &str, uri: &str, body: Value| {
            send(&f.app, request(method, uri, Some(&limited), body)).await
        };
        let (status, list) = call("GET", "/api/v1/watchlist", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let list = list.to_string();
        assert!(
            list.contains("Alpha") && list.contains("Elsewhere"),
            "{list}"
        );
        assert!(!list.contains("Beta"), "{list}");
        for (title, known) in [(1, true), (2, false), (3, true)] {
            for (method, uri, body) in [
                ("PUT", format!("/api/v1/watchlist/{title}"), Value::Null),
                (
                    "POST",
                    "/api/v1/history/manual".into(),
                    json!({"title_id": title}),
                ),
                (
                    "PUT",
                    format!("/api/v1/titles/{title}/stars"),
                    json!({"stars": 4}),
                ),
            ] {
                let (status, body) = call(method, &uri, body).await;
                assert_eq!(
                    status.is_success(),
                    known,
                    "{method} {uri}: {status} {body}"
                );
                assert!(known || status == StatusCode::NOT_FOUND, "{uri}: {status}");
            }
        }
        // What they entered before the library was closed to them they may still take back.
        f.state
            .with_store(|s| {
                s.conn()
                    .execute("UPDATE view_event SET title_id = 2 WHERE title_id = 1", [])
            })
            .unwrap()
            .unwrap();
        for status in [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND] {
            let uri = "/api/v1/history/manual/2";
            assert_eq!(call("DELETE", uri, Value::Null).await.0, status);
        }
    }

    /// Many newer proposals somebody may not decide do not push out the one they may.
    #[tokio::test]
    async fn proposals_of_others_do_not_hide_an_older_one() {
        let f = fixture().await;
        let retry = json!({"kind": "retry", "job_id": 5});
        let mine = f.propose(retry, "Drive is back").await;
        f.state
            .with_store(|s| {
                s.conn().execute_batch(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 501)
                     INSERT INTO command (kind, payload, reason, state, created_at)
                     SELECT 'retry', '{\"job_id\":6}', 'x', 'proposed', 0 FROM n;",
                )
            })
            .unwrap()
            .unwrap();
        let rights = [Permission::LibraryEdit, Permission::AcquisitionManage];
        let limited = f.account("Limited", &rights, true);
        let html = f.proposals(&limited).await;
        assert!(card(&html, mine).contains("disk unreadable"), "{html}");
    }

    #[tokio::test]
    async fn matches_and_wishes_stay_on_their_own_pages() {
        let f = fixture().await;
        let (wish, matching) = f
            .state
            .with_store(|s| {
                let wish = s.propose("wanted", &json!({"title": "Wished"}), "please", 1, None)?;
                let matching = s.propose(
                    "match",
                    &json!({"file_id": 1, "wikidata_id": "Q1"}),
                    "looks right",
                    1,
                    None,
                )?;
                Ok::<_, crate::store::StoreError>((wish, matching))
            })
            .unwrap()
            .unwrap();
        let html = f.proposals(&f.owner).await;
        assert!(html.contains("No open proposals."), "{html}");
        for id in [wish, matching] {
            assert!(!html.contains(&format!("/api/v1/commands/{id}/")), "{html}");
        }
        let (_, home) = f.page_in("en", "/", &f.owner).await;
        assert!(!home.contains("open-proposals-notice"), "{home}");
    }
}
