mod common;
#[test]
fn rejoin_preview() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/rejoin.sql"));
    let script = root.path().join("preview.sql");
    std::fs::write(&script, include_str!("../scale/rejoin-preview.sql")).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .arg("--simulate")
        .arg(&db)
        .arg(&script)
        .output()
        .unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{s} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(s.contains("A\t4\t7\t11\t1\t1\t0\t2\t1"), "{s}");
    assert!(s.contains("B\t5\t-5\t0\t1\t0\t1\t1\t2"), "{s}");
    assert!(s.contains("C\t0\t3\t3\t1\t1\t0"), "{s}");
    assert_eq!(s.matches("ASSERT OK").count(), 4);
    assert_eq!(q("SELECT SUM(v) FROM scores;").lines().last(), Some("10"));
    q("UPDATE scores SET hi=8 WHERE id=1;");
    let s = q(
        "SELECT PROJECT_REJOIN(t.team,s.v,s.lo,s.hi,'A',11,'B',7,'C',14) FROM scores s JOIN tiers t ON t.mark<=s.v WHERE s.v>=3;",
    );
    assert!(s.contains("C\t9\t5\t14"), "{s}");
    assert!(!common::execute(&db,"SELECT SOLVE_REJOIN(t.team,s.v,s.lo,s.hi,'C',3) FROM scores s JOIN tiers t ON t.mark=s.v WHERE s.v>3;",true).status.success());
}

#[test]
fn comparison_joins_recompute_both_operand_orders() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(
        "CREATE TABLE x(id INT PRIMARY KEY,v INT);CREATE TABLE y(id INT PRIMARY KEY,k INT,g TEXT);INSERT INTO x VALUES(1,2);INSERT INTO y VALUES(1,3,'G');",
    );
    for (op, rev, old, new) in [
        ("=", "=", 0, 3),
        ("<>", "<>", 2, 4),
        ("<", ">", 2, 1),
        ("<=", ">=", 2, 3),
        (">", "<", 0, 4),
        (">=", "<=", 0, 3),
    ] {
        for pred in [format!("x.v {op} y.k"), format!("y.k {rev} x.v")] {
            let result = q(&format!(
                "SELECT PROJECT_REJOIN(y.g,x.v,1,4,'G',{new}) FROM x JOIN y ON {pred};"
            ));
            assert!(
                result.contains(&format!("G\t{old}\t{}\t{new}\t1", new - old)),
                "{pred} {result}"
            );
        }
    }
}
