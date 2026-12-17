//! One file per table: fixed data pages, JSON directory, then length and CRC.
use super::Result;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const PAGE: usize = 4096;
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Cell {
    Int(i64),
    Text(String),
}
pub type Row = Vec<Cell>;
#[derive(Serialize, Deserialize)]
pub struct Directory {
    pub columns: Vec<(String, bool)>, // true for INT
    zones: Vec<Option<(i64, i64)>>,
}

fn path(db: &Path, table: &str) -> PathBuf {
    let hex = table
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    db.join(format!("lite-{hex}.tbl"))
}

fn publish(mut file: NamedTempFile, dest: &Path, dir: &Directory) -> Result<()> {
    let bytes = serde_json::to_vec(dir)?;
    file.write_all(&bytes)?;
    file.write_all(&(u32::try_from(bytes.len())?).to_le_bytes())?;
    file.write_all(&crc32fast::hash(&bytes).to_le_bytes())?;
    file.as_file().sync_all()?;
    file.persist(dest)?;
    Ok(())
}

pub fn create(db: &Path, name: &str, columns: Vec<(String, bool)>) -> Result<()> {
    let dest = path(db, name);
    if dest.try_exists()? {
        return Err("table already exists".into());
    }
    publish(
        NamedTempFile::new_in(db)?,
        &dest,
        &Directory {
            columns,
            zones: vec![],
        },
    )
}

pub struct Table {
    file: File,
    pub dir: Directory,
}

impl Table {
    pub fn open(db: &Path, name: &str) -> Result<Self> {
        let mut file = File::open(path(db, name)).map_err(|e| format!("{name}: {e}"))?;
        let end = file.seek(SeekFrom::End(-8))?;
        let mut tail = [0; 8];
        file.read_exact(&mut tail)?;
        let len = u32::from_le_bytes(tail[..4].try_into()?) as u64;
        let pos = end.checked_sub(len).ok_or("invalid directory length")?;
        file.seek(SeekFrom::Start(pos))?;
        let mut bytes = vec![0; len as usize];
        file.read_exact(&mut bytes)?;
        if crc32fast::hash(&bytes).to_le_bytes() != tail[4..] {
            return Err("directory checksum mismatch".into());
        }
        let dir: Directory = serde_json::from_slice(&bytes)?;
        if pos != dir.zones.len() as u64 * PAGE as u64 {
            return Err("invalid page count".into());
        }
        Ok(Self { file, dir })
    }

    pub fn scan(mut self, keys: Option<&[i64]>) -> Result<Vec<Row>> {
        let mut rows = Vec::new();
        let mut read = 0;
        for (id, zone) in self.dir.zones.iter().enumerate() {
            if let (Some(keys), Some((lo, hi))) = (keys, zone)
                && !keys.iter().any(|v| lo <= v && v <= hi)
            {
                continue;
            }
            let mut page = [0; PAGE];
            self.file.seek(SeekFrom::Start((id * PAGE) as u64))?;
            self.file.read_exact(&mut page)?;
            if crc32fast::hash(&page[4..]).to_le_bytes() != page[..4] {
                return Err("page checksum mismatch".into());
            }
            let len = u16::from_le_bytes([page[4], page[5]]) as usize;
            let data = page[6..].get(..len).ok_or("invalid page length")?;
            for row in serde_json::Deserializer::from_slice(data).into_iter::<Row>() {
                rows.push(row?);
            }
            read += 1;
        }
        eprintln!(
            "Scan · pages {read}/{} · decoded {}",
            self.dir.zones.len(),
            rows.len()
        );
        Ok(rows)
    }
}

fn flush(
    file: &mut File,
    dir: &mut Directory,
    data: &[u8],
    zone: Option<(i64, i64)>,
) -> Result<()> {
    let mut buf = [0; PAGE];
    buf[4..6].copy_from_slice(&(data.len() as u16).to_le_bytes());
    buf[6..6 + data.len()].copy_from_slice(data);
    let crc = crc32fast::hash(&buf[4..]);
    buf[..4].copy_from_slice(&crc.to_le_bytes());
    file.write_all(&buf)?;
    dir.zones.push(zone);
    Ok(())
}

pub fn insert(db: &Path, name: &str, rows: Vec<Row>) -> Result<()> {
    let Table { mut file, mut dir } = Table::open(db, name)?;
    let mut next = NamedTempFile::new_in(db)?;
    file.rewind()?;
    let old = (dir.zones.len() * PAGE) as u64;
    if std::io::copy(&mut file.take(old), &mut next)? != old {
        return Err("truncated table".into());
    }
    let mut data = Vec::new();
    let mut zone = None;
    for row in rows {
        if row.len() != dir.columns.len()
            || row
                .iter()
                .zip(&dir.columns)
                .any(|(v, (_, int))| matches!(v, Cell::Int(_)) != *int)
        {
            return Err("column count or type mismatch".into());
        }
        let bytes = serde_json::to_vec(&row)?;
        if bytes.len() > PAGE - 6 {
            return Err("row exceeds 4090 bytes".into());
        }
        if data.len() + bytes.len() > PAGE - 6 {
            flush(next.as_file_mut(), &mut dir, &data, zone.take())?;
            data.clear();
        }
        if let Some(Cell::Int(v)) = row.first() {
            let (lo, hi) = zone.unwrap_or((*v, *v));
            zone = Some((lo.min(*v), hi.max(*v)));
        }
        data.extend(bytes);
    }
    if !data.is_empty() {
        flush(next.as_file_mut(), &mut dir, &data, zone)?;
    }
    publish(next, &path(db, name), &dir)
}
