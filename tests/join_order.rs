mod common;

use common::query;
use std::process::Command;

#[test]
fn join_order_avoids_fanout_and_preserves_sql_column_positions() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let run = |sql: &str| query(&db, sql, true);
    let vals = (1..=40)
        .map(|id| format!("(1,{id})"))
        .collect::<Vec<_>>()
        .join(",");
    run(&format!(
        "BEGIN; CREATE TABLE a(k INT, v INT); CREATE TABLE b(k INT, v INT); CREATE TABLE c(id INT); INSERT INTO a VALUES {vals}; INSERT INTO b VALUES {vals}; INSERT INTO c VALUES (3); ANALYZE TABLE a; ANALYZE TABLE b; ANALYZE TABLE c; COMMIT;"
    ));
    let sql = "SELECT * FROM a x JOIN b y ON y.k=x.k JOIN c z ON y.v=z.id ORDER BY x.v;";
    let plan = run(&format!("EXPLAIN ANALYZE {sql}"));
    assert!(
        plan.contains("method=dp")
            && !plan.contains("order=x -> y")
            && !plan.contains("order=y -> x"),
        "{plan}"
    );
    assert!(
        plan.contains("rows_out=1 ") || plan.contains("rows_out=1\n"),
        "{plan}"
    );
    let rows = run(sql);
    assert!(
        rows.starts_with("k\tv\tk\tv\tid\n1\t1\t1\t3\t3\n"),
        "{rows}"
    );
    for stmt in [
        sql,
        "SELECT x.v, y.v, z.id FROM a x JOIN b y ON x.k=y.k JOIN c z ON z.id=y.v WHERE x.v IN (1,3,27) AND y.v<=5 ORDER BY x.v;",
        "SELECT x.v, COUNT(*) AS n, SUM(y.v) AS s FROM a x JOIN a y ON x.k=y.k JOIN a z ON x.v=z.v WHERE y.v<3 OR z.v>37 GROUP BY x.v ORDER BY x.v;",
        "SELECT x.v,y.v,z.id FROM a x JOIN b y ON x.k=y.k JOIN c z ON z.id=x.v WHERE y.v>30 ORDER BY y.v;",
        "SELECT * FROM c x JOIN b y ON x.id=y.v JOIN a z ON z.k=y.k WHERE z.v=1 AND z.v=2;",
    ] {
        let file = tmp.path().join("fixed.sql");
        std::fs::write(&file, stmt).unwrap();
        let execute = |key: &str| {
            let out = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
                .env(key, "1")
                .arg(&db)
                .arg(&file)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let expected = execute("DATASYSTEM_FIXED_JOIN_ORDER");
        assert_eq!(run(stmt), expected, "{stmt}");
        assert_eq!(execute("DATASYSTEM_JOIN_BUDGET_BYTES"), expected, "{stmt}");
        assert_eq!(query(&db, stmt, false), expected, "{stmt}");
    }
    let outer = "SELECT COUNT(*) AS n FROM a x JOIN b y ON x.k=y.k LEFT JOIN c z ON y.v=z.id;";
    assert!(!run(&format!("EXPLAIN ANALYZE {outer}")).contains("Join Order"));
    assert_eq!(run(outer), "n\n1600\n");
    let chain = (1..12)
        .map(|i| format!(" JOIN c t{i} ON t{i}.id=t{}.id", i - 1))
        .collect::<String>();
    let long = format!("SELECT t11.id FROM c t0{chain};");
    assert_eq!(run(&long), "t11.id\n3\n");
    assert!(run(&format!("EXPLAIN ANALYZE {long}")).contains("method=greedy"));
}
