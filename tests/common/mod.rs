use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

pub fn execute(db: &Path, sql: &str, indexed: bool) -> Output {
    let script = db.with_extension("sql");
    fs::write(&script, sql).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_datasystem_team"));
    if !indexed {
        cmd.arg("--no-index");
    }
    cmd.arg(db).arg(script).output().unwrap()
}

#[track_caller]
pub fn query(db: &Path, sql: &str, indexed: bool) -> String {
    let output = execute(db, sql, indexed);
    assert!(
        output.status.success(),
        "SQL failed: {sql}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
