//! Machine-readable `/api/v1` contract (issue #94).
//!
//! Two generated files keep server and Apple app in step:
//!
//! - `contracts/api-v1.openapi.json` is derived from [`crate::access::ROUTES`], so every route
//!   the server authorizes is in the document by construction; response bodies of the routes
//!   the app uses come from the golden answers below.
//! - `apple/Tests/SymmediaKitTests/Fixtures/golden/*.json` are real answers of the in-process
//!   test server (no network, `metadata::Offline`) for the routes the app calls. `SymmediaKitTests`
//!   decodes each of them with the app's own `JSONDecoder`, so a renamed server field fails there.
//!
//! `make update-api-contract` (`UPDATE_API_CONTRACT=1`) rewrites both; `make check` fails when
//! either drifts. Values that change per run (timestamps, tokens, the server id, library paths)
//! are replaced by fixed placeholders, so the fixtures are deterministic.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::access::{Access, CHILD_DENIED_ROUTES, ROUTES};

const CONTRACT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contracts/api-v1.openapi.json"
);
const GOLDEN_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../apple/Tests/SymmediaKitTests/Fixtures/golden"
);
/// Fixed stand-in for every timestamp and id that the store sets from the clock.
const FIXED_TIME: i64 = 1_767_225_600; // 2026-01-01T00:00:00Z
const FIXED_TOKEN: &str = "<token>";

/// One recorded answer of the test server.
pub struct Golden {
    /// File name without extension.
    pub name: &'static str,
    pub method: &'static str,
    /// The route pattern from `access::ROUTES`, e.g. `/api/v1/titles/{key}`.
    pub route: &'static str,
    /// The request that was sent; concrete ids instead of placeholders.
    pub path: String,
    pub status: u16,
    pub body: Value,
}

impl Golden {
    fn schema_name(&self) -> String {
        format!(
            "{}Answer",
            upper_first(&operation_id(self.method, self.route))
        )
    }

    /// The committed fixture: method, path, status and body in one file.
    fn file(&self) -> Value {
        json!({
            "method": self.method,
            "path": self.path,
            "route": self.route,
            "status": self.status,
            "body": self.body,
        })
    }
}

fn upper_first(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

fn pascal(segment: &str) -> String {
    segment
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(upper_first)
        .collect()
}

/// Stable id of an operation: method plus path, camel case (`getTitlesByKey`).
pub fn operation_id(method: &str, route: &str) -> String {
    let mut out = method.to_ascii_lowercase();
    for segment in route
        .trim_start_matches("/api/v1/")
        .split('/')
        .filter(|segment| !segment.is_empty())
    {
        if let Some(parameter) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            out.push_str("By");
            out.push_str(&pascal(parameter));
        } else {
            out.push_str(&pascal(segment));
        }
    }
    out
}

fn tag(route: &str) -> String {
    let segment = route
        .trim_start_matches("/api/v1/")
        .split('/')
        .next()
        .unwrap_or("api");
    if segment.starts_with('{') {
        "api".to_owned()
    } else {
        segment.to_owned()
    }
}

fn access_name(access: Access) -> Value {
    match access {
        Access::Public => json!("public"),
        Access::Authenticated => json!("authenticated"),
        Access::Requires(permission) => json!(permission.name()),
        Access::AnyOf(permissions) => {
            json!(permissions.iter().map(|p| p.name()).collect::<Vec<_>>())
        }
    }
}

fn security(access: Access) -> Value {
    match access {
        Access::Public => json!([]),
        _ => json!([{ "bearer": [] }]),
    }
}

fn path_parameters(route: &str) -> Value {
    let parameters: Vec<Value> = route
        .split('/')
        .filter_map(|segment| {
            let name = segment.strip_prefix('{')?.strip_suffix('}')?;
            Some(json!({
                "name": name,
                "in": "path",
                "required": true,
                "schema": { "type": "string" },
                "description": format!("`{name}` of the route pattern `{route}`"),
            }))
        })
        .collect();
    json!(parameters)
}

/// Query parameters by route: name, allowed values (none: free text or a number) and meaning.
type QueryParameter = (&'static str, &'static [&'static str], &'static str);
const QUERY_PARAMETERS: &[(&str, &[QueryParameter])] = &[
    (
        "/api/v1/discover",
        &[
            ("q", &[], "Search text, 2 to 200 characters."),
            ("kind", &["movie", "series", "book"], "Default `movie`."),
            (
                "sort",
                &["relevance", "popularity", "newest", "oldest", "title"],
                "Default `relevance`. Hits without a year come last when sorting by year.",
            ),
            YEAR_FROM,
            YEAR_TO,
            (
                "match",
                &["any", "title", "author"],
                "Books only: where the search text must match. Default `any`.",
            ),
            (
                "language",
                &[],
                "Original language as ISO 639-1 code; says nothing about translations.",
            ),
            (
                "status",
                &["any", "new"],
                "`new`: neither in the library nor requested; a book while a format is free.",
            ),
        ],
    ),
    (
        "/api/v1/titles",
        &[
            ("q", &[], "Search text."),
            ("kind", &["movie", "series", "book"], "Default: every kind."),
            (
                "sort",
                &["relevance", "added", "newest", "oldest", "name"],
                "Default `relevance` with `q`, `name` without.",
            ),
            YEAR_FROM,
            YEAR_TO,
        ],
    ),
];
const YEAR_FROM: QueryParameter = (
    "year_from",
    &[],
    "First year, inclusive. Without a known year a hit is left out.",
);
const YEAR_TO: QueryParameter = ("year_to", &[], "Last year, inclusive.");

fn query_parameters(method: &str, route: &str) -> Vec<Value> {
    QUERY_PARAMETERS
        .iter()
        .filter(|(r, _)| method == "GET" && *r == route)
        .flat_map(|(_, parameters)| *parameters)
        .map(|(name, values, description)| {
            let schema = match (*name, values.is_empty()) {
                ("year_from" | "year_to", _) => json!({ "type": "integer" }),
                (_, true) => json!({ "type": "string" }),
                (_, false) => json!({ "type": "string", "enum": values }),
            };
            let required = (route, *name) == ("/api/v1/discover", "q");
            json!({ "name": name, "in": "query", "required": required,
                "schema": schema, "description": description })
        })
        .collect()
}

/// The error answers every route shares, kept in `components.responses` so the document stays
/// small and one wording change touches one place.
fn shared_responses() -> Map<String, Value> {
    let mut responses = Map::new();
    for (name, description) in [
        (
            "Unauthenticated",
            "No valid session, device token or agent key.",
        ),
        (
            "Forbidden",
            "The caller has no right for this route (ADR 0011).",
        ),
        ("NotFound", "Unknown key, or the caller may not see it."),
        ("InvalidRequest", "The request does not fit the route."),
    ] {
        responses.insert(
            name.to_owned(),
            json!({
                "description": description,
                "content": {
                    "application/json": {
                        "schema": { "$ref": "#/components/schemas/Error" }
                    }
                }
            }),
        );
    }
    responses
}

fn error_response(name: &str) -> Value {
    json!({ "$ref": format!("#/components/responses/{name}") })
}

fn responses(method: &str, route: &str, access: Access, golden: Option<&Golden>) -> Value {
    let mut responses = Map::new();
    match golden {
        Some(golden) if golden.body.is_null() => {
            responses.insert(
                golden.status.to_string(),
                json!({
                    "description": format!(
                        "Recorded answer without a body; see \
                         `apple/Tests/SymmediaKitTests/Fixtures/golden/{}.json`.",
                        golden.name
                    ),
                }),
            );
        }
        Some(golden) => {
            responses.insert(
                golden.status.to_string(),
                json!({
                    "description": format!(
                        "Recorded answer; see `apple/Tests/SymmediaKitTests/Fixtures/golden/{}.json`.",
                        golden.name
                    ),
                    "content": {
                        "application/json": {
                            "schema": {
                                "$ref": format!("#/components/schemas/{}", golden.schema_name())
                            }
                        }
                    }
                }),
            );
        }
        None => {
            responses.insert(
                "2XX".to_owned(),
                json!({
                    "description": "Success. No sample answer is recorded yet: add a golden case \
                        in `crates/symmedia/src/api_contract.rs`.",
                }),
            );
        }
    }
    if access != Access::Public {
        responses.insert("401".to_owned(), error_response("Unauthenticated"));
        responses.insert("403".to_owned(), error_response("Forbidden"));
    }
    if route.contains('{') {
        responses.insert("404".to_owned(), error_response("NotFound"));
    }
    if method == "POST"
        || method == "PATCH"
        || method == "PUT"
        || !query_parameters(method, route).is_empty()
    {
        responses.insert("400".to_owned(), error_response("InvalidRequest"));
    }
    Value::Object(responses)
}

/// The JSON schema of one recorded answer, inferred from its values.
///
/// A single sample cannot tell optional from required, so every key that is present is listed as
/// required; several samples of a route and the items of an array are merged. That is enough to pin field names and types,
/// which is what the app decodes; the golden fixtures themselves carry the exact answer.
fn infer(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut properties = Map::new();
            let mut required = Vec::new();
            for (key, item) in map {
                properties.insert(key.clone(), infer(item));
                required.push(Value::String(key.clone()));
            }
            json!({
                "type": "object",
                "properties": properties,
                "required": required,
            })
        }
        Value::Array(items) => {
            let mut schema = Value::Null;
            for item in items {
                let next = infer(item);
                schema = merge(&schema, &next);
            }
            json!({
                "type": "array",
                "items": if schema.is_null() { json!({}) } else { schema },
            })
        }
        Value::String(_) => json!({ "type": "string" }),
        Value::Bool(_) => json!({ "type": "boolean" }),
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                json!({ "type": "integer" })
            } else {
                json!({ "type": "number" })
            }
        }
        Value::Null => json!({ "type": "null" }),
    }
}

/// Merges two inferred schemas: same-type objects join their properties (required keys only when
/// both have them), everything else falls back to "any".
fn merge(left: &Value, right: &Value) -> Value {
    if left.is_null() {
        return right.clone();
    }
    if right.is_null() || left == right {
        return left.clone();
    }
    if left["type"] == json!("object") && right["type"] == json!("object") {
        let mut properties = left["properties"].as_object().cloned().unwrap_or_default();
        let mut required: Vec<Value> = Vec::new();
        let left_required = left["required"].as_array().cloned().unwrap_or_default();
        let right_required = right["required"].as_array().cloned().unwrap_or_default();
        for (key, schema) in right["properties"].as_object().cloned().unwrap_or_default() {
            match properties.get(&key) {
                Some(existing) => {
                    let merged = merge(existing, &schema);
                    properties.insert(key.clone(), merged);
                }
                None => {
                    properties.insert(key.clone(), schema);
                }
            }
        }
        for key in &left_required {
            if right_required.contains(key) {
                required.push(key.clone());
            }
        }
        return json!({
            "type": "object",
            "properties": properties,
            "required": required,
        });
    }
    if left["type"] == json!("array") && right["type"] == json!("array") {
        return json!({ "type": "array", "items": merge(&left["items"], &right["items"]) });
    }
    json!({})
}

/// The OpenAPI document: paths from `access::ROUTES`, response schemas from the golden answers.
pub fn document(golden: &[Golden]) -> Value {
    let mut paths: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut schemas = Map::new();
    schemas.insert(
        "Error".to_owned(),
        json!({
            "type": "object",
            "description": "Every error of the API carries the same shape.",
            "properties": {
                "schema_version": { "type": "integer" },
                "error": {
                    "type": "object",
                    "properties": {
                        "code": { "type": "string" },
                        "message": { "type": "string" },
                    },
                    "required": ["code", "message"],
                },
            },
            "required": ["error", "schema_version"],
        }),
    );

    for (method, route, access) in ROUTES
        .iter()
        .filter(|(_, route, _)| route.starts_with("/api/v1/"))
    {
        let samples = || {
            golden
                .iter()
                .filter(|g| g.method == *method && g.route == *route)
        };
        let golden = samples().next();
        let mut operation = Map::new();
        operation.insert("operationId".to_owned(), json!(operation_id(method, route)));
        operation.insert("tags".to_owned(), json!([tag(route)]));
        operation.insert("x-symmedia-access".to_owned(), access_name(*access));
        if CHILD_DENIED_ROUTES.contains(&(*method, *route)) {
            operation.insert("x-symmedia-child-denied".to_owned(), json!(true));
        }
        operation.insert("security".to_owned(), security(*access));
        let mut parameters = path_parameters(route);
        if let Some(all) = parameters.as_array_mut() {
            all.extend(query_parameters(method, route));
            if !all.is_empty() {
                operation.insert("parameters".to_owned(), parameters);
            }
        }
        operation.insert(
            "responses".to_owned(),
            responses(method, route, *access, golden),
        );
        if let Some(golden) = golden
            && !golden.body.is_null()
        {
            let name = golden.schema_name();
            // A key missing in one of the recorded answers is optional.
            let schema = samples().fold(Value::Null, |all, g| merge(&all, &infer(&g.body)));
            schemas.insert(name, schema);
        }
        paths
            .entry((*route).to_owned())
            .or_default()
            .insert(method.to_ascii_lowercase(), Value::Object(operation));
    }

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Symaira Media API",
            "version": "1.0.0",
            "description": "The `/api/v1` HTTP API. Version 1 only grows: fields are added, \
                never renamed or removed. Every route of `crates/symmedia/src/access.rs` is \
                listed with the right it needs; answers of the routes the Apple app uses carry \
                a schema inferred from a golden answer the app decodes in `SymmediaKitTests`. \
                Generated by `make update-api-contract`, frozen by `make check`.",
            "license": { "name": "Apache-2.0" },
        },
        "servers": [{ "url": "/", "description": "The server the app is paired with" }],
        "tags": [
            { "name": "account", "description": "Sign in, pairing, own account" },
            { "name": "titles", "description": "Catalog and title detail" },
            { "name": "libraries", "description": "Libraries and their scans" },
            { "name": "continue", "description": "Continue watching and reading" },
        ],
        "paths": paths,
        "components": {
            "securitySchemes": {
                "bearer": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "Device or agent token; a session token also works here.",
                },
                "session": {
                    "type": "apiKey",
                    "in": "cookie",
                    "name": "symmedia_session",
                    "description": "Web session cookie.",
                },
            },
            "responses": shared_responses(),
            "schemas": schemas,
        },
    })
}

/// Replaces what changes per run with fixed values and returns the answer.
fn normalize(value: Value, dir: &str) -> Value {
    match value {
        Value::Object(map) => map
            .into_iter()
            .map(|(key, value)| {
                let value = if key.ends_with("_at") && value.is_number() {
                    json!(FIXED_TIME)
                } else if key.ends_with("_bytes") || key == "volume" {
                    // Free space and volume ids belong to the machine, not to the contract.
                    json!(1_099_511_627_776u64)
                } else if key == "server_id" {
                    json!("0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f")
                } else if key == "token" || key == "pairing_code" {
                    json!(FIXED_TOKEN)
                } else if key == "version" && value == env!("CARGO_PKG_VERSION") {
                    // The server's own version changes with every release, the contract does not.
                    json!("0.0.0")
                } else {
                    normalize(value, dir)
                };
                (key, value)
            })
            .collect(),
        Value::Array(items) => items.into_iter().map(|item| normalize(item, dir)).collect(),
        Value::String(text) => Value::String(text.replace(dir, "<media-dir>")),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use symmedia_domain::permissions::Template;

    use crate::accounts::AccountKind;
    use crate::server::testing::{request, send, state};
    use crate::server::{AppState, router};
    use crate::store::StoreError;

    use super::*;

    /// Session token of the fixture owner; fixed so the fixtures stay readable.
    const OWNER: &str = "fixture-session-000000000000000000000000";
    const PASSWORD: &str = "fixture-password";

    /// Knows one film for the search "Harbor" and is offline for everything else.
    struct OneFilm;

    impl crate::metadata::Http for OneFilm {
        fn get_json(
            &self,
            url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<Value>, crate::metadata::MetaError> {
            let has = |k: &str, v: &str| params.iter().any(|(n, p)| *n == k && p.contains(v));
            let item =
                |id: &str| json!([{ "mainsnak": { "datavalue": { "value": { "id": id } } } }]);
            if has("search", "Harbor") {
                Ok(Some(json!({ "search": [{ "id": "Q900001" }] })))
            } else if has("srsearch", "Harbor") {
                Ok(Some(json!({ "query": { "search": [] } })))
            } else if params.iter().any(|(k, v)| *k == "ids" && v == "Q900001") {
                Ok(Some(json!({ "entities": { "Q900001": {
                    "labels": { "de": { "value": "Harbor Lights" } },
                    "claims": {
                        "P31": item("Q11424"),
                        "P364": item("Q1860"),
                        "P577": [{ "mainsnak": { "datavalue":
                            { "value": { "time": "+2019-05-01T00:00:00Z" } } } }],
                    },
                } } })))
            } else {
                crate::metadata::Offline.get_json(url, params)
            }
        }
    }

    /// The in-process server with a small library: two films, one series with an episode, one
    /// book with a reading position and an annotation, plus progress, history, a star and a
    /// watchlist entry. Metadata is offline, so nothing leaves the machine.
    struct World {
        dir: tempfile::TempDir,
        app: Router,
    }

    impl World {
        fn seed() -> Self {
            let (dir, state) = state();
            let state = state
                .with_data_dir(dir.path().to_path_buf())
                .with_metadata(std::sync::Arc::new(OneFilm));
            let hash = crate::auth::hash_password(PASSWORD).unwrap();
            state
                .with_store(|s| {
                    let id = s.create_account(
                        "Daniel",
                        AccountKind::Owner,
                        &hash,
                        &Template::Owner.permission_set(),
                    )?;
                    s.create_session(id, OWNER)?;
                    Ok::<_, StoreError>(id)
                })
                .unwrap()
                .unwrap();
            let base = dir.path().to_string_lossy().to_string();
            for folder in ["movies", "series", "books"] {
                std::fs::create_dir_all(dir.path().join(folder)).unwrap();
            }
            exec(
                &state,
                &format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES
                        (1, 'Filme', 'movie', '{base}/movies', 1700000000),
                        (2, 'Serien', 'series', '{base}/series', 1700000000),
                        (3, 'Bücher', 'book', '{base}/books', 1700000000);
                     INSERT INTO title (id, kind, name, original_name, year, wikidata_id,
                        tvmaze_id, created_at, updated_at, authors) VALUES
                        (1, 'movie', 'Big Buck Bunny', 'Big Buck Bunny', 2008, 'Q282456', NULL,
                            1700000000, 1700000000, '[]'),
                        (2, 'movie', 'Sintel', 'Sintel', 2010, 'Q1001265', NULL,
                            1700000000, 1700000000, '[]'),
                        (3, 'series', 'Tears of Steel', 'Tears of Steel', 2012, NULL, 6677,
                            1700000000, 1700000000, '[]'),
                        (4, 'book', 'Die Verwandlung', NULL, 1915, 'Q11767', NULL,
                            1700000000, 1700000000, '[\"Franz Kafka\"]');
                     INSERT INTO episode (id, title_id, season, number, name, airdate, tvmaze_id)
                        VALUES (1, 3, 1, 1, 'Pilot', '2012-09-27', 9001);
                     INSERT INTO field_source (title_id, field, source, fetched_at) VALUES
                        (1, 'name', 'wikidata', 1700000000);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, container,
                        duration, streams, scanned_at, title_id, episode_id, match_state, book)
                        VALUES
                        (1, 1, 'Big Buck Bunny/Big Buck Bunny.mkv', 1024, 1700000000,
                            'matroska,webm', 600.0, '{video}', 1700000000, 1, NULL, 'matched', NULL),
                        (2, 1, 'Sintel/Sintel.mkv', 2048, 1700000000,
                            'matroska,webm', 888.0, '{video}', 1700000000, 2, NULL, 'matched', NULL),
                        (3, 2, 'Tears of Steel/S01E01.mkv', 4096, 1700000000,
                            'matroska,webm', 300.0, '{video}', 1700000000, 3, 1, 'matched', NULL),
                        (4, 3, 'Die Verwandlung.epub', 8192, 1700000000,
                            NULL, NULL, '[]', 1700000000, 4, NULL, 'matched', '{book}');
                     INSERT INTO book_progress (profile_id, title_id, format, file_id, locator,
                        chapter, fraction, finished, updated_at) VALUES
                        (1, 4, 'ebook', 4, '{{\"spine\": 0, \"fraction\": 0.25}}', 0, 0.25, 0,
                            1700000000);
                     INSERT INTO book_annotation (profile_id, id, title_id, file_id, kind, locator,
                        quote, note, color, chapter, created_at, updated_at, deleted) VALUES
                        (1, '00000000-0000-4000-8000-000000000001', 4, 4, 'highlight',
                            '{{\"spine\": 0, \"start\": 120, \"end\": 180}}',
                            'Ein Ungetüm', 'Notiz', 'yellow', 0, 1700000000, 1700000000, 0);
                     INSERT INTO file_markers (file_id, size, mtime, version, markers, analysed_at)
                        VALUES (1, 1024, 1700000000, {markers_version},
                            '[{{\"kind\":\"intro\",\"start\":12.0,\"end\":42.0}},{{\"kind\":\"credits\",\"start\":560.0,\"end\":600.0}}]',
                            1700000000);",
                    video = VIDEO_STREAMS,
                    book = BOOK_META,
                    markers_version = crate::markers::VERSION,
                ),
            );
            state
                .with_store(|s| {
                    s.save_progress(1, 1, 60.0, Some(600.0))?;
                    s.set_stars(1, 2, 4.0)?;
                    s.add_to_watchlist(1, 2)?;
                    s.record_manual_view(1, 2, 1700000000)?;
                    // A lasting wish and one made only to watch the film now (#52).
                    s.conn().execute_batch(
                        r#"INSERT INTO command (id, kind, payload, reason, state, account_id,
                                created_at, decided_by, decided_at) VALUES
                            (1, 'wanted', '{"kind":"movie","name":"Harbor Lights","year":2019,"wikidata_id":"Q900001"}',
                                '', 'executed', 1, 1700000000, 1, 1700000000),
                            (2, 'wanted', '{"kind":"movie","name":"Night Train","year":2021,"wikidata_id":"Q900002"}',
                                '', 'executed', 1, 1700000000, 1, 1700000000);
                         INSERT INTO wanted (kind, name, year, wikidata_id, account_id, command_id,
                                watch_now, created_at, updated_at) VALUES
                            ('movie', 'Harbor Lights', 2019, 'Q900001', 1, 1, 0, 1700000000, 1700000000),
                            ('movie', 'Night Train', 2021, 'Q900002', 1, 2, 1, 1700000000, 1700000000);
                         -- A wish that came and waits on Home (D120).
                         INSERT INTO wanted (kind, name, tvmaze_id, account_id, title_id, state,
                                created_at, updated_at) VALUES
                            ('series', 'Tears of Steel', 6677, 1, 3, 'available', 1700000000, 1700000000);"#,
                    )?;
                    Ok::<_, StoreError>(())
                })
                .unwrap()
                .unwrap();
            let app = router(state);
            World { dir, app }
        }
    }

    const VIDEO_STREAMS: &str = r#"[{"index":0,"kind":"video","codec":"h264","width":1920,"height":1080,"frame_rate":24.0,"default":true},
        {"index":1,"kind":"audio","codec":"aac","language":"ger","channels":2,"sample_rate":48000,"default":true}]"#;
    const BOOK_META: &str = r#"{"format":"ebook","title":"Die Verwandlung","authors":["Franz Kafka"],
        "language":"de","chapters":[{"title":"I","href":"text/part0000.html"}],"drm":false,"source":"embedded"}"#;

    fn exec(state: &AppState, sql: &str) {
        state
            .with_store(|s| s.conn().execute_batch(sql))
            .unwrap()
            .unwrap();
    }

    /// Records answers; `GET`s and writes share one path so the files stay comparable.
    struct Recorder<'a> {
        world: &'a World,
        pub out: Vec<Golden>,
    }

    impl<'a> Recorder<'a> {
        fn new(world: &'a World) -> Self {
            Recorder {
                world,
                out: Vec::new(),
            }
        }

        async fn get(&mut self, name: &'static str, route: &'static str, path: &str) {
            self.call(name, "GET", route, path, Value::Null).await;
        }

        async fn call(
            &mut self,
            name: &'static str,
            method: &'static str,
            route: &'static str,
            path: &str,
            body: Value,
        ) {
            let (status, answer) =
                send(&self.world.app, request(method, path, Some(OWNER), body)).await;
            let dir = self.world.dir.path().to_string_lossy().to_string();
            assert!(
                status.is_success(),
                "{name}: {method} {path} answered {status}: {answer}"
            );
            self.out.push(Golden {
                name,
                method,
                route,
                path: path.to_owned(),
                status: status.as_u16(),
                body: normalize(answer, &dir),
            });
        }
    }

    /// The routes the Apple app calls (`apple/Sources/SymmediaKit/MediaService.swift`), in the
    /// order the fixtures are written.
    async fn golden_answers(world: &World) -> Vec<Golden> {
        let mut recorder = Recorder::new(world);
        recorder
            .get("discovery", "/api/v1/discovery", "/api/v1/discovery")
            .await;
        recorder.get("me", "/api/v1/me", "/api/v1/me").await;
        recorder
            .get("profiles", "/api/v1/profiles", "/api/v1/profiles")
            .await;
        recorder
            .get("libraries", "/api/v1/libraries", "/api/v1/libraries")
            .await;
        recorder
            .get("titles", "/api/v1/titles", "/api/v1/titles")
            .await;
        recorder
            .get("titles_search", "/api/v1/titles", "/api/v1/titles?q=Sintel")
            .await;
        recorder
            .get(
                "discover",
                "/api/v1/discover",
                "/api/v1/discover?q=Harbor&kind=movie&sort=newest&year_from=2010&language=en",
            )
            .await;
        // Without a year or language filter the answer has no `left_out_unknown`.
        recorder
            .get(
                "discover_unfiltered",
                "/api/v1/discover",
                "/api/v1/discover?q=Harbor",
            )
            .await;
        recorder
            .get("title_detail", "/api/v1/titles/{key}", "/api/v1/titles/1")
            .await;
        recorder
            .get("continue", "/api/v1/continue", "/api/v1/continue")
            .await;
        recorder
            .get("history", "/api/v1/history", "/api/v1/history")
            .await;
        recorder
            .get("watchlist", "/api/v1/watchlist", "/api/v1/watchlist")
            .await;
        recorder
            .get("tonight", "/api/v1/tonight", "/api/v1/tonight")
            .await;
        recorder
            .get(
                "history_unmatched",
                "/api/v1/history/unmatched",
                "/api/v1/history/unmatched",
            )
            .await;
        recorder
            .get("areas", "/api/v1/areas/{key}", "/api/v1/areas/movies")
            .await;
        recorder
            .get("activity", "/api/v1/activity", "/api/v1/activity")
            .await;
        recorder
            .get("services", "/api/v1/services", "/api/v1/services")
            .await;
        recorder
            .get(
                "foreign_views",
                "/api/v1/foreign-views",
                "/api/v1/foreign-views",
            )
            .await;
        recorder
            .get("requests", "/api/v1/requests", "/api/v1/requests")
            .await;
        recorder
            .get(
                "annotations",
                "/api/v1/titles/{key}/annotations",
                "/api/v1/titles/4/annotations",
            )
            .await;
        recorder
            .get(
                "reading",
                "/api/v1/titles/{key}/reading",
                "/api/v1/titles/4/reading",
            )
            .await;
        recorder
            .call(
                "history_manual",
                "POST",
                "/api/v1/history/manual",
                "/api/v1/history/manual",
                json!({ "title_id": 1 }),
            )
            .await;
        recorder
            .call(
                "stars_put",
                "PUT",
                "/api/v1/titles/{key}/stars",
                "/api/v1/titles/2/stars",
                json!({ "stars": 4.5 }),
            )
            .await;
        recorder
            .call(
                "review_put",
                "PUT",
                "/api/v1/titles/{key}/review",
                "/api/v1/titles/2/review",
                json!({ "note": "Good score.", "aspects": { "sound": 4.5 } }),
            )
            .await;
        recorder
            .call(
                "pair",
                "POST",
                "/api/v1/auth/pair",
                "/api/v1/auth/pair",
                json!({
                    "device_name": "Fixture-Test",
                    "platform": "macos",
                    "name": "Daniel",
                    "password": PASSWORD,
                }),
            )
            .await;
        recorder.out
    }

    fn serialize(value: &Value) -> String {
        serde_json::to_string_pretty(value).unwrap() + "\n"
    }

    fn write(contract: &Value, golden: &[Golden]) {
        std::fs::write(CONTRACT, serialize(contract)).unwrap();
        std::fs::create_dir_all(GOLDEN_DIR).unwrap();
        let mut names: Vec<String> = Vec::new();
        for case in golden {
            std::fs::write(
                format!("{GOLDEN_DIR}/{}.json", case.name),
                serialize(&case.file()),
            )
            .unwrap();
            names.push(format!("{}.json", case.name));
        }
        // Stale fixtures would be decoded by Swift forever.
        for entry in std::fs::read_dir(GOLDEN_DIR).unwrap() {
            let path = entry.unwrap().path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.ends_with(".json") && !names.iter().any(|kept| kept == name) {
                std::fs::remove_file(path).unwrap();
            }
        }
    }

    async fn generate() -> (Value, Vec<Golden>) {
        let world = World::seed();
        let golden = golden_answers(&world).await;
        (document(&golden), golden)
    }

    /// `make update-api-contract` rewrites the contract and the golden answers; without the
    /// switch this test fails as soon as either differs, so every API change lands in the same
    /// commit.
    #[tokio::test]
    async fn api_contract_and_golden_answers_are_current() {
        let (contract, golden) = generate().await;
        if std::env::var_os("UPDATE_API_CONTRACT").is_some() {
            write(&contract, &golden);
            return;
        }

        // Every `/api/v1` route of `access::ROUTES` is in the document as an operation.
        let paths = contract["paths"].as_object().unwrap();
        let mut operations = 0;
        for (method, route, _) in ROUTES
            .iter()
            .filter(|(_, route, _)| route.starts_with("/api/v1/"))
        {
            let operation = paths
                .get(*route)
                .and_then(|item| item.get(method.to_ascii_lowercase()))
                .unwrap_or_else(|| panic!("{method} {route} is missing from the contract"));
            assert_eq!(operation["operationId"], json!(operation_id(method, route)));
            operations += 1;
        }
        assert_eq!(
            operations,
            ROUTES
                .iter()
                .filter(|(_, route, _)| route.starts_with("/api/v1/"))
                .count()
        );

        let committed = std::fs::read_to_string(CONTRACT).unwrap_or_default();
        assert!(
            committed == serialize(&contract),
            "contracts/api-v1.openapi.json is stale; run `make update-api-contract`"
        );
        for case in &golden {
            let path = format!("{GOLDEN_DIR}/{}.json", case.name);
            let committed = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                committed == serialize(&case.file()),
                "{path} is stale; run `make update-api-contract`"
            );
        }
        let mut names: Vec<String> = golden.iter().map(|c| format!("{}.json", c.name)).collect();
        names.sort();
        let mut on_disk: Vec<String> = std::fs::read_dir(GOLDEN_DIR)
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
                    .filter(|name| name.ends_with(".json"))
                    .collect()
            })
            .unwrap_or_default();
        on_disk.sort();
        assert_eq!(
            on_disk, names,
            "golden folder and recorded answers differ; run `make update-api-contract`"
        );
    }

    /// Ids and keys the app sends back must exist in the document as well.
    #[test]
    fn every_operation_id_is_unique_and_paths_have_parameters() {
        let mut ids = std::collections::BTreeSet::new();
        for (method, route, _) in ROUTES
            .iter()
            .filter(|(_, route, _)| route.starts_with("/api/v1/"))
        {
            assert!(
                ids.insert(operation_id(method, route)),
                "duplicate operation id for {method} {route}"
            );
            assert_eq!(
                path_parameters(route).as_array().unwrap().len(),
                route.matches('{').count()
            );
        }
    }
}
