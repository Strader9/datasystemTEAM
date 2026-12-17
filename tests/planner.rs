mod common;
use common::query;

#[test]
fn statistics_prefer_selective_index_and_expire_after_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let run = |sql: &str| query(&db, sql, true);
    let values = (1..=12000)
        .map(|v| format!("(1,{v})"))
        .collect::<Vec<_>>()
        .join(",");
    run(&format!(
        "BEGIN; CREATE TABLE t(region INT,id INT); INSERT INTO t VALUES {values}; CREATE INDEX r ON t(region); CREATE INDEX i ON t(id); ANALYZE TABLE t; COMMIT;"
    ));
    let stmt = "SELECT id FROM t WHERE region=1 AND id=9000;";
    let explain = format!("EXPLAIN ANALYZE {stmt}");
    let plan = run(&explain);
    assert!(
        plan.contains("candidate_column=2 estimated_rows="),
        "{plan}"
    );
    assert!(plan.contains("B+ Tree Scan"), "{plan}");
    assert_eq!(run(stmt), "id\n9000\n");
    assert_eq!(run(stmt), query(&db, stmt, false));
    run("BEGIN; DELETE FROM t WHERE id=9000; ROLLBACK;");
    assert!(run(&explain).contains("candidate_column=2"));
    run("DELETE FROM t WHERE id=9000;");
    assert!(!run(&explain).contains("estimated_rows="));
    assert_eq!(run(stmt), "id\n");
}
