//! External exact-cardinality minimization. Each little-endian u32 is the
//! cost of selecting one row. Ordered pairs break ties by physical row.
use super::Result;
use std::{
    collections::BinaryHeap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
type Pick = (u32, u64);
const BLOCK: u64 = 1 << 20;
fn offer(heap: &mut BinaryHeap<Pick>, k: usize, item: Pick) {
    if heap.len() < k {
        heap.push(item)
    } else if item < *heap.peek().unwrap() {
        *heap.peek_mut().unwrap() = item
    }
}
fn partition(data: &[u8], start: u64, k: usize, dir: &Path) -> Result<(Vec<Pick>, bool)> {
    let crc = crc32fast::hash(data);
    let path = dir.join(format!("quota-v1-{start}-{}-{k}-{crc:08x}.run", data.len()));
    let count = k.min(data.len() / 4);
    let mut header = Vec::new();
    header.extend_from_slice(&start.to_le_bytes());
    header.extend_from_slice(&(data.len() as u64).to_le_bytes());
    header.extend_from_slice(&(k as u64).to_le_bytes());
    header.extend_from_slice(&crc.to_le_bytes());
    if path.try_exists()? {
        let file = File::open(path)?;
        let mut bytes = Vec::new();
        let size = header.len() + 12 * count;
        file.take((size + 5) as u64).read_to_end(&mut bytes)?;
        if bytes.len() != size + 4
            || !bytes.starts_with(&header)
            || crc32fast::hash(&bytes[..size]).to_le_bytes() != bytes[size..]
        {
            return Err("invalid quota checkpoint".into());
        }
        let picks = bytes[header.len()..size]
            .chunks_exact(12)
            .map(|r| {
                (
                    u32::from_le_bytes(r[..4].try_into().unwrap()),
                    u64::from_le_bytes(r[4..].try_into().unwrap()),
                )
            })
            .collect::<Vec<Pick>>();
        // A checksum is only a lookup hint. Certify the cached optimum even
        // when distinct inputs share a CRC. Each pick must exist, in strict
        // order, and exactly count rows can be at or below the final pair.
        let cutoff = picks[count - 1];
        if !picks.windows(2).all(|w| w[0] < w[1])
            || !picks.iter().all(|&(cost, row)| {
                if !(start..start + (data.len() / 4) as u64).contains(&row) {
                    return false;
                }
                let pos = (row - start) as usize * 4;
                data[pos..pos + 4] == cost.to_le_bytes()
            })
            || data
                .chunks_exact(4)
                .enumerate()
                .filter(|(i, r)| {
                    (
                        u32::from_le_bytes((*r).try_into().unwrap()),
                        start + *i as u64,
                    ) <= cutoff
                })
                .count()
                != count
        {
            return Err("quota checkpoint does not match input".into());
        }
        return Ok((picks, true));
    }
    // A row outside the local k best already has k better rows globally.
    let mut heap = BinaryHeap::with_capacity(count);
    for (i, r) in data.chunks_exact(4).enumerate() {
        offer(
            &mut heap,
            count,
            (u32::from_le_bytes(r.try_into().unwrap()), start + i as u64),
        );
    }
    let picks = heap.into_sorted_vec();
    let mut bytes = header;
    for (cost, row) in &picks {
        bytes.extend_from_slice(&cost.to_le_bytes());
        bytes.extend_from_slice(&row.to_le_bytes());
    }
    bytes.extend_from_slice(&crc32fast::hash(&bytes).to_le_bytes());
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    crate::storage::sync_directory(dir)?;
    Ok((picks, false))
}

pub(crate) fn command(input: &Path, k: usize, dir: &Path, workers: usize) -> Result<()> {
    if !(1..=100000).contains(&k) || !(1..=32).contains(&workers) {
        return Err("expected quota 1..100000 and workers 1..32".into());
    }
    let source = File::open(input)?;
    source.lock_shared()?;
    let len = source.metadata()?.len();
    let rows = len / 4;
    if len % 4 != 0 || rows < k as u64 {
        return Err("invalid quota input length or insufficient rows".into());
    }
    fs::create_dir_all(dir)?;
    let blocks = rows.div_ceil(BLOCK);
    let workers = workers.min(blocks as usize);
    let cursor = AtomicU64::new(0);
    let reused = AtomicU64::new(0);
    let best = Mutex::new(BinaryHeap::with_capacity(k));
    let source = Mutex::new(source);
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = vec![];
        for _ in 0..workers {
            let source = &source;
            let (cursor, reused, best) = (&cursor, &reused, &best);
            jobs.push(scope.spawn(move || -> std::result::Result<(), String> {
                let mut buf = vec![0; BLOCK as usize * 4];
                loop {
                    let index = cursor.fetch_add(1, Ordering::Relaxed);
                    if index >= blocks {
                        break;
                    }
                    let start = index * BLOCK;
                    let data = &mut buf[..(rows - start).min(BLOCK) as usize * 4];
                    {
                        let mut file = source.lock().unwrap();
                        file.seek(SeekFrom::Start(start * 4))
                            .and_then(|_| file.read_exact(data))
                            .map_err(|e| e.to_string())?;
                    }
                    let (picks, hit) = partition(data, start, k, dir).map_err(|e| e.to_string())?;
                    if hit {
                        reused.fetch_add(1, Ordering::Relaxed);
                    }
                    let mut global = best.lock().unwrap();
                    for item in picks {
                        if global.len() == k && item >= *global.peek().unwrap() {
                            break;
                        }
                        offer(&mut global, k, item);
                    }
                }
                Ok(())
            }));
        }
        for job in jobs {
            job.join().map_err(|_| "quota worker panicked")??
        }
        Ok(())
    })?;
    let picks = best.into_inner().unwrap().into_sorted_vec();
    let total = picks.iter().map(|p| p.0 as u64).sum::<u64>();
    let selected = picks.iter().map(|p| p.1).collect::<Vec<_>>();
    println!(
        "{}",
        serde_json::json!({"rows":rows,"selected":selected,"cost":total,"workers":workers,"blocks":blocks,"reused":reused.into_inner()})
    );
    Ok(())
}
