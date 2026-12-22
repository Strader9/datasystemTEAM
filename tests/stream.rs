use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Output},
};
fn ok(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn shared_rank_restart_and_workspace_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = tmp.path().join("input");
    let dir = tmp.path().join("runs");
    let data = r#"{"exact":[3],"shared_first":true,"minimum":[1],"gaps":[1,9],"rank":2}
[{"delta":-3,"effects":[1,1,0,0]}]
[{"delta":4,"effects":[1,0,1,0]}]
[{"delta":1,"effects":[1,0,0,0]}]"#;
    let solve = |budget: &str| {
        Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .arg("--solve-stream")
            .arg(&spec)
            .arg(&dir)
            .env("DATASYSTEM_SOLVER_STEPS", budget)
            .env("DATASYSTEM_SOLVER_STATES", "1")
            .output()
            .unwrap()
    };
    fs::write(&spec, data).unwrap();
    let stop = solve("2");
    assert!(!stop.status.success());
    assert!(String::from_utf8_lossy(&stop.stderr).contains("budget"));
    let a = ok(solve("100"));
    assert_eq!(a["components"], 3);
    assert_eq!(a["edits"], json!([[0, -3], [1, 4], [2, 1]]));
    assert_eq!(a["movement"], 8);
    assert!(a["resumed_layers"].as_u64().unwrap() > 0);
    let b = ok(solve("100"));
    assert_eq!(b["steps"], 0);
    assert_eq!(a["edits"], b["edits"]);
    fs::write(&spec, data.replace("-3", "-5")).unwrap();
    assert!(String::from_utf8_lossy(&solve("100").stderr).contains("model changed"));
    fs::write(&spec, data).unwrap();
    let file = dir.join("stream-v1-0.state");
    let mut bytes = fs::read(&file).unwrap();
    bytes[0] ^= 1;
    fs::write(file, bytes).unwrap();
    assert!(String::from_utf8_lossy(&solve("100").stderr).contains("checksum mismatch"));
    fs::remove_file(dir.join("stream-v1.model")).unwrap();
    assert!(String::from_utf8_lossy(&solve("100").stderr).contains("missing checkpoint model"));
}
#[test]
fn joined_threshold_caps_and_invalid_facts() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = tmp.path().join("spec");
    let facts = tmp.path().join("facts");
    let dir = tmp.path().join("state");
    fs::write(
        &spec,
        r#"{"minimum":[5],"gaps":[1],"rank":1,"links":[0],"profiles":[[2,1]]}"#,
    )
    .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .arg("--solve-stream")
            .arg(&spec)
            .arg(&dir)
            .arg(&facts)
            .output()
            .unwrap()
    };
    let bytes = [0u32, 4, 0, 2, 0, 3, 0, 1]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    fs::write(&facts, &bytes).unwrap();
    let a = ok(run());
    assert_eq!(a["variables"], 3);
    assert_eq!(a["edits"], json!([[1, 2], [2, 3], [3, 1]]));
    fs::write(&facts, &bytes[1..]).unwrap();
    assert!(String::from_utf8_lossy(&run().stderr).contains("truncated"));
    fs::write(&facts, [1; 8]).unwrap();
    assert!(String::from_utf8_lossy(&run().stderr).contains("missing join key"));
}
