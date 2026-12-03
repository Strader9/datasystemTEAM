use crate::storage::{Result, Row, Value};
use std::collections::{HashMap, hash_map::RandomState};
use std::fs::File;
use std::hash::BuildHasher;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;

const PARTITIONS: usize = 32;
pub type Emit<'a> = dyn FnMut(Row) -> Result<()> + 'a;
type Feed<'a> = dyn FnMut(&mut Emit<'_>) -> Result<()> + 'a;
type Buckets = HashMap<Value, Vec<Row>>;

pub fn in_memory(
    right: &mut Feed<'_>,
    left: &mut Feed<'_>,
    keys: (usize, usize),
    emit: &mut Emit<'_>,
) -> Result<()> {
    let mut buckets = Buckets::new();
    right(&mut |row| {
        buckets.entry(row[keys.1].clone()).or_default().push(row);
        Ok(())
    })?;
    left(&mut |row| probe(&buckets, row, keys.0, emit))
}

pub fn partitioned(
    right: &mut Feed<'_>,
    left: &mut Feed<'_>,
    keys: (usize, usize),
    budget: usize,
    emit: &mut Emit<'_>,
) -> Result<u64> {
    let directory = tempfile::Builder::new()
        .prefix("datasystem-join-")
        .tempdir()?;
    let hash = RandomState::new();
    let mut bytes = partition(directory.path(), "right", right, keys.1, &hash)?;
    bytes += partition(directory.path(), "left", left, keys.0, &hash)?;

    for id in 0..PARTITIONS {
        let left_path = directory.path().join(format!("left-{id}"));
        let right_path = directory.path().join(format!("right-{id}"));
        if !left_path.try_exists()? || !right_path.try_exists()? {
            continue;
        }
        let mut right_reader = BufReader::new(File::open(right_path)?);
        let mut line = Vec::new();
        loop {
            let mut buckets = Buckets::new();
            let mut build_bytes = 0;
            // Split skewed build partitions into chunks and reread the probe
            // partition so even one heavily duplicated key can be processed.
            while build_bytes < budget {
                line.clear();
                let read = right_reader.read_until(b'\n', &mut line)?;
                if read == 0 {
                    break;
                }
                build_bytes += read;
                let row: Row = serde_json::from_slice(&line)?;
                buckets.entry(row[keys.1].clone()).or_default().push(row);
            }
            if buckets.is_empty() {
                break;
            }
            let mut reader = BufReader::new(File::open(&left_path)?);
            loop {
                line.clear();
                if reader.read_until(b'\n', &mut line)? == 0 {
                    break;
                }
                probe(&buckets, serde_json::from_slice(&line)?, keys.0, emit)?;
            }
        }
    }
    Ok(bytes)
}

fn partition(
    root: &Path,
    side: &str,
    feed: &mut Feed<'_>,
    key: usize,
    hash: &RandomState,
) -> Result<u64> {
    let mut files: [Option<BufWriter<File>>; PARTITIONS] = std::array::from_fn(|_| None);
    let mut bytes = 0;
    let mut encoded = Vec::new();
    feed(&mut |row| {
        let id = (hash.hash_one(&row[key]) % PARTITIONS as u64) as usize;
        encoded.clear();
        serde_json::to_writer(&mut encoded, &row)?;
        encoded.push(b'\n');
        let file = match &mut files[id] {
            Some(open) => open,
            slot @ None => slot.insert(BufWriter::new(File::create(
                root.join(format!("{side}-{id}")),
            )?)),
        };
        file.write_all(&encoded)?;
        bytes += encoded.len() as u64;
        Ok(())
    })?;
    for mut file in files.into_iter().flatten() {
        file.flush()?;
    }
    Ok(bytes)
}

fn probe(buckets: &Buckets, row: Row, key: usize, emit: &mut Emit<'_>) -> Result<()> {
    if let Some(matches) = buckets.get(&row[key]) {
        for matched in matches {
            let mut combined = Vec::with_capacity(row.len() + matched.len());
            combined.extend_from_slice(&row);
            combined.extend_from_slice(matched);
            emit(combined)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitioned_join_keeps_duplicate_matches_across_build_chunks() -> Result<()> {
        let mut right = |emit: &mut Emit<'_>| {
            for value in [10, 20, 30] {
                emit(vec![Value::Int(7), Value::Int(value)])?;
            }
            Ok(())
        };
        let mut left = |emit: &mut Emit<'_>| {
            emit(vec![Value::Int(7)])?;
            emit(vec![Value::Int(7)])?;
            emit(vec![Value::Int(8)])
        };
        let mut actual = Vec::new();
        let bytes = partitioned(&mut right, &mut left, (0, 0), 1, &mut |row| {
            actual.push(row);
            Ok(())
        })?;
        assert!(bytes > 0);
        actual.sort_unstable();
        let expected: Vec<_> = [10, 10, 20, 20, 30, 30]
            .into_iter()
            .map(|value| vec![Value::Int(7), Value::Int(7), Value::Int(value)])
            .collect();
        assert_eq!(actual, expected);
        Ok(())
    }
}
