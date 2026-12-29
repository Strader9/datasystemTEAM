//! Page-image redo for immutable files. Only the manifest is switched in place.
use super::*;
#[cfg(target_os = "linux")]
pub mod scrub;
use std::time::SystemTime;
use tempfile::NamedTempFile;

#[derive(Clone, Serialize, Deserialize)]
struct Image {
    len: u64,
    modified: SystemTime,
    pages: Vec<u32>,
}
#[derive(Serialize, Deserialize)]
struct Log {
    generation: String,
    files: BTreeMap<String, Image>,
}

fn dir(base: &Path, name: &str) -> PathBuf {
    base.join(format!(".redo-{}", name.trim_start_matches(".generation-")))
}
pub(super) fn discard(base: &Path, name: &str) {
    let path = dir(base, name);
    if path.join(".journal").is_file() {
        let _ = fs::remove_dir_all(path);
    }
}
fn read_manifest(base: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    match fs::read(base.join(name)) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
// A healthy primary is already resident. Compare its mirror with bounded
// scratch space, including trailing bytes, before trusting the pair.
fn manifest_matches(base: &Path, name: &str, expected: &[u8]) -> Result<bool> {
    use std::io::{ErrorKind, Read};
    let mut file = match File::open(base.join(name)) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let mut buffer = vec![0u8; 65536];
    for chunk in expected.chunks(buffer.len()) {
        match file.read_exact(&mut buffer[..chunk.len()]) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e.into()),
        }
        if &buffer[..chunk.len()] != chunk {
            return Ok(false);
        }
    }
    Ok(file.read(&mut buffer[..1])? == 0)
}

#[cfg(test)]
#[test]
fn mirror_comparison_checks_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let mut bytes = vec![7; 131073];
    assert!(!manifest_matches(dir.path(), "mirror", &bytes).unwrap());
    fs::write(&path, &bytes).unwrap();
    assert!(manifest_matches(dir.path(), "mirror", &bytes).unwrap());
    assert!(!manifest_matches(dir.path(), "mirror", &bytes[..131072]).unwrap());
    bytes[65536] ^= 1;
    assert!(!manifest_matches(dir.path(), "mirror", &bytes).unwrap());
    fs::write(path, &bytes[..131072]).unwrap();
    assert!(!manifest_matches(dir.path(), "mirror", &bytes).unwrap());
}

fn load(base: &Path) -> Result<Option<Log>> {
    // Preserve legacy and degraded recovery rules on a missing or bad pair.
    #[cfg(target_os = "linux")]
    if large_manifest(base)
        && let Ok(log) = scrub::read_log(base)
    {
        return Ok(Some(log));
    }
    Ok(inspect(base)?.map(|(log, _, _)| log))
}

// The primary rename commits. A mirror from an older generation must
// never roll back an acknowledged pointer when the primary is unreadable.
fn inspect(base: &Path) -> Result<Option<(Log, Vec<u8>, bool)>> {
    let required = base.join(".wal-required").try_exists()?;
    let primary = read_manifest(base, "commit.wal")?;
    let present = primary.is_some();
    if let Some(b) = primary
        && let Ok(log) = decode(&b)
    {
        let degraded = !manifest_matches(base, "commit.mirror", &b)?;
        return Ok(Some((log, b, degraded)));
    }
    if let Some(b) = read_manifest(base, "commit.mirror")? {
        let log = decode(&b)?;
        if let Some(pointer) = read_manifest(base, "current-generation")?
            && pointer != log.generation.as_bytes()
        {
            return Err("WAL mirror conflicts with generation pointer".into());
        }
        return Ok(Some((log, b, true)));
    }
    if present {
        return Err("invalid commit WAL checksum".into());
    }
    if required {
        return Err("both commit manifests missing; restore a verified backup".into());
    }
    Ok(None)
}

fn require_wal(base: &Path) -> Result<()> {
    let marker = base.join(".wal-required");
    if !marker.try_exists()? {
        File::create_new(marker)?.sync_all()?;
    }
    Ok(())
}

fn decode(b: &[u8]) -> Result<Log> {
    if b.starts_with(b"DSW1 ") {
        let data = std::str::from_utf8(b)?;
        let name = data
            .split_whitespace()
            .nth(1)
            .ok_or("truncated commit WAL")?;
        if generation_name(name)
            && data == format!("DSW1 {name} {:08x}\n", page_checksum(name.as_bytes()))
        {
            return Ok(Log {
                generation: name.into(),
                files: BTreeMap::new(),
            });
        }
        return Err("invalid commit WAL checksum".into());
    }
    if b.len() < 8 || &b[..4] != b"DSW2" || b[4..8] != crc32fast::hash(&b[8..]).to_le_bytes() {
        return Err("invalid commit WAL checksum".into());
    }
    validate_log(serde_json::from_slice(&b[8..])?)
}

fn validate_log(log: Log) -> Result<Log> {
    if !generation_name(&log.generation)
        || log.files.iter().any(|(n, i)| {
            n.is_empty()
                || n.starts_with('.')
                || !n
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
                || i.pages.len() as u64 != i.len.div_ceil(PAGE_SIZE as u64)
        })
    {
        return Err("invalid WAL manifest".into());
    }
    Ok(log)
}

#[cfg(not(windows))]
pub(crate) fn replace(tmp: NamedTempFile, path: &Path) -> Result<()> {
    tmp.persist(path)?;
    Ok(())
}
#[cfg(windows)]
pub(crate) fn replace(tmp: NamedTempFile, path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let source = tmp.into_temp_path();
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (from, to) = (wide(&source), wide(path));
    // Retry only a failed rename of this exact staged file. Never replay
    // SQL or restart a transaction after publishing a WAL record.
    for delay in [0, 1, 2, 4, 8, 16, 32] {
        if delay > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay))
        }
        // SAFETY: paths are owned NUL-terminated UTF-16 buffers on one volume.
        if unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } != 0
        {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if delay == 32 || !matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
            return Err(error.into());
        }
    }
    unreachable!()
}

fn copy_pages(path: &Path, dest: impl Write) -> Result<Image> {
    copy_open(File::open(path)?, dest)
}

fn copy_open(file: File, mut dest: impl Write) -> Result<Image> {
    let mut input = std::io::BufReader::new(file);
    let meta = input.get_ref().metadata()?;
    let mut left = meta.len();
    let mut buf = [0u8; PAGE_SIZE];
    let mut pages = Vec::new();
    while left > 0 {
        let page = &mut buf[..left.min(PAGE_SIZE as u64) as usize];
        input.read_exact(page)?;
        pages.push(crc32fast::hash(page));
        dest.write_all(page)?;
        left -= page.len() as u64;
    }
    dest.flush()?;
    Ok(Image {
        len: meta.len(),
        modified: meta.modified()?,
        pages,
    })
}

fn synced(base: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut tmp = commit_temp(base)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

// Produce both temporary WALs from one bounded serialization buffer.
struct WalPair<'a> {
    files: &'a mut [NamedTempFile; 2],
    hash: crc32fast::Hasher,
}

impl Write for WalPair<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        for file in &mut *self.files {
            file.write_all(data)?;
        }
        self.hash.update(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        for file in &mut *self.files {
            file.flush()?;
        }
        Ok(())
    }
}

pub(super) fn prepare(base: &Path, published: &Path) -> Result<[NamedTempFile; 2]> {
    let generation = published
        .file_name()
        .unwrap()
        .to_str()
        .ok_or("invalid generation")?
        .to_owned();
    let redo = dir(base, &generation);
    fs::create_dir(&redo)?;
    File::create_new(redo.join(".journal"))?.sync_all()?;
    let mut previous = load(base)?;
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(published)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "invalid filename")?;
        let dest = redo.join(&name);
        // Only link WAL to WAL, never WAL to live data.
        let image = if let Some(old) = &mut previous
            && let Some(img) = old.files.remove(&name)
            && same_file::is_same_file(entry.path(), base.join(&old.generation).join(&name))
                .unwrap_or(false)
            && fs::hard_link(dir(base, &old.generation).join(&name), &dest).is_ok()
        {
            img
        } else {
            let output = File::create_new(&dest)?;
            let image = copy_pages(&entry.path(), std::io::BufWriter::new(&output))?;
            output.sync_all()?;
            image
        };
        files.insert(name, image);
    }
    sync_directory(&redo)?;
    sync_directory(base)?;
    failpoint("after_frames");
    drop(previous);
    let mut pair = [commit_temp(base)?, commit_temp(base)?];
    for file in &mut pair {
        file.write_all(&[0; 8])?;
    }
    let mut sink = WalPair {
        files: &mut pair,
        hash: crc32fast::Hasher::new(),
    };
    {
        let mut out = std::io::BufWriter::with_capacity(65536, &mut sink);
        serde_json::to_writer(&mut out, &Log { generation, files })?;
        out.flush()?;
    }
    let crc = sink.hash.finalize().to_le_bytes();
    for file in &mut pair {
        file.rewind()?;
        file.write_all(b"DSW2")?;
        file.write_all(&crc)?;
        file.as_file().sync_all()?;
    }
    Ok(pair)
}

pub(super) fn publish(base: &Path, [primary, mirror]: [NamedTempFile; 2]) -> Result<()> {
    replace(primary, &base.join("commit.wal"))?;
    let finish = || -> Result<()> {
        sync_directory(base)?;
        failpoint("after_primary");
        replace(mirror, &base.join("commit.mirror"))?;
        require_wal(base)?;
        sync_directory(base)?;
        #[cfg(unix)]
        if let Some(parent) = base.canonicalize()?.parent() {
            sync_directory(parent)?;
        }
        Ok(())
    };
    finish().map_err(|e| format!("commit outcome uncertain, reopen database: {e}").into())
}

// Only the writer under the publication lock may retire a checkpoint.
pub(super) fn cleanup(base: &Path, keep: &Path) -> Result<()> {
    let active = keep
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| dir(base, s));
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        let path = entry.path();
        // Only reached with publication and exclusive preparation locks.
        // Generic temporary files may belong to another subsystem.
        if entry.file_type()?.is_file()
            && entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix(COMMIT_TEMP))
                .is_some_and(|s| s.len() == 6 && valid_suffix(s))
        {
            let _ = fs::remove_file(&path);
        }
        if entry.file_type()?.is_dir()
            && Some(&path) != active.as_ref()
            && entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix(".redo-"))
                .is_some_and(|s| s.len() == 6 && valid_suffix(s))
            && path.join(".journal").is_file()
        {
            let _ = fs::remove_dir_all(path);
        }
    }
    Ok(())
}

pub(super) fn committed(base: &Path) -> Result<PathBuf> {
    match load(base)? {
        Some(m) if base.join(&m.generation).is_dir() => Ok(base.join(m.generation)),
        Some(_) => Err("missing committed WAL generation".into()),
        None => current_generation(base),
    }
}

fn suspicious(file: &Path, img: &Image) -> bool {
    !fs::metadata(file).is_ok_and(|m| m.len() == img.len && m.modified().ok() == Some(img.modified))
}
fn missing_or_short(file: &Path, img: &Image) -> bool {
    !fs::symlink_metadata(file).is_ok_and(|m| m.is_file() && m.len() == img.len)
}
fn verified(file: &Path, img: &Image) -> Result<bool> {
    if !file.is_file() {
        return Ok(false);
    }
    let mut input = std::io::BufReader::new(File::open(file)?);
    if input.get_ref().metadata()?.len() != img.len {
        return Ok(false);
    }
    let mut buf = [0; PAGE_SIZE];
    let mut left = img.len;
    for expected in &img.pages {
        let page = &mut buf[..left.min(PAGE_SIZE as u64) as usize];
        input.read_exact(page)?;
        if crc32fast::hash(page) != *expected {
            return Ok(false);
        }
        left -= page.len() as u64;
    }
    Ok(left == 0 && input.read(&mut buf[..1])? == 0)
}

// During repair, unreadable media may still have a valid alternate page.
// Propagate access errors and resource exhaustion instead of replacing files.
fn repair_check(result: Result<bool>) -> Result<bool> {
    if let Err(error) = &result
        && let Some(io) = error.downcast_ref::<std::io::Error>()
    {
        #[cfg(windows)]
        let media = matches!(io.raw_os_error(), Some(23 | 1117));
        #[cfg(unix)]
        let media = io.raw_os_error() == Some(5);
        #[cfg(not(any(unix, windows)))]
        let media = false;
        if media || io.kind() == std::io::ErrorKind::UnexpectedEof {
            return Ok(false);
        }
    }
    result
}

#[test]
fn repair_only_retries_media_or_short_reads() {
    use std::io::{Error, ErrorKind};
    let check = |error: Error| repair_check(Err(error.into()));
    assert!(check(ErrorKind::PermissionDenied.into()).is_err());
    assert!(!check(ErrorKind::UnexpectedEof.into()).unwrap());
    #[cfg(unix)]
    assert!(!check(Error::from_raw_os_error(5)).unwrap());
    #[cfg(windows)]
    assert!(!check(Error::from_raw_os_error(1117)).unwrap());
}

// A torn write can damage different pages in the two copies. Never
// replace either file before a complete verified image has been staged.
fn reconstruct(stage: &Path, dest: &Path, alternate: &Path, img: &Image) -> Result<NamedTempFile> {
    let mut tmp = NamedTempFile::new_in(stage)?;
    let mut inputs = [File::open(dest).ok(), File::open(alternate).ok()];
    let mut buf = [0; PAGE_SIZE];
    for (index, crc) in img.pages.iter().enumerate() {
        let offset = index as u64 * PAGE_SIZE as u64;
        let page = &mut buf[..(img.len - offset).min(PAGE_SIZE as u64) as usize];
        if !inputs.iter_mut().flatten().any(|f| {
            f.seek(SeekFrom::Start(offset)).is_ok()
                && f.read_exact(page).is_ok()
                && crc32fast::hash(page) == *crc
        }) {
            return Err(format!(
                "WAL page checksum mismatch: {} page {index}",
                dest.display()
            )
            .into());
        }
        tmp.write_all(page)?;
    }
    tmp.as_file().set_modified(img.modified)?;
    tmp.as_file().sync_all()?;
    failpoint("after_repair_sync");
    if !verified(tmp.path(), img)? {
        return Err("reconstructed WAL image failed readback".into());
    }
    Ok(tmp)
}

fn repair(base: &Path, full: bool) -> Result<usize> {
    let lock = open_lock(&base.join("publication.lock"))?;
    lock.lock()?;
    let (m, bytes, degraded) = inspect(base)?.ok_or("no committed WAL")?;
    let full = full
        || degraded
        || read_manifest(base, "current-generation")?.as_deref() != Some(m.generation.as_bytes());
    let root = base.join(&m.generation);
    let redo = dir(base, &m.generation);
    if !root.is_dir() {
        if !redo.join(".journal").is_file() {
            return Err("missing committed generation and redo".into());
        }
        fs::create_dir(&root)?;
    }
    if fs::symlink_metadata(&root)?.file_type().is_symlink() {
        return Err("invalid generation link".into());
    }
    if !m.files.is_empty() {
        fs::create_dir_all(&redo)?;
        if fs::symlink_metadata(&redo)?.file_type().is_symlink() {
            return Err("invalid redo link".into());
        }
        if !redo.join(".journal").try_exists()? {
            File::create_new(redo.join(".journal"))?.sync_all()?;
        }
    }
    // Publication is locked until repair finishes. Use the existing snapshot
    // scavenger for orphaned work, never stage files in a committed directory.
    let stage = tempfile::Builder::new()
        .prefix(".snapshot-")
        .tempdir_in(base)?;
    File::create_new(stage.path().join(".reader-snapshot"))?;
    let mut repairs = Vec::new();
    let mut images = Vec::new();
    for (name, img) in &m.files {
        let dest = root.join(name);
        let source = redo.join(name);
        if !full && !suspicious(&dest, img) && !missing_or_short(&source, img) {
            continue;
        }
        let live_ok = repair_check(verified(&dest, img))?;
        if !live_ok {
            repairs.push((
                reconstruct(stage.path(), &dest, &source, img)?,
                dest.clone(),
            ));
        }
        if !repair_check(verified(&source, img))? {
            images.push((reconstruct(stage.path(), &source, &dest, img)?, source));
        }
    }
    if !images.is_empty() {
        for (tmp, dest) in images {
            replace(tmp, &dest)?;
        }
        sync_directory(&redo)?;
        failpoint("after_redo_repair");
    }
    let count = repairs.len();
    for (tmp, dest) in repairs {
        replace(tmp, &dest)?;
        failpoint("during_recovery");
    }
    sync_directory(&root)?;
    if degraded {
        for name in ["commit.wal", "commit.mirror"] {
            if !manifest_matches(base, name, &bytes)? {
                replace(synced(base, &bytes)?, &base.join(name))?;
                sync_directory(base)?;
            }
        }
    }
    require_wal(base)?;
    let mut ptr = commit_temp(base)?;
    ptr.write_all(m.generation.as_bytes())?;
    ptr.as_file().sync_all()?;
    replace(ptr, &base.join("current-generation"))?;
    sync_directory(base)?;
    Ok(count)
}

// The pointer is rewritten only after publishing or completing recovery.
// A pointer predating boot warrants a full scrub even when mtimes match.
#[cfg(windows)]
fn uptime() -> Option<std::time::Duration> {
    // SAFETY: GetTickCount64 takes no arguments and has no preconditions.
    Some(std::time::Duration::from_millis(unsafe {
        windows_sys::Win32::System::SystemInformation::GetTickCount64()
    }))
}

#[cfg(target_os = "linux")]
fn uptime() -> Option<std::time::Duration> {
    let text = fs::read_to_string("/proc/uptime").ok()?;
    std::time::Duration::try_from_secs_f64(text.split_whitespace().next()?.parse().ok()?).ok()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn uptime() -> Option<std::time::Duration> {
    None
}

fn predates_boot(base: &Path) -> bool {
    let Some(uptime) = uptime() else {
        return false;
    };
    fs::metadata(base.join("current-generation"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_none_or(|age| age >= uptime.saturating_sub(std::time::Duration::from_secs(1)))
}

pub(super) fn recover(base: &Path) -> Result<()> {
    if let Some((m, _, degraded)) = inspect(base)? {
        let root = base.join(&m.generation);
        let redo = dir(base, &m.generation);
        let reboot = predates_boot(base);
        if reboot
            || degraded
            || !root.is_dir()
            || (!m.files.is_empty() && !redo.join(".journal").is_file())
            || fs::read(base.join("current-generation")).ok().as_deref()
                != Some(m.generation.as_bytes())
            || m.files.iter().any(|(name, img)| {
                suspicious(&root.join(name), img) || missing_or_short(&redo.join(name), img)
            })
        {
            repair(base, reboot)?;
        }
    }
    Ok(())
}

// Require a settled DSW2 commit. Never repair or advance the source pointer.
fn settled(base: &Path) -> Result<(Log, Vec<u8>)> {
    let (m, bytes, degraded) = inspect(base)?.ok_or("no committed WAL")?;
    if degraded || fs::read(base.join("current-generation"))? != m.generation.as_bytes() {
        return Err("incomplete commit, run --recover first".into());
    }
    if !bytes.starts_with(b"DSW2") {
        return Err("verification requires a DSW2 commit".into());
    }
    validate_layout(base, &m)?;
    Ok((m, bytes))
}

#[cfg(target_os = "linux")]
fn large_manifest(base: &Path) -> bool {
    fs::metadata(base.join("commit.wal")).is_ok_and(|m| m.len() >= 65536)
}

fn verification_log(base: &Path) -> Result<Log> {
    #[cfg(target_os = "linux")]
    if large_manifest(base) {
        let log = scrub::read_log(base)?;
        if fs::read(base.join("current-generation"))? != log.generation.as_bytes() {
            return Err("incomplete commit, run --recover first".into());
        }
        validate_layout(base, &log)?;
        return Ok(log);
    }
    Ok(settled(base)?.0)
}

fn validate_layout(base: &Path, m: &Log) -> Result<()> {
    for root in [base.join(&m.generation), dir(base, &m.generation)] {
        if !fs::symlink_metadata(&root)?.is_dir() {
            return Err("invalid generation directory".into());
        }
        let redo = root == dir(base, &m.generation);
        if redo && !fs::symlink_metadata(root.join(".journal"))?.is_file() {
            return Err("invalid redo journal".into());
        }
        for entry in fs::read_dir(&root)? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| "invalid filename")?;
            if !(m.files.contains_key(&name) || redo && name == ".journal") {
                return Err(format!("unexpected file in committed generation: {name}").into());
            }
        }
        for name in m.files.keys() {
            if !fs::symlink_metadata(root.join(name))?.is_file() {
                return Err(format!("invalid database file: {name}").into());
            }
        }
    }
    Ok(())
}

// This cache is supplied only by the owner of the private replica workspace.
// Standalone verification, recovery and backups never consult it.
#[cfg(target_os = "linux")]
pub fn verify_publication(base: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    type Stamp = (u64, u64, u64, i64, i64, u32);
    let previous: BTreeMap<String, Stamp> = serde_json::from_reader(std::io::stdin().lock())?;
    let lock = File::open(base.join("publication.lock"))?;
    lock.lock_shared()?;
    let m = verification_log(base)?;
    let mut stamps = BTreeMap::new();
    let mut skipped = 0u64;
    let mut checked = 0u64;
    for (name, img) in &m.files {
        let mut checksum = crc32fast::Hasher::new();
        for page in &img.pages {
            checksum.update(&page.to_le_bytes());
        }
        let fingerprint = checksum.finalize();
        for (side, root) in [
            ("live", base.join(&m.generation)),
            ("redo", dir(base, &m.generation)),
        ] {
            let path = root.join(name);
            let key = format!("{side}/{name}");
            let stamp = || -> Result<Stamp> {
                let s = fs::symlink_metadata(&path)?;
                if !s.is_file() || s.len() != img.len {
                    return Err("invalid publication image".into());
                }
                Ok((
                    s.dev(),
                    s.ino(),
                    s.len(),
                    s.mtime(),
                    s.mtime_nsec(),
                    fingerprint,
                ))
            };
            let current = stamp()?;
            if current.1 != 0 && previous.get(&key) == Some(&current) {
                skipped += img.len;
            } else {
                if !verified(&path, img)? || current != stamp()? {
                    return Err(format!("publication checksum mismatch: {}", path.display()).into());
                }
                checked += img.len;
            }
            stamps.insert(key, current);
        }
    }
    serde_json::to_writer(
        std::io::stdout().lock(),
        &serde_json::json!({
            "generation":m.generation,"stamps":stamps,"checked":checked,"skipped":skipped
        }),
    )?;
    Ok(())
}

pub fn verify(base: &Path) -> Result<usize> {
    let lock = File::open(base.join("publication.lock"))?;
    lock.lock_shared()?;
    let m = verification_log(base)?;
    for root in [base.join(&m.generation), dir(base, &m.generation)] {
        for (name, img) in &m.files {
            let path = root.join(name);
            if !verified(&path, img)? {
                return Err(format!("WAL checksum mismatch: {}", path.display()).into());
            }
        }
    }
    Ok(m.files.len())
}

pub fn backup(base: &Path, target: &Path) -> Result<usize> {
    let base = base.canonicalize()?;
    let parent = target.parent().ok_or("invalid backup destination")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    if parent.canonicalize()?.starts_with(&base) {
        return Err("backup must be outside database".into());
    }
    let lock = File::open(base.join("publication.lock"))?;
    lock.lock_shared()?;
    let (m, bytes) = settled(&base)?;
    fs::create_dir(target)?;
    let staging = tempfile::Builder::new()
        .prefix(".partial-")
        .tempdir_in(target)?;
    let tmp = staging.path();
    // Pin immutable images under the same lifetime lock as SQL snapshots.
    // Without links, open handles keep unlinked immutable files readable.
    let snapshots = open_lock(&base.join("snapshots.lock"))?;
    snapshots.lock_shared()?;
    let pin = tempfile::Builder::new()
        .prefix(".snapshot-")
        .tempdir_in(&base)?;
    File::create_new(pin.path().join(".reader-snapshot"))?;
    let mut handles = BTreeMap::new();
    let mut source = base.as_path();
    let link = || -> std::io::Result<()> {
        for root in [
            PathBuf::from(&m.generation),
            dir(Path::new(""), &m.generation),
        ] {
            fs::create_dir(pin.path().join(&root))?;
            for name in m.files.keys() {
                fs::hard_link(
                    base.join(&root).join(name),
                    pin.path().join(&root).join(name),
                )?;
            }
        }
        Ok(())
    };
    let fault = std::env::var("DATASYSTEM_TEST_FAILPOINT").unwrap_or_default();
    if fault != "pause_handle_backup" && link().is_ok() {
        source = pin.path();
    } else {
        for root in [base.join(&m.generation), dir(&base, &m.generation)] {
            for name in m.files.keys() {
                let path = root.join(name);
                let file = File::open(&path)?;
                handles.insert(path, file);
            }
        }
    }
    drop(lock);
    if matches!(
        fault.as_str(),
        "pause_pinned_backup" | "pause_handle_backup"
    ) {
        eprintln!("PINNED");
        std::io::stdin().read_exact(&mut [0])?;
    }
    for root in [
        PathBuf::from(&m.generation),
        dir(Path::new(""), &m.generation),
    ] {
        let out = tmp.join(&root);
        fs::create_dir(&out)?;
        for (name, img) in &m.files {
            let src = source.join(&root).join(name);
            let file = File::create_new(out.join(name))?;
            let input = match handles.remove(&src) {
                Some(handle) => handle,
                None => File::open(&src)?,
            };
            let check = copy_open(input, std::io::BufWriter::new(&file))?;
            if check.len != img.len || check.pages != img.pages {
                return Err(format!("WAL checksum mismatch: {}", src.display()).into());
            }
            file.set_modified(img.modified)?;
            file.sync_all()?;
        }
        if root != PathBuf::from(&m.generation) {
            File::create_new(out.join(".journal"))?.sync_all()?;
        }
        sync_directory(&out)?;
    }
    drop(pin);
    drop(snapshots);
    require_wal(tmp)?;
    for name in ["commit.wal", "commit.mirror"] {
        replace(synced(tmp, &bytes)?, &tmp.join(name))?;
    }
    replace(
        synced(tmp, m.generation.as_bytes())?,
        &tmp.join("current-generation"),
    )?;
    File::create_new(tmp.join("publication.lock"))?.sync_all()?;
    sync_directory(tmp)?;
    let count = verify(tmp)?;
    failpoint("before_backup_publish");
    fs::rename(tmp, target.join("db"))?;
    sync_directory(target)?;
    sync_directory(parent)?;
    Ok(count)
}

pub fn scrub(base: &Path) -> Result<usize> {
    if !base.join("commit.wal").is_file() && !base.join("commit.mirror").is_file() {
        return Err("no committed WAL".into());
    }
    let writer = open_lock(&base.join("database.lock"))?;
    writer.lock()?;
    let count = repair(base, true)?;
    // Explicit recovery may be the only successful writer between crashes.
    // Reuse the publication, snapshot and preparation guards used at commit.
    let publication = open_lock(&base.join("publication.lock"))?;
    publication.lock()?;
    Transaction::reclaim(base, &current_generation(base)?)?;
    Ok(count)
}
