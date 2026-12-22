mod common;
use std::process::Command;
#[test]
fn shared_records_protect_omitted_groups_and_cancel_in_lead() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/shared.sql"));
    let original = q("SELECT * FROM entries ORDER BY id;");
    let script = root.path().join("preview.sql");
    std::fs::write(&script, include_str!("../scale/shared-preview.sql")).unwrap();
    for limit in ["1", "1000"] {
        let out = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .env("DATASYSTEM_GROUP_MAX_ACTIVE", limit)
            .arg("--simulate")
            .arg(&db)
            .arg(&script)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let s = String::from_utf8(out.stdout).unwrap();
        assert!(
            s.contains("A\t12\t6\t18\t2\nB\t15\t0\t15\t2\nC\t9\t0\t9\t0"),
            "{s}"
        );
        assert!(s.contains("1\t2\t4\t6\t1\t2\n"), "{s}");
        assert_eq!(s.matches("ASSERT OK").count(), 6);
        assert_eq!(q("SELECT * FROM entries ORDER BY id;"), original);
    }
    let src = "FROM entries e JOIN memberships m ON e.id=m.entry_id";
    let together = q(&format!(
        "SELECT SOLVE_GROUPS(m.team,e.v,e.lo,e.hi,'A',18,'B',21) {src};"
    ));
    assert!(together.ends_with("1\t10\t6\t16\t2\t1\n"), "{together}");
    for args in ["'A',22", "'C',10", "'X',3", "'A',1,'A',2"] {
        assert!(
            !common::execute(
                &db,
                &format!("SELECT SOLVE_GROUPS(m.team,e.v,e.lo,e.hi,{args}) {src};"),
                true
            )
            .status
            .success()
        );
    }
}
