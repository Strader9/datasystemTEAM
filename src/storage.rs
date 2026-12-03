use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Row = Vec<Value>;
pub type IndexRanges = BTreeMap<usize, Vec<(i64, i64)>>;
pub const PAGE_SIZE: usize = 4096;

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

pub struct Store {
    root: PathBuf,
    _snapshot: Option<tempfile::TempDir>,
    _lock: File,
    copy_on_write: bool,
}

pub struct Transaction {
    pub store: Store,
    base: PathBuf,
    staged: tempfile::TempDir,
}

impl Transaction {
    pub fn begin(base: &Path) -> Result<Self> {
        fs::create_dir_all(base)?;
        let base = fs::canonicalize(base)?;
        let writer = Store::open(&base, false)?;
        let publication = open_lock(&base.join("publication.lock"))?;
        publication.lock()?;
        // The pointer is authoritative. Leftover generations were either
        // interrupted before publication or replaced by a later commit.
        for entry in fs::read_dir(&base)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry.file_name().to_str().is_some_and(generation_name)
                && entry.path() != writer.root
                && entry.path().parent() == Some(base.as_path())
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        drop(publication);
        let staged = tempfile::Builder::new()
            .prefix(".generation-")
            .tempdir_in(&base)?;
        link_database(&writer.root, staged.path())?;
        Ok(Self {
            store: Store {
                root: staged.path().to_owned(),
                copy_on_write: true,
                ..writer
            },
            base,
            staged,
        })
    }

    pub fn commit(self) -> Result<()> {
        let mut pointer = tempfile::NamedTempFile::new_in(&self.base)?;
        let name = self
            .staged
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid transaction generation path")?;
        pointer.write_all(name.as_bytes())?;
        pointer.as_file().sync_all()?;
        // Keep the new generation before publishing it. A process exit
        // before the rename leaves the previous pointer intact.
        let _published = self.staged.keep();
        let publication = open_lock(&self.base.join("publication.lock"))?;
        publication.lock()?;
        pointer.persist(self.base.join("current-generation"))?;
        Ok(())
    }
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
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let extension = Path::new(&name)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if entry.file_type()?.is_file()
            && (matches!(extension, "schema" | "rows" | "indexes-dirty")
                || extension.starts_with("idx-") && !extension.ends_with("-building"))
        {
            let destination = destination.join(name);
            if fs::hard_link(entry.path(), &destination).is_err() {
                fs::copy(entry.path(), destination)?;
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
        let lock_name = if read_only {
            "publication.lock"
        } else {
            "database.lock"
        };
        let lock = open_lock(&path.join(lock_name))?;
        if !read_only {
            lock.lock()
                .map_err(|error| format!("cannot lock database {}: {error}", path.display()))?;
            return Ok(Self {
                root: current_generation(path)?,
                _snapshot: None,
                _lock: lock,
                copy_on_write: false,
            });
        }

        lock.lock_shared()?;
        let snapshot_lock = open_lock(&path.join("snapshots.lock"))?;
        snapshot_lock.lock_shared()?;
        let snapshot = tempfile::Builder::new()
            .prefix(".snapshot-")
            .tempdir_in(path)?;
        link_database(&current_generation(path)?, snapshot.path())?;
        drop(lock);
        Ok(Self {
            root: snapshot.path().to_owned(),
            _snapshot: Some(snapshot),
            _lock: snapshot_lock,
            copy_on_write: false,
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

    pub fn create(&self, table: &str, columns: &[Column]) -> Result<()> {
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
        let bytes = fs::read(self.path(table, "schema"))
            .map_err(|error| format!("table {table}: {error}"))?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn insert(&self, table: &str, rows: &[Row]) -> Result<()> {
        let schema = self.schema(table)?;
        let pages = encode_pages(rows, &schema)?;
        let indexes = self.indexed_columns(table, &schema)?;
        // Active readers hold hard-linked snapshots. Append to a replacement
        // file while any reader can still see the current version.
        let snapshots = open_lock(&self.root.join("snapshots.lock"))?;
        if self.copy_on_write || snapshots.try_lock().is_err() {
            let live = self.path(table, "rows");
            let staged = self.path(table, "rows-building");
            let mut file = File::create(&staged)?;
            if let Some((mut original, _)) = self.table_file(table)? {
                std::io::copy(&mut original, &mut file)?;
            }
            file.write_all(&pages)?;
            file.sync_all()?;
            drop(file);
            fs::rename(staged, live)?;
            self.refresh_indexes(table, &indexes);
            return Ok(());
        }
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.path(table, "rows"))?;
        let original_length = file.seek(SeekFrom::End(0))?;
        if original_length % PAGE_SIZE as u64 != 0 {
            return Err("incomplete data page".into());
        }
        if let Err(error) = file.write_all(&pages).and_then(|()| file.sync_all()) {
            file.set_len(original_length)?;
            file.sync_all()?;
            return Err(error.into());
        }
        drop(file);
        self.refresh_indexes(table, &indexes);
        Ok(())
    }

    pub fn replace_rows(&self, table: &str, rows: &[Row]) -> Result<()> {
        let schema = self.schema(table)?;
        let pages = encode_pages(rows, &schema)?;
        let indexes = self.indexed_columns(table, &schema)?;
        let staged = self.path(table, "rows-building");
        let mut file = File::create(&staged)?;
        file.write_all(&pages)?;
        file.sync_all()?;
        drop(file);

        // A rewrite can leave the page count unchanged while moving records.
        // Persist the marker before replacing data so old indexes stay disabled.
        if !indexes.is_empty() {
            File::create(self.path(table, "indexes-dirty"))?.sync_all()?;
        }
        fs::rename(staged, self.path(table, "rows"))?;
        self.refresh_indexes(table, &indexes);
        Ok(())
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

    fn refresh_indexes(&self, table: &str, indexes: &[usize]) {
        if let Err(error) = self.rebuild_indexes(table, indexes) {
            eprintln!("warning: data written to {table}; index refresh failed: {error}");
        }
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
        let mut table_file = self.table_file(table)?;
        let mut entries = Vec::new();
        if let Some((file, count)) = &mut table_file {
            for id in 0..*count {
                for (offset, row) in read_page(file, id, None)? {
                    let Some(Value::Int(key)) = row.get(index) else {
                        return Err("invalid indexed record".into());
                    };
                    entries.push((*key, crate::index::record_pointer(id, offset)?));
                }
            }
        }
        let count = table_file.map_or(0, |(_, count)| count);
        crate::index::build(&self.index_path(table, index), count, entries)
    }

    fn index_path(&self, table: &str, column: usize) -> PathBuf {
        self.path(table, &format!("idx-{column}"))
    }

    fn table_file(&self, table: &str) -> Result<Option<(File, u64)>> {
        let file = match File::open(self.path(table, "rows")) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let length = file.metadata()?.len();
        if length % PAGE_SIZE as u64 != 0 {
            return Err("incomplete data page".into());
        }
        Ok(Some((file, length / PAGE_SIZE as u64)))
    }

    pub fn scan(&self, table: &str, ranges: IndexRanges) -> Result<Scan> {
        let mut rows = Vec::new();
        self.visit(table, ranges, None, &mut |row| {
            rows.push(row);
            Ok(())
        })?;
        Ok(Scan { rows })
    }

    pub fn page_count(&self, table: &str) -> Result<u64> {
        Ok(self.table_file(table)?.map_or(0, |(_, pages)| pages))
    }

    pub fn visit(
        &self,
        table: &str,
        ranges: IndexRanges,
        covered: Option<(usize, usize)>,
        emit: &mut dyn FnMut(Row) -> Result<()>,
    ) -> Result<ScanStats> {
        let mut scan = ScanStats::default();
        let Some((mut file, count)) = self.table_file(table)? else {
            return Ok(scan);
        };
        let ranges = if self.path(table, "indexes-dirty").try_exists()? {
            BTreeMap::new()
        } else {
            ranges
        };
        for (column, bounds) in ranges {
            use crate::index::Lookup;
            let coverage = covered.filter(|&(indexed, _)| indexed == column);
            match crate::index::lookup(
                &self.index_path(table, column),
                count,
                &bounds,
                coverage.is_some(),
            )? {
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
                        for offsets in pages.into_values() {
                            for key in offsets.into_values() {
                                let mut row = vec![Value::Null; width];
                                row[column] = Value::Int(key);
                                scan.rows += 1;
                                emit(row)?;
                            }
                        }
                        return Ok(scan);
                    }
                    for (id, offsets) in pages {
                        let selected = (!offsets.is_empty()).then_some(&offsets);
                        for (_, row) in read_page(&mut file, id, selected)? {
                            scan.rows += 1;
                            emit(row)?;
                        }
                        scan.data_pages += 1;
                    }
                    return Ok(scan);
                }
            }
        }
        for id in 0..count {
            for (_, row) in read_page(&mut file, id, None)? {
                scan.rows += 1;
                emit(row)?;
            }
            scan.data_pages += 1;
        }
        Ok(scan)
    }
}

#[derive(Default)]
pub struct Scan {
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
}

fn read_page(
    file: &mut File,
    id: u64,
    selected: Option<&BTreeMap<usize, i64>>,
) -> Result<Vec<(usize, Row)>> {
    let mut page = [0; PAGE_SIZE];
    file.seek(SeekFrom::Start(id * PAGE_SIZE as u64))?;
    file.read_exact(&mut page)?;
    let end = u16::from_le_bytes([page[0], page[1]]) as usize;
    if !(2..=PAGE_SIZE).contains(&end) {
        return Err("invalid page header".into());
    }
    let mut rows = Vec::new();
    if let Some(offsets) = selected {
        for &offset in offsets.keys() {
            let range = record_range(&page[..end], offset)?;
            rows.push((offset, serde_json::from_slice(&page[range])?));
        }
    } else {
        let mut offset = 2;
        while offset < end {
            let range = record_range(&page[..end], offset)?;
            let next = range.end;
            rows.push((offset, serde_json::from_slice(&page[range])?));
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
    let mut pages = Vec::new();
    let mut page = [0u8; PAGE_SIZE];
    let mut end = 2;
    for row in rows {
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
        if end + 2 + bytes.len() > PAGE_SIZE {
            finish_page(&mut pages, &mut page, end);
            end = 2;
        }
        page[end..end + 2].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
        page[end + 2..end + 2 + bytes.len()].copy_from_slice(&bytes);
        end += 2 + bytes.len();
    }
    if end > 2 {
        finish_page(&mut pages, &mut page, end);
    }
    Ok(pages)
}

fn finish_page(pages: &mut Vec<u8>, page: &mut [u8; PAGE_SIZE], end: usize) {
    page[..2].copy_from_slice(&(end as u16).to_le_bytes());
    pages.extend_from_slice(page);
    page.fill(0);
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
            writer.replace_rows("t", &rows(&[99, 100]))?;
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
            Store::open(path, true)?.scan("t", BTreeMap::new())?.rows,
            rows(&[99, 100])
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
}
