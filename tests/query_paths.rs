use std::{fs, process::Command};

#[test]
fn indexed_predicates_pagination_and_mutations_agree() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let file = dir.path().join("input.sql");
    let run = |sql: &str, indexed: bool| {
        fs::write(&file, sql).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_datasystem_team"));
        if !indexed {
            cmd.arg("--no-index");
        }
        let output = cmd.arg(&db).arg(&file).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let values = (1..=10000)
        .map(|id| format!("({},{id})", id % 7))
        .collect::<Vec<_>>()
        .join(",");
    run(
        &format!(
            "CREATE TABLE t (id INT, v INT); INSERT INTO t(v,id) VALUES {values}; CREATE INDEX ix ON t(id);"
        ),
        true,
    );
    for condition in [
        "id=3 OR id=9000",
        "id BETWEEN 3 AND 9 OR id BETWEEN 7 AND 12",
        "id NOT BETWEEN 3 AND 9999",
        "id = 1 OR v = 5",
        "id NOT BETWEEN 10 AND 1",
    ] {
        let sql = format!("SELECT COUNT(*), SUM(id) FROM t WHERE {condition};");
        assert_eq!(run(&sql, true), run(&sql, false));
    }
    assert!(
        run(
            "EXPLAIN ANALYZE SELECT id FROM t WHERE id=3 OR id=9000;",
            true
        )
        .contains("data_pages=0")
    );
    assert!(
        run("EXPLAIN ANALYZE SELECT id FROM t LIMIT 2 OFFSET 3;", true)
            .contains("data_pages=1 index_pages=0 index_probes=0 decoded_rows=5")
    );
    assert!(run("EXPLAIN ANALYZE SELECT id FROM t LIMIT 0;", true).contains("data_pages=0"));
    assert_eq!(run("UPDATE t SET v=v;", true), "UPDATE 10000\n");
    let generation = fs::read_to_string(db.join("current-generation")).unwrap();
    let files = fs::read_dir(db.join(generation))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert!(!files.iter().any(|name| name.contains(".deleted-")));
    assert_eq!(
        files.iter().filter(|name| name.contains(".rows-")).count(),
        1
    );
    run(
        "BEGIN; DELETE FROM t WHERE id BETWEEN 1 AND 3; ROLLBACK;",
        true,
    );
    run("DELETE FROM t WHERE id=1 OR id=3;", true);
    assert_eq!(
        run("SELECT id FROM t LIMIT 2 OFFSET 1;", true),
        "id\n4\n5\n"
    );
}
