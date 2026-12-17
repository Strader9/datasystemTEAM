mod common;
use common::{execute, query};
#[test]
fn redo_survives_interruption_before_and_after_pointer_switch() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let run = |sql| query(&db, sql, true);
    run("CREATE TABLE t(id INT); CREATE INDEX i ON t(id);");
    let script = root.path().join("fail.sql");
    for (phase, id, count) in [
        ("before_publish", 1, 0),
        ("after_wal", 2, 1),
        ("after_publish", 3, 2),
    ] {
        std::fs::write(&script, format!("INSERT INTO t VALUES ({id});")).unwrap();
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .arg(&db)
            .arg(&script)
            .env("DATASYSTEM_TEST_FAILPOINT", phase)
            .output()
            .unwrap();
        assert_eq!(process.status.code(), Some(86));
        assert_eq!(
            run("SELECT COUNT(*) AS n FROM t WHERE id BETWEEN 1 AND 3;"),
            format!("n\n{count}\n")
        );
    }
    std::fs::remove_file(db.join("current-generation")).unwrap();
    assert_eq!(run("SELECT id FROM t ORDER BY id;"), "id\n2\n3\n");
    assert!(db.join("current-generation").is_file());
    std::fs::write(db.join("commit.wal"), "DSW1 .generation-bad 00000000").unwrap();
    assert!(!execute(&db, "SELECT id FROM t;", true).status.success());
}
