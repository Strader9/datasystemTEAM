use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn engine(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn preview_and_import_preserve_text_and_rollback_all_batches() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let file = root.path().join("运单.csv");
    let preview = Path::new("--preview-file");
    let import = Path::new("--import-file");
    let table = Path::new("运单");
    fs::write(
        &file,
        "\u{feff}id,code,note\r\n42,007,\"第一行,\n第二行\"\r\n",
    )
    .unwrap();
    let output = engine(&[preview, &file]);
    assert!(output.status.success());
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(data["rows"][0], json!(["42", "007", "第一行,\n第二行"]));
    assert_eq!(data["columns"][1]["kind"], "Text");
    assert!(engine(&[import, &db, table, &file]).status.success());
    assert!(!engine(&[import, &db, table, &file]).status.success());
    let bad = root.path().join("bad.csv");
    fs::write(
        &bad,
        format!(
            "id,note\n{}2000,{}",
            "1,ok\n".repeat(1024),
            "z".repeat(6000)
        ),
    )
    .unwrap();
    let failed = Path::new("failed");
    assert!(!engine(&[import, &db, failed, &bad]).status.success());
    assert!(engine(&[import, &db, failed, &file]).status.success());
    let jsonfile = root.path().join("numbers.json");
    fs::write(&jsonfile, r#"[{"v":9223372036854775808123456789}]"#).unwrap();
    let data: Value = serde_json::from_slice(&engine(&[preview, &jsonfile]).stdout).unwrap();
    assert_eq!(data["rows"][0][0], "9223372036854775808123456789");
    fs::write(&jsonfile, r#"[{"id":1},{"id":null}]"#).unwrap();
    assert!(!engine(&[preview, &jsonfile]).status.success());
}

#[test]
fn streamed_load_and_external_index_match_scan() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("scale");
    let path = temp.path().join("data.csv");
    let mut csv = String::from("id,code\n");
    for i in 0..20001 {
        csv.push_str(&format!(
            "{},{}\n",
            (i * 1777) % 391,
            if i == 20000 { "007" } else { "123" }
        ));
    }
    fs::write(&path, csv).unwrap();
    let out = engine(&[Path::new("--import-file"), &db, Path::new("t"), &path]);
    assert!(out.status.success(), "{out:?}");
    let dir = db.join(fs::read_to_string(db.join("current-generation")).unwrap());
    assert_eq!(
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".rows"))
            .count(),
        1
    );
    let script = temp.path().join("query.sql");
    let run = |sql: &str| {
        fs::write(&script, sql).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .env("DATASYSTEM_INDEX_RUN_KEYS", "153")
            .arg(&db)
            .arg(&script)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let sql = "SELECT id,code FROM t WHERE id IN (2,173,387) ORDER BY id,code;";
    let baseline = run(sql);
    run("CREATE INDEX ix ON t(id);");
    assert_eq!(run(sql), baseline);
    assert!(run(&format!("EXPLAIN ANALYZE {sql}")).contains("B+ Tree"));
    assert_eq!(
        run("SELECT COUNT(*) AS n FROM t WHERE code='007';"),
        "n\n1\n"
    );
}
