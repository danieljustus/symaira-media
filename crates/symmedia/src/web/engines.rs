//! Built-in engines on the "Erwerb" page and in step 3 of the setup wizard (M2b phase 6; R03,
//! R34, R39): the Usenet engine with its news servers and the torrent engine with folder, port,
//! binding, rate limits, ratio and seed time. Password fields are write-only: pages only say
//! whether one is stored (R22).

use maud::{Html, html};

use super::i18n::Lang;
use super::pages::{api_form, field};
use super::{Ctx, icon};
use crate::downloads::{Client, ClientKind};
use crate::torrent_engine::{DEFAULT_PORT, DEFAULT_RATIO, DEFAULT_SEED_MINUTES};
use crate::usenet::UsenetServer;

pub struct EngineTexts {
    pub heading: &'static str,
    pub hint: &'static str,
    pub usenet_heading: &'static str,
    pub usenet_off: &'static str,
    pub usenet_on: &'static str,
    pub torrent_heading: &'static str,
    pub torrent_off_hint: &'static str,
    pub torrent_add: &'static str,
    pub download_dir: &'static str,
    pub download_dir_hint: &'static str,
    pub servers_heading: &'static str,
    pub servers_none: &'static str,
    pub server_add: &'static str,
    pub host: &'static str,
    pub port: &'static str,
    pub port_hint: &'static str,
    pub tls: &'static str,
    pub no_tls: &'static str,
    pub username: &'static str,
    pub password: &'static str,
    pub password_keep: &'static str,
    pub password_stored: &'static str,
    pub connections: &'static str,
    pub connections_hint: &'static str,
    pub priority: &'static str,
    pub priority_hint: &'static str,
    pub delete_server_confirm: &'static str,
    pub delete_engine_confirm: &'static str,
    pub listen_port: &'static str,
    pub listen_port_hint: &'static str,
    pub bind: &'static str,
    pub bind_hint: &'static str,
    pub upload_limit: &'static str,
    pub download_limit: &'static str,
    pub limit_hint: &'static str,
    pub ratio: &'static str,
    pub seed_minutes: &'static str,
    pub limits_hint: &'static str,
    pub dht: &'static str,
    pub running_on: &'static str,
    pub not_running: &'static str,
    pub disabled: &'static str,
}

pub const DE: EngineTexts = EngineTexts {
    heading: "Eingebaute Engines",
    hint: "Symaira Media lädt selbst, ohne SABnzbd, NZBGet oder qBittorrent. Server, Indexer und Tracker trägst du selbst ein; nichts davon ist mitgeliefert.",
    usenet_heading: "Usenet",
    usenet_off: "Die Usenet-Engine ist aus. Gib einen Download-Ordner an, dann einen Newsserver.",
    usenet_on: "Usenet-Engine einschalten",
    torrent_heading: "Torrent",
    torrent_off_hint: "Torrents sind gesperrt: Der Server übergibt keine, auch nicht an diese Engine. Der Haken unter Download-Wege gibt sie frei.",
    torrent_add: "Torrent-Engine einschalten",
    download_dir: "Download-Ordner",
    download_dir_hint: "Absoluter Pfad. Hier liegen Downloads bis zum Import, je Release ein eigener Ordner.",
    servers_heading: "Newsserver",
    servers_none: "Noch kein Newsserver.",
    server_add: "Newsserver hinzufügen",
    host: "Adresse",
    port: "Port",
    port_hint: "Leer: 563 mit TLS, sonst 119.",
    tls: "TLS (verschlüsselt)",
    no_tls: "ohne TLS",
    username: "Benutzer",
    password: "Passwort",
    password_keep: "Leer lassen, um das gespeicherte zu behalten.",
    password_stored: "Passwort gespeichert",
    connections: "Verbindungen",
    connections_hint: "Unter der Verbindungsgrenze deines Anbieters bleiben.",
    priority: "Priorität",
    priority_hint: "0 zuerst; höhere Werte holen nur, was davor fehlt.",
    delete_server_confirm: "Diesen Newsserver löschen?",
    delete_engine_confirm: "Diese Engine ausschalten? Laufende Downloads dieser Engine brechen ab.",
    listen_port: "Port für Peers",
    listen_port_hint: "TCP, im Router freigeben. UPnP bleibt aus.",
    bind: "Netzwerkgerät",
    bind_hint: "Zum Beispiel wg0 für ein VPN. Fehlt das Gerät, startet die Engine nicht.",
    upload_limit: "Upload höchstens (KiB/s)",
    download_limit: "Download höchstens (KiB/s)",
    limit_hint: "Leer: unbegrenzt.",
    ratio: "Seeden bis Verhältnis",
    seed_minutes: "Seeden höchstens (Minuten)",
    limits_hint: "Was zuerst erreicht ist, beendet das Seeden. Die Datei in der Bibliothek bleibt unberührt.",
    dht: "DHT (für private Tracker ausschalten)",
    running_on: "läuft, Port",
    not_running: "nicht gestartet",
    disabled: "ausgeschaltet",
};

pub const EN: EngineTexts = EngineTexts {
    heading: "Built-in engines",
    hint: "Symaira Media downloads by itself, without SABnzbd, NZBGet or qBittorrent. You add servers, indexers and trackers yourself; none are bundled.",
    usenet_heading: "Usenet",
    usenet_off: "The Usenet engine is off. Give it a download folder, then a news server.",
    usenet_on: "Turn on the Usenet engine",
    torrent_heading: "Torrent",
    torrent_off_hint: "Torrents are blocked: the server hands none over, not even to this engine. The box under download ways allows them.",
    torrent_add: "Turn on the torrent engine",
    download_dir: "Download folder",
    download_dir_hint: "Absolute path. Downloads stay here until the import, each release in its own folder.",
    servers_heading: "News servers",
    servers_none: "No news server yet.",
    server_add: "Add news server",
    host: "Address",
    port: "Port",
    port_hint: "Empty: 563 with TLS, else 119.",
    tls: "TLS (encrypted)",
    no_tls: "no TLS",
    username: "User",
    password: "Password",
    password_keep: "Leave empty to keep the stored one.",
    password_stored: "password stored",
    connections: "Connections",
    connections_hint: "Stay below the connection limit of your provider.",
    priority: "Priority",
    priority_hint: "0 first; higher values only fetch what is missing before them.",
    delete_server_confirm: "Delete this news server?",
    delete_engine_confirm: "Turn this engine off? Its running downloads stop.",
    listen_port: "Port for peers",
    listen_port_hint: "TCP, forward it in the router. UPnP stays off.",
    bind: "Network device",
    bind_hint: "For example wg0 for a VPN. Without the device the engine does not start.",
    upload_limit: "Upload at most (KiB/s)",
    download_limit: "Download at most (KiB/s)",
    limit_hint: "Empty: unlimited.",
    ratio: "Seed up to ratio",
    seed_minutes: "Seed at most (minutes)",
    limits_hint: "Whichever comes first ends seeding. The file in the library stays untouched.",
    dht: "DHT (turn off for private trackers)",
    running_on: "running, port",
    not_running: "not started",
    disabled: "turned off",
};

fn texts(ctx: &Ctx) -> &'static EngineTexts {
    match ctx.lang {
        Lang::De => &DE,
        Lang::En => &EN,
    }
}

/// Last check of a server or engine as a badge.
fn status_badge(ctx: &Ctx, error: Option<&str>, ok: bool) -> Html {
    let a = ctx.t.acq;
    html! {
        @if let Some(e) = error {
            span.badge.tone-critical { (icon("warning")) (e) }
        } @else if ok {
            span.badge.tone-positive { (a.status_ok) }
        } @else {
            span.badge { (a.status_new) }
        }
    }
}

fn dir_field(ctx: &Ctx, c: Option<&Client>, placeholder: &str) -> Html {
    let e = texts(ctx);
    field(
        e.download_dir,
        Some(e.download_dir_hint),
        html! {
            input type="text" name="download_dir" data-option required spellcheck="false"
                maxlength="1000" placeholder=(placeholder)
                value=[c.and_then(|c| c.options.download_dir.as_deref())];
        },
    )
}

/// Name and kind travel with every save of a built-in way (the API takes the whole way).
fn way_identity(ctx: &Ctx, c: Option<&Client>, kind: ClientKind, default_name: &str) -> Html {
    html! {
        (field(ctx.t.name, None, html! {
            input type="text" name="name" maxlength="80" required
                value=(c.map_or(default_name, |c| c.name.as_str()));
        }))
        input type="hidden" name="kind" value=(kind.as_str());
    }
}

fn engine_actions(ctx: &Ctx, c: &Client) -> Html {
    let a = ctx.t.acq;
    let e = texts(ctx);
    html! {
        div.actions {
            (api_form(&format!("/api/v1/download-clients/{}/test", c.id), "POST", "reload", html! {
                button.btn.small type="submit" { (icon("refresh")) (a.test) }
            }))
            form data-api=(format!("/api/v1/download-clients/{}", c.id)) data-method="DELETE"
                data-next="reload" data-confirm=(e.delete_engine_confirm) {
                button.btn.small type="submit" { (icon("delete")) (a.delete_indexer) }
                p.form-status role="status" aria-live="polite" {}
            }
        }
    }
}

fn server_fields(ctx: &Ctx, s: Option<&UsenetServer>) -> Html {
    let e = texts(ctx);
    html! {
        div.row {
            (field(ctx.t.name, None, html! { input type="text" name="name" value=[s.map(|s| s.name.as_str())] maxlength="80" required; }))
            (field(e.host, None, html! { input type="text" name="host" value=[s.map(|s| s.host.as_str())] placeholder="news.example.net" maxlength="253" required spellcheck="false"; }))
            (field(e.port, Some(e.port_hint), html! { input type="number" name="port" data-type="int" min="1" max="65535" value=[s.map(|s| s.port)]; }))
        }
        div.row {
            (field(e.username, None, html! { input type="text" name="username" value=[s.and_then(|s| s.username.as_deref())] maxlength="200" autocomplete="off" spellcheck="false"; }))
            (field(e.password, s.map(|_| e.password_keep), html! { input type="password" name="password" maxlength="500" autocomplete="new-password"; }))
        }
        div.row {
            (field(e.connections, Some(e.connections_hint), html! { input type="number" name="connections" data-type="int" min="1" max="100" value=(s.map_or(8, |s| s.connections)); }))
            (field(e.priority, Some(e.priority_hint), html! { input type="number" name="priority" data-type="int" min="0" max="99" value=(s.map_or(0, |s| s.priority)); }))
        }
        label.check { input type="checkbox" name="tls" checked[s.is_none_or(|s| s.tls)]; span { (e.tls) } }
        label.check { input type="checkbox" name="enabled" checked[s.is_none_or(|s| s.enabled)]; span { (ctx.t.acq.enabled) } }
    }
}

fn usenet_part(ctx: &Ctx, way: Option<&Client>, servers: &[UsenetServer]) -> Html {
    let a = ctx.t.acq;
    let e = texts(ctx);
    html! {
        h3 #usenet-engine { (e.usenet_heading) }
        @match way {
            None => {
                p.caption { (e.usenet_off) }
                (api_form("/api/v1/download-clients", "POST", "reload", html! {
                    input type="hidden" name="name" value=(e.usenet_heading);
                    input type="hidden" name="kind" value="usenet";
                    (dir_field(ctx, None, "/downloads/usenet"))
                    button.btn.secondary type="submit" { (icon("confirm")) (e.usenet_on) }
                }))
            }
            Some(c) => {
                div.engine data-engine="usenet" {
                    p {
                        strong { (c.name) } " · " span.code { (c.options.download_dir.as_deref().unwrap_or("–")) } " "
                        (status_badge(ctx, c.last_error.as_deref(), c.last_ok_at.is_some()))
                        @if !c.enabled { " " span.badge.tone-warning { (e.disabled) } }
                    }
                    (engine_actions(ctx, c))
                    details {
                        summary { (a.edit) }
                        (api_form(&format!("/api/v1/download-clients/{}", c.id), "PUT", "reload", html! {
                            div.row { (way_identity(ctx, Some(c), ClientKind::Usenet, e.usenet_heading)) (dir_field(ctx, Some(c), "/downloads/usenet")) }
                            label.check { input type="checkbox" name="enabled" checked[c.enabled]; span { (a.enabled) } }
                            button.btn.primary type="submit" { (icon("confirm")) (a.save) }
                        }))
                    }
                }
            }
        }
        h4 #servers-heading { (e.servers_heading) " · " (servers.len()) }
        @if servers.is_empty() {
            p.caption { (e.servers_none) }
        } @else {
            table.list #usenet-servers {
                thead { tr { th { (ctx.t.name) } th { (a.status) } th {} } }
                tbody {
                    @for s in servers {
                        tr data-server=(s.name) {
                            td {
                                strong { (s.name) }
                                p.caption {
                                    span.code { (s.host) ":" (s.port) }
                                    " · " @if s.tls { "TLS" } @else { (e.no_tls) }
                                    " · " (s.connections) " × · " (e.priority) " " (s.priority)
                                    @if s.has_password { " · " (e.password_stored) }
                                }
                                @if !s.enabled { span.badge.tone-warning { (e.disabled) } }
                            }
                            td { (status_badge(ctx, s.last_error.as_deref(), s.last_ok_at.is_some())) }
                            td {
                                div.actions {
                                    (api_form(&format!("/api/v1/usenet-servers/{}/test", s.id), "POST", "reload", html! {
                                        button.btn.small type="submit" { (icon("refresh")) (a.test) }
                                    }))
                                    form data-api=(format!("/api/v1/usenet-servers/{}", s.id)) data-method="DELETE"
                                        data-next="reload" data-confirm=(e.delete_server_confirm) {
                                        button.btn.small type="submit" { (icon("delete")) (a.delete_indexer) }
                                        p.form-status role="status" aria-live="polite" {}
                                    }
                                }
                                details {
                                    summary { (a.edit) }
                                    (api_form(&format!("/api/v1/usenet-servers/{}", s.id), "PUT", "reload", html! {
                                        (server_fields(ctx, Some(s)))
                                        button.btn.primary type="submit" { (icon("confirm")) (a.save) }
                                    }))
                                }
                            }
                        }
                    }
                }
            }
        }
        details #add-server open[servers.is_empty() && way.is_some()] {
            summary { (e.server_add) }
            (api_form("/api/v1/usenet-servers", "POST", "reload", html! {
                (server_fields(ctx, None))
                button.btn.primary type="submit" { (icon("confirm")) (e.server_add) }
            }))
        }
    }
}

fn torrent_fields(ctx: &Ctx, c: Option<&Client>) -> Html {
    let e = texts(ctx);
    let o = c.map(|c| &c.options);
    html! {
        div.row {
            (way_identity(ctx, c, ClientKind::Torrent, e.torrent_heading))
            (dir_field(ctx, c, "/downloads/torrent"))
        }
        div.row {
            (field(e.listen_port, Some(e.listen_port_hint), html! {
                input type="number" name="listen_port" data-option data-type="int" min="1" max="65535"
                    placeholder=(DEFAULT_PORT) value=[o.and_then(|o| o.listen_port)];
            }))
            (field(e.bind, Some(e.bind_hint), html! {
                input type="text" name="bind_interface" data-option maxlength="15" spellcheck="false"
                    placeholder="wg0" value=[o.and_then(|o| o.bind_interface.as_deref())];
            }))
        }
        div.row {
            (field(e.ratio, None, html! {
                input type="number" name="ratio_limit" data-option data-type="float" min="0.1" max="100" step="0.1"
                    value=(o.and_then(|o| o.ratio_limit).unwrap_or(DEFAULT_RATIO));
            }))
            (field(e.seed_minutes, Some(e.limits_hint), html! {
                input type="number" name="seed_minutes" data-option data-type="int" min="1" max="525600"
                    value=(o.and_then(|o| o.seed_minutes).unwrap_or(DEFAULT_SEED_MINUTES));
            }))
        }
        div.row {
            (field(e.upload_limit, Some(e.limit_hint), html! {
                input type="number" name="upload_limit_kib" data-option data-type="int" min="1" value=[o.and_then(|o| o.upload_limit_kib)];
            }))
            (field(e.download_limit, Some(e.limit_hint), html! {
                input type="number" name="download_limit_kib" data-option data-type="int" min="1" value=[o.and_then(|o| o.download_limit_kib)];
            }))
        }
        label.check { input type="checkbox" name="dht" data-option checked[o.is_none_or(|o| o.dht.unwrap_or(true))]; span { (e.dht) } }
        @if c.is_some() {
            label.check { input type="checkbox" name="enabled" checked[c.is_none_or(|c| c.enabled)]; span { (ctx.t.acq.enabled) } }
        }
    }
}

fn torrent_part(ctx: &Ctx, way: Option<&Client>, torrent_on: bool) -> Html {
    let a = ctx.t.acq;
    let e = texts(ctx);
    let port = crate::torrent_engine::listen_port(&ctx.state);
    html! {
        h3 #torrent-engine { (e.torrent_heading) }
        @if !torrent_on { p.notice role="status" { (icon("info")) " " (e.torrent_off_hint) } }
        @match way {
            None => {
                details #add-torrent-engine {
                    summary { (e.torrent_add) }
                    (api_form("/api/v1/download-clients", "POST", "reload", html! {
                        (torrent_fields(ctx, None))
                        button.btn.primary type="submit" { (icon("confirm")) (e.torrent_add) }
                    }))
                }
            }
            Some(c) => {
                @let o = &c.options;
                div.engine data-engine="torrent" {
                    p {
                        strong { (c.name) } " · " span.code { (o.download_dir.as_deref().unwrap_or("–")) } " "
                        (status_badge(ctx, c.last_error.as_deref(), c.last_ok_at.is_some()))
                        @if !c.enabled { " " span.badge.tone-warning { (e.disabled) } }
                    }
                    p.caption {
                        @match port { Some(p) => { (e.running_on) " " (p) }, None => { (e.not_running) } }
                        @if let Some(b) = &o.bind_interface { " · " (e.bind) " " span.code { (b) } }
                        " · " (e.ratio) " " (o.ratio_limit.unwrap_or(DEFAULT_RATIO))
                        " · " (e.seed_minutes) " " (o.seed_minutes.unwrap_or(DEFAULT_SEED_MINUTES))
                    }
                    (engine_actions(ctx, c))
                    details {
                        summary { (a.edit) }
                        (api_form(&format!("/api/v1/download-clients/{}", c.id), "PUT", "reload", html! {
                            (torrent_fields(ctx, Some(c)))
                            button.btn.primary type="submit" { (icon("confirm")) (a.save) }
                        }))
                    }
                }
            }
        }
    }
}

/// The card with both engines; used on the "Erwerb" page and in the setup wizard.
pub(crate) fn section(
    ctx: &Ctx,
    clients: &[Client],
    servers: &[UsenetServer],
    torrent_on: bool,
) -> Html {
    let e = texts(ctx);
    let usenet = clients.iter().find(|c| c.kind == ClientKind::Usenet);
    let torrent = clients.iter().find(|c| c.kind == ClientKind::Torrent);
    html! {
        details.card #engines {
            summary { h2.card-heading #engines-heading { (e.heading) } }
            p.caption { (e.hint) }
            (usenet_part(ctx, usenet, servers))
            (torrent_part(ctx, torrent, torrent_on))
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    use crate::server::router;
    use crate::server::testing::*;

    const SECRET: &str = "nntp-geheim-0815";

    /// Phase 6: the engines card on the "Erwerb" page and in the wizard, engines in
    /// `GET /status`, a failing news server in `GET /errors`; the password appears nowhere.
    #[tokio::test(flavor = "multi_thread")]
    async fn engines_card_status_and_errors_without_secrets() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let call = |method: &'static str, uri: String, body: Value| {
            let (app, owner) = (app.clone(), owner.clone());
            async move { send(&app, request(method, &uri, Some(&owner), body)).await }
        };
        let downloads = tempfile::tempdir().unwrap();
        let dir = |sub: &str| downloads.path().join(sub).to_string_lossy().into_owned();

        let (status, _) = call(
            "POST",
            "/api/v1/download-clients".into(),
            json!({
            "name": "Usenet", "kind": "usenet", "options": {"download_dir": dir("usenet")}}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        // Port 1 on loopback refuses the connection: the check stores an error.
        let (status, body) = call(
            "POST",
            "/api/v1/usenet-servers".into(),
            json!({
            "name": "Testserver", "host": "127.0.0.1", "port": 1, "tls": false,
            "username": "daniel", "password": SECRET, "connections": 4}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["usenet_server"]["id"].as_i64().unwrap();
        let (_, t) = call(
            "POST",
            format!("/api/v1/usenet-servers/{id}/test"),
            Value::Null,
        )
        .await;
        assert_eq!(t["ok"], false, "{t}");
        let (status, body) = call(
            "POST",
            "/api/v1/download-clients".into(),
            json!({
            "name": "Torrent", "kind": "torrent", "options": {"download_dir": dir("torrent"),
            "bind_interface": "wg9", "ratio_limit": 2.5, "seed_minutes": 90}}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let (status, html) = page(&app, "/manage/acquisition", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        for needle in [
            r#"id="engines""#,
            r#"data-engine="usenet""#,
            r#"data-engine="torrent""#,
            r#"data-server="Testserver""#,
            "wg9",
            r#"name="ratio_limit""#,
            "data-option",
        ] {
            assert!(html.contains(needle), "{needle}");
        }
        assert!(
            !html.contains(r#"id="clients""#),
            "built-in ways are not in the external list"
        );
        assert!(!html.contains(SECRET));

        let (_, st) = call("GET", "/api/v1/status".into(), Value::Null).await;
        let engines = &st["status"]["engines"];
        assert_eq!(engines["usenet"]["configured"], true, "{engines}");
        assert!(
            engines["usenet"]["servers"][0]["last_error"].is_string(),
            "{engines}"
        );
        assert_eq!(engines["torrent"]["ratio_limit"], 2.5);
        assert_eq!(engines["torrent"]["bind_interface"], "wg9");
        assert!(
            engines["torrent"]["listen_port"].is_null(),
            "status does not start the engine"
        );
        let (_, errors) = call("GET", "/api/v1/errors".into(), Value::Null).await;
        assert!(
            errors["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["source"] == "usenet_server"),
            "{errors}"
        );
        assert!(!format!("{st}{errors}").contains(SECRET));
    }
}
