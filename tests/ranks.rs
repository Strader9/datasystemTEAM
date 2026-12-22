mod common;
#[test]
fn compound_rank() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/ranks.sql"));
    let script = root.path().join("preview.sql");
    std::fs::write(&script, include_str!("../scale/ranks-preview.sql")).unwrap();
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
    assert!(s.contains("A\t4\t3\t7\t1\t0\t0\t3\t2"), "{s}");
    assert!(s.contains("1\tA\tSTAY\t4\t7\t3\t1"), "{s}");
    assert_eq!(s.matches("ASSERT OK").count(), 3);
    let src = "FROM points p JOIN bands b ON p.tenant=b.tenant AND p.v=b.mark JOIN teams t ON t.id=b.team_id AND (t.enabled=1 OR p.v<0)";
    let rank = |k| format!("SELECT PROJECT_REJOIN_RANK(t.team,p.v,'A',{k},p.lo,p.hi) {src};");
    for (k, expected) in [
        (1, "A\t4\t5\t9\t1\t0\t0\t3\t1"),
        (3, "A\t4\t0\t4\t0\t0\t0\t3\t3"),
        (4, "A\t4\t-5\t-1\t1\t0\t0\t3\t4"),
    ] {
        let s = q(&rank(k));
        assert!(s.contains(expected), "{s}");
    }
    assert_eq!(
        q(&rank(2)),
        q(&rank(2).replace(
            "p.tenant=b.tenant AND p.v=b.mark",
            "b.mark=p.v AND p.tenant=b.tenant"
        ))
    );
    for k in [0, 5] {
        assert!(!common::execute(&db, &rank(k), true).status.success());
    }
    assert!(
        !common::execute(
            &db,
            &format!("SELECT SOLVE_REJOIN_LEAD(t.team,p.v,'A',p.lo,p.hi) {src};"),
            true
        )
        .status
        .success()
    );
    let s = q(&format!(
        "SELECT PROJECT_REJOIN(t.team,p.v,p.lo,p.hi,'A',7) {src};"
    ));
    assert!(s.contains("A\t4\t3\t7"), "{s}");
}

#[test]
fn four_tables_two_edits_and_middle_group() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/ranks.sql"));
    q("CREATE TABLE gates(id INT PRIMARY KEY,team_id INT,cap INT);
       INSERT INTO gates VALUES(1,1,7),(2,2,6),(3,3,9),(4,1,7);
       UPDATE points SET lo=8 WHERE id=3;");
    let src = "FROM points p JOIN bands b ON p.tenant=b.tenant AND p.v=b.mark JOIN teams t ON t.id=b.team_id AND (t.enabled=1 OR p.v<0) JOIN gates g ON g.team_id=t.id AND p.v<=g.cap";
    let report = q(&format!(
        "SELECT PROJECT_REJOIN_RANK(t.team,p.v,'A',1,p.lo,p.hi) {src};"
    ));
    assert!(report.contains("A\t4\t3\t7\t1\t0\t0\t3\t1"), "{report}");
    assert!(report.contains("C\t9\t-9\t0\t1\t0\t1\t1\t3"), "{report}");
    let trace = q(&format!(
        "SELECT TRACE_REJOIN_RANK(t.team,p.v,'A',1,p.lo,p.hi) {src};"
    ));
    assert!(trace.contains("\tC\tEXIT\t9\t0\t-9\t3"), "{trace}");
    let plan = q(&format!(
        "SELECT SOLVE_REJOIN_RANK(t.team,p.v,'A',1,p.lo,p.hi) {src};"
    ));
    assert!(plan.contains("\t9\t-1\t8\t1\t3"), "{plan}");
    assert!(plan.contains("\t4\t3\t7\t1\t1"), "{plan}");
}
