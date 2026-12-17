use super::{Entry, Result, write_tree};
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;
use tempfile::NamedTempFile;

pub struct Builder {
    keys: Vec<Entry>,
    limit: usize,
    levels: Vec<Option<NamedTempFile>>,
}

impl Builder {
    pub fn new() -> Result<Self> {
        let limit = std::env::var("DATASYSTEM_INDEX_RUN_KEYS")
            .map_or(Ok(262144), |s| s.parse::<usize>())?;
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

    // Carry pairs upward like a binary counter, keeping O(log runs) files open.
    fn spill(&mut self) -> Result<()> {
        self.keys.sort_unstable();
        let mut run = save(self.keys.drain(..).map(Ok))?;
        for level in &mut self.levels {
            if let Some(prev) = level.take() {
                run = merge(prev, run)?;
            } else {
                *level = Some(run);
                return Ok(());
            }
        }
        self.levels.push(Some(run));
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
        let mut runs = self.levels.into_iter().flatten();
        let first = runs.next().ok_or("empty index runs")?;
        let file = runs.try_fold(first, merge)?;
        write_tree(path, pages, read_run(file)?)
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

fn merge(left: NamedTempFile, right: NamedTempFile) -> Result<NamedTempFile> {
    let mut a = read_run(left)?.peekable();
    let mut b = read_run(right)?.peekable();
    save(std::iter::from_fn(move || match (a.peek(), b.peek()) {
        (Some(Ok(x)), Some(Ok(y))) if y < x => b.next(),
        (Some(_), _) => a.next(),
        _ => b.next(),
    }))
}
