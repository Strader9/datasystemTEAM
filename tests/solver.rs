mod common;
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(model: &Value, states: usize, bytes: usize, steps: usize) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .arg("--solve-model")
        .current_dir(dir.path())
        .env("TEMP", dir.path())
        .env("TMP", dir.path())
        .env("TMPDIR", dir.path())
        .env("DATASYSTEM_SOLVER_STATES", states.to_string())
        .env("DATASYSTEM_SOLVER_STEPS", steps.to_string())
        .env("DATASYSTEM_SOLVER_SPILL_BYTES", bytes.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(model.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    out
}
fn ok(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn standalone_model_and_budgets() {
    let m: Value = serde_json::from_str(include_str!("../scale/model.json")).unwrap();
    let a = ok(run(&m, 100000, 1 << 24, 10000));
    let b = ok(run(&m, 1, 1 << 24, 10000));
    assert_eq!(a["edits"], b["edits"]);
    assert_eq!(a["movement"], b["movement"]);
    assert_eq!(a["spill_bytes"], 0);
    assert!(b["spill_bytes"].as_u64().unwrap() > 0);
    for (bytes, steps, why) in [(1, 10000, "spill budget"), (1 << 24, 1, "search budget")] {
        let failed = run(&m, 1, bytes, steps);
        assert!(!failed.status.success());
        assert!(String::from_utf8_lossy(&failed.stderr).contains(why));
    }
    let parity = json!({"goal":"exact","target":[3],"variables":[[{"delta":1,"effects":[2]}],[{"delta":1,"effects":[4]}]]});
    let out = run(&parity, 1, 1, 1);
    assert!(String::from_utf8_lossy(&out.stderr).contains("no feasible"));
    let rank = json!({"goal":"rank","rank":2,"target":[2,5,7],"variables":[[{"delta":1,"effects":[3,3,3]}],[{"delta":2,"effects":[2,2,2]}]]});
    assert_eq!(ok(run(&rank, 1, 1 << 20, 500))["movement"], 3);
    let mut at_least = rank;
    at_least["goal"] = json!("at_least");
    at_least["rank"] = Value::Null;
    at_least["target"] = json!([1, 4, 5]);
    assert_eq!(ok(run(&at_least, 1, 1 << 20, 500))["movement"], 3);
}
#[test]
fn sql_spill_and_memory_match() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    common::query(&db,"CREATE TABLE t(id INT PRIMARY KEY,v INT);INSERT INTO t VALUES (1,0),(2,0),(3,0),(4,0),(5,0),(6,0);
    CREATE TABLE g(id INT PRIMARY KEY,name TEXT);INSERT INTO g VALUES(1,'A'),(2,'A'),(3,'A'),(4,'A'),(5,'A'),(6,'A');",true);
    let query = |s: &str| {
        let script = tmp.path().join("q.sql");
        std::fs::write(&script, s).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .env("DATASYSTEM_SOLVER_STATES", "2")
            .arg(&db)
            .arg(script)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    for sql in [
        "SELECT SOLVE_REJOIN(g.name,t.v,0,4,'A',19) FROM t JOIN g ON t.id=g.id WHERE t.v>0;",
        "SELECT SOLVE_THRESHOLDS(g.name,t.v,1,0,4,'A',19) FROM t JOIN g ON t.id=g.id;",
    ] {
        assert_eq!(query(sql), common::query(&db, sql, true));
        let plan = query(&format!("EXPLAIN ANALYZE {sql}"));
        assert!(
            plan.contains("solver_spill_bytes=") && !plan.contains("solver_spill_bytes=0"),
            "{plan}"
        );
    }
}
