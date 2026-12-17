mod common;
use std::process::Command;
const TARGETS: &str = "SELECT RANK_TARGETS(g,v,30) FROM t;";
const PROJECT: &str = "SELECT WHAT_IF(g,v,'A',-80,'C',10) FROM t;";
const PATH: &str = "SELECT STABILITY_PATH(g,v) FROM t;";
const SETUP: &str = "CREATE TABLE t(id INT PRIMARY KEY,g TEXT,v INT); INSERT INTO t VALUES(1,'A',30),(3,'A',40),(2,'A',40),(4,'B',30),(5,'C',20); CREATE INDEX ix ON t(id);";

#[test]
fn targets_and_scenarios_match_rollbacks() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let q = |sql: &str| common::query(&db, sql, true);
    q(SETUP);
    let targets = q(TARGETS);
    assert_eq!(
        targets,
        "group_key\ttotal\trank\tto_match\tto_lead\tmin_additions\nA\t110\t1\t0\t0\t0\nB\t30\t2\t80\t81\t3\nC\t20\t3\t90\t91\t4\n"
    );
    assert_eq!(
        q(PROJECT),
        "group_key\told_total\told_rank\tdelta\tnew_total\tnew_rank\tto_lead\nA\t110\t1\t-80\t30\t1\t1\nB\t30\t2\t0\t30\t1\t1\nC\t20\t3\t10\t30\t1\t1\n"
    );
    assert_eq!(
        q(PATH),
        "step\tleader\tamount\tremoved_sum\tremaining\tgap_after\tkey_id\n1\tA\t40\t40\t70\t40\t2\n2\tA\t40\t80\t30\t0\t3\n"
    );
    let actual = q(&format!(
        "BEGIN; DELETE FROM t WHERE id IN (2,3); UPDATE t SET v=v+10 WHERE id=5; {TARGETS} {PATH} ROLLBACK;"
    ));
    assert!(
        actual.contains("A\t30\t1\t0\t1\t1\nB\t30\t1\t0\t1\t1\nC\t30\t1\t0\t1\t1\n"),
        "{actual}"
    );
    assert!(!actual.contains("1\tA\t40"));
    assert_eq!(q(TARGETS), targets);
    let sql = "SELECT WHAT_IF(g,v,'B',81) FROM t WHERE id<5;";
    assert!(q(sql).contains("B\t30\t2\t81\t111\t1\t0\nA\t110\t1\t0\t110\t2\t2"));
    assert_eq!(q(sql), common::query(&db, sql, false));
}

#[test]
fn spill_and_in_memory_results_agree() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    common::query(&db, SETUP, true);
    let sql = format!("{TARGETS} {PROJECT} {PATH} SELECT STABILITY(g,v) FROM t;");
    let expected = common::query(&db, &sql, true);
    let file = dir.path().join("spill.sql");
    std::fs::write(&file, sql).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .env("DATASYSTEM_GROUP_MAX_ACTIVE", "1")
        .env("DATASYSTEM_SORT_MAX_ROWS", "1")
        .arg(&db)
        .arg(file)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
}
#[test]
fn overflow_empty_and_invalid_scenarios() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let q = |sql: &str| common::query(&db, sql, true);
    q("CREATE TABLE t(g INT,v INT);");
    assert_eq!(q("SELECT RANK_TARGETS(g,v) FROM t;").lines().count(), 1);
    q("INSERT INTO t VALUES (1,9223372036854775807),(2,1),(3,1);");
    assert!(
        q("SELECT RANK_TARGETS(g,v,2) FROM t;")
            .contains("2\t1\t2\t9223372036854775806\tNULL\tNULL")
    );
    assert!(
        q("SELECT WHAT_IF(g,v,1,-9223372036854775807) FROM t;")
            .contains("1\t9223372036854775807\t1\t-9223372036854775807\t0\t3\t2")
    );
    for expr in [
        "RANK_TARGETS(g,v,0)",
        "RANK_TARGETS(g,v,-1)",
        "WHAT_IF(g,v,2,-2)",
        "WHAT_IF(g,v,1,1)",
        "WHAT_IF(g,v,2,2,2,3)",
        "WHAT_IF(g,v,4,1)",
        "WHAT_IF(g,v,'2',1)",
        "WHAT_IF(g,v,2)",
        "STABILITY_PATH(g,v)",
    ] {
        assert!(
            !common::execute(&db, &format!("SELECT {expr} FROM t;"), true)
                .status
                .success(),
            "{expr}"
        );
    }
}

#[test]
fn per_row_simulation_matches_transactional_repricing() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let q = |sql: &str| common::query(&db, sql, true);
    q(SETUP);
    let before = q(TARGETS);
    let expr = "v * (id + 1) / 2";
    let projected = q(&format!(
        "SELECT WHAT_IF_EACH(g,v,{expr}) FROM t WHERE id>1;"
    ));
    let actual = q(&format!(
        "BEGIN; UPDATE t SET v={expr} WHERE id>1; SELECT RANK_TARGETS(g,v) FROM t WHERE id>1; ROLLBACK;"
    ));
    let pairs = |text: &str, cols: [usize; 4]| {
        text.lines()
            .filter_map(|line| {
                let cells = line.split('\t').collect::<Vec<_>>();
                (cells.len() >= 6 && cells[0] != "group_key")
                    .then(|| cols.map(|i| cells[i].to_owned()))
            })
            .collect::<Vec<_>>()
    };
    let rows = pairs(&projected, [0, 4, 5, 6]);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows, pairs(&actual, [0, 1, 2, 4]));
    assert_eq!(before, q(TARGETS));
    for expr in ["g", "v-99", "v/0", "v*9223372036854775807"] {
        assert!(
            !common::execute(
                &db,
                &format!("SELECT WHAT_IF_EACH(g,v,{expr}) FROM t;"),
                true
            )
            .status
            .success()
        );
    }
}

#[test]
fn path_streams_past_preview_limit_and_preserves_composite_keys() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let mut data = (1..=25)
        .rev()
        .map(|i| format!("(1,{i},2)"))
        .collect::<Vec<_>>();
    data.push("(2,1,1)".into());
    common::query(
        &db,
        &format!(
            "CREATE TABLE t(g INT,id INT,v INT, PRIMARY KEY(g,id)); INSERT INTO t VALUES {};",
            data.join(",")
        ),
        true,
    );
    let out = common::query(&db, PATH, true);
    assert_eq!(out.lines().count(), 26);
    assert!(out.ends_with("25\t1\t2\t50\t0\t-1\t1\t25\n"));
}
