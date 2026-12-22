use serde_json::{Value, json};
use std::path::Path;

pub(crate) fn compact() -> bool {
    match std::env::var("DATASYSTEM_PROFILE").as_deref() {
        Ok("compact") => true,
        Ok("standard") => false,
        _ => cfg!(any(
            target_pointer_width = "32",
            target_os = "ios",
            target_os = "android"
        )),
    }
}
pub(crate) fn default_limit(standard: usize, small: usize) -> usize {
    if compact() { small } else { standard }
}

#[cfg(not(target_os = "wasi"))]
fn probe(base: &Path) -> std::io::Result<Value> {
    use std::fs::{File, OpenOptions};
    let dir = tempfile::Builder::new()
        .prefix("scale-check-")
        .tempdir_in(base)?;
    let path = dir.path().join("锁-test");
    let other = dir.path().join("next");
    let f = File::create(&path)?;
    f.sync_all()?;
    f.lock()?;
    let second = OpenOptions::new().read(true).write(true).open(&path)?;
    let exclusive = matches!(second.try_lock(), Err(std::fs::TryLockError::WouldBlock));
    drop(second);
    drop(f);
    let hardlinks = std::fs::hard_link(&path, dir.path().join("link")).is_ok();
    std::fs::write(&other, b"test")?;
    let replace = std::fs::rename(&other, &path).is_ok() && std::fs::read(path)? == b"test";
    dir.close()?;
    Ok(
        json!({"exclusive_lock":exclusive,"hard_links":hardlinks,"replace":replace,"sync_file":true}),
    )
}
pub(crate) fn capabilities(base: Option<&Path>) -> Value {
    let linux_id = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|s| {
                s.lines().find_map(|l| {
                    l.strip_prefix("ID=")
                        .map(|x| x.trim_matches('"').to_owned())
                })
            })
    } else {
        None
    };
    #[cfg(not(target_os = "wasi"))]
    let filesystem = base.map(|p| probe(p).unwrap_or_else(|e| json!({"error":e.to_string()})));
    #[cfg(target_os = "wasi")]
    let filesystem = base.map(|_| json!({"error":"filesystem probe requires native target"}));
    json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"linux_id":linux_id,
 "pointer_bits":usize::BITS,"endian":if cfg!(target_endian="little"){"little"}else{"big"},
 "disk_endian":"little","page_size":crate::storage::PAGE_SIZE,
 "parallelism":std::thread::available_parallelism().ok().map(|v|v.get()),
 "native_solver":!cfg!(target_os="wasi"),"profile":if compact(){"compact"}else{"standard"},
 "filesystem":filesystem})
}
