use serde_json::{Value, json};
use std::path::Path;

pub(crate) fn compact() -> bool {
    if LOW.get() {
        return true;
    }
    match std::env::var("DATASYSTEM_PROFILE").as_deref() {
        Ok("compact") => true,
        Ok("standard") => false,
        _ => {
            detected_ram().is_some_and(|n| n <= 512 * 1024 * 1024)
                || cfg!(any(
                    target_pointer_width = "32",
                    target_os = "ios",
                    target_os = "android"
                ))
        }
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
    let linux_id = distro();
    #[cfg(not(target_os = "wasi"))]
    let filesystem = base.map(|p| probe(p).unwrap_or_else(|e| json!({"error":e.to_string()})));
    #[cfg(target_os = "wasi")]
    let filesystem = base.map(|_| json!({"error":"filesystem probe requires native target"}));
    json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"linux_id":linux_id,
 "pointer_bits":usize::BITS,"endian":if cfg!(target_endian="little"){"little"}else{"big"},
 "disk_endian":"little","page_size":crate::storage::PAGE_SIZE,
 "parallelism":std::thread::available_parallelism().ok().map(|v|v.get()),
 "native_solver":!cfg!(target_os="wasi"),"profile":if compact(){"compact"}else{"standard"},
 "filesystem":filesystem,"memory_hint_bytes":detected_ram(),"request_api":1})
}
thread_local! {static LOW:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
pub(crate) struct CompactGuard(bool);
impl Drop for CompactGuard {
    fn drop(&mut self) {
        LOW.set(self.0)
    }
}
pub(crate) fn constrain(enabled: bool) -> CompactGuard {
    CompactGuard(LOW.replace(enabled || LOW.get()))
}

fn id_from(text: &str) -> Option<String> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("ID="))
        .map(|x| x.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
        .find(|s| !s.is_empty())
}
fn distro() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    ["/etc/os-release", "/usr/lib/os-release"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok().and_then(|s| id_from(&s)))
}
fn ram_limit(meminfo: &str, cgroup: &str) -> Option<u64> {
    let physical = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| {
            rest.split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()?
                .checked_mul(1024)
        });
    physical
        .into_iter()
        .chain(cgroup.trim().parse::<u64>().ok())
        .filter(|n| *n > 0)
        .min()
}
fn detected_ram() -> Option<u64> {
    static CACHE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return None;
        }
        ram_limit(
            &std::fs::read_to_string("/proc/meminfo").unwrap_or_default(),
            &std::fs::read_to_string("/sys/fs/cgroup/memory.max").unwrap_or_default(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn probe_inputs() {
        for id in ["uos", "kylin", "openeuler", "deepin", "openkylin"] {
            assert_eq!(
                id_from(&format!("NAME='test'\nID=\"{}\"\n", id.to_uppercase())).as_deref(),
                Some(id)
            )
        }
        assert_eq!(ram_limit("MemTotal: 1024 kB", "max"), Some(1048576));
        assert_eq!(ram_limit("MemTotal: 999999 kB", "67108864"), Some(67108864));
        assert_eq!(ram_limit("", "max"), None);
        assert!(!LOW.get());
        {
            let _guard = constrain(true);
            assert!(compact());
            assert!(!std::thread::spawn(|| LOW.get()).join().unwrap());
        }
        assert!(!LOW.get());
    }
}
