use serde_json::Value;
use std::process::Command;
#[test]
fn probe_is_scoped_and_handles_unavailable_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let run = |p: &std::path::Path, profile: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_datasystem_team"))
            .arg("--capabilities")
            .arg(p)
            .env("DATASYSTEM_PROFILE", profile)
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let caps = run(tmp.path(), "compact");
    assert_eq!(caps["profile"], "compact");
    assert_eq!(caps["filesystem"]["exclusive_lock"], true, "{caps}");
    assert_eq!(caps["filesystem"]["replace"], true, "{caps}");
    assert_eq!(caps["pointer_bits"], usize::BITS);
    let missing = run(&tmp.path().join("missing"), "standard");
    assert_eq!(missing["profile"], "standard");
    assert!(missing["filesystem"]["error"].is_string());
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
}
