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

#[test]
fn mixed_outer_dependencies_and_null_rejection() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let run = |sql: &str| query(&db, sql, true);
    run(
        "BEGIN; CREATE TABLE a(k INT); CREATE TABLE b(k INT,v INT); CREATE TABLE c(k INT); CREATE TABLE d(k INT); INSERT INTO a VALUES(1),(2); INSERT INTO b VALUES(1,4),(1,5),(1,6),(3,8); INSERT INTO c VALUES(2); INSERT INTO d VALUES(4),(6),(9); ANALYZE TABLE a; ANALYZE TABLE b; ANALYZE TABLE c; ANALYZE TABLE d; COMMIT;",
    );
    let star = "SELECT * FROM a LEFT JOIN b ON a.k=b.k LEFT JOIN d ON b.v=d.k LEFT JOIN c ON c.k=a.k ORDER BY a.k,b.v;";
    let reduced = "SELECT * FROM a LEFT JOIN b ON a.k=b.k FULL JOIN d ON b.v=d.k WHERE a.k IS NOT NULL AND d.k>0 AND b.k=1 ORDER BY b.v;";
    let plan = run(&format!("EXPLAIN ANALYZE {star}"));
    assert!(plan.contains("order=a -> c -> b -> d"), "{plan}");
    assert!(run(&format!("EXPLAIN ANALYZE {reduced}")).contains("method=dp"));
    for sql in [
        star,
        reduced,
        "SELECT * FROM a RIGHT JOIN b ON a.k=b.k FULL JOIN d ON b.v=d.k WHERE a.k IS NULL OR d.k IS NULL ORDER BY b.v,d.k;",
        "SELECT * FROM a JOIN b ON a.k=b.k JOIN d ON b.v=d.k LEFT JOIN c ON a.k=c.k ORDER BY b.v;",
        "SELECT * FROM a LEFT JOIN b ON a.k=b.k LEFT JOIN c ON a.k=c.k FULL JOIN d ON b.v=d.k ORDER BY a.k,b.v,d.k;",
        "SELECT * FROM a LEFT JOIN b ON a.k=b.k LEFT JOIN c ON a.k=c.k WHERE b.k IS NULL OR c.k=2 ORDER BY a.k,b.v;",
    ] {
        let script = tmp.path().join("fixed.sql");
        std::fs::write(&script, sql).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .env("DATASYSTEM_FIXED_JOIN_ORDER", "1")
            .arg(&db)
            .arg(script)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(run(sql).as_bytes(), output.stdout, "{sql}");
    }
}

#[test]
fn range_join_matches_reference_with_duplicates_and_null_padding() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let run = |sql: &str| query(&db, sql, true);
    run(
        "CREATE TABLE a(k INT); CREATE TABLE b(k INT); CREATE TABLE c(k INT); INSERT INTO a VALUES(1),(2),(5); INSERT INTO b VALUES(1),(2),(2),(4); INSERT INTO c VALUES(1),(5);",
    );
    for (op, rev) in [
        ("<", ">"),
        ("<=", ">="),
        (">", "<"),
        (">=", "<="),
        ("<>", "<>"),
    ] {
        let check = |x, y| match op {
            "<" => x < y,
            "<=" => x <= y,
            ">" => x > y,
            ">=" => x >= y,
            _ => x != y,
        };
        let mut expected = String::from("a.k\tb.k\n");
        let mut seen = [false; 4];
        let right = [1, 2, 2, 4];
        for x in [1, 2, 5] {
            let mut any = false;
            for (i, &y) in right.iter().enumerate() {
                if check(x, y) {
                    expected.push_str(&format!("{x}\t{y}\n"));
                    seen[i] = true;
                    any = true;
                }
            }
            if !any {
                expected.push_str(&format!("{x}\tNULL\n"));
            }
        }
        for (i, y) in right.iter().enumerate() {
            if !seen[i] {
                expected.push_str(&format!("NULL\t{y}\n"));
            }
        }
        for on in [format!("a.k{op}b.k"), format!("b.k{rev}a.k")] {
            assert_eq!(
                run(&format!(
                    "SELECT a.k,b.k FROM a FULL JOIN b ON {on} ORDER BY a.k,b.k;"
                )),
                expected
            );
        }
    }
    let sql =
        "SELECT a.k,c.k,b.k FROM a LEFT JOIN c ON a.k=c.k LEFT JOIN b ON c.k>b.k ORDER BY a.k,b.k;";
    assert!(run(&format!("EXPLAIN ANALYZE {sql}")).contains("Sorted Range Join"));
    assert_eq!(
        run(sql),
        "a.k\tc.k\tb.k\n1\t1\tNULL\n2\tNULL\tNULL\n5\t5\t1\n5\t5\t2\n5\t5\t2\n5\t5\t4\n"
    );
}
