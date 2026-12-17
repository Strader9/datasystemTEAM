mod common;
use std::{
    path::Path,
    process::{Command, Output},
};

fn simulate(db: &Path, sql: &str) -> Output {
    let script = db.with_extension("preview.sql");
    std::fs::write(&script, sql).unwrap();
    Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .arg("--simulate")
        .arg(db)
        .arg(script)
        .output()
        .unwrap()
}
const SETUP: &str = "CREATE TABLE t(g TEXT, id INT, v INT, PRIMARY KEY(g,id)); INSERT INTO t VALUES('A',3,40),('A',1,30),('A',2,40),('B',2,20),('B',1,10),('B',3,0);";
#[test]
fn trace_plan_and_rehearse_without_publication() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |sql: &str| common::query(&db, sql, true);
    q(SETUP);
    let trace = "SELECT TRACE_SUM(g,v,'A') FROM t;";
    let before = q(trace);
    assert_eq!(
        before,
        "position\tgroup_key\tamount\trunning_sum\ttotal\twithout_row\tkey_g\tkey_id\n1\tA\t40\t40\t110\t70\tA\t2\n2\tA\t40\t80\t110\t70\tA\t3\n3\tA\t30\t110\t110\t80\tA\t1\n"
    );
    let plan = q("SELECT SOLVE_LEAD(g,v,'B',30) FROM t;");
    assert!(plan.ends_with("1\tB\t10\t30\t40\t60\t111\tB\t1\n2\tB\t20\t30\t50\t90\t111\tB\t2\n3\tB\t0\t21\t21\t111\t111\tB\t3\n"),"{plan}");
    let mut batch = String::from("SAVEPOINT base;");
    for row in plan.lines().skip(1) {
        let c = row.split('\t').collect::<Vec<_>>();
        batch += &format!("UPDATE t SET v={} WHERE g='B' AND id={};", c[4], c[8]);
    }
    batch += "SELECT RANK_TARGETS(g,v) FROM t; ROLLBACK TO base; SELECT RANK_TARGETS(g,v) FROM t; RELEASE SAVEPOINT base;";
    let generation = || std::fs::read(db.join("current-generation")).unwrap();
    let old = generation();
    let out = simulate(&db, &batch);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("B\t111\t1\t0\t0\tNULL"), "{text}");
    assert!(text.contains("B\t30\t2\t80\t81\tNULL"));
    assert!(text.ends_with("SIMULATION ROLLBACK\n"));
    assert_eq!(old, generation());
    assert_eq!(before, q(trace));
    assert_eq!(plan, q("SELECT SOLVE_SUM(g,v,'B',111,30) FROM t;"));
}
#[test]
fn failed_and_forbidden_batches_do_not_publish() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    common::query(&db, SETUP, true);
    let snapshot = || common::query(&db, "SELECT * FROM t ORDER BY g,id;", true);
    let before = snapshot();
    for sql in [
        "DELETE FROM t; COMMIT;",
        "DELETE FROM t; ROLLBACK; INSERT INTO t VALUES('C',9,5);",
        "BEGIN; DELETE FROM t;",
        "DELETE FROM t; CREATE TABLE x(i INT);",
    ] {
        let result = simulate(&db, sql);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty(), "{result:?}");
        assert_eq!(snapshot(), before);
    }
    let result = simulate(
        &db,
        "DELETE FROM t WHERE g='B'; INSERT INTO t VALUES('A',1,9);",
    );
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("23505"),
        "{result:?}"
    );
    assert_eq!(snapshot(), before);
    let result = simulate(
        &db,
        "DELETE FROM t; INSERT INTO t VALUES('X',1,5); SELECT SUM(v) FROM t;",
    );
    assert!(result.status.success(), "{result:?}");
    assert_eq!(snapshot(), before);
}

#[test]
fn exact_decreases_infeasibility_filters_and_bounds() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |sql: &str| common::query(&db, sql, true);
    q(SETUP);
    let out = q("SELECT SOLVE_SUM(g,v,'A',15,40) FROM t WHERE id<>3;");
    assert!(
        out.ends_with("1\tA\t40\t-40\t0\t30\t15\tA\t2\n2\tA\t30\t-15\t15\t15\t15\tA\t1\n"),
        "{out}"
    );
    assert_eq!(
        q("SELECT SOLVE_SUM(g,v,'B',30,1) FROM t;").lines().count(),
        1
    );
    assert_eq!(q("SELECT SOLVE_LEAD(g,v,'A',1) FROM t;").lines().count(), 1);
    for expr in [
        "SOLVE_SUM(g,v,'B',0,10)",
        "SOLVE_SUM(g,v,'C',1,10)",
        "SOLVE_LEAD(g,v,'B',26)",
        "SOLVE_SUM(g,v,'B',-1,10)",
        "SOLVE_LEAD(g,v,'B',0)",
        "SOLVE_SUM(g,id,'A',8,1)",
        "TRACE_SUM(g,v,2)",
    ] {
        let out = common::execute(&db, &format!("SELECT {expr} FROM t;"), true);
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "{expr} {out:?}"
        );
    }
    q("INSERT INTO t VALUES('X',1,9223372036854775807);");
    assert!(
        !common::execute(&db, "SELECT SOLVE_LEAD(g,v,'A',1) FROM t;", true)
            .status
            .success()
    );
    assert!(
        q("SELECT SOLVE_SUM(g,v,'X',0,9223372036854775807) FROM t;")
            .contains("-9223372036854775807")
    );
}

#[test]
fn selective_trace_and_solve_use_index_and_respect_no_index() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |sql: &str| common::query(&db, sql, true);
    let values = (1..=2000)
        .map(|i| format!("({i},{},2)", i % 500))
        .collect::<Vec<_>>()
        .join(",");
    q(&format!(
        "CREATE TABLE t(id INT PRIMARY KEY,g INT,v INT); INSERT INTO t VALUES {values}; CREATE INDEX ig ON t(g); ANALYZE TABLE t;"
    ));
    for expr in [
        "TRACE_SUM(g,v,11)",
        "SOLVE_SUM(g,v,11,4,1)",
        "SOLVE_LEAD(g,v,11,3)",
    ] {
        let sql = format!("SELECT {expr} FROM t WHERE g BETWEEN 1 AND 200;");
        let plan = format!("EXPLAIN ANALYZE {sql}");
        assert_eq!(q(&sql), common::query(&db, &sql, false));
        let fast = q(&plan);
        assert!(fast.contains("B+ Tree"), "{fast}");
        assert!(!common::query(&db, &plan, false).contains("B+ Tree"));
        if expr.starts_with("TRACE") {
            assert_eq!(fast.matches("data_pages=").count(), 1);
        }
    }
}
