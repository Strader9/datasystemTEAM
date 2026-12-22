mod common;
#[test]
fn middle_table_and_outer_padding() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/outer.sql"));
    let script = root.path().join("preview.sql");
    std::fs::write(&script, include_str!("../scale/outer-preview.sql")).unwrap();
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
    assert!(s.contains("A\t0\t6\t6\t1\t1\t0\t2\t1"), "{s}");
    assert!(s.contains("1\tA\tENTER\t0\t7\t7\t10"), "{s}");
    assert_eq!(s.matches("ASSERT OK").count(), 3);
    let src = "FROM departments d FULL JOIN awards a ON d.id=a.dept LEFT JOIN holds h ON a.v=h.mark OR (a.v=4 AND h.mark=8) WHERE h.id IS NULL";
    assert!(
        !common::execute(
            &db,
            &format!("SELECT PROJECT_REJOIN(d.team,a.v,a.lo,a.hi,'A',4) {src};"),
            true
        )
        .status
        .success()
    );
    let s = q(
        "SELECT PROJECT_REJOIN(d.team,a.v,a.lo,a.hi,'B',6) FROM holds h FULL JOIN departments d ON h.mark=99 RIGHT JOIN awards a ON a.dept=d.id WHERE h.id IS NULL;",
    );
    assert!(s.contains("A\t5\t0\t5"), "{s}");
    let s = q(
        "SELECT SOLVE_REJOIN(d.team,a.v,0,5000000000,'A',4000000000) FROM departments d LEFT JOIN awards a ON d.id=a.dept;",
    );
    assert!(s.contains("1\t5\t3999999995\t4000000000\t1\t10"), "{s}");
    let s = q(
        "SELECT PROJECT_REJOIN(d.team,a.v,a.lo,a.hi,'A',7) FROM departments d JOIN awards a ON d.id=1 AND a.dept=1;",
    );
    assert!(s.contains("A\t5\t2\t7"), "{s}");
}

#[test]
fn ordinary_predicates_preserve_unmatched_rows() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/outer.sql"));
    for (kind, count) in [("INNER", 1), ("LEFT", 3), ("RIGHT", 3), ("FULL", 5)] {
        let result = q(&format!(
            "SELECT COUNT(*) FROM departments d {kind} JOIN awards a ON d.id=a.dept AND a.v>5;"
        ));
        assert_eq!(result.lines().last().unwrap(), count.to_string());
    }
    let result =
        q("SELECT COUNT(*) FROM departments d FULL JOIN awards a ON d.id=a.dept OR d.id=3;");
    assert_eq!(result.lines().last(), Some("5"));
    let result = q(
        "SELECT COUNT(*) FROM departments d FULL JOIN awards a ON d.id=a.dept AND a.v>5 WHERE d.id IS NULL;",
    );
    assert_eq!(result.lines().last(), Some("2"));
    q("UPDATE awards SET v=4000000000 WHERE id=11;");
    let s = q(
        "SELECT PROJECT_REJOIN_RANK(d.team,a.v,'A',1,0,5000000000) FROM departments d RIGHT JOIN awards a ON d.id=a.dept;",
    );
    assert!(
        s.contains("A\t5\t3999999995\t4000000000\t1\t0\t0\t2\t1"),
        "{s}"
    );
}
