//! Page-image redo for immutable files. Only the manifest is switched in place.
use super::*;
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
fn load(base: &Path) -> Result<Option<Log>> {
    let b = match fs::read(base.join("commit.wal")) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if b.starts_with(b"DSW1 ") {
        let data = std::str::from_utf8(&b)?;
        let name = data
            .split_whitespace()
            .nth(1)
            .ok_or("truncated commit WAL")?;
        if generation_name(name)
            && data == format!("DSW1 {name} {:08x}\n", page_checksum(name.as_bytes()))
        {
            return Ok(Some(Log {
                generation: name.into(),
                files: BTreeMap::new(),
            }));
        }
        return Err("invalid commit WAL checksum".into());
    }
    if b.len() < 8 || &b[..4] != b"DSW2" || b[4..8] != crc32fast::hash(&b[8..]).to_le_bytes() {
        return Err("invalid commit WAL checksum".into());
    }
    let log: Log = serde_json::from_slice(&b[8..])?;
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
    Ok(Some(log))
}

#[cfg(not(windows))]
pub(super) fn replace(tmp: NamedTempFile, path: &Path) -> Result<()> {
    tmp.persist(path)?;
    Ok(())
}
#[cfg(windows)]
pub(super) fn replace(tmp: NamedTempFile, path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let source = tmp.into_temp_path();
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (from, to) = (wide(&source), wide(path));
    // SAFETY: both paths are owned NUL-terminated UTF-16 buffers on the same volume.
    if unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn copy_pages(path: &Path, mut dest: impl Write) -> Result<Image> {
    let mut input = std::io::BufReader::new(File::open(path)?);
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

pub(super) fn prepare(base: &Path, published: &Path) -> Result<NamedTempFile> {
    let generation = published
        .file_name()
        .unwrap()
        .to_str()
        .ok_or("invalid generation")?
        .to_owned();
    let redo = dir(base, &generation);
    fs::create_dir(&redo)?;
    File::create_new(redo.join(".journal"))?.sync_all()?;
    let previous = load(base)?;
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
        let image = if let Some(old) = &previous
            && let Some(img) = old.files.get(&name)
            && same_file::is_same_file(entry.path(), base.join(&old.generation).join(&name))
                .unwrap_or(false)
            && fs::hard_link(dir(base, &old.generation).join(&name), &dest).is_ok()
        {
            img.clone()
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
    let bytes = serde_json::to_vec(&Log { generation, files })?;
    let mut tmp = NamedTempFile::new_in(base)?;
    tmp.write_all(b"DSW2")?;
    tmp.write_all(&crc32fast::hash(&bytes).to_le_bytes())?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

pub(super) fn publish(base: &Path, tmp: NamedTempFile) -> Result<()> {
    replace(tmp, &base.join("commit.wal"))?;
    sync_directory(base).map_err(|e| format!("commit outcome uncertain, reopen database: {e}"))?;
    Ok(())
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
fn verified(file: &Path, img: &Image) -> Result<bool> {
    if !file.is_file() {
        return Ok(false);
    }
    let check = copy_pages(file, std::io::sink())?;
    Ok(check.len == img.len && check.pages == img.pages)
}

fn repair(base: &Path, full: bool) -> Result<usize> {
    let lock = open_lock(&base.join("publication.lock"))?;
    lock.lock()?;
    let m = load(base)?.ok_or("no committed WAL")?;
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
    let mut repairs = Vec::new();
    for (name, img) in &m.files {
        let dest = root.join(name);
        let source = redo.join(name);
        if !full && !suspicious(&dest, img) {
            continue;
        }
        if verified(&dest, img)? {
            if full && !verified(&source, img)? {
                return Err(format!("invalid WAL image for {name}").into());
            }
            continue;
        }
        let mut tmp = NamedTempFile::new_in(&root)?;
        let copy = copy_pages(&source, std::io::BufWriter::new(&mut tmp))?;
        if copy.pages != img.pages || copy.len != img.len {
            return Err(format!("WAL page checksum mismatch: {name}").into());
        }
        tmp.as_file().set_modified(img.modified)?;
        tmp.as_file().sync_all()?;
        repairs.push((tmp, dest));
    }
    let count = repairs.len();
    for (tmp, dest) in repairs {
        replace(tmp, &dest)?;
        failpoint("during_recovery");
    }
    sync_directory(&root)?;
    let mut ptr = NamedTempFile::new_in(base)?;
    ptr.write_all(m.generation.as_bytes())?;
    ptr.as_file().sync_all()?;
    replace(ptr, &base.join("current-generation"))?;
    sync_directory(base)?;
    Ok(count)
}

pub(super) fn recover(base: &Path) -> Result<()> {
    if let Some(m) = load(base)? {
        let root = base.join(&m.generation);
        if !root.is_dir()
            || fs::read(base.join("current-generation")).ok().as_deref()
                != Some(m.generation.as_bytes())
            || m.files
                .iter()
                .any(|(name, img)| suspicious(&root.join(name), img))
        {
            repair(base, false)?;
        }
    }
    Ok(())
}

pub fn scrub(base: &Path) -> Result<usize> {
    if !base.join("commit.wal").is_file() {
        return Err("no committed WAL".into());
    }
    let writer = open_lock(&base.join("database.lock"))?;
    writer.lock()?;
    repair(base, true)
}
