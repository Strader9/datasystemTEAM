use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Row = Vec<Value>;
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

pub struct Store(PathBuf);

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        fs::create_dir_all(path)?;
        Ok(Self(path.to_owned()))
    }

    fn path(&self, table: &str, extension: &str) -> PathBuf {
        // Hex encoding keeps SQL identifiers separate from filesystem names.
        let name = table
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        self.0.join(format!("{name}.{extension}"))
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
        let mut pages = Vec::new();
        let mut page = [0u8; PAGE_SIZE];
        let mut end = 2;
        for row in rows {
            if row.len() != schema.len()
                || !row.iter().zip(&schema).all(|(value, column)| {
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
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path(table, "rows"))?;
        file.write_all(&pages)?;
        file.sync_all()?;
        Ok(())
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
        let mut table_file = self.table_file(table)?;
        let mut entries = Vec::new();
        if let Some((file, count)) = &mut table_file {
            for id in 0..*count {
                for row in read_page(file, id)? {
                    let Some(Value::Int(key)) = row.get(index) else {
                        return Err("invalid indexed record".into());
                    };
                    entries.push((*key, id));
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

    pub fn scan(&self, table: &str, ranges: BTreeMap<usize, (i64, i64)>) -> Result<Scan> {
        let mut scan = Scan::default();
        let Some((mut file, count)) = self.table_file(table)? else {
            return Ok(scan);
        };
        for (column, (low, high)) in ranges {
            if let Some((pages, index_pages)) =
                crate::index::lookup(&self.index_path(table, column), count, low, high)?
            {
                scan.index_pages = index_pages;
                for id in pages {
                    if id >= count {
                        return Err("index references a missing data page".into());
                    }
                    scan.rows.extend(read_page(&mut file, id)?);
                    scan.data_pages += 1;
                }
                return Ok(scan);
            }
        }
        for id in 0..count {
            scan.rows.extend(read_page(&mut file, id)?);
            scan.data_pages += 1;
        }
        Ok(scan)
    }
}

#[derive(Default)]
pub struct Scan {
    pub rows: Vec<Row>,
    pub data_pages: u64,
    pub index_pages: u64,
}

fn read_page(file: &mut File, id: u64) -> Result<Vec<Row>> {
    let mut page = [0; PAGE_SIZE];
    file.seek(SeekFrom::Start(id * PAGE_SIZE as u64))?;
    file.read_exact(&mut page)?;
    let end = u16::from_le_bytes([page[0], page[1]]) as usize;
    if !(2..=PAGE_SIZE).contains(&end) {
        return Err("invalid page header".into());
    }
    let mut rows = Vec::new();
    let mut cursor = 2;
    while cursor < end {
        if cursor + 2 > end {
            return Err("incomplete record header".into());
        }
        let len = u16::from_le_bytes([page[cursor], page[cursor + 1]]) as usize;
        cursor += 2;
        if cursor + len > end {
            return Err("record extends beyond page".into());
        }
        rows.push(serde_json::from_slice(&page[cursor..cursor + len])?);
        cursor += len;
    }
    Ok(rows)
}

fn finish_page(pages: &mut Vec<u8>, page: &mut [u8; PAGE_SIZE], end: usize) {
    page[..2].copy_from_slice(&(end as u16).to_le_bytes());
    pages.extend_from_slice(page);
    page.fill(0);
}
