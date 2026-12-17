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

pub struct Outer {
    pub left_width: usize,
    pub right_width: usize,
    pub keep_left: bool,
    pub keep_right: bool,
}

impl Outer {
    // Value::Null sorts last. Keep it for unmatched right output only.
    pub fn range(
        &self,
        right: &mut Feed<'_>,
        left: &mut Feed<'_>,
        keys: (usize, usize),
        op: &sqlparser::ast::BinaryOperator,
        emit: &mut Emit<'_>,
    ) -> Result<()> {
        use sqlparser::ast::BinaryOperator::*;
        let mut rows = Vec::new();
        right(&mut |row| {
            rows.push((row, false));
            Ok(())
        })?;
        rows.sort_unstable_by(|a, b| a.0[keys.1].cmp(&b.0[keys.1]));
        let n = rows.partition_point(|(r, _)| r[keys.1] != Value::Null);
        left(&mut |mut row| {
            let key = &row[keys.0];
            let mut matched = false;
            if *key != Value::Null {
                let lo = rows[..n].partition_point(|(r, _)| &r[keys.1] < key);
                let hi = rows[..n].partition_point(|(r, _)| &r[keys.1] <= key);
                let spans = match op {
                    Lt => [hi..n, 0..0],
                    LtEq => [lo..n, 0..0],
                    Gt => [0..lo, 0..0],
                    GtEq => [0..hi, 0..0],
                    NotEq => [0..lo, hi..n],
                    _ => return Err("unsupported range join".into()),
                };
                for span in spans {
                    for (other, seen) in &mut rows[span] {
                        matched = true;
                        *seen = true;
                        let mut result = row.clone();
                        result.extend_from_slice(other);
                        emit(result)?;
                    }
                }
            }
            if !matched && self.keep_left {
                row.resize(self.left_width + self.right_width, Value::Null);
                emit(row)?;
            }
            Ok(())
        })?;
        if self.keep_right {
            for (row, seen) in rows {
                if !seen {
                    let mut result = vec![Value::Null; self.left_width];
                    result.extend(row);
                    emit(result)?;
                }
            }
        }
        Ok(())
    }

    pub fn run(
        &self,
        right: &mut Feed<'_>,
        left: &mut Feed<'_>,
        keys: (usize, usize),
        emit: &mut Emit<'_>,
    ) -> Result<()> {
        let mut buckets: HashMap<Value, Vec<usize>> = HashMap::new();
        let mut rows = Vec::new();
        right(&mut |row| {
            buckets
                .entry(row[keys.1].clone())
                .or_default()
                .push(rows.len());
            rows.push((row, false));
            Ok(())
        })?;
        left(&mut |mut row| {
            if row[keys.0] != Value::Null
                && let Some(ids) = buckets.get(&row[keys.0])
            {
                for &id in ids {
                    rows[id].1 = true;
                    let mut joined = row.clone();
                    joined.extend_from_slice(&rows[id].0);
                    emit(joined)?;
                }
            } else if self.keep_left {
                row.resize(self.left_width + self.right_width, Value::Null);
                emit(row)?;
            }
            Ok(())
        })?;
        if self.keep_right {
            for (row, matched) in rows {
                if !matched {
                    let mut joined = vec![Value::Null; self.left_width];
                    joined.extend(row);
                    emit(joined)?;
                }
            }
        }
        Ok(())
    }
}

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
