mod common;

#[test]
fn stability_is_read_only_and_respects_filters() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let q = |sql: &str| common::query(&db, sql, true);
    q(
        "CREATE TABLE orders(id INT PRIMARY KEY, region TEXT, amount INT); CREATE INDEX ix ON orders(id);",
    );
    let sql = "SELECT STABILITY(region,amount) FROM orders WHERE id<10;";
    let header = "status\tleader\ttotal\trival\trival_total\tgap\tmin_removals\tremoved_sum\tfirst_20_keys\n";
    assert_eq!(q(sql), header);
    q("INSERT INTO orders VALUES(3,'A',40),(2,'A',40),(1,'A',30),(10,'C',-1);");
    assert_eq!(
        q(sql),
        format!("{header}NO_RIVAL\tA\t110\tNULL\tNULL\tNULL\tNULL\tNULL\tNULL\n")
    );
    q("INSERT INTO orders VALUES(4,'B',30),(5,'C',20);");
    let expected = format!("{header}LEADING\tA\t110\tB\t30\t80\t2\t80\t[[2],[3]]\n");
    assert_eq!(q(sql), expected);
    assert_eq!(common::query(&db, sql, false), expected);
    assert!(q(&format!("EXPLAIN ANALYZE {sql}")).contains("Stability"));
    assert!(
        q(&format!(
            "BEGIN; INSERT INTO orders VALUES(6,'B',80); {sql} ROLLBACK;"
        ))
        .contains("TIED\tA\t110\tB\t110\t0\t0\t0\t[]")
    );
    assert_eq!(q(sql), expected);
    assert_eq!(q("SELECT COUNT(*) AS n FROM orders;"), "n\n6\n");
    for bad in [
        "SELECT STABILITY(region,amount) FROM orders;",
        "SELECT STABILITY(region,amount) FROM orders WHERE id<10 LIMIT 1;",
        "SELECT STABILITY(id,region) FROM orders;",
        "SELECT STABILITY(id,amount) FROM orders WHERE id<10 GROUP BY id;",
    ] {
        assert!(!common::execute(&db, bad, true).status.success(), "{bad}");
    }
}

#[test]
fn composite_keys_truncation_and_disk_sort() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let mut values = (1..=25)
        .rev()
        .map(|i| format!("(1,{i},1)"))
        .collect::<Vec<_>>();
    values.push("(2,1,0)".into());
    common::query(
        &db,
        &format!(
            "CREATE TABLE t(g INT, id INT, v INT, PRIMARY KEY(g,id)); INSERT INTO t VALUES {};",
            values.join(",")
        ),
        true,
    );
    let path = root.path().join("input.sql");
    std::fs::write(&path, "SELECT STABILITY(g,v) FROM t;").unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .env("DATASYSTEM_SORT_MAX_ROWS", "2")
        .arg(&db)
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let result = String::from_utf8(out.stdout).unwrap();
    let keys = (1..=20)
        .map(|i| format!("[1,{i}]"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(
        result.ends_with(&format!("LEADING\t1\t25\t2\t0\t25\t25\t25\t[{keys}]\n")),
        "{result}"
    );
}
#[test]
fn minimum_matches_exhaustive_subsets() {
    // Every four-row leader with values 0..3 and every possible trailing total.
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let mut cases = Vec::new();
    let mut values = Vec::new();
    let mut queries = String::new();
    for code in 1..256 {
        let amounts = [code % 4, code / 4 % 4, code / 16 % 4, code / 64 % 4];
        let total: i32 = amounts.iter().sum();
        for rival in 0..total {
            let id = cases.len();
            let gap = total - rival;
            let minimum = (1u32..16)
                .filter(|mask| {
                    amounts
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| mask & (1 << i) != 0)
                        .map(|(_, v)| v)
                        .sum::<i32>()
                        >= gap
                })
                .map(u32::count_ones)
                .min()
                .unwrap();
            cases.push((amounts, rival, minimum));
            for (i, n) in amounts.iter().enumerate() {
                values.push(format!("({},{id},1,{n})", id * 5 + i));
            }
            values.push(format!("({},{id},2,{rival})", id * 5 + 4));
            queries.push_str(&format!(
                "SELECT STABILITY(g,v) FROM t WHERE sample={id};\n"
            ));
        }
    }
    let sql = format!(
        "CREATE TABLE t(id INT PRIMARY KEY,sample INT,g INT,v INT); INSERT INTO t VALUES {}; CREATE INDEX ix ON t(sample);",
        values.join(",")
    );
    common::query(&db, &sql, true);
    let output = common::query(&db, &queries, true);
    let results = output.lines().skip(1).step_by(2).collect::<Vec<_>>();
    assert_eq!(results.len(), cases.len());
    for (id, (line, (amounts, rival, minimum))) in results.iter().zip(cases).enumerate() {
        let cells = line.split('\t').collect::<Vec<_>>();
        assert_eq!(cells[6], minimum.to_string(), "{amounts:?} rival={rival}");
        let ids: Vec<[usize; 1]> = serde_json::from_str(cells[8]).unwrap();
        assert_eq!(ids.len(), minimum as usize);
        let removed = ids
            .into_iter()
            .map(|[pk]| amounts[pk - id * 5])
            .sum::<i32>();
        assert_eq!(removed.to_string(), cells[7]);
        assert!(amounts.iter().sum::<i32>() - removed <= rival);
    }
}
