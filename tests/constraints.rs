mod common;
use common::{execute, query};

#[test]
fn enforce_keys_for_batches_updates_deletes_and_savepoints() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let run = |sql| query(&db, sql, true);
    run(
        "CREATE TABLE p(id INT PRIMARY KEY, code TEXT NOT NULL UNIQUE); CREATE TABLE c(pid INT REFERENCES p(id), seq INT, PRIMARY KEY(pid,seq)); INSERT INTO p VALUES(1,'X'),(2,'Y'); INSERT INTO c VALUES(1,1),(1,2);",
    );
    for (sql, code) in [
        ("INSERT INTO p VALUES (3,'Z'),(4,'Z');", "23505"),
        ("UPDATE p SET id=2 WHERE id=1;", "23505"),
        ("DELETE FROM p WHERE id=1;", "23503"),
        ("UPDATE p SET id=3 WHERE id=1;", "23503"),
        ("INSERT INTO c VALUES(3,5);", "23503"),
        ("INSERT INTO c VALUES(1,2);", "23505"),
        (
            "BEGIN; DELETE FROM c; INSERT INTO p VALUES(1,'Z'); COMMIT;",
            "23505",
        ),
    ] {
        let result = execute(&db, sql, true);
        assert!(!result.status.success(), "{sql}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(code),
            "{result:?}"
        );
    }
    assert_eq!(
        run("SELECT COUNT(*) AS n FROM p; SELECT COUNT(*) AS n FROM c;"),
        "n\n2\nn\n2\n"
    );
    run("BEGIN; DELETE FROM c; DELETE FROM p; COMMIT;");
    run(
        "CREATE TABLE a(i INT, j TEXT, UNIQUE(i,j)); CREATE TABLE b(x INT,y TEXT, FOREIGN KEY(x,y) REFERENCES a(i,j)); INSERT INTO a VALUES (1,'z'); INSERT INTO b VALUES(1,'z');",
    );
    assert!(
        !execute(&db, "INSERT INTO b VALUES(1,'n');", true)
            .status
            .success()
    );
    assert!(
        !execute(&db, "CREATE TABLE bad(x INT REFERENCES a(i));", true)
            .status
            .success()
    );
}
