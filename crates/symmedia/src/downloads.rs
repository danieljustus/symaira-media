//! Download ways (M2a phase 5; R41, ADR 0010). SABnzbd, NZBGet and qBittorrent behind one
//! interface: hand over, status, cancel, finished path and seed state. The import (phase 6) only
//! sees `Download` rows, never a client. Torrent stays off until the operator turns it on.
//! A failed download blocks its release and searches again. M2b adds the built-in engines
//! (`usenet`, `torrent`, ADR 0010) as two more kinds behind the same functions; they run inside
//! the process, so the functions take the `AppState`.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::indexers::{self, CallError, Grabbed};
use crate::net::{self, Body, Net, Reply, Request};
use crate::server::AppState;
use crate::store::{Store, StoreError};
use symmedia_domain::permissions::{Libraries, Permission};

/// Seconds between status polls while downloads are active.
pub const POLL_INTERVAL: i64 = 15;
const TORRENT_SETTING: &str = "torrent_enabled";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientKind {
    Sabnzbd,
    Nzbget,
    Qbittorrent,
    /// Built-in Usenet engine (M2b).
    Usenet,
    /// Built-in torrent engine on librqbit (M2b).
    Torrent,
}

impl ClientKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sabnzbd => "sabnzbd",
            Self::Nzbget => "nzbget",
            Self::Qbittorrent => "qbittorrent",
            Self::Usenet => "usenet",
            Self::Torrent => "torrent",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "nzbget" => Self::Nzbget,
            "qbittorrent" => Self::Qbittorrent,
            "usenet" => Self::Usenet,
            "torrent" => Self::Torrent,
            _ => Self::Sabnzbd,
        }
    }

    pub fn protocol(self) -> &'static str {
        match self {
            Self::Qbittorrent | Self::Torrent => "torrent",
            _ => "usenet",
        }
    }

    /// Runs inside the server: no address, no secret, a download folder instead.
    pub fn builtin(self) -> bool {
        matches!(self, Self::Usenet | Self::Torrent)
    }
}

/// Settings of a download way that do not fit the shared columns; JSON in `options`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientOptions {
    /// Built-in engines: where downloads land (absolute).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_dir: Option<String>,
    /// Built-in torrent engine: TCP port for incoming peers (default 6881). UPnP stays off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_port: Option<u16>,
    /// Built-in torrent engine: network device (like `wg0`) all torrent traffic is bound to.
    /// When it is missing the engine does not start (fails closed, spike S9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_interface: Option<String>,
    /// Built-in torrent engine: rate limits in KiB/s; absent means unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_limit_kib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_limit_kib: Option<u32>,
    /// Built-in torrent engine: seeding ends at this upload ratio (default 1.0) or after
    /// `seed_minutes` (default 1440), whichever comes first (R34).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio_limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_minutes: Option<u32>,
    /// Built-in torrent engine: DHT (default on; off for private trackers and tests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dht: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathMap {
    pub remote: String,
    pub local: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Client {
    pub id: i64,
    pub name: String,
    pub kind: ClientKind,
    pub url: String,
    pub username: Option<String>,
    pub category: String,
    pub path_map: Vec<PathMap>,
    pub enabled: bool,
    pub priority: i64,
    pub last_error: Option<String>,
    pub last_ok_at: Option<i64>,
    pub has_secret: bool,
    pub options: ClientOptions,
}

/// What the client gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    Nzb(Vec<u8>),
    Torrent(Vec<u8>),
    Magnet(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemState {
    Queued,
    Downloading,
    Completed,
    Failed,
    /// The client does not know the item (removed by hand).
    Missing,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ItemStatus {
    pub state: ItemState,
    pub progress: f64,
    pub size: Option<u64>,
    /// As the client reports it.
    pub path: Option<String>,
    pub error: Option<String>,
    pub seeding: bool,
}

impl ItemStatus {
    pub(crate) fn new(state: ItemState) -> Self {
        Self {
            state,
            progress: 0.0,
            size: None,
            path: None,
            error: None,
            seeding: false,
        }
    }
}

/// Longest matching remote prefix wins; unmatched paths stay as they are.
pub fn map_path(maps: &[PathMap], remote: &str) -> String {
    maps.iter()
        .filter(|m| {
            let prefix = m.remote.trim_end_matches('/');
            remote == prefix || remote.starts_with(&format!("{prefix}/"))
        })
        .max_by_key(|m| m.remote.len())
        .map_or_else(
            || remote.to_owned(),
            |m| {
                format!(
                    "{}{}",
                    m.local.trim_end_matches('/'),
                    &remote[m.remote.trim_end_matches('/').len()..]
                )
            },
        )
}

// Torrent ids -------------------------------------------------------------------------------

/// End index of the bencoded value starting at `i`.
fn bskip(b: &[u8], i: usize) -> Option<usize> {
    match *b.get(i)? {
        b'i' => Some(i + b[i..].iter().position(|&c| c == b'e')? + 1),
        b'l' | b'd' => {
            let mut j = i + 1;
            while *b.get(j)? != b'e' {
                j = bskip(b, j)?;
            }
            Some(j + 1)
        }
        b'0'..=b'9' => {
            let colon = i + b[i..].iter().position(|&c| c == b':')?;
            let len: usize = std::str::from_utf8(&b[i..colon]).ok()?.parse().ok()?;
            let end = colon + 1 + len;
            (end <= b.len()).then_some(end)
        }
        _ => None,
    }
}

/// SHA-1 of the bencoded `info` dictionary, hex: the v1 info hash clients report.
pub fn info_hash(torrent: &[u8]) -> Option<String> {
    use sha1_smol_like::digest;
    if torrent.first() != Some(&b'd') {
        return None;
    }
    let mut i = 1;
    while *torrent.get(i)? != b'e' {
        let key_end = bskip(torrent, i)?;
        let key = &torrent[i..key_end];
        let value_end = bskip(torrent, key_end)?;
        if key == b"4:info" {
            return Some(digest(&torrent[key_end..value_end]));
        }
        i = value_end;
    }
    None
}

/// Info hash from `magnet:?xt=urn:btih:<40 hex | 32 base32>`.
pub fn magnet_hash(uri: &str) -> Option<String> {
    let start = uri.to_lowercase().find("urn:btih:")? + 9;
    let raw: String = uri[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    match raw.len() {
        40 if raw.chars().all(|c| c.is_ascii_hexdigit()) => Some(raw.to_lowercase()),
        32 => {
            let mut bits = 0u64;
            let mut n = 0;
            let mut out = String::new();
            for c in raw.to_uppercase().chars() {
                let v = match c {
                    'A'..='Z' => c as u64 - 'A' as u64,
                    '2'..='7' => c as u64 - '2' as u64 + 26,
                    _ => return None,
                };
                bits = (bits << 5) | v;
                n += 5;
                if n >= 8 {
                    n -= 8;
                    out.push_str(&format!("{:02x}", (bits >> n) & 0xff));
                }
            }
            (out.len() == 40).then_some(out)
        }
        _ => None,
    }
}

/// SHA-1 via the `sha1` crate the domain already uses (TOTP).
mod sha1_smol_like {
    pub fn digest(data: &[u8]) -> String {
        use sha1::Digest;
        hex::encode(sha1::Sha1::digest(data))
    }
}

// Adapters ----------------------------------------------------------------------------------

fn base(client: &Client) -> String {
    client.url.trim_end_matches('/').to_owned()
}

fn same_http_endpoint(left: &str, right: &str) -> bool {
    use ureq::http::Uri;

    if left.trim_end_matches('/') == right.trim_end_matches('/') {
        return true;
    }
    let (Ok(left), Ok(right)) = (left.parse::<Uri>(), right.parse::<Uri>()) else {
        return false;
    };
    let port = |uri: &Uri| match uri.scheme_str() {
        Some("http") => uri.port_u16().or(Some(80)),
        Some("https") => uri.port_u16().or(Some(443)),
        _ => uri.port_u16(),
    };
    // ponytail: match configured HTTP endpoints; aliases need a client-provided instance ID.
    let ip = |host: &str| {
        host.trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .ok()
    };
    left.scheme() == right.scheme()
        && left.host().zip(right.host()).is_some_and(|(a, b)| {
            a.eq_ignore_ascii_case(b) || ip(a).is_some_and(|addr| Some(addr) == ip(b))
        })
        && port(&left) == port(&right)
        && left.path().trim_end_matches('/') == right.path().trim_end_matches('/')
        && left.query() == right.query()
}

fn json_of(reply: &Reply) -> Result<Value, String> {
    match reply.status {
        200..=299 => serde_json::from_slice(&reply.body).map_err(|e| format!("invalid JSON: {e}")),
        401 | 403 => Err(format!("credentials rejected (HTTP {})", reply.status)),
        s => Err(format!("HTTP {s}")),
    }
}

fn send(net: &dyn Net, r: Request) -> Result<Reply, String> {
    net.send(r).map_err(|e| e.to_string())
}

mod sab {
    use super::*;

    fn api(client: &Client, key: &str, mode: &str) -> Request {
        Request::get(format!("{}/api", base(client)))
            .query("mode", mode)
            .query("apikey", key)
            .query("output", "json")
    }

    fn check(v: Value) -> Result<Value, String> {
        if v["status"] == json!(false) || v.get("error").is_some_and(|e| !e.is_null()) {
            return Err(v["error"].as_str().unwrap_or("rejected").to_owned());
        }
        Ok(v)
    }

    pub fn test(net: &dyn Net, client: &Client, key: &str) -> Result<String, String> {
        let v = check(json_of(&send(
            net,
            api(client, key, "queue").query("limit", "1"),
        )?)?)?;
        let version = json_of(&send(net, api(client, key, "version"))?)?;
        Ok(format!(
            "SABnzbd {} ({} in queue)",
            version["version"].as_str().unwrap_or("?"),
            v["queue"]["noofslots_total"].as_i64().unwrap_or(0)
        ))
    }

    pub fn add(
        net: &dyn Net,
        client: &Client,
        key: &str,
        name: &str,
        nzb: &[u8],
    ) -> Result<String, String> {
        let mut r = api(client, key, "addfile")
            .query("cat", client.category.clone())
            .query("nzbname", name);
        r.method = "POST";
        r.body = net::multipart(
            &[],
            &[("name", &format!("{name}.nzb"), "application/x-nzb", nzb)],
        );
        let v = check(json_of(&send(net, r)?)?)?;
        v["nzo_ids"][0]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "no nzo_id in answer".into())
    }

    pub fn status(
        net: &dyn Net,
        client: &Client,
        key: &str,
        refs: &[String],
    ) -> Result<HashMap<String, ItemStatus>, String> {
        let mut out = HashMap::new();
        let queue = check(json_of(&send(
            net,
            api(client, key, "queue").query("limit", "500"),
        )?)?)?;
        for s in queue["queue"]["slots"].as_array().into_iter().flatten() {
            let Some(id) = s["nzo_id"]
                .as_str()
                .filter(|id| refs.iter().any(|r| r == id))
            else {
                continue;
            };
            let mb: f64 = s["mb"].as_str().and_then(|m| m.parse().ok()).unwrap_or(0.0);
            let left: f64 = s["mbleft"]
                .as_str()
                .and_then(|m| m.parse().ok())
                .unwrap_or(mb);
            let mut st = ItemStatus::new(match s["status"].as_str() {
                Some("Downloading" | "Fetching" | "Grabbing") => ItemState::Downloading,
                _ => ItemState::Queued,
            });
            st.progress = if mb > 0.0 {
                ((mb - left) / mb).clamp(0.0, 1.0)
            } else {
                0.0
            };
            st.size = Some((mb * 1024.0 * 1024.0) as u64);
            out.insert(id.to_owned(), st);
        }
        let history = check(json_of(&send(
            net,
            api(client, key, "history")
                .query("nzo_ids", refs.join(","))
                .query("limit", "500"),
        )?)?)?;
        for s in history["history"]["slots"].as_array().into_iter().flatten() {
            let Some(id) = s["nzo_id"]
                .as_str()
                .filter(|id| refs.iter().any(|r| r == id))
            else {
                continue;
            };
            // SABnzbd calls a job with missing articles "Completed" when no par2 can repair
            // it (seen in the contract test with 5.1.3); the file is damaged then.
            let missing = s["stage_log"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|stage| {
                    stage["actions"].as_array()?.iter().find_map(|a| {
                        a.as_str()
                            .filter(|a| a.contains("articles were missing"))
                            .map(str::to_owned)
                    })
                });
            // It also says "Completed" a moment before its history has the folder and what was
            // missing; until then the job is "loaded" for post-processing.
            let done = s["loaded"] != json!(true);
            let mut st = match (s["status"].as_str(), missing) {
                (Some("Completed"), None) if done => ItemStatus::new(ItemState::Completed),
                (Some("Completed"), Some(m)) if done => ItemStatus {
                    error: Some(m),
                    ..ItemStatus::new(ItemState::Failed)
                },
                (Some("Failed"), _) => ItemStatus {
                    error: Some(s["fail_message"].as_str().unwrap_or("failed").to_owned()),
                    ..ItemStatus::new(ItemState::Failed)
                },
                // Verifying, Repairing, Extracting, Moving, Running: post-processing.
                _ => ItemStatus {
                    progress: 1.0,
                    ..ItemStatus::new(ItemState::Downloading)
                },
            };
            if st.state == ItemState::Completed {
                st.progress = 1.0;
                st.path = s["storage"]
                    .as_str()
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned);
            }
            st.size = s["bytes"].as_u64();
            out.insert(id.to_owned(), st);
        }
        Ok(out)
    }

    pub fn set_paused(
        net: &dyn Net,
        client: &Client,
        key: &str,
        id: &str,
        paused: bool,
    ) -> Result<(), String> {
        let answer = json_of(&send(
            net,
            api(client, key, "queue")
                .query("name", if paused { "pause" } else { "resume" })
                .query("value", id),
        )?)?;
        if answer["status"] == json!(true) {
            Ok(())
        } else {
            Err("SABnzbd did not change the download".into())
        }
    }

    pub fn remove(
        net: &dyn Net,
        client: &Client,
        key: &str,
        id: &str,
        delete_files: bool,
    ) -> Result<(), String> {
        let del = if delete_files { "1" } else { "0" };
        // The item is either queued or in the history; the other call answers false.
        let mut removed = false;
        for mode in ["queue", "history"] {
            let v = json_of(&send(
                net,
                api(client, key, mode)
                    .query("name", "delete")
                    .query("value", id)
                    .query("del_files", del),
            )?)?;
            removed |= v["status"] == json!(true);
        }
        if removed {
            Ok(())
        } else {
            Err("SABnzbd did not remove the item".into())
        }
    }
}

mod nzbget {
    use super::*;

    fn rpc(
        net: &dyn Net,
        client: &Client,
        secret: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let auth = net::base64(
            format!(
                "{}:{secret}",
                client.username.as_deref().unwrap_or("nzbget")
            )
            .as_bytes(),
        );
        let body = serde_json::to_vec(&json!({ "method": method, "params": params }))
            .map_err(|e| e.to_string())?;
        let r = Request::post(
            format!("{}/jsonrpc", base(client)),
            Body::Bytes {
                content_type: "application/json".into(),
                data: body,
            },
        )
        .header("Authorization", format!("Basic {auth}"));
        let v = json_of(&send(net, r)?)?;
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            return Err(e["message"].as_str().unwrap_or("rpc error").to_owned());
        }
        Ok(v["result"].clone())
    }

    pub fn test(net: &dyn Net, client: &Client, secret: &str) -> Result<String, String> {
        let v = rpc(net, client, secret, "version", json!([]))?;
        Ok(format!("NZBGet {}", v.as_str().unwrap_or("?")))
    }

    pub fn add(
        net: &dyn Net,
        client: &Client,
        secret: &str,
        name: &str,
        nzb: &[u8],
    ) -> Result<String, String> {
        let content = net::base64(nzb);
        let id = rpc(
            net,
            client,
            secret,
            "append",
            json!([
                format!("{name}.nzb"),
                content,
                client.category,
                0,
                false,
                false,
                "",
                0,
                // Symaira Media decides about duplicates itself; NZBGet's own check dropped a
                // re-download as DELETED/COPY in the contract test.
                "FORCE",
                []
            ]),
        )?;
        match id.as_i64() {
            Some(id) if id > 0 => Ok(id.to_string()),
            _ => Err("NZBGet refused the NZB".into()),
        }
    }

    pub fn status(
        net: &dyn Net,
        client: &Client,
        secret: &str,
        refs: &[String],
    ) -> Result<HashMap<String, ItemStatus>, String> {
        let mut out = HashMap::new();
        let wanted = |id: i64| refs.iter().any(|r| r == &id.to_string());
        for g in rpc(net, client, secret, "listgroups", json!([0]))?
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(id) = g["NZBID"].as_i64().filter(|&i| wanted(i)) else {
                continue;
            };
            let size = g["FileSizeMB"].as_f64().unwrap_or(0.0);
            let left = g["RemainingSizeMB"].as_f64().unwrap_or(size);
            let mut st = ItemStatus::new(match g["Status"].as_str() {
                Some("QUEUED" | "PAUSED") => ItemState::Queued,
                _ => ItemState::Downloading,
            });
            st.progress = if size > 0.0 {
                ((size - left) / size).clamp(0.0, 1.0)
            } else {
                0.0
            };
            st.size = Some((size * 1024.0 * 1024.0) as u64);
            out.insert(id.to_string(), st);
        }
        for h in rpc(net, client, secret, "history", json!([false]))?
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(id) = h["NZBID"].as_i64().filter(|&i| wanted(i)) else {
                continue;
            };
            let status = h["Status"].as_str().unwrap_or("");
            let health = h["Health"].as_i64().unwrap_or(1000);
            let mut st = if status.starts_with("SUCCESS") && health >= 1000 {
                ItemStatus::new(ItemState::Completed)
            } else if status.starts_with("SUCCESS")
                || status.starts_with("WARNING") && health >= 1000
            {
                // Health below 100 % without repair: articles are missing.
                if health < 1000 {
                    ItemStatus {
                        error: Some(format!("health {:.1} %", health as f64 / 10.0)),
                        ..ItemStatus::new(ItemState::Failed)
                    }
                } else {
                    ItemStatus::new(ItemState::Completed)
                }
            } else {
                ItemStatus {
                    error: Some(status.to_owned()),
                    ..ItemStatus::new(ItemState::Failed)
                }
            };
            if st.state == ItemState::Completed {
                st.progress = 1.0;
                let final_dir = h["FinalDir"].as_str().filter(|d| !d.is_empty());
                st.path = final_dir.or(h["DestDir"].as_str()).map(str::to_owned);
            }
            st.size = h["FileSizeMB"]
                .as_f64()
                .map(|m| (m * 1024.0 * 1024.0) as u64);
            out.insert(id.to_string(), st);
        }
        Ok(out)
    }

    pub fn set_paused(
        net: &dyn Net,
        client: &Client,
        secret: &str,
        id: &str,
        paused: bool,
    ) -> Result<(), String> {
        let id: i64 = id.parse().map_err(|_| "invalid NZBID".to_owned())?;
        let cmd = if paused { "GroupPause" } else { "GroupResume" };
        let answer = rpc(net, client, secret, "editqueue", json!([cmd, "", [id]]))?;
        if answer == json!(true) {
            Ok(())
        } else {
            Err("NZBGet did not change the download".into())
        }
    }

    pub fn remove(
        net: &dyn Net,
        client: &Client,
        secret: &str,
        id: &str,
        delete_files: bool,
    ) -> Result<(), String> {
        let id: i64 = id.parse().map_err(|_| "invalid NZBID".to_owned())?;
        let (queue, history) = if delete_files {
            ("GroupFinalDelete", "HistoryFinalDelete")
        } else {
            ("GroupDelete", "HistoryDelete")
        };
        // One of both answers false (the item is either queued or in the history).
        let a = rpc(net, client, secret, "editqueue", json!([queue, "", [id]]))?;
        let b = rpc(net, client, secret, "editqueue", json!([history, "", [id]]))?;
        if a == json!(true) || b == json!(true) {
            Ok(())
        } else {
            Err("NZBGet did not remove the item".into())
        }
    }
}

mod qbit {
    use super::*;

    fn login(net: &dyn Net, client: &Client, password: &str) -> Result<String, String> {
        let r = Request::post(
            format!("{}/api/v2/auth/login", base(client)),
            Body::Form(vec![
                (
                    "username".into(),
                    client.username.clone().unwrap_or_else(|| "admin".into()),
                ),
                ("password".into(), password.into()),
            ]),
        );
        let reply = send(net, r)?;
        // 4.x answers 200 "Ok." with `SID`; 5.x answers 204 with `QBT_SID_<port>` (contract
        // test against 5.1). A wrong password gives 200 "Fails." or 401/403.
        let accepted = match reply.status {
            200 => String::from_utf8_lossy(&reply.body).starts_with("Ok"),
            204 => true,
            _ => false,
        };
        if !accepted {
            return Err(format!("credentials rejected (HTTP {})", reply.status));
        }
        reply
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .find_map(|(_, v)| {
                let cookie = v.split(';').next()?;
                let name = cookie.split('=').next()?;
                (name == "SID" || name.starts_with("QBT_SID")).then(|| cookie.to_owned())
            })
            .ok_or_else(|| "no session cookie".into())
    }

    pub fn test(net: &dyn Net, client: &Client, password: &str) -> Result<String, String> {
        let sid = login(net, client, password)?;
        let r = Request::get(format!("{}/api/v2/app/version", base(client))).header("Cookie", sid);
        let reply = send(net, r)?;
        Ok(format!(
            "qBittorrent {}",
            String::from_utf8_lossy(&reply.body).trim()
        ))
    }

    pub fn add(
        net: &dyn Net,
        client: &Client,
        password: &str,
        payload: &Payload,
    ) -> Result<String, String> {
        let sid = login(net, client, password)?;
        let (hash, body) = match payload {
            Payload::Torrent(data) => (
                info_hash(data).ok_or("not a torrent file")?,
                net::multipart(
                    &[("category", &client.category)],
                    &[(
                        "torrents",
                        "release.torrent",
                        "application/x-bittorrent",
                        data,
                    )],
                ),
            ),
            Payload::Magnet(uri) => (
                magnet_hash(uri).ok_or("magnet link without info hash")?,
                net::multipart(&[("urls", uri), ("category", &client.category)], &[]),
            ),
            Payload::Nzb(_) => return Err("qBittorrent does not take NZB files".into()),
        };
        let reply = send(
            net,
            Request::post(format!("{}/api/v2/torrents/add", base(client)), body)
                .header("Cookie", sid),
        )?;
        let text = String::from_utf8_lossy(&reply.body);
        let refused = reply.status != 200 || text.trim().starts_with("Fails");
        if refused {
            // 409 (5.x) or "Fails." (4.x) also mean "already there". The same info hash is the
            // same content, so an existing torrent is taken over instead of failing.
            if status(net, client, password, std::slice::from_ref(&hash))
                .is_ok_and(|known| known.contains_key(&hash))
            {
                return Ok(hash);
            }
            return Err(format!(
                "qBittorrent refused the torrent (HTTP {}: {})",
                reply.status,
                text.trim()
            ));
        }
        Ok(hash)
    }

    pub fn status(
        net: &dyn Net,
        client: &Client,
        password: &str,
        refs: &[String],
    ) -> Result<HashMap<String, ItemStatus>, String> {
        let sid = login(net, client, password)?;
        let r = Request::get(format!("{}/api/v2/torrents/info", base(client)))
            .query("hashes", refs.join("|"))
            .header("Cookie", sid);
        let v = json_of(&send(net, r)?)?;
        let mut out = HashMap::new();
        for t in v.as_array().into_iter().flatten() {
            let Some(hash) = t["hash"].as_str() else {
                continue;
            };
            let state = t["state"].as_str().unwrap_or("");
            let progress = t["progress"].as_f64().unwrap_or(0.0);
            let mut st = ItemStatus::new(match state {
                "error" | "missingFiles" => ItemState::Failed,
                "uploading" | "stalledUP" | "pausedUP" | "stoppedUP" | "queuedUP" | "forcedUP"
                | "checkingUP" => ItemState::Completed,
                "queuedDL" | "pausedDL" | "stoppedDL" => ItemState::Queued,
                _ => ItemState::Downloading,
            });
            st.progress = progress;
            st.size = t["size"].as_u64();
            st.seeding = matches!(state, "uploading" | "stalledUP" | "queuedUP" | "forcedUP");
            if st.state == ItemState::Completed {
                st.path = t["content_path"].as_str().map(str::to_owned);
            }
            if st.state == ItemState::Failed {
                st.error = Some(format!("qBittorrent state {state}"));
            }
            out.insert(hash.to_lowercase(), st);
        }
        Ok(out)
    }

    pub fn set_paused(
        net: &dyn Net,
        client: &Client,
        password: &str,
        hash: &str,
        paused: bool,
    ) -> Result<(), String> {
        let sid = login(net, client, password)?;
        let call = |action| {
            send(
                net,
                Request::post(
                    format!("{}/api/v2/torrents/{action}", base(client)),
                    Body::Form(vec![("hashes".into(), hash.into())]),
                )
                .header("Cookie", &sid),
            )
        };
        let mut status = call(if paused { "stop" } else { "start" })?.status;
        if status == 404 {
            status = call(if paused { "pause" } else { "resume" })?.status;
        }
        if status == 200 {
            Ok(())
        } else {
            Err(format!("HTTP {status}"))
        }
    }

    pub fn remove(
        net: &dyn Net,
        client: &Client,
        password: &str,
        hash: &str,
        delete_files: bool,
    ) -> Result<(), String> {
        let sid = login(net, client, password)?;
        let reply = send(
            net,
            Request::post(
                format!("{}/api/v2/torrents/delete", base(client)),
                Body::Form(vec![
                    ("hashes".into(), hash.into()),
                    ("deleteFiles".into(), delete_files.to_string()),
                ]),
            )
            .header("Cookie", sid),
        )?;
        match reply.status {
            200 => Ok(()),
            s => Err(format!("HTTP {s}")),
        }
    }
}

/// The interface of ADR 0010 over the external clients and the built-in engines.
pub fn client_test(state: &AppState, c: &Client, secret: &str) -> Result<String, String> {
    let net = state.net();
    match c.kind {
        ClientKind::Sabnzbd => sab::test(net, c, secret),
        ClientKind::Nzbget => nzbget::test(net, c, secret),
        ClientKind::Qbittorrent => qbit::test(net, c, secret),
        ClientKind::Usenet => crate::usenet::client_test(state, c),
        ClientKind::Torrent => crate::torrent_engine::test(state, c),
    }
}

pub fn client_add(
    state: &AppState,
    c: &Client,
    secret: &str,
    name: &str,
    payload: &Payload,
) -> Result<String, String> {
    let net = state.net();
    match (c.kind, payload) {
        (ClientKind::Sabnzbd, Payload::Nzb(nzb)) => sab::add(net, c, secret, name, nzb),
        (ClientKind::Nzbget, Payload::Nzb(nzb)) => nzbget::add(net, c, secret, name, nzb),
        (ClientKind::Qbittorrent, p) => qbit::add(net, c, secret, p),
        (ClientKind::Usenet, Payload::Nzb(nzb)) => crate::usenet_engine::add(state, c, name, nzb),
        (ClientKind::Torrent, p @ (Payload::Torrent(_) | Payload::Magnet(_))) => {
            crate::torrent_engine::add(state, c, name, p)
        }
        (ClientKind::Torrent, Payload::Nzb(_)) => Err("torrent takes no NZB files".into()),
        _ => Err(format!("{} takes no torrents", c.kind.as_str())),
    }
}

pub fn client_status(
    state: &AppState,
    c: &Client,
    secret: &str,
    refs: &[String],
) -> Result<HashMap<String, ItemStatus>, String> {
    if refs.is_empty() {
        return Ok(HashMap::new());
    }
    let net = state.net();
    match c.kind {
        ClientKind::Sabnzbd => sab::status(net, c, secret, refs),
        ClientKind::Nzbget => nzbget::status(net, c, secret, refs),
        ClientKind::Qbittorrent => qbit::status(net, c, secret, refs),
        ClientKind::Usenet => crate::usenet_engine::status(state, refs),
        ClientKind::Torrent => crate::torrent_engine::status(state, c, refs),
    }
}

pub fn client_remove(
    state: &AppState,
    c: &Client,
    secret: &str,
    client_ref: &str,
    delete_files: bool,
) -> Result<(), String> {
    let net = state.net();
    match c.kind {
        ClientKind::Sabnzbd => sab::remove(net, c, secret, client_ref, delete_files),
        ClientKind::Nzbget => nzbget::remove(net, c, secret, client_ref, delete_files),
        ClientKind::Qbittorrent => qbit::remove(net, c, secret, client_ref, delete_files),
        ClientKind::Usenet => crate::usenet_engine::remove(state, c, client_ref, delete_files),
        ClientKind::Torrent => crate::torrent_engine::remove(state, c, client_ref, delete_files),
    }
}

// Store -------------------------------------------------------------------------------------

fn secret_name(id: i64) -> String {
    format!("download_client:{id}:secret")
}

const CLIENT_COLUMNS: &str = "c.id, c.name, c.kind, c.url, c.username, c.category, c.path_map,
    c.enabled, c.priority, c.last_error, c.last_ok_at,
    EXISTS (SELECT 1 FROM secret s WHERE s.name = 'download_client:' || c.id || ':secret'),
    c.options";

fn client_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Client> {
    Ok(Client {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: ClientKind::parse(&r.get::<_, String>(2)?),
        url: r.get(3)?,
        username: r.get(4)?,
        category: r.get(5)?,
        path_map: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
        enabled: r.get(7)?,
        priority: r.get(8)?,
        last_error: r.get(9)?,
        last_ok_at: r.get(10)?,
        has_secret: r.get(11)?,
        options: serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_default(),
    })
}

#[derive(Clone, Debug, Deserialize)]
pub struct ClientInput {
    pub name: String,
    pub kind: ClientKind,
    /// Empty for the built-in engines.
    #[serde(default)]
    pub url: String,
    pub username: Option<String>,
    /// API key (SABnzbd) or password; absent keeps the stored one.
    pub secret: Option<String>,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub path_map: Vec<PathMap>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default)]
    pub options: ClientOptions,
}

fn default_category() -> String {
    "symmedia".into()
}
fn yes() -> bool {
    true
}
fn default_priority() -> i64 {
    25
}

#[derive(Clone, Debug, Serialize)]
pub struct Download {
    pub id: i64,
    pub wanted_id: Option<i64>,
    pub decision_id: Option<i64>,
    pub client_id: Option<i64>,
    pub client_name: Option<String>,
    pub client_ref: String,
    pub name: String,
    pub protocol: String,
    pub state: String,
    pub progress: f64,
    pub size_bytes: Option<i64>,
    pub remote_path: Option<String>,
    pub local_path: Option<String>,
    pub error: Option<String>,
    pub seeding: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
    pub imported_path: Option<String>,
    pub eta_seconds: Option<i64>,
    pub paused: bool,
}

const DOWNLOAD_COLUMNS: &str =
    "d.id, d.wanted_id, d.decision_id, d.client_id, c.name, d.client_ref,
    d.name, d.protocol, d.state, d.progress, d.size_bytes, d.remote_path, d.local_path, d.error,
    d.seeding, d.created_at, d.updated_at, d.finished_at, d.imported_path, d.eta_seconds, d.paused";

fn download_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Download> {
    Ok(Download {
        id: r.get(0)?,
        wanted_id: r.get(1)?,
        decision_id: r.get(2)?,
        client_id: r.get(3)?,
        client_name: r.get(4)?,
        client_ref: r.get(5)?,
        name: r.get(6)?,
        protocol: r.get(7)?,
        state: r.get(8)?,
        progress: r.get(9)?,
        size_bytes: r.get(10)?,
        remote_path: r.get(11)?,
        local_path: r.get(12)?,
        error: r.get(13)?,
        seeding: r.get(14)?,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
        finished_at: r.get(17)?,
        imported_path: r.get(18)?,
        eta_seconds: r.get(19)?,
        paused: r.get(20)?,
    })
}

impl Store {
    pub fn download_clients(&self) -> Result<Vec<Client>, StoreError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {CLIENT_COLUMNS} FROM download_client c ORDER BY c.priority, c.name"
        ))?;
        let rows = stmt.query_map([], client_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn download_client(&self, id: i64) -> Result<Option<Client>, StoreError> {
        Ok(self.download_clients()?.into_iter().find(|c| c.id == id))
    }

    pub fn save_download_client(
        &self,
        id: Option<i64>,
        i: &ClientInput,
    ) -> Result<Result<i64, ()>, StoreError> {
        let map = serde_json::to_string(&i.path_map)?;
        let options = serde_json::to_string(&i.options)?;
        let result = match id {
            None => self
                .conn()
                .execute(
                    "INSERT INTO download_client (name, kind, url, username, category, path_map,
                     enabled, priority, created_at, options)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        i.name,
                        i.kind.as_str(),
                        i.url,
                        i.username,
                        i.category,
                        map,
                        i.enabled,
                        i.priority,
                        auth::now(),
                        options
                    ],
                )
                .map(|_| self.conn().last_insert_rowid()),
            Some(id) => self
                .conn()
                .execute(
                    "UPDATE download_client SET name = ?2, kind = ?3, url = ?4, username = ?5,
                     category = ?6, path_map = ?7, enabled = ?8, priority = ?9, options = ?10
                     WHERE id = ?1",
                    params![
                        id,
                        i.name,
                        i.kind.as_str(),
                        i.url,
                        i.username,
                        i.category,
                        map,
                        i.enabled,
                        i.priority,
                        options
                    ],
                )
                .map(|_| id),
        };
        let id = match result {
            Ok(id) => id,
            Err(e) if crate::invitations::is_unique_violation(&e) => return Ok(Err(())),
            Err(e) => return Err(e.into()),
        };
        match i.secret.as_deref().map(str::trim) {
            Some("") => self.delete_secret(&secret_name(id))?,
            Some(s) => self.put_secret(&secret_name(id), s.as_bytes())?,
            None => {}
        }
        Ok(Ok(id))
    }

    /// Whether another download way of this built-in kind exists (one per kind).
    pub fn builtin_taken(&self, kind: ClientKind, id: Option<i64>) -> Result<bool, StoreError> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM download_client WHERE kind = ?1 AND id IS NOT ?2)",
            params![kind.as_str(), id],
            |r| r.get(0),
        )?)
    }

    pub fn delete_download_client(&self, id: i64) -> Result<bool, StoreError> {
        self.delete_secret(&secret_name(id))?;
        Ok(self
            .conn()
            .execute("DELETE FROM download_client WHERE id = ?1", [id])?
            == 1)
    }

    pub fn client_secret(&self, id: i64) -> Result<String, StoreError> {
        Ok(self
            .get_secret(&secret_name(id))?
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default())
    }

    fn client_outcome(&self, id: i64, error: Option<&str>) -> Result<(), StoreError> {
        match error {
            Some(e) => self.conn().execute(
                "UPDATE download_client SET last_error = ?2 WHERE id = ?1",
                params![id, e],
            )?,
            None => self.conn().execute(
                "UPDATE download_client SET last_error = NULL, last_ok_at = ?2 WHERE id = ?1",
                params![id, auth::now()],
            )?,
        };
        Ok(())
    }

    pub fn torrent_enabled(&self) -> Result<bool, StoreError> {
        Ok(self.setting(TORRENT_SETTING)?.as_deref() == Some("1"))
    }

    pub fn downloads(&self, states: &[&str]) -> Result<Vec<Download>, StoreError> {
        let filter = if states.is_empty() {
            "1".to_owned()
        } else {
            format!(
                "d.state IN ({})",
                states
                    .iter()
                    .map(|s| format!("'{s}'"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {DOWNLOAD_COLUMNS} FROM download d LEFT JOIN download_client c ON c.id = d.client_id
             WHERE {filter} ORDER BY d.created_at DESC, d.id DESC LIMIT 500"
        ))?;
        let rows = stmt.query_map([], download_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// [`Store::downloads`] an account with these libraries may see (D143).
    pub fn downloads_for(
        &self,
        libraries: &Libraries,
        states: &[&str],
    ) -> Result<Vec<Download>, StoreError> {
        let mut seen = Vec::new();
        for d in self.downloads(states)? {
            if crate::commands::wish_in_scope(self, libraries, d.wanted_id)? {
                seen.push(d);
            }
        }
        Ok(seen)
    }

    pub fn download(&self, id: i64) -> Result<Option<Download>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {DOWNLOAD_COLUMNS} FROM download d
                     LEFT JOIN download_client c ON c.id = d.client_id WHERE d.id = ?1"
                ),
                [id],
                download_from_row,
            )
            .optional()?)
    }

    /// Whether a wish has a download that is not finished with (failed and cancelled ones do
    /// not count; they lead to a new search).
    pub fn active_download_for(&self, wanted_id: i64) -> Result<bool, StoreError> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM download WHERE wanted_id = ?1
             AND state IN ('queued', 'downloading', 'completed'))",
            [wanted_id],
            |r| r.get(0),
        )?)
    }

    /// qBittorrent hashes belong to an endpoint, not to a configured client record.
    pub(crate) fn transfer_in_use(
        &self,
        client_id: i64,
        reference: &str,
        except: Option<i64>,
    ) -> Result<bool, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT d.client_id = ?1, c.url, target.url FROM download d
             JOIN download_client c ON c.id = d.client_id
             JOIN download_client target ON target.id = ?1
             WHERE (d.client_id = ?1 AND d.client_ref = ?2 OR
                    target.kind = 'qbittorrent' AND c.kind = target.kind
                    AND lower(d.client_ref) = lower(?2))
             AND d.id IS NOT ?3 AND d.state IN ('queued', 'downloading', 'completed')",
        )?;
        let mut rows = stmt.query(params![client_id, reference, except])?;
        while let Some(row) = rows.next()? {
            if row.get::<_, bool>(0)?
                || same_http_endpoint(&row.get::<_, String>(1)?, &row.get::<_, String>(2)?)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

// Flow --------------------------------------------------------------------------------------

/// Picks the client for a protocol: enabled, lowest priority value first.
fn client_for(clients: &[Client], protocol: &str) -> Option<Client> {
    clients
        .iter()
        .filter(|c| c.enabled && c.kind.protocol() == protocol)
        .min_by_key(|c| (c.priority, c.id))
        .cloned()
}

/// Grabs a decided release and hands it to a client. Blocking.
pub fn send_decision(state: &AppState, decision_id: i64) -> Result<i64, String> {
    let _guard = state.handover.lock().map_err(|e| e.to_string())?;
    hand_over(state, decision_id, false)
}

/// The same hand-over for a release the rules rejected, after a person approved the override
/// (command `grab`, issue #100). Blocking.
pub fn send_decision_override(state: &AppState, decision_id: i64) -> Result<i64, String> {
    let _guard = state.handover.lock().map_err(|e| e.to_string())?;
    hand_over(state, decision_id, true)
}

/// The hand-over itself; the caller holds the hand-over lock.
pub(crate) fn hand_over(
    state: &AppState,
    decision_id: i64,
    override_rules: bool,
) -> Result<i64, String> {
    let (wanted_id, protocol, clients, torrent_on) = state
        .with_store(|s| -> Result<_, StoreError> {
            type Decision = (Option<i64>, Option<String>, Option<i64>, String, String);
            let row: Option<Decision> = s
                .conn()
                .query_row(
                    "SELECT wanted_id, protocol, eapi_source_id, name, outcome FROM release_decision WHERE id = ?1",
                    [decision_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            let eligible = if let Some((Some(w), _, _, name, outcome)) = &row
                && s.scoped_wish(*w)?
            {
                if let Some(wish) = s.wish_for_search(*w)? {
                    (matches!(outcome.as_str(), "accepted" | "chosen")
                        || (override_rules && outcome == "rejected"))
                        && !s.active_download_for(*w)?
                        && wish.matches_scope(name, wish.missing_episodes(s)?.as_deref())
                        && match &wish.replacement {
                            Some(original) => original.current(s)?.is_some(),
                            None => true,
                        }
                } else {
                    false
                }
            } else {
                true
            };
            Ok((row, s.download_clients()?, s.torrent_enabled()?, eligible))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())
        .and_then(|(row, clients, on, eligible)| {
            let (w, p, eapi_id, _, _) = row.ok_or("unknown decision")?;
            if !eligible {
                return Err("the scoped wish no longer needs this release".to_owned());
            }
            // Direct-source decisions never go to `indexers::grab` (#56), even if a stored row
            // lost its protocol label.
            let protocol = if eapi_id.is_some() {
                Some("eapi".to_owned())
            } else {
                p
            };
            Ok((w, protocol, clients, on))
        })?;
    let watch_now = match wanted_id {
        Some(w) => {
            crate::watch_now::is_watch_now(state, w)
                && crate::watch_now::may_stream(state, Some(decision_id))
        }
        None => false,
    };
    let protocol = match protocol.as_deref() {
        Some("torznab") => "torrent",
        Some("eapi") => "eapi",
        _ => "usenet",
    };
    if protocol == "torrent" && !torrent_on {
        return Err("torrent is off; turn it on under Erwerb first".into());
    }
    // Shadow mode (D23): decisions are made and shown, nothing is handed over.
    let shadow = state
        .with_store(|s| s.shadow_mode())
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    if shadow {
        return Err("shadow mode: decisions only, no handover until the switch".into());
    }
    // A direct source downloads and imports itself; there is no client for it (D93).
    if protocol == "eapi" {
        return crate::eapi::grab(state, decision_id).map_err(|e| match e {
            CallError::Closed(c) | CallError::Paused(c) => {
                format!("direct source not available: {}", c.reason)
            }
            CallError::Failed(m) => m,
        });
    }
    let client = client_for(&clients, protocol)
        .ok_or_else(|| format!("no enabled {protocol} download client"))?;
    // Only the built-in Usenet engine fetches what is watched (D108).
    if watch_now && client.kind != ClientKind::Usenet {
        return Err("watch now needs the built-in Usenet engine".into());
    }
    let grabbed = indexers::grab(state, decision_id).map_err(|e| match e {
        CallError::Closed(c) | CallError::Paused(c) => {
            format!("indexer not available: {}", c.reason)
        }
        CallError::Failed(m) => m,
    })?;
    let (name, payload) = match grabbed {
        Grabbed::Nzb { name, data } => (name, Payload::Nzb(data)),
        Grabbed::Torrent { name, data } => (name, Payload::Torrent(data)),
        Grabbed::Magnet { name, uri } => (name, Payload::Magnet(uri)),
    };
    let secret = state
        .with_store(|s| s.client_secret(client.id))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    let added = match &payload {
        Payload::Nzb(nzb) if watch_now => {
            crate::usenet_engine::add_watched(state, &client, &name, nzb)
        }
        payload => client_add(state, &client, &secret, &name, payload),
    };
    let _ =
        state.with_store(|s| s.client_outcome(client.id, added.as_ref().err().map(String::as_str)));
    let client_ref = added.map_err(|e| format!("{}: {e}", client.name))?;
    // Only the unpacker needs the password some names carry, `Name {{password}}`: the built-in
    // one, or the household's own client, which takes it from the name it was just given
    // (sabnzbd.org/wiki/advanced/password-protected-rars). Lists and logs do not (ADR 0009).
    let name = crate::nzb::split_password(&name).0;
    let now = auth::now();
    let id = state
        .with_store(|s| -> Result<Option<i64>, StoreError> {
            if s.transfer_in_use(client.id, &client_ref, None)? {
                return Ok(None);
            }
            s.conn().execute(
                "INSERT INTO download (wanted_id, decision_id, client_id, client_ref, name, protocol,
                 state, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?7)",
                params![wanted_id, decision_id, client.id, client_ref, name, protocol, now],
            )?;
            let id = s.conn().last_insert_rowid();
            if let Some(w) = wanted_id {
                s.conn().execute(
                    "UPDATE wanted SET state = 'downloading', updated_at = ?2 WHERE id = ?1 AND state = 'monitored'",
                    params![w, now],
                )?;
            }
            Ok(Some(id))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?
        .ok_or("the client transfer is already in use by another download")?;
    let _ = symaira_core_log::default_logger()
        .info(format!("download {id}: {name} handed to {}", client.name));
    // Prepared now rather than at the next poll.
    if watch_now && let Some(w) = wanted_id {
        crate::usenet_stream::start(state, id, w);
    }
    crate::status::emit(
        state,
        "download",
        json!({ "id": id, "name": name, "state": "queued", "client": client.name, "wanted_id": wanted_id }),
    );
    enqueue_poll(state, 0);
    Ok(id)
}

/// After a search: hands a release of the run over unless a download is already under way.
/// Per movie or episode group the chosen release goes first; if its way is unavailable (no
/// enabled client for the protocol, torrent off, indexer closed) the next accepted one follows.
pub fn send_chosen(state: &AppState, wanted_id: i64, run_id: &str) -> Result<Option<i64>, String> {
    type Row = (i64, Option<i64>, Option<String>);
    let _guard = state.handover.lock().map_err(|e| e.to_string())?;
    let (rows, scoped) = state
        .with_store(|s| -> Result<_, StoreError> {
            if s.wish_for_search(wanted_id)?.is_none() || s.active_download_for(wanted_id)? {
                return Ok((Vec::<Row>::new(), false));
            }
            // Watch now (D108) streams from the built-in Usenet engine only, and does not
            // take again what would not play.
            let mut st = s.conn().prepare(&format!(
                "SELECT id, season, episodes FROM release_decision
                 WHERE wanted_id = ?1 AND run_id = ?2 AND outcome IN ('chosen', 'accepted')
                 AND grabbed_at IS NULL
                 AND (NOT EXISTS (SELECT 1 FROM wanted WHERE id = ?1 AND watch_now)
                      OR (protocol = 'newznab' AND {}))
                 ORDER BY outcome = 'chosen' DESC, score DESC, id",
                crate::watch_now::untried()
            ))?;
            let rows = st
                .query_map(params![wanted_id, run_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<Result<_, _>>()?;
            Ok((rows, s.scoped_wish(wanted_id)?))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    // (season, episodes) -> decisions in order.
    type Group = ((Option<i64>, Option<String>), Vec<i64>);
    let mut groups: Vec<Group> = Vec::new();
    for (id, season, episodes) in rows {
        let key = (season, episodes);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ids)) => ids.push(id),
            None => groups.push((key, vec![id])),
        }
    }
    // A season pack brings its episodes along: never send them once more on their own.
    let packs: Vec<i64> = groups
        .iter()
        .filter_map(|((season, episodes), _)| episodes.is_none().then_some(*season).flatten())
        .collect();
    groups.retain(|((season, episodes), _)| {
        episodes.is_none() || !season.is_some_and(|s| packs.contains(&s))
    });
    let mut first = None;
    let mut last_error = None;
    for (_, ids) in groups {
        for decision in ids {
            match hand_over(state, decision, false) {
                Ok(id) => {
                    if scoped {
                        return Ok(Some(id));
                    }
                    first.get_or_insert(id);
                    break;
                }
                Err(e) => last_error = Some(e),
            }
        }
    }
    match (first, last_error) {
        (Some(id), _) => Ok(Some(id)),
        (None, Some(e)) => Err(e),
        (None, None) => Ok(None),
    }
}

pub fn enqueue_poll(state: &AppState, delay: i64) {
    let run_at = auth::now() + delay;
    let _ = state.with_store(|s| -> Result<(), StoreError> {
        let moved = s.conn().execute(
            "UPDATE job SET run_after = MIN(run_after, ?1) WHERE kind = 'downloads' AND state = 'pending'",
            [run_at],
        )?;
        if moved == 0 {
            // Never the key of a poll that runs now: it may have looked already.
            let key: String = s.conn().query_row(
                "SELECT 'downloads:' || (coalesce(max(id), 0) + 1) FROM job",
                [],
                |r| r.get(0),
            )?;
            s.enqueue_job("downloads", &key, &json!({}), run_at)?;
        }
        Ok(())
    });
    crate::jobs::wake(state);
}

fn estimate_remaining(before: f64, after: f64, elapsed: i64) -> Option<i64> {
    if elapsed <= 0 || !(0.0..1.0).contains(&after) || !before.is_finite() || before >= after {
        return None;
    }
    let secs = ((1.0 - after) * elapsed as f64 / (after - before)).ceil();
    // A vanishing rate is not an actionable estimate.
    (secs <= 7.0 * 86_400.0).then_some(secs as i64)
}

/// Asks every client about its active downloads and records progress, completion and failure.
/// A failure removes the item, blocks the release and searches again. Blocking.
pub fn poll(state: &AppState) -> Result<Value, String> {
    let guard = state.handover.lock().map_err(|e| e.to_string())?;
    let (active, clients) = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok((
                s.downloads(&["queued", "downloading"])?,
                s.download_clients()?,
            ))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    let mut summary = Vec::new();
    for client in &clients {
        let mine: Vec<&Download> = active
            .iter()
            .filter(|d| d.client_id == Some(client.id))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let refs: Vec<String> = mine.iter().map(|d| d.client_ref.clone()).collect();
        let secret = state
            .with_store(|s| s.client_secret(client.id))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let statuses = client_status(state, client, &secret, &refs);
        let _ = state.with_store(|s| {
            s.client_outcome(client.id, statuses.as_ref().err().map(String::as_str))
        });
        let Ok(statuses) = statuses else {
            summary.push(json!({"client": client.name, "error": statuses.err()}));
            continue;
        };
        for d in mine {
            let st = statuses
                .get(&d.client_ref)
                .cloned()
                .unwrap_or_else(|| ItemStatus::new(ItemState::Missing));
            let now = auth::now();
            let new_state = match st.state {
                ItemState::Queued => "queued",
                ItemState::Downloading => "downloading",
                ItemState::Completed => "completed",
                ItemState::Failed | ItemState::Missing => "failed",
            };
            let error = match st.state {
                ItemState::Missing => Some("the client no longer knows this download".to_owned()),
                _ => st.error.clone(),
            };
            let local = st.path.as_deref().map(|p| map_path(&client.path_map, p));
            let eta = if new_state == "downloading" && !d.paused {
                estimate_remaining(d.progress, st.progress, now - d.updated_at)
            } else {
                None
            };
            let _ = state.with_store(|s| {
                s.conn().execute(
                    "UPDATE download SET state = ?2, progress = ?3, size_bytes = COALESCE(?4, size_bytes),
                     remote_path = COALESCE(?5, remote_path), local_path = COALESCE(?6, local_path),
                     error = ?7, seeding = ?8, updated_at = ?9, eta_seconds = ?10,
                     paused = CASE WHEN ?2 IN ('completed', 'failed') THEN 0 ELSE paused END,
                     finished_at = CASE WHEN ?2 IN ('completed', 'failed') THEN ?9 ELSE finished_at END
                     WHERE id = ?1",
                    params![d.id, new_state, st.progress, st.size.map(|s| s as i64), st.path, local, error, st.seeding, now, eta],
                )
            });
            if new_state != d.state {
                crate::status::emit(
                    state,
                    "download",
                    json!({ "id": d.id, "name": d.name, "state": new_state, "wanted_id": d.wanted_id }),
                );
            }
            if new_state == "failed" {
                fail_download(
                    state,
                    d,
                    client,
                    &secret,
                    error.as_deref().unwrap_or("failed"),
                );
            }
            if matches!(new_state, "queued" | "downloading") && !d.paused {
                let mut now_state = (*d).clone();
                now_state.state = new_state.to_owned();
                crate::usenet_stream::consider(state, &now_state, client.kind);
            }
            if new_state == "completed" {
                let _ = symaira_core_log::default_logger().info(format!(
                    "download {} finished: {}",
                    d.id,
                    local.as_deref().unwrap_or("?")
                ));
                crate::import::enqueue(state, d.id);
            }
            summary.push(json!({"download": d.id, "state": new_state, "progress": st.progress}));
        }
    }
    // Expiring stops downloads, which takes the hand-over lock itself.
    drop(guard);
    crate::watch_now::expire(state);
    crate::usenet_stream::sweep(state);
    let still_active = state
        .with_store(|s| s.downloads(&["queued", "downloading"]))
        .ok()
        .and_then(Result::ok)
        .is_some_and(|d| !d.is_empty());
    if still_active {
        enqueue_poll(state, POLL_INTERVAL);
    }
    Ok(json!({ "polled": summary }))
}

/// Removes the running transfer of a download with its files, unless another download uses it.
pub(crate) fn discard_transfer(state: &AppState, d: &Download) {
    if let Ok(Some((client, secret))) = control_client(state, d)
        && matches!(
            state.with_store(|s| s.transfer_in_use(client.id, &d.client_ref, Some(d.id))),
            Ok(Ok(false))
        )
        && let Err(e) = client_remove(state, &client, &secret, &d.client_ref, true)
    {
        let _ =
            symaira_core_log::default_logger().warn(format!("download {}: not removed: {e}", d.id));
    }
}

/// Removes a failed item with its files, blocks the release and searches again. A watch-now
/// wish takes the next version of the same search instead, and nothing is blocked. The caller
/// holds the hand-over lock.
fn fail_download(state: &AppState, d: &Download, client: &Client, secret: &str, reason: &str) {
    if matches!(
        state.with_store(|s| s.transfer_in_use(client.id, &d.client_ref, Some(d.id))),
        Ok(Ok(false))
    ) {
        let _ = client_remove(state, client, secret, &d.client_ref, true);
    }
    if crate::watch_now::next_version_held(state, d.id, reason) {
        return;
    }
    let _ = state.with_store(|s| -> Result<(), StoreError> {
        s.block_release(&d.name, d.wanted_id, &format!("download failed: {reason}"), None, None)?;
        if let Some(w) = d.wanted_id {
            s.conn().execute(
                "UPDATE wanted SET state = 'monitored', updated_at = ?2 WHERE id = ?1 AND state = 'downloading'",
                params![w, auth::now()],
            )?;
        }
        Ok(())
    });
    let _ = symaira_core_log::default_logger().warn(format!(
        "download {} failed: {reason}; release blocked",
        d.id
    ));
    if let Some(w) = d.wanted_id {
        indexers::enqueue_search(state, w);
    }
}

// HTTP --------------------------------------------------------------------------------------

fn validate(i: &mut ClientInput) -> Result<(), ApiError> {
    i.name = api::clean_name(&i.name, 80)?;
    i.category = i.category.trim().to_owned();
    if i.kind.builtin() {
        // Runs in the process: no address, account, secret or path mapping.
        i.url = String::new();
        i.username = None;
        i.secret = None;
        i.path_map.clear();
        let dir = i
            .options
            .download_dir
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
        if !dir.starts_with('/') || dir.len() > 1000 || dir.split('/').any(|p| p == "..") {
            return Err(ApiError::invalid(
                "download_dir must be an absolute folder without ..",
            ));
        }
        let dir = dir.trim_end_matches('/');
        let dir = if dir.is_empty() { "/" } else { dir }.to_owned();
        if i.kind == ClientKind::Usenet {
            i.options = ClientOptions {
                download_dir: Some(dir),
                ..ClientOptions::default()
            };
            return Ok(());
        }
        i.options.download_dir = Some(dir);
        return crate::torrent_engine::validate_options(&mut i.options).map_err(ApiError::invalid);
    }
    i.options = ClientOptions::default();
    i.url = api::clean_http_url(&i.url)?;
    if i.category.is_empty() || i.category.len() > 64 || i.category.contains(['/', '\\']) {
        return Err(ApiError::invalid(
            "category must be a short name without slashes",
        ));
    }
    if i.path_map.len() > 20
        || i.path_map
            .iter()
            .any(|m| !m.remote.starts_with('/') || !m.local.starts_with('/'))
    {
        return Err(ApiError::invalid("path_map entries map absolute paths"));
    }
    Ok(())
}

pub(crate) async fn list_clients(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let (clients, torrent) = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok((s.download_clients()?, s.torrent_enabled()?))
        })?
        .map_err(ApiError::internal)?;
    Ok(api::ok(
        json!({ "download_clients": clients, "torrent_enabled": torrent }),
    ))
}

async fn save_client(
    state: AppState,
    id: Option<i64>,
    mut body: ClientInput,
) -> Result<Client, ApiError> {
    validate(&mut body)?;
    if body.kind.builtin()
        && state
            .with_store(|s| s.builtin_taken(body.kind, id))?
            .map_err(ApiError::internal)?
    {
        return Err(ApiError::conflict(
            "builtin_taken",
            "there is already a built-in download way of this kind",
        ));
    }
    let saved = state
        .with_store(|s| s.save_download_client(id, &body))?
        .map_err(ApiError::internal)?
        .map_err(|()| ApiError::conflict("name_taken", "this name is already in use"))?;
    state
        .with_store(|s| s.download_client(saved))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn create_client(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<ClientInput>,
) -> Result<Response, ApiError> {
    let c = save_client(state, None, body).await?;
    Ok((
        StatusCode::CREATED,
        api::ok(json!({ "download_client": c })),
    )
        .into_response())
}

fn existing(state: &AppState, key: &str) -> Result<Client, ApiError> {
    let id = api::parse_id(key)?;
    state
        .with_store(|s| s.download_client(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn update_client(
    State(state): State<AppState>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<ClientInput>,
) -> Result<Json<Value>, ApiError> {
    let id = existing(&state, &key)?.id;
    let c = save_client(state, Some(id), body).await?;
    Ok(api::ok(json!({ "download_client": c })))
}

pub(crate) async fn delete_client(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    tokio::task::spawn_blocking(move || {
        let _guard = state.handover.lock().map_err(ApiError::internal)?;
        let id = existing(&state, &key)?.id;
        state
            .with_store(|s| s.delete_download_client(id))?
            .map_err(ApiError::internal)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(ApiError::internal)?
}

pub(crate) async fn test_client(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let client = existing(&state, &key)?;
    let worker = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let secret = worker
            .with_store(|s| s.client_secret(client.id))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let r = client_test(&worker, &client, &secret);
        let _ = worker
            .with_store(|s| s.client_outcome(client.id, r.as_ref().err().map(String::as_str)));
        r
    })
    .await
    .map_err(ApiError::internal)?;
    Ok(api::ok(match result {
        Ok(version) => json!({ "ok": true, "version": version }),
        Err(e) => json!({ "ok": false, "error": e }),
    }))
}

#[derive(Deserialize)]
pub(crate) struct AcquisitionSettings {
    torrent_enabled: Option<bool>,
    default_quality_height: Option<u32>,
    /// Shadow mode (D23): searches and decisions without handover.
    shadow_mode: Option<bool>,
    /// Free space the built-in engines leave on the drive, in GB (D104).
    disk_reserve_gb: Option<u64>,
}

pub(crate) async fn update_settings(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<AcquisitionSettings>,
) -> Result<Json<Value>, ApiError> {
    use crate::wanted::{DEFAULT_DOWNLOAD_HEIGHT, DOWNLOAD_HEIGHTS};
    if body
        .default_quality_height
        .is_some_and(|h| h != 0 && !DOWNLOAD_HEIGHTS.contains(&h))
    {
        return Err(ApiError::invalid(
            "default_quality_height must be 0, 720, 1080 or 2160",
        ));
    }
    if body.disk_reserve_gb.is_some_and(|g| g > 100_000) {
        return Err(ApiError::invalid("disk_reserve_gb must be 0 to 100000"));
    }
    let flag = |b: bool| if b { "1" } else { "0" };
    let (torrent, shadow, quality, reserve) = state
        .with_store(|s| -> Result<_, StoreError> {
            if let Some(g) = body.disk_reserve_gb {
                s.set_setting(crate::storage::RESERVE_SETTING, &g.to_string())?;
            }
            if let Some(t) = body.torrent_enabled {
                s.set_setting(TORRENT_SETTING, flag(t))?;
            }
            if let Some(m) = body.shadow_mode {
                s.set_setting(crate::importer::SHADOW_SETTING, flag(m))?;
            }
            if let Some(h) = body.default_quality_height {
                s.set_setting(DEFAULT_DOWNLOAD_HEIGHT, &h.to_string())?;
            }
            Ok((
                s.torrent_enabled()?,
                s.shadow_mode()?,
                s.default_download_height()?,
                s.disk_reserve_gb()?,
            ))
        })?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({
        "torrent_enabled": torrent, "shadow_mode": shadow, "default_quality_height": quality,
        "disk_reserve_gb": reserve,
    })))
}

pub(crate) async fn queue(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let downloads = state
        .with_store(|s| s.downloads_for(&caller.effective.libraries, &[]))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "queue": downloads })))
}

fn control_client(state: &AppState, d: &Download) -> Result<Option<(Client, String)>, ApiError> {
    state.with_store(|s| -> Result<_, ApiError> {
        let Some(client) = d
            .client_id
            .map(|id| s.download_client(id))
            .transpose()
            .map_err(ApiError::internal)?
            .flatten()
        else {
            return Ok(None);
        };
        let secret = s.client_secret(client.id).map_err(ApiError::internal)?;
        Ok(Some((client, secret)))
    })?
}

#[derive(Deserialize)]
pub(crate) struct SetPaused {
    paused: bool,
}

pub(crate) async fn set_paused(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<SetPaused>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    may_steer(&state, &caller, id)?;
    pause(state, id, body).await
}

async fn pause(state: AppState, id: i64, body: SetPaused) -> Result<StatusCode, ApiError> {
    tokio::task::spawn_blocking(move || -> Result<StatusCode, ApiError> {
        let _guard = state.handover.lock().map_err(ApiError::internal)?;
        let d = state
            .with_store(|s| s.download(id))?
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        if !matches!(d.state.as_str(), "queued" | "downloading") {
            return Err(ApiError::conflict(
                "download_finished",
                "only running downloads can be paused",
            ));
        }
        if d.paused == body.paused {
            return Ok(StatusCode::NO_CONTENT);
        }
        let (c, secret) = control_client(&state, &d)?.ok_or_else(|| {
            ApiError::conflict("client_missing", "download client no longer exists")
        })?;
        if state
            .with_store(|s| s.transfer_in_use(c.id, &d.client_ref, Some(d.id)))?
            .map_err(ApiError::internal)?
        {
            return Err(ApiError::conflict(
                "transfer_shared",
                "another download uses this transfer",
            ));
        }
        let net = state.net();
        let id = &d.client_ref;
        let paused = body.paused;
        match c.kind {
            ClientKind::Sabnzbd => sab::set_paused(net, &c, &secret, id, paused),
            ClientKind::Nzbget => nzbget::set_paused(net, &c, &secret, id, paused),
            ClientKind::Qbittorrent => qbit::set_paused(net, &c, &secret, id, paused),
            ClientKind::Usenet => crate::usenet_engine::set_paused(&state, id, paused),
            ClientKind::Torrent => crate::torrent_engine::set_paused(&state, &c, id, paused),
        }
        .map_err(|e| ApiError::conflict("client_failed", e))?;
        state
            .with_store(|s| {
                s.conn().execute(
            "UPDATE download SET paused = ?2, eta_seconds = NULL, updated_at = ?3 WHERE id = ?1",
            params![d.id, paused, auth::now()],
        )
            })?
            .map_err(ApiError::internal)?;
        enqueue_poll(&state, 0);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(ApiError::internal)?
}

#[derive(Deserialize, Default)]
pub(crate) struct CancelQuery {
    /// Delete what was fetched and keep the wish: it is searched and downloaded again later
    /// (D104), e.g. to free space now.
    #[serde(default)]
    requeue: bool,
}

/// `DELETE /api/v1/queue/{id}`: stops a download and disables automatic reacquisition;
/// with `?requeue=true` its files go and the wish waits for the next search instead.
pub(crate) async fn cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    axum::extract::Query(query): axum::extract::Query<CancelQuery>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    may_steer(&state, &caller, id)?;
    let requeue = query.requeue;
    let wish = if requeue { "monitored" } else { "cancelled" };
    tokio::task::spawn_blocking(move || stop(&state, id, requeue, wish))
        .await
        .map_err(ApiError::internal)??;
    Ok(StatusCode::NO_CONTENT)
}

/// Stops a running download (blocking): the client lets go of it, with its files when
/// `delete_files`, and its wish moves to `wish` (`monitored` or `cancelled`).
pub(crate) fn stop(
    state: &AppState,
    id: i64,
    delete_files: bool,
    wish: &str,
) -> Result<(), ApiError> {
    let _guard = state.handover.lock().map_err(ApiError::internal)?;
    let d = state
        .with_store(|s| s.download(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    if d.state == "cancelled" {
        return Ok(());
    }
    if !matches!(d.state.as_str(), "queued" | "downloading") {
        return Err(ApiError::conflict(
            "download_finished",
            "only running downloads can be stopped",
        ));
    }
    if let Some((client, secret)) = control_client(state, &d)?
        && !state
            .with_store(|s| s.transfer_in_use(client.id, &d.client_ref, Some(d.id)))?
            .map_err(ApiError::internal)?
    {
        client_remove(state, &client, &secret, &d.client_ref, delete_files)
            .map_err(|e| ApiError::conflict("client_failed", e))?;
    }
    state
        .with_store(|s| -> Result<(), StoreError> {
            let tx = s.conn().unchecked_transaction()?;
            tx.execute(
                "UPDATE download SET state = 'cancelled', paused = 0, eta_seconds = NULL,
                 updated_at = ?2, finished_at = ?2 WHERE id = ?1",
                params![d.id, auth::now()],
            )?;
            if let Some(w) = d.wanted_id {
                tx.execute(
                    "UPDATE wanted SET state = ?3, updated_at = ?2 WHERE id = ?1
                       AND state IN ('monitored', 'downloading')",
                    params![w, auth::now(), wish],
                )?;
            }
            tx.commit()?;
            Ok(())
        })?
        .map_err(ApiError::internal)?;
    crate::usenet_stream::sweep(state);
    Ok(())
}

/// What a `grab` command fetches: a release the rules rejected, with the rules it overrides.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct GrabPayload {
    pub decision_id: i64,
    pub name: String,
    pub rules: Vec<String>,
}

/// Validated when proposed and again when approved: the decision exists, belongs to a wish,
/// was rejected and was not grabbed yet.
pub(crate) fn grab_payload(s: &Store, decision_id: i64) -> Result<GrabPayload, ApiError> {
    type Row = (Option<i64>, String, String, String, Option<i64>);
    let row: Option<Row> = s
        .conn()
        .query_row(
            "SELECT wanted_id, name, outcome, rules, grabbed_at FROM release_decision WHERE id = ?1",
            [decision_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(ApiError::internal)?;
    let (wanted, name, outcome, rules, grabbed) = row.ok_or_else(ApiError::not_found)?;
    if wanted.is_none() {
        return Err(ApiError::invalid(
            "only a release found for a wish can be grabbed",
        ));
    }
    if grabbed.is_some() {
        return Err(ApiError::conflict(
            "already_grabbed",
            "this release was already grabbed",
        ));
    }
    if outcome != "rejected" {
        return Err(ApiError::invalid(
            "this release was not rejected; grab it without an override",
        ));
    }
    let rules = serde_json::from_str::<Vec<symmedia_domain::decision::Finding>>(&rules)
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.rule)
        .collect();
    Ok(GrabPayload {
        decision_id,
        name: crate::nzb::split_password(&name).0,
        rules,
    })
}

/// A download or decision outside the caller's libraries looks like an unknown one (D143).
fn found(in_scope: Result<bool, StoreError>) -> Result<(), ApiError> {
    if in_scope.map_err(ApiError::internal)? {
        Ok(())
    } else {
        Err(ApiError::not_found())
    }
}

fn may_steer(state: &AppState, caller: &Caller, download: i64) -> Result<(), ApiError> {
    let libraries = &caller.effective.libraries;
    found(state.with_store(|s| match s.download(download)? {
        Some(d) => crate::commands::wish_in_scope(s, libraries, d.wanted_id),
        None => Ok(true),
    })?)
}

/// A `grab` proposal through `POST /api/v1/commands` (agents and people); it waits for a person
/// with `acquisition.manage`.
pub(crate) fn propose_grab(
    state: &AppState,
    caller: &Caller,
    payload: Value,
    reason: &str,
) -> Result<i64, ApiError> {
    let decision_id = payload["decision_id"]
        .as_i64()
        .ok_or_else(|| ApiError::invalid("decision_id missing"))?;
    state.with_store(|s| -> Result<i64, ApiError> {
        let libraries = &caller.effective.libraries;
        found(crate::commands::decision_in_scope(
            s,
            libraries,
            Some(decision_id),
        ))?;
        let payload = grab_payload(s, decision_id)?;
        s.propose(
            "grab",
            &serde_json::to_value(payload).map_err(ApiError::internal)?,
            reason,
            caller.account.id,
            caller.agent_key,
        )
        .map_err(ApiError::internal)
    })?
}

/// Claims the `grab` proposal once, hands the release over on a blocking thread in a task of its
/// own and records on the decision who overrode which rules.
pub(crate) async fn claim_and_grab(
    state: &AppState,
    command_id: i64,
    by: i64,
    payload: &Value,
) -> Result<(), ApiError> {
    let payload: GrabPayload =
        serde_json::from_value(payload.clone()).map_err(ApiError::internal)?;
    let claimed = state
        .with_store(|s| s.transition(command_id, "proposed", "running", by, None))?
        .map_err(ApiError::internal)?;
    if !claimed {
        return Err(crate::commands::already_decided());
    }
    let worker = state.clone();
    tokio::task::spawn_blocking(move || {
        // Still rejected and not grabbed? A later run may have changed the decision.
        let outcome = worker
            .with_store(|s| grab_payload(s, payload.decision_id))
            .map_err(|e| e.message().to_owned())
            .and_then(|r| r.map_err(|e| e.message().to_owned()))
            .and_then(|current| {
                send_decision_override(&worker, current.decision_id).map(|d| (d, current))
            });
        let (final_state, result) = match outcome {
            Ok((download, current)) => {
                let rules = serde_json::to_string(&current.rules).unwrap_or_default();
                // The download already runs, so the command stays executed; a lost audit row is
                // logged and noted in the result, which keeps who overrode which rules as well.
                let audit = worker
                    .with_store(|s| {
                        s.conn()
                            .execute(
                                "UPDATE release_decision SET override_by = ?2, override_rules = ?3,
                                 override_at = ?4 WHERE id = ?1",
                                params![current.decision_id, by, rules, auth::now()],
                            )
                            .map_err(|e| e.to_string())
                    })
                    .map_err(|e| e.message().to_owned())
                    .and_then(|r| r);
                let mut result = json!({ "download_id": download, "overridden": current.rules });
                if let Err(error) = audit {
                    let _ = symaira_core_log::default_logger().warn(format!(
                        "override of decision {} not recorded on the decision: {error}",
                        current.decision_id
                    ));
                    result["audit_failed"] = json!(true);
                }
                ("executed", result)
            }
            Err(message) => (
                "failed",
                json!({ "code": "grab_failed", "message": message }),
            ),
        };
        let _ = worker
            .with_store(|s| s.transition(command_id, "running", final_state, by, Some(&result)));
    })
    .await
    .map_err(ApiError::internal)?;
    Ok(())
}

/// `POST /api/v1/decisions/{id}/override`: a person with `acquisition.manage` grabs a rejected
/// release anyway; recorded as an approved `grab` command. Agents propose through
/// `/api/v1/commands` instead.
pub(crate) async fn override_decision(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    if caller.agent_key.is_some() || !caller.effective.has(Permission::AcquisitionManage) {
        return Err(ApiError::forbidden());
    }
    let decision_id = api::parse_id(&key)?;
    let by = caller.account.id;
    let (id, payload) = state.with_store(|s| -> Result<(i64, Value), ApiError> {
        let libraries = &caller.effective.libraries;
        found(crate::commands::decision_in_scope(
            s,
            libraries,
            Some(decision_id),
        ))?;
        let payload =
            serde_json::to_value(grab_payload(s, decision_id)?).map_err(ApiError::internal)?;
        let id = s
            .propose(
                "grab",
                &payload,
                "grabbed by hand despite the rules",
                by,
                None,
            )
            .map_err(ApiError::internal)?;
        Ok((id, payload))
    })??;
    claim_and_grab(&state, id, by, &payload).await?;
    let command = state
        .with_store(|s| s.command(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    crate::status::emit(
        &state,
        "proposal",
        json!({ "command_id": id, "kind": "grab", "state": command.state }),
    );
    if command.state != "executed" {
        let message = command
            .result
            .as_ref()
            .and_then(|r| r["message"].as_str())
            .unwrap_or("grab failed")
            .to_owned();
        return Err(ApiError::conflict("grab_failed", message));
    }
    Ok((StatusCode::CREATED, api::ok(json!({ "command": command }))).into_response())
}

/// `POST /api/v1/decisions/{id}/grab`: hands a decided release over by hand.
pub(crate) async fn grab_decision(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let id = api::parse_id(&key)?;
    found(state.with_store(|s| {
        crate::commands::decision_in_scope(s, &caller.effective.libraries, Some(id))
    })?)?;
    let worker = state.clone();
    let download = tokio::task::spawn_blocking(move || send_decision(&worker, id))
        .await
        .map_err(ApiError::internal)?
        .map_err(|e| ApiError::conflict("grab_failed", e))?;
    let d = state
        .with_store(|s| s.download(download))?
        .map_err(ApiError::internal)?;
    Ok((StatusCode::CREATED, api::ok(json!({ "download": d }))).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_keeps_a_shared_transfer_and_can_cancel_an_orphan() {
        assert!(same_http_endpoint(
            "http://[::1]/media",
            "http://[0:0:0:0:0:0:0:1]:80/media/"
        ));
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Store::open(dir.path()).unwrap())
            .with_metadata(std::sync::Arc::new(crate::metadata::Offline));
        state.with_store(|s| s.conn().execute_batch(
            "INSERT INTO download_client (id, name, kind, url, created_at)
               VALUES (1, 'External client', 'qbittorrent', 'http://qbit.invalid/media', 0),
                      (2, 'Second record', 'qbittorrent', 'http://QBIT.invalid:80/media/', 0);
             INSERT INTO wanted (id, kind, wikidata_id, name, state, created_at, updated_at)
               VALUES (1, 'movie', 'Q1', 'Wish', 'downloading', 0, 0);
             INSERT INTO download (id, client_id, client_ref, name, protocol, state, created_at, updated_at, wanted_id)
               VALUES (1, 1, 'shared', 'first', 'torrent', 'downloading', 0, 0, NULL),
                      (2, 2, 'SHARED', 'second', 'torrent', 'queued', 0, 0, 1);"
        ).unwrap()).unwrap();
        assert_eq!(
            pause(state.clone(), 1, SetPaused { paused: true })
                .await
                .unwrap_err()
                .code(),
            "transfer_shared"
        );
        stop(&state, 1, false, "cancelled").unwrap();
        state
            .with_store(|s| {
                assert_eq!(s.download(1).unwrap().unwrap().state, "cancelled");
                assert_eq!(s.download(2).unwrap().unwrap().state, "queued");
                assert!(s.delete_download_client(2).unwrap());
            })
            .unwrap();
        // D104: back on the list; the wish waits for the next search instead of ending.
        stop(&state, 2, true, "monitored").unwrap();
        assert_eq!(
            state
                .with_store(|s| s.download(2).unwrap().unwrap().state)
                .unwrap(),
            "cancelled"
        );
        let wish: String = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT state FROM wanted WHERE id = 1", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(wish, "monitored");
    }

    /// SABnzbd says "Completed" before its history knows the folder.
    #[test]
    fn sabnzbd_is_done_once_its_history_knows_the_folder() {
        struct Sab(Value);
        impl Net for Sab {
            fn send(&self, _: Request) -> Result<Reply, net::NetError> {
                Ok(Reply {
                    status: 200,
                    headers: Vec::new(),
                    body: self.0.to_string().into_bytes(),
                })
            }
        }
        let client = Client {
            id: 1,
            name: "SABnzbd".into(),
            kind: ClientKind::Sabnzbd,
            url: "http://sab.test".into(),
            username: None,
            category: "symmedia".into(),
            path_map: Vec::new(),
            enabled: true,
            priority: 1,
            last_error: None,
            last_ok_at: None,
            has_secret: true,
            options: Default::default(),
        };
        let status = |loaded: bool, storage: &str| {
            let slot = json!({"nzo_id": "a", "status": "Completed", "loaded": loaded,
                "storage": storage, "stage_log": []});
            let net = Sab(json!({"queue": {"slots": []}, "history": {"slots": [slot]}}));
            let all = sab::status(&net, &client, "key", &["a".into()]).unwrap();
            (all["a"].state, all["a"].path.clone())
        };
        assert_eq!(status(true, ""), (ItemState::Downloading, None));
        assert_eq!(
            status(false, "/downloads/a"),
            (ItemState::Completed, Some("/downloads/a".into()))
        );
    }

    #[test]
    fn info_hash_and_magnet() {
        // A torrent from tests/contract/make_fixtures.py; the hash matches what qBittorrent
        // reported in the contract run (c3c3636f…).
        let info =
            b"d6:lengthi3e4:name5:a.mkv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae";
        let torrent = [b"d8:announce3:x:y4:info".as_slice(), info, b"e"].concat();
        let expected = {
            use sha1::Digest;
            hex::encode(sha1::Sha1::digest(info))
        };
        assert_eq!(info_hash(&torrent), Some(expected));
        assert_eq!(info_hash(b"not a torrent"), None);
        assert_eq!(
            magnet_hash("magnet:?xt=urn:btih:C3C3636F591DB4A58B9394D908EFAB6E3C79EB4E&dn=x")
                .as_deref(),
            Some("c3c3636f591db4a58b9394d908efab6e3c79eb4e")
        );
        // Base32 form of the same hash.
        assert_eq!(
            magnet_hash("magnet:?xt=urn:btih:YPBWG32ZDW2KLC4TSTMQR35LNY6HT22O").as_deref(),
            Some("c3c3636f591db4a58b9394d908efab6e3c79eb4e")
        );
    }

    #[test]
    fn path_mapping_longest_prefix() {
        let maps = vec![
            PathMap {
                remote: "/downloads".into(),
                local: "/srv/dl".into(),
            },
            PathMap {
                remote: "/downloads/complete".into(),
                local: "/mnt/done/".into(),
            },
        ];
        assert_eq!(
            map_path(&maps, "/downloads/complete/x/a.mkv"),
            "/mnt/done/x/a.mkv"
        );
        assert_eq!(
            map_path(&maps, "/downloads/incomplete/a"),
            "/srv/dl/incomplete/a"
        );
        assert_eq!(map_path(&maps, "/downloadsX/a"), "/downloadsX/a");
        assert_eq!(map_path(&maps, "/other"), "/other");
    }
}
