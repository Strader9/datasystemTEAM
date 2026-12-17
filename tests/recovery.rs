mod common;
use common::{execute, query};
#[test]
fn redo_survives_interruption_before_and_after_pointer_switch() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let run = |sql| query(&db, sql, true);
    run("CREATE TABLE t(id INT); CREATE INDEX i ON t(id);");
    let script = root.path().join("fail.sql");
    for (phase, id, count) in [
        ("after_frames", 99, 0),
        ("before_publish", 1, 0),
        ("after_wal", 2, 1),
        ("after_publish", 3, 2),
    ] {
        std::fs::write(&script, format!("INSERT INTO t VALUES ({id});")).unwrap();
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .arg(&db)
            .arg(&script)
            .env("DATASYSTEM_TEST_FAILPOINT", phase)
            .output()
            .unwrap();
        assert_eq!(process.status.code(), Some(86));
        assert_eq!(
            run("SELECT COUNT(*) AS n FROM t WHERE id BETWEEN 1 AND 3;"),
            format!("n\n{count}\n")
        );
    }
    std::fs::remove_file(db.join("current-generation")).unwrap();
    assert_eq!(run("SELECT id FROM t ORDER BY id;"), "id\n2\n3\n");
    assert!(db.join("current-generation").is_file());
    std::fs::write(db.join("commit.wal"), "DSW1 .generation-bad 00000000").unwrap();
    assert!(!execute(&db, "SELECT id FROM t;", true).status.success());
}

#[test]
fn replay_repairs_pages_and_survives_a_second_crash() {
    use std::{fs, process::Command};
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    let run = |sql: &str| query(&db, sql, true);
    run(
        "CREATE TABLE t(k INT PRIMARY KEY); INSERT INTO t VALUES(1),(2); CREATE INDEX ix ON t(k); INSERT INTO t VALUES(3);",
    );
    let name = fs::read_to_string(db.join("current-generation")).unwrap();
    let live = db.join(&name);
    let find = |ext: &str| {
        fs::read_dir(&live)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().unwrap().to_string_lossy().starts_with(ext))
            .unwrap()
    };
    let rows = find("rows-");
    let index = find("idx-");
    let data = fs::read(&rows).unwrap();
    let mut corrupt = data.clone();
    corrupt[7] ^= 1;
    fs::write(&rows, &corrupt).unwrap();
    fs::remove_file(&index).unwrap();
    fs::write(find("schema"), "").unwrap();
    let recover = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_datasystem_team"));
        cmd.arg("--recover").arg(&db);
        cmd
    };
    let failure = recover()
        .env("DATASYSTEM_TEST_FAILPOINT", "during_recovery")
        .output()
        .unwrap();
    assert_eq!(failure.status.code(), Some(86), "{failure:?}");
    let second = recover().output().unwrap();
    assert!(second.status.success(), "{second:?}");
    assert_eq!(fs::read(&rows).unwrap(), data);
    assert!(index.is_file());
    assert_eq!(run("SELECT k FROM t ORDER BY k;"), "k\n1\n2\n3\n");
    fs::remove_dir_all(&live).unwrap();
    assert_eq!(run("SELECT k FROM t ORDER BY k;"), "k\n1\n2\n3\n");
    assert_eq!(
        String::from_utf8(recover().output().unwrap().stdout).unwrap(),
        "RECOVER repaired_files=0\n"
    );
    let redo = db
        .join(name.replace(".generation-", ".redo-"))
        .join(rows.file_name().unwrap());
    fs::write(&redo, b"bad log").unwrap();
    fs::write(&rows, b"broken").unwrap();
    assert!(!recover().output().unwrap().status.success());
    assert_eq!(fs::read(&rows).unwrap(), b"broken");
}
