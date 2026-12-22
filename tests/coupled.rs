mod common;

#[test]
fn simultaneous_key_edits_and_indirect_contributions() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/coupled.sql"));
    let script = tmp.path().join("preview.sql");
    std::fs::write(&script, include_str!("../scale/coupled-preview.sql")).unwrap();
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
    assert_eq!(s.matches("ASSERT OK").count(), 4);
    assert!(
        s.contains("0\tA\tENTER\t0\t4\t4\tinvoices\t1\tamount"),
        "{s}"
    );
    assert!(
        s.contains("0\tA\tENTER\t0\t2\t2\tcredits\t1\tamount"),
        "{s}"
    );
    let plan = q(
        "SELECT SOLVE_JOINT(i.team,i.code,1,3,i.amount,4,4000000000,c.code,3,5,c.amount,2,2,'A',12) FROM invoices i JOIN credits c ON i.code=c.code;",
    );
    assert_eq!(plan.lines().count(), 3, "{plan}");
    assert!(plan.contains("1\t2\t3\t1\tinvoices\t1\tcode"), "{plan}");
    assert!(plan.contains("5\t-2\t3\t1\tcredits\t1\tcode"), "{plan}");
    let s = q(
        "SELECT SOLVE_JOINT(i.team,i.code,1,3,i.amount,4,4000000000,c.code,3,5,c.amount,2,2,'A',4000000008) FROM invoices i JOIN credits c ON i.code=c.code;",
    );
    assert_eq!(s.lines().count(), 4);
    assert!(s.contains("4000000000\t1\tinvoices\t1\tamount"), "{s}");
    let s = q("SELECT SOLVE_JOINT(i.team,i.code,1,3,i.amount,4,6,'A',9) FROM invoices i;");
    assert_eq!(s.lines().count(), 3, "{s}");
    assert_eq!(
        q("SELECT COUNT(*) FROM invoices i JOIN credits c ON i.code=c.code;")
            .lines()
            .last(),
        Some("0")
    );
}

#[test]
fn self_join_replays_edits_in_both_roles() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(
        "CREATE TABLE peers(id INT PRIMARY KEY,team TEXT,v INT,lo INT,hi INT);
    INSERT INTO peers VALUES(1,'A',1,1,3),(2,'B',5,3,5);",
    );
    let s = q(
        "SELECT SOLVE_REJOIN(x.team,y.v,y.lo,y.hi,'A',3,'B',3) FROM peers x JOIN peers y ON x.id<>y.id AND x.v=y.v;",
    );
    assert_eq!(s.lines().count(), 3, "{s}");
    let s = q(
        "SELECT TRACE_JOINT(x.team,x.v,x.lo,x.hi,y.v,y.lo,y.hi,'A',6,'B',6) FROM peers x JOIN peers y ON x.id<>y.id AND x.v=y.v;",
    );
    assert_eq!(s.matches("ENTER").count(), 4, "{s}");
    let s = q(
        "SELECT PROJECT_JOINT_RANK(x.team,x.v,x.lo,x.hi,y.v,y.lo,y.hi,'B',1) FROM peers x JOIN peers y ON x.id<>y.id AND x.v=y.v;",
    );
    assert!(s.contains("B\t0\t0\t0"), "{s}");
}

#[test]
fn compare_coupled_plans_to_exhaustive_assignments() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let q = |s: &str| common::query(&db, s, true);
    q(include_str!("../scale/coupled.sql"));
    let mut best = std::collections::BTreeMap::new();
    for a in 1..=4i64 {
        for b in 2..=5i64 {
            for x in 1..=5i64 {
                for y in -2..=3i64 {
                    let total = if a == b && x + y >= 1 {
                        a + b + x + y
                    } else {
                        0
                    };
                    let delta = [a - 1, b - 5, x - 4, y - 2];
                    let cost = (
                        delta.iter().filter(|&&v| v != 0).count(),
                        delta.iter().map(|v| v.abs()).sum::<i64>(),
                    );
                    best.entry(total)
                        .and_modify(|c: &mut (usize, i64)| *c = (*c).min(cost))
                        .or_insert(cost);
                }
            }
        }
    }
    let sql = |n| {
        format!(
            "SELECT SOLVE_JOINT(i.team,i.code,1,4,c.code,2,5,i.amount,1,5,c.amount,-2,3,'A',{n}) FROM invoices i JOIN credits c ON i.code=c.code WHERE i.amount+c.amount>=1;"
        )
    };
    for (n, cost) in best {
        let s = q(&sql(n));
        let deltas = s
            .lines()
            .skip(1)
            .map(|l| l.split('\t').nth(2).unwrap().parse::<i64>().unwrap().abs())
            .collect::<Vec<_>>();
        assert_eq!((deltas.len(), deltas.iter().sum::<i64>()), cost, "{s}");
    }
    let out = common::execute(&db, &sql(19), true);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no feasible joint adjustment"));
}
