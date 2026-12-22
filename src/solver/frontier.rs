//! Exact search frontier. Each sorted run retains the cheapest path per
//! residual vector. Levelled merging bounds open files logarithmically.
use super::{Path, Result};
use std::{
    collections::BTreeMap,
    io::{BufReader, BufWriter, Read, Seek, Write},
};
use tempfile::NamedTempFile;

type Entry = (Vec<i128>, Path);
struct Run {
    file: NamedTempFile,
    count: usize,
}
struct Reader {
    input: BufReader<NamedTempFile>,
    left: usize,
    buf: Vec<u8>,
}
impl Run {
    fn read(mut self) -> Result<Reader> {
        self.file.rewind()?;
        Ok(Reader {
            input: BufReader::new(self.file),
            left: self.count,
            buf: vec![],
        })
    }
}
impl Reader {
    fn next(&mut self) -> Result<Option<Entry>> {
        if self.left == 0 {
            return Ok(None);
        }
        let mut header = [0; 8];
        self.input.read_exact(&mut header)?;
        let size = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        if size > 64 * 1024 * 1024 {
            return Err("invalid solver record size".into());
        }
        self.buf.resize(size, 0);
        self.input.read_exact(&mut self.buf)?;
        if crc32fast::hash(&self.buf).to_le_bytes() != header[4..] {
            return Err("solver run checksum mismatch".into());
        }
        self.left -= 1;
        Ok(Some(serde_json::from_slice(&self.buf)?))
    }
}
fn write_run(
    produce: impl FnOnce(&mut dyn FnMut(&Entry) -> Result<()>) -> Result<()>,
) -> Result<Run> {
    let mut file = tempfile::Builder::new()
        .prefix("scale-search-")
        .tempfile()?;
    let mut writer = BufWriter::new(&mut file);
    let mut buf = vec![];
    let mut count = 0;
    produce(&mut |entry| {
        buf.clear();
        serde_json::to_writer(&mut buf, entry)?;
        if buf.len() > 64 * 1024 * 1024 {
            return Err("solver record too large".into());
        }
        super::account(buf.len() + 8)?;
        writer.write_all(&(buf.len() as u32).to_le_bytes())?;
        writer.write_all(&crc32fast::hash(&buf).to_le_bytes())?;
        writer.write_all(&buf)?;
        count += 1;
        Ok(())
    })?;
    writer.flush()?;
    drop(writer);
    Ok(Run { file, count })
}

fn merge(older: Run, newer: Run) -> Result<Run> {
    let (mut a, mut b) = (older.read()?, newer.read()?);
    write_run(|emit| {
        let (mut x, mut y) = (a.next()?, b.next()?);
        while x.is_some() || y.is_some() {
            match (&x, &y) {
                (Some(l), Some(r)) if l.0 == r.0 => {
                    emit(if l.1.cost() <= r.1.cost() { l } else { r })?;
                    x = a.next()?;
                    y = b.next()?;
                }
                (Some(l), Some(r)) if l.0 > r.0 => {
                    emit(r)?;
                    y = b.next()?;
                }
                (Some(l), _) => {
                    emit(l)?;
                    x = a.next()?;
                }
                (_, Some(r)) => {
                    emit(r)?;
                    y = b.next()?;
                }
                _ => unreachable!(),
            }
        }
        Ok(())
    })
}

pub(crate) struct Frontier {
    limit: usize,
    cells: usize,
    memory: BTreeMap<Vec<i128>, Path>,
    levels: Vec<Option<Run>>,
}
impl Frontier {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            cells: 0,
            memory: BTreeMap::new(),
            levels: vec![],
        }
    }
    pub(crate) fn start(key: Vec<i128>, limit: usize) -> Self {
        let mut f = Self::new(limit);
        f.memory.insert(key, Path::default());
        f
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.memory.is_empty() && self.levels.is_empty()
    }
    pub(crate) fn get(&self, key: &[i128]) -> Option<&Path> {
        self.memory.get(key)
    }
    pub(crate) fn insert(&mut self, key: Vec<i128>, path: Path) -> Result<()> {
        if let Some(prev) = self.memory.get(&key) {
            if prev.cost() <= path.cost() {
                return Ok(());
            }
            self.cells -= key.len() + prev.edits.len() * 2;
        }
        self.cells += key.len() + path.edits.len() * 2;
        self.memory.insert(key, path);
        if self.memory.len() >= self.limit || self.cells >= 2_000_000 {
            self.flush()?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        if self.memory.is_empty() {
            return Ok(());
        }
        let mut run = write_run(|emit| {
            for entry in std::mem::take(&mut self.memory) {
                emit(&entry)?
            }
            Ok(())
        })?;
        self.cells = 0;
        for level in &mut self.levels {
            match level.take() {
                None => {
                    *level = Some(run);
                    return Ok(());
                }
                Some(older) => run = merge(older, run)?,
            }
        }
        self.levels.push(Some(run));
        Ok(())
    }
    pub(crate) fn visit(
        mut self,
        mut visit: impl FnMut(Vec<i128>, Path) -> Result<()>,
    ) -> Result<()> {
        if self.levels.is_empty() {
            for (k, p) in self.memory {
                visit(k, p)?
            }
        } else {
            self.flush()?;
            let mut runs = self.levels.into_iter().flatten();
            let mut run = runs.next().unwrap();
            for older in runs {
                run = merge(older, run)?
            }
            let mut reader = run.read()?;
            while let Some((k, p)) = reader.next()? {
                visit(k, p)?
            }
        }
        Ok(())
    }
}
