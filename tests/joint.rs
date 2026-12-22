mod common;
#[test]
fn joint_aliases_and_simulation() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/joint.sql"));
    let script = tmp.path().join("preview.sql");
    std::fs::write(&script, include_str!("../scale/joint-preview.sql")).unwrap();
    for limit in ["1", "1000"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .env("DATASYSTEM_GROUP_MAX_ACTIVE", limit)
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
        assert!(s.contains("A\t4\t5\t9\t2\t0\t0\t2\t1"), "{s}");
        assert!(s.contains("A\tSTAY\t2\t5\t3\twages\t1"), "{s}");
        assert!(s.contains("A\tSTAY\t1\t3\t2\tbonuses\t1"), "{s}");
        assert_eq!(s.matches("ASSERT OK").count(), 4);
    }
    let src = "FROM wages x JOIN wages y ON x.team=y.team";
    let s = q(&format!(
        "SELECT PROJECT_JOINT(x.team,x.v,x.lo,x.hi,y.v,y.lo,y.hi,'A',6) {src};"
    ));
    assert!(s.contains("A\t3\t3\t6\t1"), "{s}");
    let s = q(&format!(
        "SELECT SOLVE_REJOIN(x.team,y.v,y.lo,y.hi,'A',6) {src};"
    ));
    assert!(s.contains("1\t2\t3\t5\t1\t1"), "{s}");
    assert_eq!(
        q(&format!(
            "SELECT SOLVE_REJOIN(x.team,y.v,y.lo,y.hi,'A',6) {src} WHERE x.v>0;"
        )),
        s
    );
    for sql in [format!("SELECT SOLVE_JOINT(x.team,x.v,x.lo,x.hi,y.v,y.lo,4,'A',6) {src};"),"SELECT SOLVE_JOINT_LEAD(w.team,w.v,w.lo,w.hi,b.v,b.lo,b.hi,'A') FROM wages w JOIN bonuses b ON w.team=b.team;".to_string()]{assert!(!common::execute(&db,&sql,true).status.success(),"{sql}");}
    q("UPDATE bonuses SET hi=4 WHERE id=1;");
    let s = q(
        "SELECT PROJECT_JOINT_LEAD(w.team,w.v,w.lo,w.hi,b.v,b.lo,b.hi,'A') FROM wages w JOIN bonuses b ON w.team=b.team;",
    );
    assert!(s.contains("A\t4\t6\t10\t2"), "{s}");
}
#[test]
fn sparse_disjunction_and_large_multi_row_rank() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q("CREATE TABLE x(id INT PRIMARY KEY,v INT,hi INT,g INT);CREATE TABLE y(id INT PRIMARY KEY,team TEXT,a INT,b INT);
INSERT INTO x VALUES(1,0,3000000000,1),(2,0,3000000000,1),(3,5000000000,5000000000,2);
INSERT INTO y VALUES(1,'A',0,3000000000),(2,'B',5000000000,5000000000);");
    let s = q("SELECT PROJECT_REJOIN_RANK(y.team,x.v,'A',1,x.v,x.hi) FROM x JOIN y ON x.g=y.id;");
    assert!(s.contains("A\t0\t5000000000\t5000000000\t2"), "{s}");
    let s = q(
        "SELECT PROJECT_REJOIN(y.team,x.v,x.v,x.hi,'A',6000000000) FROM x JOIN y ON x.v=y.a OR y.b=x.v;",
    );
    assert!(s.contains("A\t0\t6000000000\t6000000000\t2"), "{s}");
    assert_eq!(
        q("SELECT COUNT(*) FROM x JOIN y ON x.v=y.a OR y.b=x.v;")
            .lines()
            .last(),
        Some("3")
    );
}

#[test]
fn three_sources_preserve_composite_keys_and_outer_padding() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/joint.sql"));
    q(
        "CREATE TABLE tips(team TEXT,seq INT,v INT,PRIMARY KEY(team,seq));INSERT INTO tips VALUES('A',17,-1);",
    );
    let sql = "SELECT SOLVE_JOINT(w.team,w.v,w.lo,w.hi,b.v,b.lo,b.hi,t.v,-1,1,'A',10) FROM wages w JOIN bonuses b ON w.team=b.team LEFT JOIN tips t ON t.team=w.team;";
    let s = q(sql);
    assert!(s.contains("\ttips\tA\t17"), "{s}");
    assert!(s.contains("\tbonuses\t1\t"), "{s}");
    assert!(s.contains("\twages\t1\t"), "{s}");
    assert_eq!(s.lines().count(), 4);
    let script = tmp.path().join("joint.sql");
    std::fs::write(&script, sql).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .env("DATASYSTEM_GROUP_MAX_ACTIVE", "1")
        .arg(&db)
        .arg(&script)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), s);
}
