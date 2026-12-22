mod common;
use std::process::Command;
const DEMO: &str = include_str!("../scale/overlap.sql");
#[test]
fn repeated_matches_intersect_limits_and_keep_equal_amounts() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let (setup, sql) = DEMO.split_at(DEMO.find("SELECT").unwrap());
    common::query(&db, setup, true);
    let normal = common::query(&db, sql, true);
    assert!(
        normal.contains("1\tA\t5\t5\t8\t3\t1\t2\n2\tA\t5\t10\t8\t3\t2\t2"),
        "{normal}"
    );
    assert!(normal.contains("A\t8\t-9\t24\t3\t0\t3\t3"), "{normal}");
    assert!(
        normal.ends_with("1\tA\t-2\t10\t8\t18\t20\t3\n2\tA\t5\t2\t7\t20\t20\t1\n"),
        "{normal}"
    );
    let path = root.path().join("test.sql");
    std::fs::write(&path, sql).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .env("DATASYSTEM_GROUP_MAX_ACTIVE", "1")
        .env("DATASYSTEM_SORT_MAX_ROWS", "1")
        .env("DATASYSTEM_JOIN_BUDGET_BYTES", "1")
        .arg(&db)
        .arg(&path)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8(run.stdout).unwrap(), normal);
    for bad in [
        sql.replace(",'A',20,", ",'A',25,"),
        sql.replace("SOLVE_SUM_ONCE", "SOLVE_SUM"),
    ] {
        assert!(!common::execute(&db, &bad, true).status.success());
    }
    std::fs::write(&path,"UPDATE bills SET amount=8 WHERE id=3; UPDATE bills SET amount=7 WHERE id=1; ASSERT (SELECT SUM(amount) FROM bills)=20; ASSERT NOT EXISTS(SELECT b.id FROM bills b JOIN policies p ON b.team=p.team WHERE b.amount<p.lo OR b.amount>p.hi);").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .arg("--simulate")
        .arg(&db)
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(common::query(&db, sql, true), normal);
}
