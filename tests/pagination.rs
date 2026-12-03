use std::process::Command;

#[test]
fn pagination_applies_to_filtered_sorted_and_grouped_results() {
    let db = tempfile::tempdir().unwrap();
    let script = db.path().join("query.sql");
    let run = |sql: &str| {
        std::fs::write(&script, sql).unwrap();
        Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .arg(db.path())
            .arg(&script)
            .output()
            .unwrap()
    };
    let query = |sql: &str| {
        let output = run(sql);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    query(
        "CREATE TABLE t (id INT, score INT); INSERT INTO t VALUES (4,3),(2,7),(5,3),(1,7),(3,1); CREATE INDEX by_id ON t(id);",
    );
    assert_eq!(
        query("SELECT id FROM t WHERE score = 3 OFFSET 1;"),
        "id\n5\n"
    );
    assert_eq!(
        query(
            "SELECT id, score FROM t WHERE id IN (1,2,3,4,5) ORDER BY score DESC, id LIMIT 2 OFFSET 1;"
        ),
        "id\tscore\n2\t7\n4\t3\n"
    );
    assert_eq!(
        query(
            "SELECT score, COUNT(*) AS n FROM t GROUP BY score ORDER BY n DESC, score LIMIT 1 OFFSET 1;"
        ),
        "score\tn\n7\t2\n"
    );
    assert_eq!(
        query("SELECT id FROM t ORDER BY id LIMIT 0 OFFSET 2;"),
        "id\n"
    );
    assert_eq!(query("SELECT id FROM t LIMIT 3 OFFSET 20;"), "id\n");
    assert_eq!(
        query("SELECT id FROM t ORDER BY id LIMIT 2 OFFSET 0;"),
        "id\n1\n2\n"
    );
    assert!(
        query("EXPLAIN ANALYZE SELECT id FROM t ORDER BY id LIMIT 3 OFFSET 4;")
            .contains("Top N rows_in=5 rows_out=1 offset=4")
    );
    assert!(!run("SELECT id FROM t OFFSET -1;").status.success());
}
