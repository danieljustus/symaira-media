//! Static web assets compiled into the binary: product files plus pinned AppKit and hls.js copies.

use axum::extract::Path;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

macro_rules! web {
    ($path:literal) => {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/web/", $path))
    };
}

/// Name, content type, bytes.
const ASSETS: &[(&str, &str, &[u8])] = &[
    ("app.css", "text/css; charset=utf-8", web!("app.css")),
    ("app.js", "text/javascript; charset=utf-8", web!("app.js")),
    (
        "player.js",
        "text/javascript; charset=utf-8",
        web!("player.js"),
    ),
    (
        "reader.js",
        "text/javascript; charset=utf-8",
        web!("reader.js"),
    ),
    (
        "listen.js",
        "text/javascript; charset=utf-8",
        web!("listen.js"),
    ),
    (
        "tokens.css",
        "text/css; charset=utf-8",
        web!("vendor/appkit/tokens.css"),
    ),
    (
        "symaira-icons.css",
        "text/css; charset=utf-8",
        web!("vendor/appkit/symaira-icons.css"),
    ),
    (
        "symaira-topo.js",
        "text/javascript; charset=utf-8",
        web!("vendor/appkit/symaira-topo.js"),
    ),
    (
        "topo.json",
        "application/json",
        web!("vendor/appkit/topo.json"),
    ),
    (
        "hls.light.min.js",
        "text/javascript; charset=utf-8",
        web!("vendor/hls/hls.light.min.js"),
    ),
];

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &str)] = &[$((
            $name,
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/web/vendor/appkit/icons/", $name, ".svg")),
        )),*];
    };
}

icons!(
    "library",
    "bookmark",
    "audio",
    "list",
    "forward",
    "play",
    "pause",
    "search",
    "settings",
    "team",
    "user",
    "user-add",
    "logout",
    "folder",
    "folder-add",
    "refresh",
    "scan",
    "delete",
    "confirm",
    "close",
    "back",
    "home",
    "video",
    "warning",
    "error",
    "info",
    "success",
    "link",
    "copy",
    "lock",
    "key",
    "shield-check",
    "server",
    "time",
    "history",
    "loading",
);

pub(crate) fn icon_svg(name: &str) -> Option<&'static str> {
    ICONS.iter().find(|(n, _)| *n == name).map(|(_, svg)| *svg)
}

/// Content hash per asset, so browsers revalidate cheaply and never keep a stale copy.
fn etag(index: usize) -> &'static str {
    static TAGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    &TAGS.get_or_init(|| {
        use sha2::{Digest, Sha256};
        ASSETS
            .iter()
            .map(|(_, _, bytes)| format!("\"{}\"", &hex::encode(Sha256::digest(bytes))[..16]))
            .collect()
    })[index]
}

pub(crate) async fn asset(Path(name): Path<String>, request: HeaderMap) -> Response {
    let Some(index) = ASSETS.iter().position(|(n, _, _)| *n == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (_, content_type, bytes) = ASSETS[index];
    let tag = etag(index);
    let fresh = request
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == tag));
    let mut response = if fresh {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        bytes.into_response()
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // Module scripts import each other by fixed URL, so names stay stable; revalidate instead.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(value) = HeaderValue::from_str(tag) {
        headers.insert(header::ETAG, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    /// Vendored files must match web/vendor/SHA256SUMS; update the pin instead of editing them.
    #[test]
    fn vendored_files_match_their_checksums() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/web/vendor/");
        let sums = std::fs::read_to_string(format!("{root}SHA256SUMS")).unwrap();
        let mut checked = 0;
        for line in sums.lines() {
            let (hash, path) = line.split_once("  ").unwrap();
            let bytes = std::fs::read(format!("{root}{path}")).unwrap();
            assert_eq!(hex::encode(Sha256::digest(&bytes)), hash, "{path}");
            checked += 1;
        }
        assert!(checked >= 30, "only {checked} files listed");
    }

    #[test]
    fn every_icon_is_an_svg() {
        for (name, svg) in super::ICONS {
            assert!(svg.starts_with("<svg"), "{name}");
        }
        assert!(super::icon_svg("play").is_some() && super::icon_svg("nope").is_none());
    }
}
