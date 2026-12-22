mod common;
#[test]
fn threshold_migration() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    common::query(&db, include_str!("../scale/thresholds.sql"), true);
    let script = root.path().join("move.sql");
    std::fs::write(&script, include_str!("../scale/threshold-preview.sql")).unwrap();
    for limit in ["1", "1000"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .env("DATASYSTEM_GROUP_MAX_ACTIVE", limit)
            .arg("--simulate")
            .arg(&db)
            .arg(&script)
            .output()
            .unwrap();
        let s = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success(),
            "{s} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            s.contains("A\t19\t0\t19\t2\t0\t0\nB\t11\t1\t12\t2\t1\t1\nC\t11\t-11\t0\t1\t0\t1"),
            "{s}"
        );
        assert_eq!(s.matches("ASSERT OK").count(), 4);
    }
}
