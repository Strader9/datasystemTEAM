//! Physical redo for the only in-place metadata change in the shadow-page store.
//! The last committed generation is retained as a one-record checkpoint.
use super::*;

pub(super) fn log(base: &Path, published: &Path) -> Result<()> {
    let name = published
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid WAL generation")?;
    let mut record = tempfile::NamedTempFile::new_in(base)?;
    writeln!(record, "DSW1 {name} {:08x}", page_checksum(name.as_bytes()))?;
    record.as_file().sync_all()?;
    record.persist(base.join("commit.wal"))?;
    sync_directory(base).map_err(|e| format!("commit outcome uncertain, reopen database: {e}"))?;
    Ok(())
}

fn read(base: &Path) -> Result<Option<String>> {
    let data = match fs::read_to_string(base.join("commit.wal")) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut parts = data.split_whitespace();
    let name = parts.nth(1).ok_or("truncated commit WAL")?;
    if !generation_name(name)
        || data != format!("DSW1 {name} {:08x}\n", page_checksum(name.as_bytes()))
    {
        return Err("invalid commit WAL checksum".into());
    }
    Ok(Some(name.to_owned()))
}

// Under the publication lock a writer cannot replace the log or reclaim this generation.
pub(super) fn committed(base: &Path) -> Result<PathBuf> {
    match read(base)? {
        Some(name) if base.join(&name).is_dir() => Ok(base.join(name)),
        Some(_) => Err("missing committed WAL generation".into()),
        None => current_generation(base),
    }
}

pub(super) fn recover(base: &Path) -> Result<()> {
    let pointer = base.join("current-generation");
    if let Some(name) = read(base)?
        && fs::read(&pointer).ok().as_deref() != Some(name.as_bytes())
    {
        let lock = open_lock(&base.join("publication.lock"))?;
        lock.lock()?;
        // Another process may already have repaired it or committed a newer generation.
        let target = committed(base)?;
        let mut tmp = tempfile::NamedTempFile::new_in(base)?;
        tmp.write_all(target.file_name().unwrap().as_encoded_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(pointer)?;
        sync_directory(base)?;
    }
    Ok(())
}
