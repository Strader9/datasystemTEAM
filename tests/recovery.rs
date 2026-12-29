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
        ("after_primary", 1, 1),
        ("after_wal", 2, 2),
        ("after_publish", 3, 3),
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
    let unrelated = db.join(".pending-commit-user-note");
    std::fs::write(&unrelated, "keep").unwrap();
    run("UPDATE t SET id=id WHERE id=99;");
    assert_eq!(std::fs::read_to_string(&unrelated).unwrap(), "keep");
    assert!(!std::fs::read_dir(&db).unwrap().flatten().any(|entry| {
        let name = entry.file_name();
        name.to_string_lossy().starts_with(".pending-commit-") && entry.path() != unrelated
    }));
    for prefix in [".snapshot-", ".generation-", ".redo-"] {
        let count = std::fs::read_dir(&db)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
            .count();
        assert_eq!(count, usize::from(prefix != ".snapshot-"), "{prefix}");
    }
    std::fs::remove_file(db.join("current-generation")).unwrap();
    assert_eq!(run("SELECT id FROM t ORDER BY id;"), "id\n1\n2\n3\n");
    assert!(db.join("current-generation").is_file());
    std::fs::write(db.join("commit.wal"), "DSW1 .generation-bad 00000000").unwrap();
    assert_eq!(run("SELECT id FROM t ORDER BY id;"), "id\n1\n2\n3\n");
    assert_eq!(
        std::fs::read(db.join("commit.wal")).unwrap(),
        std::fs::read(db.join("commit.mirror")).unwrap()
    );
    std::fs::write(db.join("commit.wal"), b"DSW2").unwrap();
    std::fs::write(db.join("commit.mirror"), b"DSW2").unwrap();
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
    let stamp = fs::metadata(&rows).unwrap().modified().unwrap();
    fs::write(&rows, &corrupt).unwrap();
    fs::File::options()
        .write(true)
        .open(&rows)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    fs::remove_file(db.join("commit.mirror")).unwrap();
    assert_eq!(run("SELECT COUNT(*) AS n FROM t;"), "n\n3\n");
    assert_eq!(fs::read(&rows).unwrap(), data);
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

#[test]
fn normal_open_restores_truncated_and_missing_redo_without_pointer_loss() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    query(
        &db,
        "CREATE TABLE t(k INT); INSERT INTO t VALUES(17);",
        true,
    );
    let name = fs::read_to_string(db.join("current-generation")).unwrap();
    let redo = db.join(name.replace(".generation-", ".redo-"));
    let schema = fs::read_dir(&redo)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|file| file.extension().is_some_and(|ext| ext == "schema"))
        .unwrap();
    let original = fs::read(&schema).unwrap();
    for truncate in [true, false] {
        if truncate {
            fs::write(&schema, &original[..1]).unwrap();
        } else {
            fs::remove_file(&schema).unwrap();
        }
        assert_eq!(query(&db, "SELECT k FROM t;", true), "k\n17\n");
        assert_eq!(fs::read(&schema).unwrap(), original);
    }
}

#[test]
fn complementary_torn_pages_rebuild_both_files() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    let vals = (0..1200)
        .map(|i| format!("({i})"))
        .collect::<Vec<_>>()
        .join(",");
    query(
        &db,
        &format!("CREATE TABLE t(k INT); INSERT INTO t VALUES {vals};"),
        true,
    );
    let name = fs::read_to_string(db.join("current-generation")).unwrap();
    let live = fs::read_dir(db.join(&name))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.metadata().unwrap().len() >= 8192
                && p.extension().unwrap().to_string_lossy().starts_with("rows")
        })
        .unwrap();
    let redo = db
        .join(name.replace(".generation-", ".redo-"))
        .join(live.file_name().unwrap());
    let bytes = fs::read(&live).unwrap();
    let mut damaged = bytes.clone();
    damaged[42] ^= 7;
    fs::write(&live, &damaged).unwrap();
    fs::write(&redo, &bytes[..4096]).unwrap();
    fs::remove_file(db.join("current-generation")).unwrap();
    let engine = env!("CARGO_BIN_EXE_datasystem_team");
    let interrupted = std::process::Command::new(engine)
        .arg("--recover")
        .arg(&db)
        .env("DATASYSTEM_TEST_FAILPOINT", "after_repair_sync")
        .status()
        .unwrap();
    assert_eq!(interrupted.code(), Some(86));
    assert_eq!(fs::read(&live).unwrap(), damaged);
    assert_eq!(fs::read(&redo).unwrap(), &bytes[..4096]);
    let status = std::process::Command::new(engine)
        .arg("--recover")
        .arg(&db)
        .env("DATASYSTEM_TEST_FAILPOINT", "after_redo_repair")
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(86));
    assert_eq!(
        query(&db, "SELECT COUNT(*) AS n FROM t;", true),
        "n\n1200\n"
    );
    assert_eq!(fs::read(live).unwrap(), bytes);
    assert_eq!(fs::read(redo).unwrap(), bytes);
    assert!(
        std::process::Command::new(engine)
            .arg("--verify")
            .arg(&db)
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn preboot_pointer_triggers_scrub_even_with_unchanged_page_metadata() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("db");
    query(&db, "CREATE TABLE t(k INT); INSERT INTO t VALUES(7);", true);
    let ptr = db.join("current-generation");
    let live = db.join(fs::read_to_string(&ptr).unwrap());
    let rows = fs::read_dir(&live)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|p| {
            p.extension()
                .is_some_and(|e| e.to_string_lossy().starts_with("rows"))
                && p.metadata().unwrap().len() > 0
        })
        .unwrap();
    let stamp = fs::metadata(&rows).unwrap().modified().unwrap();
    let data = fs::read(&rows).unwrap();
    let mut corrupt = data.clone();
    corrupt[20] ^= 32;
    fs::write(&rows, corrupt).unwrap();
    let set_time = |p: &std::path::Path, t| {
        fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(t)
            .unwrap()
    };
    set_time(&rows, stamp);
    set_time(&ptr, std::time::SystemTime::UNIX_EPOCH);
    assert_eq!(query(&db, "SELECT k FROM t;", true), "k\n7\n");
    assert_eq!(fs::read(&rows).unwrap(), data);
    assert!(fs::metadata(ptr).unwrap().modified().unwrap() > std::time::SystemTime::UNIX_EPOCH);
}
