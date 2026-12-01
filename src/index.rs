use crate::storage::{PAGE_SIZE, Result};
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const HEADER: usize = 11;
const CAPACITY: usize = (PAGE_SIZE - HEADER) / 16;
const MAGIC: &[u8; 8] = b"DBBPT001";

pub fn build(path: &Path, data_pages: u64, mut entries: Vec<(i64, u64)>) -> Result<()> {
    entries.sort_unstable();
    entries.dedup();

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

    // Leaves carry (key, data page). Internal entries carry (maximum key, child page).
    // Maximum keys let descent find the leftmost leaf with a duplicate boundary key.
    let chunks = entries.chunks(CAPACITY);
    let count = chunks.len();
    for (index, chunk) in chunks.enumerate() {
        let next = if index + 1 < count { next_id + 1 } else { 0 };
        write_node(&mut file, true, next, chunk)?;
        level.push((chunk[chunk.len() - 1].0, next_id));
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
    file.write_all(&page)?;
    Ok(())
}

pub fn lookup(
    path: &Path,
    data_pages: u64,
    ranges: &[(i64, i64)],
) -> Result<Option<(BTreeSet<u64>, u64)>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut page = [0; PAGE_SIZE];
    file.read_exact(&mut page)?;
    if &page[..8] != MAGIC {
        return Err("invalid index header".into());
    }
    if number(&page[8..16]) != data_pages {
        return Ok(None);
    }

    let page_count = file.metadata()?.len() / PAGE_SIZE as u64;
    let root = number(&page[16..24]);
    let mut reads = 1;
    let mut data = BTreeSet::new();
    let mut cache = HashMap::new();
    for &(low, high) in ranges {
        let mut id = root;
        let mut steps = 0;
        while id != 0 && low <= high {
            steps += 1;
            if id >= page_count || steps >= page_count {
                return Err("invalid index page pointer".into());
            }
            if let Some(buffer) = cache.get(&id) {
                page = *buffer;
            } else {
                file.seek(SeekFrom::Start(id * PAGE_SIZE as u64))?;
                file.read_exact(&mut page)?;
                reads += 1;
                if cache.len() == 128 {
                    cache.clear();
                }
                cache.insert(id, page);
            }
            let count = u16::from_le_bytes([page[1], page[2]]) as usize;
            if count == 0 || count > CAPACITY || page[0] > 1 {
                return Err("invalid index node".into());
            }
            let mut entries = page[HEADER..HEADER + count * 16]
                .as_chunks::<16>()
                .0
                .iter()
                .map(|slot| {
                    (
                        i64::from_le_bytes(slot[..8].try_into().unwrap()),
                        number(&slot[8..]),
                    )
                });
            if page[0] == 0 {
                id = entries
                    .find(|(key, _)| *key >= low)
                    .map_or(0, |entry| entry.1);
            } else {
                id = number(&page[3..HEADER]);
                for (key, pointer) in entries {
                    if key > high {
                        id = 0;
                        break;
                    }
                    if key >= low {
                        data.insert(pointer);
                    }
                }
            }
        }
    }
    Ok(Some((data, reads)))
}

fn number(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().unwrap())
}
