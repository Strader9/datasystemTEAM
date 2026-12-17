mod common;

#[test]
fn analytics_respect_partition_peers_and_offsets() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("db");
    let q = |sql: &str| common::query(&db, sql, true);
    q(
        "CREATE TABLE t (id INT, g INT, v INT, label TEXT); INSERT INTO t VALUES (3,1,5,'c'),(4,2,7,'d'),(1,1,2,'a'),(2,1,5,'b'),(5,1,1,'e');",
    );
    assert_eq!(
        q(
            "SELECT id, LAG(label,1,'-') OVER(PARTITION BY g ORDER BY id) AS prev, LEAD(v,2,-1) OVER(PARTITION BY g ORDER BY id) AS nxt, NTILE(3) OVER(PARTITION BY g ORDER BY id) AS bucket, ROW_NUMBER() OVER(ORDER BY id DESC) AS rev FROM t ORDER BY id;"
        ),
        "id\tprev\tnxt\tbucket\trev\n1\t-\t5\t1\t5\n2\ta\t1\t1\t4\n3\tb\t-1\t2\t3\n4\t-\t-1\t1\t2\n5\tc\t-1\t3\t1\n"
    );
    assert_eq!(
        q(
            "SELECT id, SUM(v) OVER(PARTITION BY g ORDER BY v) AS s, COUNT(*) OVER(PARTITION BY g) AS n, SUM(v) OVER(PARTITION BY g ORDER BY id ROWS 1 PRECEDING) AS moving FROM t ORDER BY id;"
        ),
        "id\ts\tn\tmoving\n1\t3\t4\t2\n2\t13\t4\t7\n3\t13\t4\t10\n4\t7\t1\t7\n5\t1\t4\t6\n"
    );
    let frame = "OVER(PARTITION BY g ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING)";
    assert_eq!(
        q(&format!(
            "SELECT id, MIN(v) {frame} AS lo, MAX(v) {frame} AS hi, FIRST_VALUE(label) {frame} AS a, LAST_VALUE(label) {frame} AS b, COUNT(v) {frame} AS n FROM t ORDER BY id;"
        )),
        "id\tlo\thi\ta\tb\tn\n1\t5\t5\tb\tc\t2\n2\t1\t5\tc\te\t2\n3\t1\t1\te\te\t1\n4\tNULL\tNULL\tNULL\tNULL\t0\n5\tNULL\tNULL\tNULL\tNULL\t0\n"
    );
    assert_eq!(
        q(
            "SELECT a.id AS id, COUNT(b.id) OVER() AS n, SUM(b.v) OVER() AS s, LAG(b.id,1,-1) OVER(ORDER BY a.id) AS p FROM t a LEFT JOIN t b ON a.g=b.id WHERE a.id>0 AND a.id<4 ORDER BY a.id;"
        ),
        "id\tn\ts\tp\n1\t3\t6\t-1\n2\t3\t6\t1\n3\t3\t6\t1\n"
    );
    for expr in [
        "NTILE(0) OVER()",
        "SUM(label) OVER()",
        "LAG(label,1,2) OVER()",
        "COUNT(*) OVER(ROWS BETWEEN 2 FOLLOWING AND CURRENT ROW)",
        "SUM(v) OVER(ROWS UNBOUNDED FOLLOWING)",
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
fn nulls_and_overflow() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("db");
    common::query(
        &db,
        "CREATE TABLE a (id INT); CREATE TABLE b (id INT); INSERT INTO a VALUES (1),(2),(3); INSERT INTO b VALUES (2);",
        true,
    );
    assert_eq!(
        common::query(
            &db,
            "SELECT a.id AS id, COUNT(b.id) OVER() AS n, SUM(b.id) OVER(ORDER BY a.id ROWS CURRENT ROW) AS s, LEAD(b.id,1,-1) OVER(ORDER BY a.id) AS x FROM a LEFT JOIN b ON a.id=b.id ORDER BY a.id;",
            true
        ),
        "id\tn\ts\tx\n1\t1\tNULL\t2\n2\t1\t2\tNULL\n3\t1\tNULL\t-1\n"
    );
    common::query(&db, "INSERT INTO b VALUES (9223372036854775807);", true);
    let out = common::execute(&db, "SELECT SUM(id) OVER() FROM b;", true);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("overflow"));
}
