mod common;
use std::{
    path::Path,
    process::{Command, Output},
};
const SETUP: &str = include_str!("../scale/net-orders.sql");
const PREVIEW: &str = include_str!("../scale/net-simulation.sql");
const SOURCE: &str =
    "FROM items i JOIN orders o ON i.order_id=o.id JOIN regions r ON o.region_id=r.id";

fn run(db: &Path, sql: &str, simulation: bool, spill: bool) -> Output {
    let file = db.with_extension("analysis.sql");
    std::fs::write(&file, sql).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_datasystem_team"));
    if simulation {
        cmd.arg("--simulate");
    }
    if spill {
        cmd.env("DATASYSTEM_SORT_MAX_ROWS", "1")
            .env("DATASYSTEM_GROUP_MAX_ACTIVE", "1")
            .env("DATASYSTEM_JOIN_BUDGET_BYTES", "1");
    }
    cmd.arg(db).arg(file).output().unwrap()
}
#[test]
fn net_orders_trace_solve_and_rehearse() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(SETUP);
    let before = q("SELECT * FROM items ORDER BY id;");
    let mut outputs = Vec::new();
    for spill in [false, true] {
        let out = run(&db, PREVIEW, true, spill);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains("key_i_id\tkey_o_id\tkey_r_id"), "{text}");
        assert!(
            text.contains("3\tEast\t-15\t-5\t-5\t10\t2\t11\t1"),
            "{text}"
        );
        assert!(text.contains("1\tEast\t-15\t7\t-8\t2\t2\t2"), "{text}");
        assert_eq!(text.matches("ASSERT OK").count(), 4);
        assert_eq!(q("SELECT * FROM items ORDER BY id;"), before);
        outputs.push(text);
    }
    assert_eq!(outputs[0], outputs[1]);
    let reverse =
        "FROM regions r JOIN orders o ON r.id=o.region_id JOIN items i ON i.order_id=o.id";
    for from in [SOURCE, reverse] {
        let sql =
            format!("SELECT SOLVE_SUM(r.label,i.amount,'East',-12,i.floor_v,i.ceiling_v) {from};");
        let ans = q(&sql);
        assert!(
            ans.ends_with("1\tEast\t-15\t-5\t-20\t-10\t-12\t2\n2\tEast\t8\t-2\t6\t-12\t-12\t1\n"),
            "{ans}"
        );
        assert_eq!(ans, common::query(&db, &sql, false));
        let plan = q(&format!("EXPLAIN ANALYZE {sql}"));
        assert_eq!(plan.matches("data_pages=").count(), 3, "{plan}");
    }
    let what = q(&format!(
        "SELECT WHAT_IF_NET(r.label,i.amount,'West',-10) {SOURCE};"
    ));
    assert!(what.contains("East\t-5\t2\t0\t-5\t1\t0"), "{what}");
    assert!(
        q(&format!(
            "SELECT WHAT_IF_EACH_NET(r.label,i.amount,i.amount-20) {SOURCE};"
        ))
        .contains("West\t1\t1\t-20\t-19\t1\t0")
    );
}
#[test]
fn rejected_plans_and_assertions_do_not_publish() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    common::query(&db, SETUP, true);
    let generation = || std::fs::read(db.join("current-generation")).unwrap();
    let saved = generation();
    for bad in [
        "ASSERT (SELECT SUM(amount) FROM items)=100 AS 'rejected';",
        "ASSERT (SELECT id FROM items)=1;",
        "ASSERT (SELECT id FROM items WHERE id=-1)=0;",
        "ASSERT EXISTS (SELECT id FROM items WHERE id=-1);",
    ] {
        let out = run(
            &db,
            &format!("UPDATE items SET amount=2 WHERE id=2; {bad}"),
            true,
            false,
        );
        assert!(!out.status.success(), "{bad}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("ASSERT"),
            "{out:?}"
        );
        assert_eq!(saved, generation());
    }
    for sql in [
        "SELECT SOLVE_SUM(r.label,i.amount,'East',999,i.floor_v,i.ceiling_v)",
        "SELECT SOLVE_SUM(r.label,i.amount,'East',0,1,5)",
        "SELECT SOLVE_SUM(r.label,i.order_id,'East',0,100)",
        "SELECT SOLVE_SUM(r.label,o.region_id,'East',12,3)",
    ] {
        assert!(
            !common::execute(&db, &format!("{sql} {SOURCE};"), true)
                .status
                .success(),
            "{sql}"
        );
    }
    let fan = "FROM items i JOIN items j ON i.order_id=j.order_id";
    assert!(
        !common::execute(
            &db,
            &format!("SELECT SOLVE_SUM(i.order_id,i.amount,10,12,5) {fan};"),
            true
        )
        .status
        .success()
    );
    assert_eq!(
        common::query(
            &db,
            &format!("SELECT TRACE_SUM(i.order_id,i.amount,10) {fan};"),
            true
        )
        .lines()
        .count(),
        5
    );
}
#[test]
fn row_caps_and_full_signed_domain() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(
        "CREATE TABLE t(id INT PRIMARY KEY,g INT,v INT,cap INT); INSERT INTO t VALUES (1,1,3,0),(2,1,4,9),(3,1,1,2),(4,2,-9223372036854775808,1),(5,3,9223372036854775807,2);",
    );
    assert!(
        q("SELECT SOLVE_SUM(g,v,1,18,cap) FROM t;")
            .ends_with("1\t1\t4\t9\t13\t17\t18\t2\n2\t1\t1\t1\t2\t18\t18\t3\n")
    );
    assert!(q("SELECT SOLVE_SUM(g,v,2,9223372036854775807,-9223372036854775808,9223372036854775807) FROM t;").contains("18446744073709551615"));
    assert!(q("SELECT RANK_TARGETS(g,v) FROM t;").contains("18446744073709551615"));
    assert!(q("SELECT WHAT_IF_EACH_NET(g,v,1) FROM t;").contains("9223372036854775809"));
}

#[test]
fn spilled_text_keys_and_locked_rows() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    common::query(
        &db,
        "CREATE TABLE tx(id TEXT PRIMARY KEY,g INT,v INT,lo INT,hi INT); INSERT INTO tx VALUES ('桃',1,-4,-8,0),('a',1,2,2,2),('z',1,3,1,4),('b',1,1,-2,3);",
        true,
    );
    let sql = "SELECT SOLVE_SUM(g,v,1,8,lo,hi) FROM tx; SELECT SOLVE_SUM(g,v,1,-4,lo,hi) FROM tx;";
    let out = run(&db, sql, false, true);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text, common::query(&db, sql, true));
    assert!(text.contains("桃") && !text.contains("\ta\n"));
}

#[test]
fn feasible_interval_counts_fixed_and_one_sided_rows() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    common::query(&db, SETUP, true);
    let sql = format!("SELECT SUM_BOUNDS(r.label,i.amount,'East',i.floor_v,i.ceiling_v) {SOURCE};");
    let text = common::query(&db, &sql, true);
    assert!(text.ends_with("East\t-5\t-13\t9\t3\t1\t2\t2\n"), "{text}");
    for n in [-13, 9] {
        let sql = format!(
            "SELECT SOLVE_SUM(r.label,i.amount,'East',{n},i.floor_v,i.ceiling_v) {SOURCE};"
        );
        let text = common::query(&db, &sql, true);
        assert_eq!(
            text.lines().last().unwrap().split('\t').nth(5).unwrap(),
            n.to_string()
        );
    }
    for n in [-14, 10] {
        let sql = format!(
            "SELECT SOLVE_SUM(r.label,i.amount,'East',{n},i.floor_v,i.ceiling_v) {SOURCE};"
        );
        let out = common::execute(&db, &sql, true);
        assert!(String::from_utf8_lossy(&out.stderr).contains("[-13, 9]"));
    }
}
