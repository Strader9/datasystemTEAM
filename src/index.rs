use crate::storage::{PAGE_SIZE, Result, page_checksum};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const HEADER: usize = 11;
const CAPACITY: usize = (PAGE_SIZE - HEADER) / 16;
const MAGIC: &[u8; 8] = b"DBBPT003";
const ROW_MAGIC: &[u8; 8] = b"DBBPT002";
const CHECKSUM_OFFSET: usize = PAGE_SIZE - 4;
const LEGACY_MAGIC: &[u8; 8] = b"DBBPT001";

pub type PageHits = BTreeMap<u64, BTreeMap<usize, i64>>;

pub fn record_pointer(page: u64, offset: usize) -> Result<u64> {
    if !(2..PAGE_SIZE).contains(&offset) {
        return Err("invalid record offset".into());
    }
    page.checked_mul(PAGE_SIZE as u64)
        .and_then(|base| base.checked_add(offset as u64))
        .ok_or_else(|| "record pointer overflow".into())
}

mod runs;
pub use runs::Builder;
type Entry = (i64, u64);

#[cfg(test)]
fn build(path: &Path, data_pages: u64, entries: Vec<Entry>) -> Result<()> {
    let mut builder = Builder::new()?;
    for entry in entries {
        builder.push(entry)?;
    }
    builder.finish(path, data_pages)
}

fn write_tree(
    path: &Path,
    data_pages: u64,
    entries: impl Iterator<Item = Result<Entry>>,
) -> Result<()> {
    let temporary = path.with_extension(format!(
        "{}-building",
        path.extension().unwrap_or_default().to_string_lossy()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temporary)?;
    file.write_all(&[0; PAGE_SIZE])?;
    let mut next_id = 1u64;
    let mut level = Vec::new();

    // Delay each full leaf until the next distinct pointer is known.
    let mut leaf = Vec::with_capacity(CAPACITY);
    let mut first = None;
    let mut last = None;
    for entry in entries {
        let entry = entry?;
        if last == Some(entry) {
            continue;
        }
        if leaf.len() == CAPACITY {
            write_node(&mut file, true, next_id + 1, &leaf)?;
            level.push((leaf[CAPACITY - 1].0, next_id));
            next_id += 1;
            leaf.clear();
        }
        first.get_or_insert(entry);
        last = Some(entry);
        leaf.push(entry);
    }
    if let Some(&(key, _)) = leaf.last() {
        write_node(&mut file, true, 0, &leaf)?;
        level.push((key, next_id));
        next_id += 1;
    }
    while level.len() > 1 {
        let mut parents = Vec::new();
        for chunk in level.chunks(CAPACITY) {
            write_node(&mut file, false, 0, chunk)?;
            parents.push((chunk[chunk.len() - 1].0, next_id));
            next_id += 1;
        }
        level = parents;
    }

    let mut header = [0u8; PAGE_SIZE];
    header[..8].copy_from_slice(MAGIC);
    header[8..16].copy_from_slice(&data_pages.to_le_bytes());
    let root = level.first().map_or(0, |entry| entry.1);
    header[16..24].copy_from_slice(&root.to_le_bytes());
    if let (Some((min, _)), Some((max, _))) = (first, last) {
        header[24] = 1;
        header[25..33].copy_from_slice(&min.to_le_bytes());
        header[33..41].copy_from_slice(&max.to_le_bytes());
    }
    seal_page(&mut header);
    file.rewind()?;
    file.write_all(&header)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(temporary, path)?;
    Ok(())
}

fn write_node(file: &mut File, leaf: bool, next: u64, entries: &[(i64, u64)]) -> Result<()> {
    let mut page = [0; PAGE_SIZE];
    page[0] = u8::from(leaf);
    page[1..3].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    page[3..HEADER].copy_from_slice(&next.to_le_bytes());
    for (slot, (key, pointer)) in page[HEADER..]
        .as_chunks_mut::<16>()
        .0
        .iter_mut()
        .zip(entries)
    {
        slot[..8].copy_from_slice(&key.to_le_bytes());
        slot[8..].copy_from_slice(&pointer.to_le_bytes());
    }
    seal_page(&mut page);
    file.write_all(&page)?;
    Ok(())
}

pub enum Lookup {
    Unavailable,
    Found {
        pages: PageHits,
        reads: u64,
        index_only: bool,
    },
    ScanTable {
        reads: u64,
    },
}

pub fn lookup(
    path: &Path,
    data_pages: u64,
    ranges: &[(i64, i64)],
    covering: bool,
) -> Result<Lookup> {
    lookup_component(path, data_pages, data_pages, ranges, covering, true)
}

pub fn lookup_component(
    path: &Path,
    covered_pages: u64,
    data_pages: u64,
    ranges: &[(i64, i64)],
    covering: bool,
    whole_index: bool,
) -> Result<Lookup> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Lookup::Unavailable);
        }
        Err(error) => return Err(error.into()),
    };
    let mut header = [0; PAGE_SIZE];
    file.read_exact(&mut header)?;
    let legacy = &header[..8] == LEGACY_MAGIC;
    let checked = &header[..8] == MAGIC;
    if !legacy && !checked && &header[..8] != ROW_MAGIC {
        return Err("invalid index header".into());
    }
    if checked {
        verify_page(&header)?;
    }
    if number(&header[8..16]) != covered_pages {
        return Ok(Lookup::Unavailable);
    }

    let index_only = covering && !legacy;

    // Indexes built before key bounds were stored have a zero marker.
    if header[24] == 1 {
        let min = i64::from_le_bytes(header[25..33].try_into().unwrap());
        let max = i64::from_le_bytes(header[33..41].try_into().unwrap());
        let relevant = ranges
            .get(ranges.partition_point(|&(_, high)| high < min)..)
            .and_then(|candidates| candidates.first());
        match relevant {
            Some(&(low, high)) if !index_only && whole_index && low <= min && high >= max => {
                return Ok(Lookup::ScanTable { reads: 1 });
            }
            Some(&(low, _)) if low <= max => {}
            _ => {
                return Ok(Lookup::Found {
                    pages: BTreeMap::new(),
                    reads: 1,
                    index_only,
                });
            }
        }
    }
    let mut search = Search {
        file,
        reads: 1,
        data_pages,
        legacy,
        checked,
        index_only,
        pages: BTreeMap::new(),
    };
    let node_count = search.file.metadata()?.len() / PAGE_SIZE as u64;
    let root = number(&header[16..24]);
    if root >= node_count {
        return Err("invalid index root".into());
    }
    if root != 0 && !ranges.is_empty() && !search.visit(root, ranges)? {
        return Ok(Lookup::ScanTable {
            reads: search.reads,
        });
    }
    Ok(Lookup::Found {
        pages: search.pages,
        reads: search.reads,
        index_only,
    })
}

struct Search {
    file: File,
    reads: u64,
    data_pages: u64,
    legacy: bool,
    checked: bool,
    index_only: bool,
    pages: PageHits,
}

impl Search {
    // The candidate page set only grows, so exceeding this budget cannot be
    // undone by visiting later children.
    fn within_budget(&self) -> bool {
        let data_reads = if self.index_only {
            0
        } else {
            self.pages.len() as u64
        };
        self.reads.saturating_add(data_reads) < self.data_pages
    }

    fn visit(&mut self, id: u64, ranges: &[(i64, i64)]) -> Result<bool> {
        if !self.within_budget() {
            return Ok(false);
        }
        let mut page = [0; PAGE_SIZE];
        self.file.seek(SeekFrom::Start(id * PAGE_SIZE as u64))?;
        self.file.read_exact(&mut page)?;
        if self.checked {
            verify_page(&page)?;
        }
        self.reads += 1;
        let count = u16::from_le_bytes([page[1], page[2]]) as usize;
        if count == 0 || count > CAPACITY || page[0] > 1 {
            return Err("invalid index node".into());
        }
        let entries = page[HEADER..HEADER + count * 16]
            .as_chunks::<16>()
            .0
            .iter()
            .map(|slot| {
                (
                    i64::from_le_bytes(slot[..8].try_into().unwrap()),
                    number(&slot[8..]),
                )
            });
        let mut pending = ranges;
        for (key, pointer) in entries {
            if page[0] == 0 {
                if pointer == 0 || pointer >= id {
                    return Err("invalid index child".into());
                }
                let end = pending.partition_point(|&(low, _)| low <= key);
                if end != 0 && !self.visit(pointer, &pending[..end])? {
                    return Ok(false);
                }
                // The previous child's largest key can also be the first key
                // in its right sibling when duplicate keys span both pages.
                pending = &pending[pending.partition_point(|&(_, high)| high < key)..];
            } else {
                pending = &pending[pending.partition_point(|&(_, high)| high < key)..];
                if pending.first().is_some_and(|&(low, _)| low <= key) {
                    let (page, offset) = if self.legacy {
                        (pointer, None)
                    } else {
                        (
                            pointer / PAGE_SIZE as u64,
                            Some((pointer % PAGE_SIZE as u64) as usize),
                        )
                    };
                    if page >= self.data_pages {
                        return Err("index references a missing data page".into());
                    }
                    let offsets = self.pages.entry(page).or_default();
                    if let Some(offset) = offset {
                        if !(2..PAGE_SIZE).contains(&offset) {
                            return Err("invalid index record offset".into());
                        }
                        offsets.insert(offset, key);
                    }
                    if !self.within_budget() {
                        return Ok(false);
                    }
                }
            }
            if pending.is_empty() {
                break;
            }
        }
        Ok(self.within_budget())
    }
}

fn seal_page(page: &mut [u8; PAGE_SIZE]) {
    let checksum = page_checksum(&page[..CHECKSUM_OFFSET]);
    page[CHECKSUM_OFFSET..].copy_from_slice(&checksum.to_le_bytes());
}

fn verify_page(page: &[u8; PAGE_SIZE]) -> Result<()> {
    let expected = u32::from_le_bytes(page[CHECKSUM_OFFSET..].try_into().unwrap());
    if expected != page_checksum(&page[..CHECKSUM_OFFSET]) {
        return Err("index page checksum mismatch".into());
    }
    Ok(())
}

fn number(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_keeps_duplicates_that_span_leaf_boundaries() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("test.idx");
        let mut entries = (0..600)
            .map(|id| Ok((7, record_pointer(id, 2)?)))
            .collect::<Result<Vec<_>>>()?;
        entries.extend([
            (8, record_pointer(600, 2)?),
            (9, record_pointer(601, 2)?),
            (9, record_pointer(601, 40)?),
        ]);
        build(&path, 1000, entries)?;
        let Lookup::Found {
            pages,
            reads,
            index_only: false,
        } = lookup(&path, 1000, &[(7, 7), (9, 9)], false)?
        else {
            panic!("expected indexed lookup");
        };
        assert_eq!(
            pages.keys().copied().collect::<Vec<_>>(),
            (0..600).chain([601]).collect::<Vec<_>>()
        );
        assert_eq!(pages[&601], BTreeMap::from([(2, 9), (40, 9)]));
        assert_eq!(reads, 5);
        Ok(())
    }

    #[test]
    fn switches_to_table_scan_before_reading_candidate_data_pages() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("test.idx");
        build(
            &path,
            4,
            (0..4)
                .map(|id| Ok((id, record_pointer(id as u64, 2)?)))
                .collect::<Result<Vec<_>>>()?,
        )?;
        assert!(matches!(
            lookup(&path, 4, &[(0, 2)], false)?,
            Lookup::ScanTable { reads: 2 }
        ));
        assert!(matches!(
            lookup(&path, 4, &[(0, 3)], false)?,
            Lookup::ScanTable { reads: 1 }
        ));
        Ok(())
    }

    #[test]
    fn indexed_lookup_reports_a_corrupted_node() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("test.idx");
        build(
            &path,
            20,
            vec![(7, record_pointer(0, 2)?), (8, record_pointer(1, 2)?)],
        )?;
        let mut file = OpenOptions::new().write(true).open(&path)?;
        file.seek(SeekFrom::Start(PAGE_SIZE as u64 + 20))?;
        file.write_all(&[255])?;
        drop(file);
        let result = lookup(&path, 20, &[(7, 7)], false);
        assert!(matches!(result, Err(error) if error.to_string().contains("checksum mismatch")));
        Ok(())
    }
}
