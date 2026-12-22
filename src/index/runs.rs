use super::{Entry, Result, write_tree};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;
use tempfile::NamedTempFile;

const FAN_IN: usize = 8;

pub struct Builder {
    keys: Vec<Entry>,
    limit: usize,
    levels: Vec<Vec<NamedTempFile>>,
}

impl Builder {
    pub fn new() -> Result<Self> {
        let limit = std::env::var("DATASYSTEM_INDEX_RUN_KEYS")
            .map_or(Ok(crate::platform::default_limit(262144, 8192)), |s| {
                s.parse::<usize>()
            })?;
        if limit == 0 {
            return Err("DATASYSTEM_INDEX_RUN_KEYS must be positive".into());
        }
        Ok(Self {
            keys: Vec::new(),
            limit,
            levels: vec![],
        })
    }

    pub fn push(&mut self, key: Entry) -> Result<()> {
        if self.keys.len() == self.limit {
            self.spill()?;
        }
        self.keys.push(key);
        Ok(())
    }

    // Each level holds fewer than FAN_IN runs between spills.
    fn spill(&mut self) -> Result<()> {
        self.keys.sort_unstable();
        let mut run = save(self.keys.drain(..).map(Ok))?;
        for level in &mut self.levels {
            level.push(run);
            if level.len() < FAN_IN {
                return Ok(());
            }
            run = save(merge(std::mem::take(level))?)?;
        }
        self.levels.push(vec![run]);
        Ok(())
    }

    pub fn finish(mut self, path: &Path, pages: u64) -> Result<()> {
        if self.levels.is_empty() {
            self.keys.sort_unstable();
            return write_tree(path, pages, self.keys.into_iter().map(Ok));
        }
        if !self.keys.is_empty() {
            self.spill()?;
        }
        // Combine small runs first. Leave up to FAN_IN for the leaf writer.
        let mut runs = VecDeque::from_iter(self.levels.into_iter().flatten());
        while runs.len() > FAN_IN {
            // Merging k files removes k-1 from the queue.
            let count = FAN_IN.min(runs.len() - FAN_IN + 1);
            let combined = save(merge(runs.drain(..count).collect())?)?;
            runs.push_front(combined);
        }
        write_tree(path, pages, merge(runs.into())?)
    }
}

fn save(items: impl Iterator<Item = Result<Entry>>) -> Result<NamedTempFile> {
    let mut run = NamedTempFile::new()?;
    let mut out = BufWriter::new(&mut run);
    for item in items {
        let (key, ptr) = item?;
        out.write_all(&key.to_le_bytes())?;
        out.write_all(&ptr.to_le_bytes())?;
    }
    out.flush()?;
    drop(out);
    run.rewind()?;
    Ok(run)
}

fn read_run(file: NamedTempFile) -> Result<impl Iterator<Item = Result<Entry>>> {
    let bytes = file.as_file().metadata()?.len();
    if bytes % 16 != 0 {
        return Err("truncated index run".into());
    }
    let mut input = BufReader::new(file);
    Ok((0..bytes / 16).map(move |_| {
        let mut buf = [0; 16];
        input.read_exact(&mut buf)?;
        Ok((
            i64::from_le_bytes(buf[..8].try_into().unwrap()),
            u64::from_le_bytes(buf[8..].try_into().unwrap()),
        ))
    }))
}

fn merge(files: Vec<NamedTempFile>) -> Result<impl Iterator<Item = Result<Entry>>> {
    debug_assert!(files.len() <= FAN_IN);
    let mut inputs = files
        .into_iter()
        .map(read_run)
        .collect::<Result<Vec<_>>>()?;
    let mut heads = BinaryHeap::new();
    for (i, input) in inputs.iter_mut().enumerate() {
        if let Some(entry) = input.next() {
            heads.push(Reverse((entry?, i)));
        }
    }
    Ok(std::iter::from_fn(move || {
        let mut head = heads.peek_mut()?;
        let Reverse((entry, i)) = *head;
        match inputs[i].next() {
            Some(Ok(next)) => *head = Reverse((next, i)),
            Some(Err(err)) => return Some(Err(err)),
            None => {
                std::collections::binary_heap::PeekMut::pop(head);
            }
        }
        Some(Ok(entry))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spilled_tree_matches_in_memory_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let expected = dir.path().join("expected.idx");
        let actual = dir.path().join("actual.idx");
        for count in [0, 1, 7, 8, 55, 56, 57, 441, 448, 449, 3511, 4097] {
            let mut builder = Builder {
                keys: vec![],
                limit: 7,
                levels: vec![],
            };
            let mut entries = Vec::new();
            for i in (0..count).rev() {
                let entry = (
                    match i % 31 {
                        0 => i64::MIN,
                        1 => i64::MAX,
                        n => n as i64 % 9 - 4,
                    },
                    i % 503 + 2,
                );
                entries.push(entry);
                builder.push(entry)?;
                if i % 17 == 0 {
                    entries.push(entry);
                    builder.push(entry)?;
                }
            }
            entries.sort_unstable();
            write_tree(&expected, 1, entries.into_iter().map(Ok))?;
            builder.finish(&actual, 1)?;
            assert_eq!(
                std::fs::read(&actual)?,
                std::fs::read(&expected)?,
                "count={count}"
            );
        }
        Ok(())
    }

    #[test]
    fn merge_rejects_partial_entry() -> Result<()> {
        let mut file = NamedTempFile::new()?;
        file.write_all(&[0; 17])?;
        assert!(merge(vec![file]).is_err());
        Ok(())
    }
}
