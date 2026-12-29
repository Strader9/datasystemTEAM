use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Row = Vec<Value>;
pub type IndexRanges = BTreeMap<usize, Vec<(i64, i64)>>;
pub const PAGE_SIZE: usize = 4096;
const PAGE_DATA_END: usize = PAGE_SIZE - 4;
const CHECKSUM_FLAG: u16 = 1 << 15;

pub(crate) fn page_checksum(data: &[u8]) -> u32 {
    data.iter().fold(0x811c9dc5, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    })
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum Value {
    Int(i64),
    Text(String),
    Null,
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Int(n) => write!(f, "{n}"),
            Self::Text(s) => f.write_str(s),
            Self::Null => f.write_str("NULL"),
        }
    }
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Int,
    Text,
}

#[derive(Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    pub kind: Kind,
}

mod planner;
mod rules;
mod session;
mod versions;
#[cfg(not(target_os = "wasi"))]
pub(crate) mod wal;
pub use session::Session;

pub struct Store {
    observations: std::cell::RefCell<Option<versions::Observations>>,
    reads: std::cell::RefCell<HashSet<String>>,
    writes: std::cell::RefCell<HashSet<String>>,
    catalog_read: std::cell::Cell<bool>,
    root: PathBuf,
    pub(crate) _source: PathBuf,
    _snapshot: Option<tempfile::TempDir>,
    _lock: File,
}

pub struct Transaction {
    pub store: Store,
    base: PathBuf,
    staged: tempfile::TempDir,
    #[cfg(not(target_os = "wasi"))]
    preparation: Option<File>,
}

impl Transaction {
    // Limit simultaneous speculative generations across processes. Never wait
    // for admission under a writer/publication lock. Queued work skips replay.
    #[cfg(not(target_os = "wasi"))]
    fn admit(base: &Path) -> Result<(File, u32)> {
        let first = std::process::id().wrapping_mul(2654435761) >> 31;
        for slot in [first, 1 - first] {
            let file = open_lock(&base.join(format!("writer-{slot}.lock")))?;
            match file.try_lock() {
                Ok(()) => return Ok((file, 2)),
                Err(fs::TryLockError::WouldBlock) => {}
                Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        let file = open_lock(&base.join(format!("writer-{first}.lock")))?;
        file.lock()?;
        Ok((file, 0))
    }
    #[cfg(not(target_os = "wasi"))]
    fn pause_after_collision(attempt: u32) {
        // No locks or staged generation survive the failed try_commit.
        let jitter = std::process::id().wrapping_mul(2654435761) >> 22;
        std::thread::sleep(std::time::Duration::from_micros(
            ((256 + jitter) << attempt) as u64,
        ));
    }

    pub fn autocommit<T>(base: &Path, apply: impl Fn(&Store) -> Result<T>) -> Result<T> {
        #[cfg(not(target_os = "wasi"))]
        let (_permit, attempts) = {
            fs::create_dir_all(base)?;
            Self::admit(base)?
        };
        // Only replay self-contained mutations before the WAL commit point.
        #[cfg(not(target_os = "wasi"))]
        {
            for attempt in 0..attempts {
                let tx = Self::optimistic(base)?;
                let result = apply(&tx.store)?;
                tx.store.compact_hot_tables()?;
                if tx.try_commit()? {
                    return Ok(result);
                }
                Self::pause_after_collision(attempt);
            }
        }
        let tx = Self::begin(base)?;
        let result = apply(&tx.store)?;
        tx.store.compact_hot_tables()?;
        tx.commit()?;
        Ok(result)
    }

    fn reclaim(base: &Path, keep: &Path) -> Result<bool> {
        // Readers hold this shared lock until their snapshot is dropped.
        // Publication is locked here, so no reader can start during cleanup.
        let snapshots = open_lock(&base.join("snapshots.lock"))?;
        #[cfg(target_os = "wasi")]
        let reclaim_snapshots = false;
        #[cfg(not(target_os = "wasi"))]
        let reclaim_snapshots = match snapshots.try_lock() {
            Ok(()) => true,
            Err(std::fs::TryLockError::WouldBlock) => false,
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        };
        #[cfg(not(target_os = "wasi"))]
        let cleanup = open_lock(&base.join("prepare.lock"))?;
        #[cfg(not(target_os = "wasi"))]
        let reclaim = cleanup.try_lock().is_ok();
        #[cfg(target_os = "wasi")]
        let reclaim = true;
        // The pointer is authoritative. Leftover generations were either
        // interrupted before publication or replaced by a later commit.
        for entry in fs::read_dir(base)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry.file_name().to_str().is_some_and(|name| {
                    reclaim && generation_name(name)
                        || reclaim_snapshots
                            && name
                                .strip_prefix(".snapshot-")
                                .is_some_and(|suffix| suffix.len() == 6 && valid_suffix(suffix))
                            && entry.path().join(".reader-snapshot").is_file()
                })
                && entry.path() != keep
                && entry.path().parent() == Some(base)
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        #[cfg(not(target_os = "wasi"))]
        if reclaim {
            wal::cleanup(base, keep)?;
        }
        drop(snapshots);
        Ok(reclaim)
    }

    pub fn begin(base: &Path) -> Result<Self> {
        fs::create_dir_all(base)?;
        #[cfg(not(target_os = "wasi"))]
        let base = fs::canonicalize(base)?;
        #[cfg(target_os = "wasi")]
        let base = base.to_path_buf();
        let writer = Store::open(&base, false)?;
        let publication = open_lock(&base.join("publication.lock"))?;
        #[cfg(not(target_os = "wasi"))]
        publication.lock()?;
        Self::reclaim(&base, &writer.root)?;
        drop(publication);
        Self::stage(base, writer, None)
    }

    #[cfg(not(target_os = "wasi"))]
    fn optimistic(base: &Path) -> Result<Self> {
        let base = fs::canonicalize(base)?;
        // Never wait for exclusive preparation access while holding database.lock.
        let guard = open_lock(&base.join("prepare.lock"))?;
        guard.lock_shared()?;
        let writer = Store::open(&base, true)?;
        Self::stage(base, writer, Some(guard))
    }

    fn stage(base: PathBuf, writer: Store, _guard: Option<File>) -> Result<Self> {
        let staged = tempfile::Builder::new()
            .prefix(".generation-")
            .tempdir_in(&base)?;
        link_database(&writer.root, staged.path())?;
        Ok(Self {
            store: Store {
                root: staged.path().to_owned(),
                ..writer
            },
            base,
            staged,
            #[cfg(not(target_os = "wasi"))]
            preparation: _guard,
        })
    }

    pub fn commit(self) -> Result<()> {
        if !self.try_commit()? {
            return Err("40001: stale transaction".into());
        }
        Ok(())
    }

    // Skip WAL construction for candidates that have already lost.
    // The exclusive comparison after WAL preparation remains authoritative.
    #[cfg(not(target_os = "wasi"))]
    fn superseded(&self) -> Result<bool> {
        if self.preparation.is_none() {
            return Ok(false);
        }
        let publication = open_lock(&self.base.join("publication.lock"))?;
        publication.lock_shared()?;
        Ok(current_generation(&self.base)? != self.store._source)
    }
    fn try_commit(self) -> Result<bool> {
        #[cfg(not(target_os = "wasi"))]
        if self.superseded()? {
            return Ok(false);
        }
        self.store.validate_rules()?;
        // Never truncate a linked revision file: older snapshots share its inode.
        for table in self.store.writes.borrow().iter() {
            let next = self
                .store
                .revision(table)?
                .checked_add(1)
                .ok_or("table revision overflow")?;
            let mut version = tempfile::NamedTempFile::new_in(&self.store.root)?;
            version.write_all(&next.to_le_bytes())?;
            version.as_file().sync_all()?;
            version.persist(self.store.path(table, "revision"))?;
        }
        let mut pointer = commit_temp(&self.base)?;
        let name = self
            .staged
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid transaction generation path")?;
        pointer.write_all(name.as_bytes())?;
        pointer.as_file().sync_all()?;
        let published = self.staged.path().to_owned();
        sync_directory(&published)?;
        sync_directory(&self.base)?;
        #[cfg(not(target_os = "wasi"))]
        let journal = wal::prepare(&self.base, &published)?;
        failpoint("before_publish");
        #[cfg(not(target_os = "wasi"))]
        let _writer = if self.preparation.is_some() {
            let guard = open_lock(&self.base.join("database.lock"))?;
            guard.lock()?;
            wal::recover(&self.base)?;
            if current_generation(&self.base)? != self.store._source {
                wal::discard(&self.base, name);
                return Ok(false);
            }
            Some(guard)
        } else {
            None
        };
        let _ = self.staged.keep();
        let publication = open_lock(&self.base.join("publication.lock"))?;
        #[cfg(not(target_os = "wasi"))]
        publication.lock()?;
        let previous = current_generation(&self.base)?;
        // All immutable pages and the new directory have already been synced.
        // Only the root-pointer change needs redo. WASI commits via IndexedDB.
        #[cfg(not(target_os = "wasi"))]
        {
            wal::publish(&self.base, journal)?;
            failpoint("after_wal");
        }
        #[cfg(not(target_os = "wasi"))]
        wal::replace(pointer, &self.base.join("current-generation"))
            .map_err(|e| format!("commit outcome uncertain, reopen database: {e}"))?;
        #[cfg(target_os = "wasi")]
        pointer.persist(self.base.join("current-generation"))?;
        sync_directory(&self.base)
            .map_err(|e| format!("commit outcome uncertain, reopen database: {e}"))?;
        failpoint("after_publish");
        #[cfg(not(target_os = "wasi"))]
        {
            if self.preparation.is_some() {
                drop(self.store);
            }
            drop(self.preparation);
            if !Self::reclaim(&self.base, &published).unwrap_or(false)
                && let Some(old) = previous
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| generation_name(s))
                && previous != self.base
            {
                wal::discard(&self.base, old);
            }
        }
        drop(publication);
        if previous.parent() == Some(self.base.as_path())
            && previous
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(generation_name)
        {
            let _ = fs::remove_dir_all(previous);
        }
        Ok(true)
    }
}

const COMMIT_TEMP: &str = ".pending-commit-";

fn commit_temp(base: &Path) -> Result<tempfile::NamedTempFile> {
    Ok(tempfile::Builder::new()
        .prefix(COMMIT_TEMP)
        .tempfile_in(base)?)
}

pub(crate) fn failpoint(name: &str) {
    if std::env::var("DATASYSTEM_TEST_FAILPOINT").as_deref() == Ok(name) {
        std::process::exit(86);
    }
}

#[cfg(unix)]
pub(crate) fn sync_directory(path: &Path) -> std::io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_directory(_: &Path) -> std::io::Result<()> {
    Ok(())
}

fn generation_name(name: &str) -> bool {
    name.strip_prefix(".generation-").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn current_generation(base: &Path) -> Result<PathBuf> {
    match fs::read_to_string(base.join("current-generation")) {
        Ok(name) if generation_name(&name) && base.join(&name).is_dir() => Ok(base.join(name)),
        Ok(_) => Err("invalid current database generation".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(base.to_owned()),
        Err(error) => Err(error.into()),
    }
}

fn link_database(source: &Path, destination: &Path) -> Result<()> {
    link_selected(source, destination, |_| true)
}

fn link_selected(source: &Path, destination: &Path, include: impl Fn(&Path) -> bool) -> Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let extension = Path::new(&name)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if entry.file_type()?.is_file()
            && include(Path::new(&name))
            && (matches!(
                extension,
                "stats" | "rules" | "revision" | "schema" | "rows" | "indexes-dirty"
            ) || segment_start(extension).is_some()
                || deletion_segment(extension)
                || extension.starts_with("idx-") && !extension.ends_with("-building"))
        {
            let destination = destination.join(name);
            if fs::hard_link(entry.path(), &destination).is_err() {
                fs::copy(entry.path(), &destination)?;
                OpenOptions::new()
                    .write(true)
                    .open(destination)?
                    .sync_all()?;
            }
        }
    }
    Ok(())
}

fn open_lock(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

impl Store {
    pub fn open(path: &Path, read_only: bool) -> Result<Self> {
        fs::create_dir_all(path)?;
        #[cfg(not(target_os = "wasi"))]
        if read_only {
            wal::recover(path)?;
        }
        let lock_name = if read_only {
            "publication.lock"
        } else {
            "database.lock"
        };
        let lock = open_lock(&path.join(lock_name))?;
        if !read_only {
            #[cfg(not(target_os = "wasi"))]
            lock.lock()
                .map_err(|error| format!("cannot lock database {}: {error}", path.display()))?;
            #[cfg(not(target_os = "wasi"))]
            wal::recover(path)?;
            return Ok(Self {
                root: current_generation(path)?,
                _source: path.to_owned(),
                _snapshot: None,
                observations: Default::default(),
                reads: Default::default(),
                writes: Default::default(),
                catalog_read: Default::default(),
                _lock: lock,
            });
        }

        #[cfg(not(target_os = "wasi"))]
        lock.lock_shared()?;
        #[cfg(not(target_os = "wasi"))]
        let source = wal::committed(path)?;
        #[cfg(target_os = "wasi")]
        let source = current_generation(path)?;
        let snapshot_lock = open_lock(&path.join("snapshots.lock"))?;
        #[cfg(not(target_os = "wasi"))]
        snapshot_lock.lock_shared()?;
        let snapshot = tempfile::Builder::new()
            .prefix(".snapshot-")
            .tempdir_in(path)?;
        File::create(snapshot.path().join(".reader-snapshot"))?;
        link_database(&source, snapshot.path())?;
        drop(lock);
        Ok(Self {
            root: snapshot.path().to_owned(),
            _source: source,
            _snapshot: Some(snapshot),
            observations: Default::default(),
            reads: Default::default(),
            writes: Default::default(),
            catalog_read: Default::default(),
            _lock: snapshot_lock,
        })
    }

    fn path(&self, table: &str, extension: &str) -> PathBuf {
        // Hex encoding keeps SQL identifiers separate from filesystem names.
        let name = table
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        self.root.join(format!("{name}.{extension}"))
    }

    pub fn tables(&self) -> Result<Vec<String>> {
        self.catalog_read.set(true);
        let mut tables = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(raw) = name.to_str().and_then(|name| name.strip_suffix(".schema")) {
                let (pairs, rest) = raw.as_bytes().as_chunks::<2>();
                if !rest.is_empty() {
                    continue;
                }
                let decoded: Option<Vec<_>> = pairs
                    .iter()
                    .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
                    .collect();
                if let Some(bytes) = decoded
                    && let Ok(name) = String::from_utf8(bytes)
                {
                    tables.push(name);
                }
            }
        }
        tables.sort_unstable();
        Ok(tables)
    }

    // Bound small-table snapshot fanout without rewriting bulk tables on a
    // foreground write. Only called for staged, self-contained DML.
    fn compact_hot_tables(&self) -> Result<()> {
        let touched = self.writes.borrow().clone();
        for table in touched {
            if self.needs_compaction(&table, 32)? && self.page_count(&table)? <= 256 {
                self.compact(&table)?;
            }
        }
        Ok(())
    }

    pub fn needs_compaction(&self, table: &str, threshold: usize) -> Result<bool> {
        Ok(self.append_segments(table)?.len() + self.deletion_files(table)?.len() >= threshold)
    }

    pub fn create(&self, table: &str, columns: &[Column]) -> Result<()> {
        self.writes.borrow_mut().insert(table.to_owned());
        let bytes = serde_json::to_vec(columns)?;
        let mut catalog = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.path(table, "schema"))?;
        catalog.write_all(&bytes)?;
        catalog.sync_all()?;
        Ok(())
    }

    pub fn schema(&self, table: &str) -> Result<Vec<Column>> {
        self.reads.borrow_mut().insert(table.to_owned());
        let bytes = fs::read(self.path(table, "schema"))
            .map_err(|error| format!("table {table}: {error}"))?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    // Only for a new table inside an unpublished import transaction. Keep a
    // single page packer alive across rows so batch boundaries waste no pages.
    pub fn load_new(
        &self,
        table: &str,
        schema: &[Column],
        rows: impl Iterator<Item = Result<Row>>,
    ) -> Result<usize> {
        self.create(table, schema)?;
        let file = File::create_new(self.path(table, "rows"))?;
        let mut out = std::io::BufWriter::with_capacity(256 * 1024, &file);
        let mut pages = PagePacker::new(&mut out);
        let mut count = 0;
        for row in rows {
            pages.push(&row?, schema)?;
            count += 1;
        }
        pages.finish()?;
        out.flush()?;
        file.sync_all()?;
        Ok(count)
    }

    pub fn insert(&self, table: &str, rows: &[Row]) -> Result<()> {
        // DELETE also calls insert with an empty replacement batch.
        match fs::remove_file(self.path(table, "stats")) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        self.writes.borrow_mut().insert(table.to_owned());
        let schema = self.schema(table)?;
        let pages = encode_pages(rows, &schema)?;
        if pages.is_empty() {
            return Ok(());
        }
        let indexes = self.indexed_columns(table, &schema)?;
        let first_page = self.page_count(table)?;
        let segment = self.path(table, &format!("rows-{first_page:020}"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(segment)?;
        file.write_all(&pages)?;
        file.sync_all()?;
        drop(file);
        let count = first_page + (pages.len() / PAGE_SIZE) as u64;
        for index in indexes {
            self.build_index_range(
                table,
                index,
                first_page,
                &self.delta_path(table, index, first_page),
                count,
            )?;
        }
        Ok(())
    }

    pub fn apply_changes(&self, table: &str, deleted: &[u64], replacement: &[Row]) -> Result<()> {
        self.writes.borrow_mut().insert(table.to_owned());
        self.insert(table, replacement)?;
        let prefix = self.path(table, "deleted-");
        let prefix = prefix.file_name().unwrap();
        let mut file = tempfile::Builder::new()
            .prefix(prefix)
            .tempfile_in(&self.root)?;
        {
            let mut buffer = std::io::BufWriter::new(file.as_file_mut());
            for pointer in deleted {
                buffer.write_all(&pointer.to_le_bytes())?;
            }
            buffer.flush()?;
        }
        file.as_file().sync_all()?;
        file.keep()?;
        Ok(())
    }

    fn deletion_files(&self, table: &str) -> Result<Vec<PathBuf>> {
        let prefix = self.path(table, "deleted-");
        let prefix = prefix.file_name().unwrap().to_string_lossy();
        let mut files = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .strip_prefix(prefix.as_ref())
                    .is_some_and(valid_suffix)
            {
                files.push(entry.path());
            }
        }
        Ok(files)
    }

    fn deleted_records(&self, table: &str) -> Result<HashSet<u64>> {
        let mut deleted = HashSet::new();
        for path in self.deletion_files(table)? {
            let data = fs::read(path)?;
            let (records, rest) = data.as_chunks::<8>();
            if !rest.is_empty() {
                return Err("incomplete deletion segment".into());
            }
            deleted.extend(records.iter().copied().map(u64::from_le_bytes));
        }
        Ok(deleted)
    }

    pub fn compact(&self, table: &str) -> Result<(usize, u64, u64)> {
        self.writes.borrow_mut().insert(table.to_owned());
        let schema = self.schema(table)?;
        let indexes = self.indexed_columns(table, &schema)?;
        let mut data = self.table_file(table)?;
        let before = data.count;
        let mut rows = 0;
        let staged = self.path(table, "rows-building");
        let mut compacted = File::create(&staged)?;
        let mut packer = PagePacker::new(&mut compacted);
        for id in 0..before {
            for (_, row) in data.read(id, None, usize::MAX)? {
                packer.push(&row, &schema)?;
                rows += 1;
            }
        }
        packer.finish()?;
        compacted.sync_all()?;
        let after = compacted.metadata()?.len() / PAGE_SIZE as u64;
        drop(compacted);
        drop(data);
        fs::rename(staged, self.path(table, "rows"))?;
        for (_, segment) in self.append_segments(table)? {
            fs::remove_file(segment)?;
        }
        for marker in self.deletion_files(table)? {
            fs::remove_file(marker)?;
        }
        self.rebuild_indexes(table, &indexes)?;
        Ok((rows, before, after))
    }

    fn indexed_columns(&self, table: &str, schema: &[Column]) -> Result<Vec<usize>> {
        let mut indexes = Vec::new();
        for column in 0..schema.len() {
            if self.index_path(table, column).try_exists()? {
                indexes.push(column);
            }
        }
        Ok(indexes)
    }

    fn rebuild_indexes(&self, table: &str, indexes: &[usize]) -> Result<()> {
        for &column in indexes {
            self.build_index(table, column)?;
        }
        match fs::remove_file(self.path(table, "indexes-dirty")) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn create_index(&self, table: &str, column: &str) -> Result<()> {
        self.writes.borrow_mut().insert(table.to_owned());
        let schema = self.schema(table)?;
        let index = schema
            .iter()
            .position(|field| field.name == column)
            .ok_or_else(|| format!("unknown index column: {column}"))?;
        if !matches!(schema[index].kind, Kind::Int) {
            return Err("B+ tree indexes require an integer column".into());
        }
        if self.path(table, "indexes-dirty").try_exists()? {
            self.rebuild_indexes(table, &self.indexed_columns(table, &schema)?)?;
        }
        self.build_index(table, index)
    }

    fn build_index(&self, table: &str, index: usize) -> Result<()> {
        let count = self.page_count(table)?;
        self.build_index_range(table, index, 0, &self.index_path(table, index), count)?;
        for (_, path) in self.delta_indexes(table, index)? {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    fn build_index_range(
        &self,
        table: &str,
        index: usize,
        start: u64,
        path: &Path,
        count: u64,
    ) -> Result<()> {
        let mut table_file = self.table_file(table)?;
        let mut entries = crate::index::Builder::new()?;
        for id in start..count {
            for (offset, row) in table_file.read(id, None, usize::MAX)? {
                let Some(Value::Int(key)) = row.get(index) else {
                    return Err("invalid indexed record".into());
                };
                entries.push((*key, crate::index::record_pointer(id, offset)?))?;
            }
        }
        entries.finish(path, count)
    }

    fn index_path(&self, table: &str, column: usize) -> PathBuf {
        self.path(table, &format!("idx-{column}"))
    }

    fn delta_path(&self, table: &str, column: usize, start: u64) -> PathBuf {
        self.path(table, &format!("idx-{column}-delta-{start:020}"))
    }

    fn delta_indexes(&self, table: &str, column: usize) -> Result<Vec<(u64, PathBuf)>> {
        let base = self.index_path(table, column);
        self.numbered_files(&base, "-delta-")
    }

    fn lookup_index(
        &self,
        table: &str,
        column: usize,
        file: &TableFile,
        bounds: &[(i64, i64)],
        covering: bool,
    ) -> Result<crate::index::Lookup> {
        use crate::index::Lookup;
        let mut deltas = self.delta_indexes(table, column)?;
        let base = self.index_path(table, column);
        if deltas.is_empty() {
            return crate::index::lookup(&base, file.count, bounds, covering);
        }
        deltas.insert(0, (0, base));
        let mut pages = BTreeMap::new();
        let mut index_only = covering;
        let mut reads = 0;
        for (position, (start, path)) in deltas.iter().enumerate() {
            let end = deltas
                .get(position + 1)
                .map_or(file.count, |(next, _)| *next);
            if position > 0 {
                let slot = file
                    .segments
                    .binary_search_by_key(start, |(start, _)| *start);
                let Ok(slot) = slot else {
                    return Ok(Lookup::Unavailable);
                };
                let segment_end = file
                    .segments
                    .get(slot + 1)
                    .map_or(file.count, |(next, _)| *next);
                if segment_end != end {
                    return Ok(Lookup::Unavailable);
                }
            }
            match crate::index::lookup_component(path, end, file.count, bounds, covering, false)? {
                Lookup::Unavailable => return Ok(Lookup::Unavailable),
                Lookup::ScanTable { reads: extra } => {
                    return Ok(Lookup::ScanTable {
                        reads: reads + extra,
                    });
                }
                Lookup::Found {
                    pages: hits,
                    reads: extra,
                    index_only: covered,
                } => {
                    pages.extend(hits);
                    index_only &= covered;
                    reads += extra;
                    let data_reads = if index_only { 0 } else { pages.len() as u64 };
                    if reads.saturating_add(data_reads) >= file.count {
                        return Ok(Lookup::ScanTable { reads });
                    }
                }
            }
        }
        Ok(Lookup::Found {
            pages,
            reads,
            index_only,
        })
    }

    fn append_segments(&self, table: &str) -> Result<Vec<(u64, PathBuf)>> {
        self.numbered_files(&self.path(table, "rows"), "-")
    }

    fn numbered_files(&self, base: &Path, separator: &str) -> Result<Vec<(u64, PathBuf)>> {
        let prefix = format!("{}{separator}", base.file_name().unwrap().to_string_lossy());
        let mut segments = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(suffix) = name.to_str().and_then(|name| name.strip_prefix(&prefix))
                && let Some(start) = parse_segment_number(suffix)
            {
                segments.push((start, entry.path()));
            }
        }
        segments.sort_unstable_by_key(|(start, _)| *start);
        Ok(segments)
    }

    fn table_file(&self, table: &str) -> Result<TableFile> {
        let mut file = self.segment_layout(table)?;
        file.deleted = self.deleted_records(table)?;
        Ok(file)
    }

    fn segment_layout(&self, table: &str) -> Result<TableFile> {
        let mut file = TableFile {
            segments: Vec::new(),
            count: 0,
            open: None,
            deleted: HashSet::new(),
        };
        let base = self.path(table, "rows");
        if base.try_exists()? {
            file.add(0, base)?;
        }
        for (start, segment) in self.append_segments(table)? {
            file.add(start, segment)?;
        }
        Ok(file)
    }

    #[cfg(test)]
    fn scan(&self, table: &str, ranges: IndexRanges) -> Result<Scan> {
        let mut rows = Vec::new();
        self.visit(table, ranges, None, &mut |row| {
            rows.push(row);
            Ok(())
        })?;
        Ok(Scan { rows })
    }

    pub fn page_count(&self, table: &str) -> Result<u64> {
        Ok(self.segment_layout(table)?.count)
    }

    pub fn visit(
        &self,
        table: &str,
        ranges: IndexRanges,
        covered: Option<(usize, usize)>,
        emit: &mut dyn FnMut(Row) -> Result<()>,
    ) -> Result<ScanStats> {
        self.visit_records(table, ranges, covered, &mut |_, row| emit(row))
    }

    pub fn visit_records(
        &self,
        table: &str,
        ranges: IndexRanges,
        covered: Option<(usize, usize)>,
        emit: &mut dyn FnMut(u64, Row) -> Result<()>,
    ) -> Result<ScanStats> {
        let mut scan = ScanStats::default();
        let mut file = self.table_file(table)?;
        let ranges = if self.path(table, "indexes-dirty").try_exists()? {
            BTreeMap::new()
        } else {
            ranges
        };
        let candidates = self.plan_ranges(table, ranges, &mut scan)?;
        for (column, bounds) in candidates {
            use crate::index::Lookup;
            let coverage = covered.filter(|&(indexed, _)| indexed == column);
            match self.lookup_index(table, column, &file, &bounds, coverage.is_some())? {
                Lookup::Unavailable => continue,
                Lookup::ScanTable { reads } => {
                    scan.index_pages = reads;
                    scan.index_probes = bounds.len();
                    scan.index_fallback = true;
                    break;
                }
                Lookup::Found {
                    pages,
                    reads,
                    index_only,
                } => {
                    scan.index_pages = reads;
                    scan.index_probes = bounds.len();
                    if index_only {
                        let (column, width) = coverage.expect("covering column requested");
                        scan.index_only = true;
                        for (id, offsets) in pages {
                            for (offset, key) in offsets {
                                let pointer = crate::index::record_pointer(id, offset)?;
                                if file.deleted.contains(&pointer) {
                                    continue;
                                }
                                let mut row = vec![Value::Null; width];
                                row[column] = Value::Int(key);
                                scan.rows += 1;
                                emit(pointer, row)?;
                            }
                        }
                        return Ok(scan);
                    }
                    for (id, offsets) in pages {
                        let selected = (!offsets.is_empty()).then_some(&offsets);
                        file.scan_page(id, selected, usize::MAX, &mut scan, emit)?;
                    }
                    return Ok(scan);
                }
            }
        }
        file.scan_prefix(usize::MAX, &mut scan, emit)?;
        Ok(scan)
    }

    pub fn visit_prefix(
        &self,
        table: &str,
        limit: usize,
        emit: &mut dyn FnMut(Row) -> Result<()>,
    ) -> Result<ScanStats> {
        let mut scan = ScanStats::default();
        if limit > 0 {
            self.table_file(table)?
                .scan_prefix(limit, &mut scan, &mut |_, row| emit(row))?;
        }
        Ok(scan)
    }
}

#[cfg(test)]
struct Scan {
    pub rows: Vec<Row>,
}

#[derive(Default)]
pub struct ScanStats {
    pub rows: usize,
    pub data_pages: u64,
    pub index_pages: u64,
    pub index_probes: usize,
    pub index_fallback: bool,
    pub index_only: bool,
    pub estimate: Option<(usize, u64)>,
}

fn parse_segment_number(value: &str) -> Option<u64> {
    (value.len() == 20 && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

fn segment_start(extension: &str) -> Option<u64> {
    parse_segment_number(extension.strip_prefix("rows-")?)
}

fn valid_suffix(suffix: &str) -> bool {
    !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn deletion_segment(extension: &str) -> bool {
    extension.strip_prefix("deleted-").is_some_and(valid_suffix)
}

struct TableFile {
    segments: Vec<(u64, PathBuf)>,
    count: u64,
    open: Option<(usize, File)>,
    deleted: HashSet<u64>,
}

impl TableFile {
    fn scan_prefix(
        &mut self,
        limit: usize,
        scan: &mut ScanStats,
        emit: &mut dyn FnMut(u64, Row) -> Result<()>,
    ) -> Result<()> {
        for id in 0..self.count {
            if scan.rows == limit {
                break;
            }
            self.scan_page(id, None, limit - scan.rows, scan, emit)?;
        }
        Ok(())
    }

    fn scan_page(
        &mut self,
        id: u64,
        offsets: Option<&BTreeMap<usize, i64>>,
        remaining: usize,
        scan: &mut ScanStats,
        emit: &mut dyn FnMut(u64, Row) -> Result<()>,
    ) -> Result<()> {
        for (offset, row) in self.read(id, offsets, remaining)? {
            scan.rows += 1;
            emit(crate::index::record_pointer(id, offset)?, row)?;
        }
        scan.data_pages += 1;
        Ok(())
    }

    fn add(&mut self, start: u64, path: PathBuf) -> Result<()> {
        let bytes = fs::metadata(&path)?.len();
        if start != self.count || bytes % PAGE_SIZE as u64 != 0 {
            return Err(format!("invalid or noncontiguous page segment {}", path.display()).into());
        }
        if bytes != 0 {
            self.count += bytes / PAGE_SIZE as u64;
            self.segments.push((start, path));
        }
        Ok(())
    }

    fn read(
        &mut self,
        id: u64,
        offsets: Option<&BTreeMap<usize, i64>>,
        limit: usize,
    ) -> Result<Vec<(usize, Row)>> {
        if id >= self.count {
            return Err("data page is out of range".into());
        }
        let slot = self.segments.partition_point(|(start, _)| *start <= id) - 1;
        let (start, path) = &self.segments[slot];
        if self
            .open
            .as_ref()
            .is_none_or(|(current, _)| *current != slot)
        {
            self.open = Some((slot, File::open(path)?));
        }
        read_page(
            &mut self.open.as_mut().unwrap().1,
            id - start,
            id,
            offsets,
            &self.deleted,
            limit,
        )
    }
}

fn read_page(
    file: &mut File,
    id: u64,
    logical_id: u64,
    selected: Option<&BTreeMap<usize, i64>>,
    deleted: &HashSet<u64>,
    limit: usize,
) -> Result<Vec<(usize, Row)>> {
    let mut page = [0; PAGE_SIZE];
    file.seek(SeekFrom::Start(id * PAGE_SIZE as u64))?;
    file.read_exact(&mut page)?;
    let header = u16::from_le_bytes([page[0], page[1]]);
    let checked = header & CHECKSUM_FLAG != 0;
    let end = (header & !CHECKSUM_FLAG) as usize;
    let capacity = if checked { PAGE_DATA_END } else { PAGE_SIZE };
    if checked {
        let stored = u32::from_le_bytes(page[PAGE_DATA_END..].try_into().unwrap());
        if stored != page_checksum(&page[..PAGE_DATA_END]) {
            return Err(format!("data page {logical_id} checksum mismatch").into());
        }
    }
    if !(2..=capacity).contains(&end) {
        return Err("invalid page header".into());
    }
    let mut rows = Vec::new();
    if let Some(offsets) = selected {
        for &offset in offsets.keys() {
            let range = record_range(&page[..end], offset)?;
            if !deleted.contains(&crate::index::record_pointer(logical_id, offset)?) {
                rows.push((offset, serde_json::from_slice(&page[range])?));
            }
        }
    } else {
        let mut offset = 2;
        while offset < end && rows.len() < limit {
            let range = record_range(&page[..end], offset)?;
            let next = range.end;
            if !deleted.contains(&crate::index::record_pointer(logical_id, offset)?) {
                rows.push((offset, serde_json::from_slice(&page[range])?));
            }
            offset = next;
        }
    }
    Ok(rows)
}

fn record_range(page: &[u8], offset: usize) -> Result<std::ops::Range<usize>> {
    let start = offset + 2;
    let header = page.get(offset..start).ok_or("incomplete record header")?;
    let length = u16::from_le_bytes([header[0], header[1]]) as usize;
    let end = start + length;
    if end > page.len() {
        return Err("record extends beyond page".into());
    }
    Ok(start..end)
}

fn encode_pages(rows: &[Row], schema: &[Column]) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut packer = PagePacker::new(&mut data);
    for row in rows {
        packer.push(row, schema)?;
    }
    packer.finish()?;
    Ok(data)
}

struct PagePacker<W> {
    writer: W,
    page: [u8; PAGE_SIZE],
    end: usize,
}

impl<W: Write> PagePacker<W> {
    fn new(writer: W) -> Self {
        Self {
            writer,
            page: [0; PAGE_SIZE],
            end: 2,
        }
    }

    fn push(&mut self, row: &Row, schema: &[Column]) -> Result<()> {
        if row.len() != schema.len()
            || !row.iter().zip(schema).all(|(value, column)| {
                matches!(
                    (value, &column.kind),
                    (Value::Int(_), Kind::Int) | (Value::Text(_), Kind::Text)
                )
            })
        {
            return Err("row does not match the table schema".into());
        }
        let bytes = serde_json::to_vec(row)?;
        if bytes.len() + 4 > PAGE_SIZE {
            return Err("row exceeds page capacity".into());
        }
        if self.end + 2 + bytes.len() > PAGE_DATA_END && self.end > 2 {
            self.flush_page()?;
        }
        self.page[self.end..self.end + 2].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
        self.page[self.end + 2..self.end + 2 + bytes.len()].copy_from_slice(&bytes);
        self.end += 2 + bytes.len();
        Ok(())
    }

    fn flush_page(&mut self) -> Result<()> {
        let checked = self.end <= PAGE_DATA_END;
        let header = self.end as u16 | if checked { CHECKSUM_FLAG } else { 0 };
        self.page[..2].copy_from_slice(&header.to_le_bytes());
        if checked {
            let checksum = page_checksum(&self.page[..PAGE_DATA_END]);
            self.page[PAGE_DATA_END..].copy_from_slice(&checksum.to_le_bytes());
        }
        self.writer.write_all(&self.page)?;
        self.page.fill(0);
        self.end = 2;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        if self.end > 2 {
            self.flush_page()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_keep_their_snapshot_during_indexed_writes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path();
        let rows = |values: &[i64]| {
            values
                .iter()
                .map(|&id| vec![Value::Int(id)])
                .collect::<Vec<_>>()
        };
        {
            let writer = Store::open(path, false)?;
            writer.create(
                "t",
                &[Column {
                    name: "id".into(),
                    kind: Kind::Int,
                }],
            )?;
            for id in 0..12 {
                writer.insert("t", &rows(&[id]))?;
            }
            writer.create_index("t", "id")?;
        }
        let first = Store::open(path, true)?;
        let second = Store::open(path, true)?;
        let ranges = || BTreeMap::from([(0, vec![(0, 0), (99, 99)])]);
        {
            let writer = Store::open(path, false)?;
            writer.insert("t", &rows(&[99]))?;
            assert_eq!(writer.scan("t", ranges())?.rows, rows(&[0, 99]));
            writer.apply_changes("t", &[crate::index::record_pointer(0, 2)?], &rows(&[100]))?;
        }
        let mut result = Vec::new();
        let stats = first.visit("t", ranges(), None, &mut |row| {
            result.push(row);
            Ok(())
        })?;
        assert!(stats.index_pages > 0);
        assert_eq!(result, rows(&[0]));
        assert_eq!(
            second.scan("t", BTreeMap::new())?.rows,
            rows(&(0..12).collect::<Vec<_>>())
        );
        assert_eq!(
            Store::open(path, true)?.scan("t", ranges())?.rows,
            rows(&[99])
        );
        Ok(())
    }

    #[test]
    fn stale_candidate_is_detected_before_redo() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path();
        let first = Transaction::begin(base)?;
        first.store.create(
            "t",
            &[Column {
                name: "id".into(),
                kind: Kind::Int,
            }],
        )?;
        first.commit()?;
        let stale = Transaction::optimistic(base)?;
        assert!(!stale.superseded()?);
        stale.store.insert("t", &[vec![Value::Int(7)]])?;
        let live = Transaction::optimistic(base)?;
        live.store.insert("t", &[vec![Value::Int(8)]])?;
        live.commit()?;
        assert!(stale.superseded()?);
        assert!(!stale.try_commit()?);
        assert_eq!(
            Store::open(base, true)?.scan("t", BTreeMap::new())?.rows,
            vec![vec![Value::Int(8)]]
        );
        Ok(())
    }
    #[cfg(not(target_os = "wasi"))]
    #[test]
    fn parallel_candidates_have_one_winner() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path();
        let tx = Transaction::begin(base)?;
        tx.store.create(
            "t",
            &[Column {
                name: "id".into(),
                kind: Kind::Int,
            }],
        )?;
        tx.commit()?;
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let worker = |n| {
                let tx = Transaction::optimistic(base).unwrap();
                tx.store.insert("t", &[vec![Value::Int(n)]]).unwrap();
                barrier.wait();
                tx.try_commit().unwrap()
            };
            let a = scope.spawn(move || worker(1));
            let b = scope.spawn(move || worker(2));
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
        assert_eq!(
            Store::open(base, true)?
                .scan("t", BTreeMap::new())?
                .rows
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn only_published_generations_survive_restart() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path();
        let tx = Transaction::begin(path)?;
        tx.store.create(
            "t",
            &[Column {
                name: "id".into(),
                kind: Kind::Int,
            }],
        )?;
        tx.store.insert("t", &[vec![Value::Int(1)]])?;
        tx.commit()?;
        let reader = Store::open(path, true)?;

        let abandoned = Transaction::begin(path)?;
        abandoned.store.insert("t", &[vec![Value::Int(2)]])?;
        let Transaction { store, staged, .. } = abandoned;
        assert_eq!(
            Store::open(path, true)?.scan("t", BTreeMap::new())?.rows,
            vec![vec![Value::Int(1)]]
        );
        let orphan = staged.keep();
        drop(store);
        assert!(orphan.is_dir());
        assert_eq!(
            Store::open(path, true)?.scan("t", BTreeMap::new())?.rows,
            vec![vec![Value::Int(1)]]
        );
        let tx = Transaction::begin(path)?;
        assert!(!orphan.exists());
        tx.store.insert("t", &[vec![Value::Int(3)]])?;
        tx.commit()?;
        assert_eq!(
            reader.scan("t", BTreeMap::new())?.rows,
            vec![vec![Value::Int(1)]]
        );
        assert_eq!(
            Store::open(path, true)?.scan("t", BTreeMap::new())?.rows,
            vec![vec![Value::Int(1)], vec![Value::Int(3)]]
        );
        Ok(())
    }

    #[test]
    fn autocommit_packs_small_indexed_tables_without_changing_snapshots() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path();
        let tx = Transaction::begin(path)?;
        tx.store.create(
            "t",
            &[Column {
                name: "id".into(),
                kind: Kind::Int,
            }],
        )?;
        for id in 0..31 {
            tx.store.insert("t", &[vec![Value::Int(id)]])?;
        }
        tx.store.create_index("t", "id")?;
        tx.commit()?;
        let old = Store::open(path, true)?;
        Transaction::autocommit(path, |store| store.insert("t", &[vec![Value::Int(31)]]))?;
        let new = Store::open(path, true)?;
        assert_eq!(old.page_count("t")?, 31);
        assert_eq!(old.scan("t", BTreeMap::new())?.rows.len(), 31);
        assert_eq!(new.page_count("t")?, 1);
        assert_eq!(new.scan("t", BTreeMap::new())?.rows.len(), 32);
        assert!(!new.needs_compaction("t", 1)?);
        Ok(())
    }

    #[test]
    fn compaction_keeps_old_snapshots_and_reclaims_dead_pages() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path();
        let schema = [
            Column {
                name: "id".into(),
                kind: Kind::Int,
            },
            Column {
                name: "body".into(),
                kind: Kind::Text,
            },
        ];
        let rows: Vec<_> = (0..12)
            .map(|id| vec![Value::Int(id), Value::Text("x".repeat(3000))])
            .collect();
        let tx = Transaction::begin(path)?;
        tx.store.create("t", &schema)?;
        tx.store.insert("t", &rows)?;
        tx.store.create_index("t", "id")?;
        tx.commit()?;
        let snapshot = Store::open(path, true)?;
        let tx = Transaction::begin(path)?;
        let deleted = (0..10)
            .map(|id| crate::index::record_pointer(id, 2))
            .collect::<Result<Vec<_>>>()?;
        tx.store.apply_changes("t", &deleted, &[])?;
        tx.commit()?;
        let previous = current_generation(path)?;
        let tx = Transaction::begin(path)?;
        assert_eq!(tx.store.compact("t")?, (2, 12, 2));
        tx.commit()?;
        assert!(!previous.exists());
        assert_eq!(snapshot.scan("t", BTreeMap::new())?.rows, rows);
        let reader = Store::open(path, true)?;
        assert_eq!(reader.scan("t", BTreeMap::new())?.rows, rows[10..]);
        assert!(reader.deletion_files("t")?.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod snapshot_cleanup_tests {
    use super::*;

    #[test]
    fn abandoned_snapshots_are_reclaimed_only_after_readers_leave() -> Result<()> {
        let base = tempfile::tempdir()?;
        let reader = Store::open(base.path(), true)?;
        let abandoned = Store::open(base.path(), true)?;
        let orphan = abandoned._snapshot.unwrap().keep();
        drop(abandoned._lock);
        drop(Transaction::begin(base.path())?);
        assert!(orphan.exists() && reader.root.exists());
        drop(reader);
        let unrelated = base.path().join(".snapshot-abcdef");
        fs::create_dir(&unrelated)?;
        drop(Transaction::begin(base.path())?);
        assert!(!orphan.exists());
        assert!(unrelated.exists());
        Ok(())
    }
}
