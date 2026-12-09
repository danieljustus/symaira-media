use std::process::Command;

#[test]
fn version_json_matches_handshake() {
    let out = Command::new(env!("CARGO_BIN_EXE_symmedia"))
        .args(["version", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"tool": "symmedia", "version": env!("CARGO_PKG_VERSION"), "schema_version": 1})
    );
}
