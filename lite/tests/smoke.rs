use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
fn run(db: &Path, sql: &str) -> Output {
    let file = db.join("test.sql");
    fs::write(&file, sql).unwrap();
    Command::new(env!("CARGO_BIN_EXE_datasystem_lite"))
        .arg(db)
        .arg(file)
        .output()
        .unwrap()
}
fn good(db: &Path, sql: &str) -> String {
    let out = run(db, sql);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn demo_persists_and_prunes() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path();
    let out = good(db, include_str!("../demo.sql"));
    assert!(out.contains("Alice\t2\t50\nBob\t1\t40"));
    let result = run(db, "SELECT id FROM orders WHERE id IN (103,2407);");
    assert_eq!(result.stdout, b"id\n103\n2407\n");
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("pages 2/3")
    );
    assert_eq!(good(db, "SELECT COUNT(*) FROM orders;"), "COUNT(*)\n6\n");
}

#[test]
fn invalid_insert_preserves_previous_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path();
    good(
        db,
        "CREATE TABLE t(id INT,s TEXT); INSERT INTO t VALUES(-1,'苹果');",
    );
    for bad in [
        "INSERT INTO t VALUES (2,'ok'),(3,42);",
        "SELECT * FROM t LIMIT 1;",
        "SELECT id FROM t JOIN t x ON t.id=x.id;",
        "SELECT unknown FROM t;",
    ] {
        assert!(!run(db, bad).status.success());
    }
    assert!(
        !run(
            db,
            &format!("INSERT INTO t VALUES(2,'{}');", "A".repeat(5000))
        )
        .status
        .success()
    );
    assert_eq!(good(db, "SELECT * FROM t;"), "id\ts\n-1\t苹果\n");
}

#[test]
fn duplicate_keys_and_checksum() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path();
    good(
        db,
        "CREATE TABLE t(k INT); INSERT INTO t VALUES(1),(1),(2);",
    );
    assert_eq!(
        good(db, "SELECT COUNT(*) AS n FROM t a JOIN t b ON b.k=a.k;"),
        "n\n5\n"
    );
    let file = db.join("lite-74.tbl");
    let mut data = fs::read(&file).unwrap();
    data[9] ^= 1;
    fs::write(file, data).unwrap();
    let out = run(db, "SELECT * FROM t;");
    assert!(!out.status.success());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("checksum mismatch")
    );
}
