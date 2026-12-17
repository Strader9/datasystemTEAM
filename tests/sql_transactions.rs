mod common;
use common::{execute, query};

#[test]
fn grouped_filters_distinct_sorting_and_hidden_keys() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let run = |sql| query(&db, sql, true);
    run(
        "CREATE TABLE t(id INT, k TEXT, price INT); INSERT INTO t VALUES (4,'b',30),(2,'a',20),(3,'a',20),(1,'c',10),(5,'b',30); CREATE INDEX ix ON t(id);",
    );
    assert_eq!(run("SELECT k FROM t ORDER BY id;"), "k\nc\na\na\nb\nb\n");
    assert_eq!(
        run("SELECT DISTINCT price FROM t ORDER BY price DESC OFFSET 1;"),
        "price\n20\n10\n"
    );
    assert_eq!(
        run("SELECT DISTINCT k FROM t LIMIT 2 OFFSET 1;"),
        "k\na\nc\n"
    );
    assert_eq!(
        run(
            "SELECT k,COUNT(id) AS n,SUM(price*2) AS total FROM t GROUP BY k HAVING COUNT(*)>=2 AND total>=80 ORDER BY MAX(price) DESC;"
        ),
        "k\tn\ttotal\nb\t2\t120\na\t2\t80\n"
    );
    assert_eq!(
        run("SELECT COUNT(*) AS n FROM t HAVING SUM(price)>500;"),
        "n\n"
    );
    assert_eq!(
        run("SELECT MIN(k) AS lo, MAX(id) AS hi FROM t WHERE id>100;"),
        "lo\thi\nNULL\tNULL\n"
    );
    assert_eq!(
        run("SELECT x.* FROM t x WHERE id IN (1,2) ORDER BY id DESC LIMIT 1;"),
        "id\tk\tprice\n2\ta\t20\n"
    );
    assert_eq!(run("SELECT k FROM t WHERE id+2=6;"), "k\nb\n");
    for sql in [
        "SELECT DISTINCT k FROM t ORDER BY price;",
        "SELECT k, SUM(price) FROM t;",
        "SELECT id FROM t GROUP BY id HAVING price>0;",
        "SELECT id FROM t ORDER BY price,2;",
    ] {
        assert!(!execute(&db, sql, true).status.success(), "{sql}");
    }
}

#[test]
fn savepoints_cover_indexes_ddl_compaction_and_arithmetic_errors() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let run = |sql| query(&db, sql, true);
    run(
        "CREATE TABLE t(id INT,v INT); INSERT INTO t VALUES (1,8),(2,12); CREATE INDEX ix ON t(id);",
    );
    run(
        "BEGIN ISOLATION LEVEL SERIALIZABLE; UPDATE t SET v=v+2; SAVEPOINT s; UPDATE t SET id=id+10; SAVEPOINT s; DELETE FROM t; ROLLBACK TO s; RELEASE SAVEPOINT s; OPTIMIZE TABLE t; ROLLBACK TO s; CREATE TABLE draft(id INT); ROLLBACK TO s; RELEASE SAVEPOINT s; COMMIT;",
    );
    assert_eq!(
        run("SELECT * FROM t WHERE id IN (1,2,11,12) ORDER BY id;"),
        "id\tv\n1\t10\n2\t14\n"
    );
    run("CREATE TABLE draft(id INT);");
    for sql in [
        "BEGIN READ ONLY; DELETE FROM t; COMMIT;",
        "BEGIN; DELETE FROM t WHERE id=2; UPDATE t SET v=v/0; COMMIT;",
        "UPDATE t SET v=v+9223372036854775807;",
        "BEGIN; DELETE FROM t; ROLLBACK TO missing; COMMIT;",
    ] {
        assert!(!execute(&db, sql, true).status.success(), "{sql}");
        assert_eq!(run("SELECT * FROM t ORDER BY id;"), "id\tv\n1\t10\n2\t14\n");
    }
    let pointer = || std::fs::read(db.join("current-generation")).unwrap();
    let before = pointer();
    run("BEGIN READ ONLY; SELECT * FROM t; COMMIT;");
    assert_eq!(before, pointer());
}

#[test]
fn unicode_like_and_empty_aggregates() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let run = |sql| query(&db, sql, true);
    run(
        "CREATE TABLE names(s TEXT); INSERT INTO names VALUES ('订单1'),('订单2'),('订_3'),('abc');",
    );
    assert_eq!(
        run("SELECT s FROM names WHERE s LIKE '订_1';"),
        "s\n订单1\n"
    );
    assert_eq!(
        run("SELECT s FROM names WHERE s LIKE '%!_%' ESCAPE '!';"),
        "s\n订_3\n"
    );
    assert_eq!(
        run("SELECT COUNT(*) AS n FROM names WHERE s NOT LIKE '订%';"),
        "n\n1\n"
    );
    assert_eq!(
        run("SELECT COUNT(*) AS n FROM names WHERE s='x' HAVING MIN(s) IS NULL;"),
        "n\n0\n"
    );
}

#[test]
fn spilled_aggregates_and_sort_agree_with_memory_path() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let values = (0..157)
        .map(|x| format!("({},{},'v{}')", x % 11, 156 - x, x % 37))
        .collect::<Vec<_>>()
        .join(",");
    query(
        &db,
        &format!("CREATE TABLE t(k INT,v INT,s TEXT); INSERT INTO t VALUES {values};"),
        true,
    );
    let path = dir.path().join("spill.sql");
    for sql in [
        "SELECT k,MIN(s),MAX(v),SUM(v) AS total FROM t GROUP BY k HAVING MIN(v)<10 ORDER BY total DESC OFFSET 2;",
        "SELECT v FROM t ORDER BY k DESC,s LIMIT 30 OFFSET 14;",
        "SELECT DISTINCT s FROM t ORDER BY s;",
    ] {
        std::fs::write(&path, sql).unwrap();
        let r = std::process::Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .env("DATASYSTEM_SORT_MAX_ROWS", "3")
            .env("DATASYSTEM_GROUP_MAX_ACTIVE", "2")
            .arg(&db)
            .arg(&path)
            .output()
            .unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        assert_eq!(String::from_utf8(r.stdout).unwrap(), query(&db, sql, true));
    }
}

#[test]
fn competing_autocommits_do_not_lose_or_repeat_increments() {
    use std::process::{Command, Stdio};
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    common::query(
        &db,
        "CREATE TABLE t(id INT PRIMARY KEY,v INT); INSERT INTO t VALUES(1,0);",
        true,
    );
    let script = tmp.path().join("increment.sql");
    std::fs::write(&script, "UPDATE t SET v=v+1 WHERE id=1;\n".repeat(3)).unwrap();
    let workers = (0..6)
        .map(|_| {
            Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
                .arg(&db)
                .arg(&script)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect::<Vec<_>>();
    for worker in workers {
        let out = worker.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "UPDATE 1\n".repeat(3)
        );
    }
    assert_eq!(common::query(&db, "SELECT v FROM t;", true), "v\n18\n");
}
