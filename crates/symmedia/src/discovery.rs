//! Discovery for the apps (R44): the public server identity behind `GET /api/v1/discovery` and
//! the Bonjour announcement `_symmedia._tcp` in the local network.

use std::net::{IpAddr, SocketAddr};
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

/// A running Bonjour announcement; dropping it sends the goodbye and stops the responder.
pub struct Announcement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Announcement {
    /// Announces the server unless it listens on loopback only, where no app could reach it.
    pub fn start(name: &str, server_id: &str, bind: SocketAddr) -> Result<Option<Self>, String> {
        if bind.ip().is_loopback() {
            return Ok(None);
        }
        let ip = (!bind.ip().is_unspecified()).then_some(bind.ip());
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

    #[test]
    fn loopback_servers_are_not_announced() {
        let none = Announcement::start("x", "ab", "127.0.0.1:8484".parse().unwrap()).unwrap();
        assert!(none.is_none());
    }
}
