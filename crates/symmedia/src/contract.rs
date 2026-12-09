//! Schema contract test for agent tool outputs (R19, R22). Validates real responses against
//! `contracts/agent-tools.schema.json` with a small validator for the subset the contract
//! uses (type, enum, required, properties, items, allOf, local $ref), and scans every key for
//! secret-like names, TMDB data and images.

use serde_json::Value;

const SCHEMA: &str = include_str!("../../../contracts/agent-tools.schema.json");

/// Keys that must never appear in agent output (R22, ADR 0006).
const FORBIDDEN_KEYS: &[&str] = &[
    "password",
    "password_hash",
    "token",
    "token_hash",
    "secret",
    "totp_secret",
    "nonce",
    "ciphertext",
    "tmdb_id",
    "pin_hash",
    // Images and TMDB-sourced text are display only (ADR 0006): the server strips them for agent
    // keys, and no tool output may carry them. `overview` is only ever TMDB text so far.
    "poster",
    "backdrop",
    "logo",
    "overview",
];

fn type_ok(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn validate(root: &Value, schema: &Value, value: &Value, path: &str, errors: &mut Vec<String>) {
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let name = reference.trim_start_matches("#/$defs/");
        validate(root, &root["$defs"][name], value, path, errors);
    }
    for part in schema
        .get("allOf")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        validate(root, part, value, path, errors);
    }
    if let Some(types) = schema.get("type") {
        let ok = match types {
            Value::String(t) => type_ok(t, value),
            Value::Array(ts) => ts
                .iter()
                .filter_map(Value::as_str)
                .any(|t| type_ok(t, value)),
            _ => true,
        };
        if !ok {
            errors.push(format!("{path}: expected {types}, got {value}"));
            return;
        }
    }
    if let Some(options) = schema.get("enum").and_then(Value::as_array)
        && !options.contains(value)
    {
        errors.push(format!("{path}: {value} not in {options:?}"));
    }
    if let Some(object) = value.as_object() {
        for key in schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !object.contains_key(key) {
                errors.push(format!("{path}: missing {key}"));
            }
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (key, sub) in properties {
                if let Some(v) = object.get(key) {
                    validate(root, sub, v, &format!("{path}.{key}"), errors);
                }
            }
        }
    }
    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (i, v) in array.iter().enumerate() {
            validate(root, items, v, &format!("{path}[{i}]"), errors);
        }
    }
}

fn forbidden_keys(value: &Value, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if FORBIDDEN_KEYS.contains(&k.as_str()) {
                    found.push(format!("{path}.{k}"));
                }
                forbidden_keys(v, &format!("{path}.{k}"), found);
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                forbidden_keys(v, &format!("{path}[{i}]"), found);
            }
        }
        Value::String(s) if s.contains("themoviedb.org") || s.contains("tmdb.org") => {
            found.push(path.to_owned());
        }
        _ => {}
    }
}

/// Panics with every violation if `value` does not satisfy the contract of `tool`.
pub fn assert_tool_output(tool: &str, value: &Value) {
    let root: Value = serde_json::from_str(SCHEMA).expect("contract is valid JSON");
    let schema = &root["$defs"][tool];
    assert!(schema.is_object(), "no contract for tool {tool}");
    let mut errors = Vec::new();
    validate(&root, schema, value, tool, &mut errors);
    forbidden_keys(value, tool, &mut errors);
    assert!(
        errors.is_empty(),
        "{tool} breaks its contract:\n{}",
        errors.join("\n")
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_tool_has_a_contract_and_the_validator_catches_breaks() {
        let root: Value = serde_json::from_str(SCHEMA).unwrap();
        for tool in crate::tools::TOOLS {
            assert!(root["$defs"][tool.name].is_object(), "{}", tool.name);
        }
        let good = json!({"schema_version": 1, "titles": [
            {"id": 1, "kind": "movie", "name": "A", "original_name": null, "year": 2001, "file_count": 1}
        ]});
        assert_tool_output("library_search", &good);
        for bad in [
            json!({"schema_version": 2, "titles": []}),
            json!({"schema_version": 1}),
            json!({"schema_version": 1, "titles": [{"id": "1", "kind": "movie", "name": "A",
                "original_name": null, "year": null, "file_count": 1}]}),
            json!({"schema_version": 1, "titles": [], "password_hash": "x"}),
        ] {
            let result = std::panic::catch_unwind(|| assert_tool_output("library_search", &bad));
            assert!(result.is_err(), "accepted {bad}");
        }
    }
}
