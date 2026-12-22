//! Discovery for the apps (R44): the public server identity behind `GET /api/v1/discovery` and
//! the Bonjour announcement `_symmedia._tcp` in the local network.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use mdns_sd::{IfKind, IfPredicate, ServiceDaemon, ServiceInfo};
use serde_json::{Value, json};

use crate::api::{self, ApiError};
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// DNS-SD service type the apps browse for.
pub const SERVICE_TYPE: &str = "_symmedia._tcp.local.";
/// Server name until the owner picks one.
pub const DEFAULT_NAME: &str = "Symaira Media";
/// A DNS label holds at most 63 bytes; the Bonjour instance name is one label.
pub const MAX_NAME_BYTES: usize = 63;

impl Store {
    /// Stable random identity of this server; the apps keep it with their device token so a
    /// different server at the same address is noticed. Created on first use.
    pub fn server_id(&self) -> Result<String, StoreError> {
        if let Some(id) = self.setting("server_id")? {
            return Ok(id);
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| StoreError::Key(format!("random source: {e}")))?;
        self.set_setting("server_id", &hex::encode(bytes))?;
        // Read back: a concurrent first call may have won; both then see the same value.
        Ok(self.setting("server_id")?.unwrap_or_default())
    }

    pub fn server_name(&self) -> Result<String, StoreError> {
        Ok(self
            .setting("server_name")?
            .unwrap_or_else(|| DEFAULT_NAME.into()))
    }
}

/// A server name must fit one DNS label and carry no control characters.
pub fn valid_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.len() == name.len()
        && name.len() <= MAX_NAME_BYTES
        && !name.chars().any(char::is_control)
}

/// What answers at the address from outside (#36).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reached {
    ThisServer,
    OtherServer,
    /// Something in front of the server asks to sign in: a web page, a redirect or a refusal.
    LoginPortal,
    /// No connection, no answer in time, or a server error such as a proxy's 502.
    Silent,
}

/// The discovery answer is a few hundred bytes; a portal page shows itself within this much.
const CHECK_BODY: u64 = 64 * 1024;
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// Asks `<address>/api/v1/discovery` who answers. Sends no cookie and no token and follows no
/// redirect; `address` is the stored setting, never something a request names. Blocks.
pub fn reach(address: &str, server_id: &str, timeout: Duration) -> Reached {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .user_agent(crate::metadata::USER_AGENT)
        .build()
        .new_agent();
    let url = format!("{}/api/v1/discovery", address.trim_end_matches('/'));
    let Ok(mut response) = agent.get(&url).header("accept", "application/json").call() else {
        return Reached::Silent;
    };
    let status = response.status().as_u16();
    let html_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/html"));
    let mut body = Vec::new();
    let read = response
        .body_mut()
        .as_reader()
        .take(CHECK_BODY)
        .read_to_end(&mut body);
    match status {
        300..=399 | 401 | 403 => Reached::LoginPortal,
        500.. => Reached::Silent,
        _ if read.is_err() => Reached::Silent,
        _ => match serde_json::from_slice::<Value>(&body) {
            Ok(answer) if status == 200 && answer["server_id"] == server_id => Reached::ThisServer,
            _ if status < 300 && (html_type || body.trim_ascii_start().starts_with(b"<")) => {
                Reached::LoginPortal
            }
            _ => Reached::OtherServer,
        },
    }
}

/// `GET /api/v1/discovery`: what an app needs before pairing. Public, no secrets.
pub(crate) async fn discovery(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let (name, server_id, owner_exists) = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok((s.server_name()?, s.server_id()?, s.owner_exists()?))
        })?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({
        "name": name,
        "version": env!("CARGO_PKG_VERSION"),
        "server_id": server_id,
        "pairing": owner_exists,
        "api": ["v1"],
    })))
}

/// The DNS-SD record: instance = server name, TXT `id` and `v`. `ip` None announces every
/// interface address (server bound to 0.0.0.0 or ::).
pub fn service_info(
    name: &str,
    server_id: &str,
    port: u16,
    ip: Option<IpAddr>,
) -> Result<ServiceInfo, mdns_sd::Error> {
    // Own host name instead of the machine's: on macOS mDNSResponder already answers for it.
    let host = format!("symmedia-{}.local.", &server_id[..server_id.len().min(8)]);
    let properties = [("id", server_id), ("v", env!("CARGO_PKG_VERSION"))];
    let info = match ip {
        Some(ip) => ServiceInfo::new(SERVICE_TYPE, name, &host, ip, port, &properties[..])?,
        None => ServiceInfo::new(SERVICE_TYPE, name, &host, "", port, &properties[..])?
            .enable_addr_auto(),
    };
    Ok(info)
}

/// Interfaces of virtual machines, containers and VPNs. Announcing there hands apps addresses
/// they cannot reach: on a Mac with OrbStack the bridge `bridge101` carries `192.168.117.0`, and
/// Network.framework then waits forever on it.
pub fn is_virtual_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "bridge",
        "utun",
        "awdl",
        "llw",
        "vmnet",
        "vnic",
        "anpi",
        "gif",
        "stf",
        "docker",
        "br-",
        "veth",
        "virbr",
        "tailscale",
        "tun",
        "tap",
        "zt",
        "wg",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

/// What the operator asked of the announcement (`SYMMEDIA_ANNOUNCE`, `SYMMEDIA_ANNOUNCE_IP`).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AnnounceSettings {
    pub off: bool,
    /// The address to announce instead of the interfaces' own.
    pub ip: Option<IpAddr>,
    /// A `SYMMEDIA_ANNOUNCE_IP` no app could reach: logged, then ignored.
    pub rejected_ip: Option<String>,
}

impl AnnounceSettings {
    pub fn new(no_mdns: bool, announce: Option<&str>, ip: Option<&str>) -> Self {
        let mut settings = Self {
            off: no_mdns || announce.is_some_and(|a| a.trim().eq_ignore_ascii_case("off")),
            ..Self::default()
        };
        // Compose files pass unset variables as empty strings.
        if let Some(text) = ip.map(str::trim).filter(|t| !t.is_empty()) {
            match text.parse::<IpAddr>() {
                Ok(ip) if reachable_address(ip) => settings.ip = Some(ip),
                _ => settings.rejected_ip = Some(text.to_owned()),
            }
        }
        settings
    }
}

fn reachable_address(ip: IpAddr) -> bool {
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || ip == IpAddr::V4(Ipv4Addr::BROADCAST))
}

/// What the server sees of its own network, to tell a container network from the LAN.
#[derive(Debug, Default)]
pub struct Surroundings {
    /// Docker or Podman left their marker file.
    pub container: bool,
    /// Kernel release; names the virtual machine of Docker Desktop and OrbStack.
    pub kernel: String,
    /// Names of all network interfaces.
    pub interfaces: Vec<String>,
    /// Source address of the default route.
    pub address: Option<Ipv4Addr>,
}

impl Surroundings {
    pub fn read() -> Self {
        let exists = |path: &str| std::path::Path::new(path).exists();
        let interfaces = std::fs::read_dir("/sys/class/net")
            .map(|dir| {
                dir.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        Self {
            container: exists("/.dockerenv") || exists("/run/.containerenv"),
            kernel: std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default(),
            interfaces,
            address: default_route_address(),
        }
    }

    /// True when the announcement stays inside a container network. `/.dockerenv` alone does not
    /// say so: with `network_mode: host` it exists too, but the host's bridges are visible.
    pub fn hidden_from_lan(&self) -> bool {
        if !self.container {
            return false;
        }
        // Docker Desktop and OrbStack run in a virtual machine: multicast stays inside it, with
        // host networking too.
        let kernel = self.kernel.to_ascii_lowercase();
        if kernel.contains("linuxkit") || kernel.contains("orbstack") {
            return true;
        }
        const HOST_ONLY: &[&str] = &["docker", "br-", "veth", "podman", "cni"];
        if self
            .interfaces
            .iter()
            .any(|i| HOST_ONLY.iter().any(|p| i.starts_with(p)))
        {
            return false;
        }
        // The default ranges of Docker (172.16.0.0/12) and Podman (10.88.0.0/16); a container
        // with a LAN address of its own (macvlan) is reachable.
        self.address.is_none_or(|a| {
            let o = a.octets();
            (o[0] == 172 && (16..32).contains(&o[1])) || (o[0] == 10 && o[1] == 88)
        })
    }
}

/// Connecting a UDP socket only picks the route; no packet leaves the machine.
fn default_route_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// A running Bonjour announcement; dropping it sends the goodbye and stops the responder.
pub struct Announcement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Announcement {
    /// Announces the server unless it listens on loopback only, where no app could reach it.
    /// `named` is the operator's address; mDNS sends it on the interface of its subnet.
    pub fn start(
        name: &str,
        server_id: &str,
        bind: SocketAddr,
        named: Option<IpAddr>,
    ) -> Result<Option<Self>, String> {
        if bind.ip().is_loopback() {
            return Ok(None);
        }
        let ip = named.or_else(|| (!bind.ip().is_unspecified()).then_some(bind.ip()));
        let info = service_info(name, server_id, bind.port(), ip).map_err(|e| e.to_string())?;
        let fullname = info.get_fullname().to_owned();
        let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
        daemon
            .disable_interface(IfKind::Predicate(IfPredicate::new(|intf| {
                is_virtual_interface(&intf.name)
            })))
            .map_err(|e| e.to_string())?;
        daemon.register(info).map_err(|e| e.to_string())?;
        Ok(Some(Self { daemon, fullname }))
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        if let Ok(done) = self.daemon.unregister(&self.fullname) {
            let _ = done.recv_timeout(Duration::from_secs(1));
        }
        if let Ok(done) = self.daemon.shutdown() {
            let _ = done.recv_timeout(Duration::from_secs(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::testing::{get_req, owner_token, request, send, state};

    #[test]
    fn server_id_is_created_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let first = Store::open(dir.path()).unwrap().server_id().unwrap();
        assert_eq!(first.len(), 32);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        let again = Store::open(dir.path()).unwrap().server_id().unwrap();
        assert_eq!(first, again);
        let other = tempfile::tempdir().unwrap();
        assert_ne!(
            first,
            Store::open(other.path()).unwrap().server_id().unwrap()
        );
    }

    #[test]
    fn names_fit_one_dns_label() {
        assert!(valid_name("Wohnzimmer"));
        assert!(valid_name(&"ä".repeat(31)));
        assert!(!valid_name(&"ä".repeat(32)));
        assert!(!valid_name(""));
        assert!(!valid_name(" Server"));
        assert!(!valid_name("Ser\nver"));
    }

    #[tokio::test]
    async fn discovery_is_public_and_names_the_server() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let (status, body) = send(&app, get_req("/api/v1/discovery")).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["name"], DEFAULT_NAME);
        assert_eq!(body["pairing"], false, "no owner yet");
        assert_eq!(body["api"], json!(["v1"]));
        assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
        let id = state.with_store(|s| s.server_id()).unwrap().unwrap();
        assert_eq!(body["server_id"], id);
        assert!(body["schema_version"].is_number());
    }

    #[tokio::test]
    async fn owner_names_the_server() {
        let (_dir, state) = state();
        let app = crate::server::router(state);
        let owner = owner_token(&app).await;
        let bad = json!({"server_name": " Wohnzimmer"});
        let (status, _) = send(
            &app,
            request("PATCH", "/api/v1/settings", Some(&owner), bad),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        let name = json!({"server_name": "Wohnzimmer"});
        let (status, _) = send(
            &app,
            request("PATCH", "/api/v1/settings", Some(&owner), name),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
        let (_, body) = send(&app, get_req("/api/v1/discovery")).await;
        assert_eq!(body["name"], "Wohnzimmer");
        assert_eq!(body["pairing"], true);
        let (_, settings) = send(
            &app,
            request("GET", "/api/v1/settings", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(settings["server_name"], "Wohnzimmer");
    }

    #[test]
    fn service_record_carries_type_port_and_txt() {
        let info =
            service_info("Wohnzimmer", "0123456789abcdef0123456789abcdef", 8484, None).unwrap();
        assert_eq!(info.get_type(), SERVICE_TYPE);
        assert_eq!(info.get_fullname(), format!("Wohnzimmer.{SERVICE_TYPE}"));
        assert_eq!(info.get_port(), 8484);
        assert_eq!(info.get_hostname(), "symmedia-01234567.local.");
        assert_eq!(
            info.get_property_val_str("id"),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert_eq!(
            info.get_property_val_str("v"),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert!(info.is_addr_auto());
        let fixed = service_info("x", "ab", 1, Some("192.168.1.5".parse().unwrap())).unwrap();
        assert!(!fixed.is_addr_auto());
        assert!(
            fixed
                .get_addresses()
                .iter()
                .any(|a| a.to_string() == "192.168.1.5")
        );
    }

    #[test]
    fn virtual_interfaces_are_left_out() {
        for name in [
            "bridge100",
            "utun3",
            "awdl0",
            "llw0",
            "docker0",
            "br-1a2b",
            "veth9",
            "tailscale0",
            "wg0",
        ] {
            assert!(is_virtual_interface(name), "{name}");
        }
        for name in ["en0", "en7", "eth0", "enp3s0", "wlan0", "lo0", "lo"] {
            assert!(!is_virtual_interface(name), "{name}");
        }
    }

    /// A local web server that answers every request with `response` and keeps what it was sent.
    fn fake(response: String) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request).into_owned());
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (address, seen)
    }

    fn answer(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn reached(response: String) -> Reached {
        reach(&fake(response).0, ID, Duration::from_secs(5))
    }

    #[test]
    fn the_address_check_tells_the_four_answers_apart() {
        let json = "content-type: application/json\r\n";
        let html = "content-type: text/html; charset=utf-8\r\n";
        let ours = format!(r#"{{"server_id":"{ID}"}}"#);
        let (address, seen) = fake(answer("200 OK", json, &ours));
        assert_eq!(
            reach(&format!("{address}/"), ID, Duration::from_secs(5)),
            Reached::ThisServer
        );
        let request = seen.lock().unwrap().remove(0).to_ascii_lowercase();
        assert!(
            request.starts_with("get /api/v1/discovery http/1.1\r\n"),
            "{request}"
        );
        assert!(!request.contains("cookie:"), "{request}");
        assert!(!request.contains("authorization:"), "{request}");

        for other in [
            answer(
                "200 OK",
                json,
                r#"{"server_id":"ffffffffffffffffffffffffffffffff"}"#,
            ),
            answer("404 Not Found", html, "<html>no such page</html>"),
        ] {
            assert_eq!(reached(other), Reached::OtherServer);
        }

        // The redirect is reported, not followed.
        let (login, visited) = fake(answer("200 OK", html, "<html>sign in</html>"));
        let redirect = answer("302 Found", &format!("location: {login}/login\r\n"), "");
        assert_eq!(reached(redirect), Reached::LoginPortal);
        assert!(visited.lock().unwrap().is_empty());
        for portal in [
            answer("200 OK", html, "<!doctype html><title>Sign in</title>"),
            answer("200 OK", "", "  <html></html>"),
            answer("403 Forbidden", html, "<html></html>"),
            answer("401 Unauthorized", "", ""),
            // Longer than what is read: still recognised by its start.
            answer("200 OK", html, &"<p>".repeat(100_000)),
        ] {
            assert_eq!(reached(portal), Reached::LoginPortal);
        }

        assert_eq!(
            reached(answer("502 Bad Gateway", html, "<html></html>")),
            Reached::Silent
        );
        // Nothing listens there any more.
        let closed = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        assert_eq!(reach(&closed, ID, Duration::from_secs(5)), Reached::Silent);
        // Accepts the connection and never answers.
        let mute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", mute.local_addr().unwrap());
        assert_eq!(
            reach(&address, ID, Duration::from_millis(200)),
            Reached::Silent
        );
    }

    #[tokio::test]
    async fn only_the_owner_checks_the_saved_address_from_the_server_page() {
        use crate::accounts::AccountKind;
        use crate::server::testing::send_raw;
        use axum::body::Body;
        use axum::http::{Request, StatusCode, header};
        use http_body_util::BodyExt;
        use symmedia_domain::permissions::{Permission, Template};

        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let admin = "admin-session-token";
        state
            .with_store(|s| {
                // Server management without being the owner.
                let mut set = Template::CoAdmin.permission_set();
                set.rights.insert(Permission::ServerManage);
                let id = s.create_account("Admin", AccountKind::Household, "unused", &set)?;
                s.create_session(id, admin)
            })
            .unwrap()
            .unwrap();
        let id = state.with_store(|s| s.server_id()).unwrap().unwrap();
        let (address, seen) = fake(answer("200 OK", "", &format!(r#"{{"server_id":"{id}"}}"#)));

        let page = async |method: &str, token: &str, site: Option<&str>| {
            let mut request = Request::builder()
                .method(method)
                .uri("/manage/server")
                .header(header::COOKIE, format!("symmedia_session={token}"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if let Some(site) = site {
                request = request.header("sec-fetch-site", site);
            }
            // An address in the request changes nothing.
            let body = Body::from("remote_url=http%3A%2F%2F192.0.2.1");
            let response = send_raw(&app, request.body(body).unwrap()).await;
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8_lossy(&bytes).into_owned())
        };

        // Remote access without an address: the page says so.
        state
            .with_store(|s| s.set_remote_access(true))
            .unwrap()
            .unwrap();
        let (status, html) = page("GET", &owner, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("data-remote=\"missing\""), "{html}");
        let (_, html) = page("POST", &owner, None).await;
        assert!(html.contains("data-check=\"unset\""), "{html}");

        state
            .with_store(|s| s.set_setting("remote_url", &address))
            .unwrap()
            .unwrap();
        let (_, html) = page("GET", &owner, None).await;
        assert!(html.contains("form=\"check-address\""), "{html}");
        assert!(!html.contains("data-remote=\"missing\""), "{html}");
        assert!(
            seen.lock().unwrap().is_empty(),
            "showing the page calls nothing"
        );

        let (status, _) = page("POST", &owner, Some("cross-site")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, html) = page("GET", admin, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!html.contains("check-address"), "{html}");
        let (status, _) = page("POST", admin, None).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert!(seen.lock().unwrap().is_empty());

        let (status, html) = page("POST", &owner, Some("same-origin")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("data-check=\"this\""), "{html}");
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].contains(&owner), "no session leaves the server");
    }

    #[test]
    fn loopback_servers_are_not_announced() {
        let bind = "127.0.0.1:8484".parse().unwrap();
        let none = Announcement::start("x", "ab", bind, None).unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn the_operator_switches_the_announcement_off_or_names_its_address() {
        let none = AnnounceSettings::new(false, None, Some(""));
        assert_eq!(none, AnnounceSettings::default());
        assert!(AnnounceSettings::new(true, None, None).off);
        assert!(AnnounceSettings::new(false, Some("OFF"), None).off);
        assert!(!AnnounceSettings::new(false, Some("on"), None).off);
        let named = AnnounceSettings::new(false, None, Some(" 192.0.2.10 "));
        assert_eq!(named.ip, Some("192.0.2.10".parse().unwrap()));
        assert_eq!(named.rejected_ip, None);
        for bad in [
            "nas.example.org",
            "192.0.2.10:8484",
            "0.0.0.0",
            "127.0.0.1",
            "224.0.0.251",
            "255.255.255.255",
            "::",
        ] {
            let settings = AnnounceSettings::new(false, None, Some(bad));
            assert_eq!(settings.ip, None, "{bad}");
            assert_eq!(settings.rejected_ip.as_deref(), Some(bad));
            assert!(
                !settings.off,
                "a bad address does not switch announcing off"
            );
        }
    }

    #[test]
    fn container_networks_are_told_from_the_lan() {
        let bridge = || Surroundings {
            container: true,
            kernel: "6.8.0-45-generic".into(),
            interfaces: vec!["lo".into(), "eth0".into()],
            address: Some(Ipv4Addr::new(172, 18, 0, 2)),
        };
        assert!(bridge().hidden_from_lan());
        let podman = Surroundings {
            address: Some(Ipv4Addr::new(10, 88, 0, 5)),
            ..bridge()
        };
        assert!(podman.hidden_from_lan());
        let isolated = Surroundings {
            address: None,
            ..bridge()
        };
        assert!(isolated.hidden_from_lan());
        let not_a_container = Surroundings {
            container: false,
            ..bridge()
        };
        assert!(!not_a_container.hidden_from_lan());
        // Host networking: the host's own bridges show, whatever its LAN range is.
        let host = Surroundings {
            interfaces: vec!["lo".into(), "enp3s0".into(), "docker0".into()],
            address: Some(Ipv4Addr::new(172, 20, 1, 9)),
            ..bridge()
        };
        assert!(!host.hidden_from_lan());
        let macvlan = Surroundings {
            address: Some(Ipv4Addr::new(192, 168, 1, 40)),
            ..bridge()
        };
        assert!(!macvlan.hidden_from_lan());
        // A virtual machine on a Mac hides even host networking.
        for kernel in ["6.10.14-linuxkit", "6.11.4-orbstack-00280"] {
            let vm = Surroundings {
                kernel: kernel.into(),
                interfaces: vec!["eth0".into(), "docker0".into()],
                address: Some(Ipv4Addr::new(192, 168, 64, 2)),
                ..bridge()
            };
            assert!(vm.hidden_from_lan(), "{kernel}");
        }
    }
}
