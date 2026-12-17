mod common;
use common::query;

#[test]
fn outer_join_nulls_subqueries_and_windows() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let run = |sql| query(&db, sql, true);
    run(
        "CREATE TABLE a(id INT); CREATE TABLE b(k INT,v INT); INSERT INTO a VALUES (1),(2); INSERT INTO b VALUES (1,9),(1,9),(1,3),(3,1);",
    );
    assert_eq!(
        run(
            "SELECT a.id,COUNT(*) AS n,COUNT(b.v) AS m,SUM(b.v) AS s,MIN(b.v) AS lo FROM a LEFT JOIN b ON a.id=b.k GROUP BY a.id ORDER BY a.id;"
        ),
        "a.id\tn\tm\ts\tlo\n1\t3\t3\t21\t3\n2\t1\t0\tNULL\tNULL\n"
    );
    assert_eq!(
        run(
            "SELECT a.id,b.k FROM a FULL OUTER JOIN b ON b.k=a.id WHERE a.id IS NULL OR b.k IS NULL ORDER BY a.id;"
        ),
        "a.id\tb.k\n2\tNULL\nNULL\t3\n"
    );
    assert_eq!(
        run("SELECT b.k FROM a RIGHT JOIN b ON a.id=b.k WHERE a.id IS NULL;"),
        "b.k\n3\n"
    );
    assert_eq!(
        run(
            "SELECT id FROM a WHERE id IN (SELECT k FROM b WHERE v>3) AND EXISTS (SELECT * FROM b);"
        ),
        "id\n1\n"
    );
    assert_eq!(
        run("SELECT id FROM a WHERE id NOT IN (SELECT b.k FROM a LEFT JOIN b ON a.id=b.k);"),
        "id\n"
    );
    assert_eq!(
        run(
            "SELECT k,v,ROW_NUMBER() OVER(PARTITION BY k ORDER BY v DESC) AS n,RANK() OVER(PARTITION BY k ORDER BY v DESC) AS r,DENSE_RANK() OVER(PARTITION BY k ORDER BY v DESC) AS d FROM b ORDER BY k,n;"
        ),
        "k\tv\tn\tr\td\n1\t9\t1\t1\t1\n1\t9\t2\t1\t1\n1\t3\t3\t3\t2\n3\t1\t1\t1\t1\n"
    );
    assert_eq!(
        run("SELECT ROW_NUMBER() OVER(ORDER BY v) AS n FROM b LIMIT 1;"),
        "n\n3\n"
    );
    assert!(
        !common::execute(
            &db,
            "SELECT RANK() OVER(ORDER BY v) AS n FROM b HAVING n > 1;",
            true
        )
        .status
        .success()
    );
}
