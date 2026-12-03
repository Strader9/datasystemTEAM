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
