use crate::storage::{Result, Row, Value};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::io::{BufRead, BufReader, BufWriter, Write};
use tempfile::NamedTempFile;

#[derive(PartialEq)]
pub struct SortKey {
    pub column: usize,
    pub ascending: bool,
    pub nulls_first: bool,
}

pub struct TopN<'a> {
    heap: BinaryHeap<Candidate<'a>>,
    keys: &'a [SortKey],
    limit: usize,
    max_rows: usize,
    runs: Vec<Option<NamedTempFile>>,
    spill_bytes: u64,
}

impl<'a> TopN<'a> {
    pub fn new(keys: &'a [SortKey], limit: usize, max_rows: usize) -> Self {
        Self {
            heap: BinaryHeap::new(),
            keys,
            limit,
            max_rows,
            runs: Vec::new(),
            spill_bytes: 0,
        }
    }

    pub fn push(&mut self, row: Row, ordinal: usize) -> Result<()> {
        if self.limit == 0 {
            return Ok(());
        }
        if self.heap.len() == self.max_rows && self.limit > self.max_rows {
            self.flush()?;
        }
        let candidate = Candidate {
            row,
            ordinal,
            keys: self.keys,
        };
        if self.heap.len() < self.limit {
            self.heap.push(candidate);
        } else if let Some(mut worst) = self.heap.peek_mut()
            && candidate < *worst
        {
            *worst = candidate;
        }
        Ok(())
    }

    // Each run retains the original ordinal so ties survive every merge.
    // Keep at most one run per level and open only two inputs at once.
    fn flush(&mut self) -> Result<()> {
        let mut run = write_run(
            std::mem::take(&mut self.heap)
                .into_sorted_vec()
                .into_iter()
                .map(Ok),
            &mut self.spill_bytes,
        )?;
        for slot in &mut self.runs {
            if let Some(other) = slot.take() {
                run = combine(&other, &run, self.keys, self.limit, &mut self.spill_bytes)?;
            } else {
                *slot = Some(run);
                return Ok(());
            }
        }
        self.runs.push(Some(run));
        Ok(())
    }

    pub fn finish(mut self, offset: usize, mut emit: impl FnMut(Row) -> Result<()>) -> Result<u64> {
        if self.runs.is_empty() {
            for item in self.heap.into_sorted_vec().into_iter().skip(offset) {
                emit(item.row)?;
            }
            return Ok(0);
        }
        if !self.heap.is_empty() {
            self.flush()?;
        }
        let mut runs = self.runs.into_iter().flatten();
        let mut merged = runs.next().expect("a spilled run exists");
        for other in runs {
            merged = combine(
                &merged,
                &other,
                self.keys,
                self.limit,
                &mut self.spill_bytes,
            )?;
        }
        for (i, item) in read_run(&merged, self.keys)?.enumerate() {
            let item = item?;
            if i >= offset {
                emit(item.row)?;
            }
        }
        Ok(self.spill_bytes)
    }
}

fn read_run<'a>(
    file: &NamedTempFile,
    keys: &'a [SortKey],
) -> Result<impl Iterator<Item = Result<Candidate<'a>>> + use<'a>> {
    Ok(BufReader::new(file.reopen()?).lines().map(move |line| {
        let (ordinal, row) = serde_json::from_str(&line?)?;
        Ok(Candidate { ordinal, row, keys })
    }))
}

fn write_run<'a>(
    items: impl Iterator<Item = Result<Candidate<'a>>>,
    bytes: &mut u64,
) -> Result<NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix("datasystem-sort-")
        .tempfile()?;
    let mut out = BufWriter::new(file.as_file_mut());
    for item in items {
        let item = item?;
        serde_json::to_writer(&mut out, &(item.ordinal, item.row))?;
        out.write_all(b"\n")?;
    }
    out.flush()?;
    drop(out);
    *bytes += file.as_file().metadata()?.len();
    Ok(file)
}

fn combine(
    a: &NamedTempFile,
    b: &NamedTempFile,
    keys: &[SortKey],
    limit: usize,
    bytes: &mut u64,
) -> Result<NamedTempFile> {
    let mut lhs = read_run(a, keys)?.peekable();
    let mut rhs = read_run(b, keys)?.peekable();
    let merge = std::iter::from_fn(|| match (lhs.peek(), rhs.peek()) {
        (Some(Err(_)), _) | (_, None) => lhs.next(),
        (Some(Ok(x)), Some(Ok(y))) if x <= y => lhs.next(),
        _ => rhs.next(),
    });
    write_run(merge.take(limit), bytes)
}

struct Candidate<'a> {
    row: Row,
    ordinal: usize,
    keys: &'a [SortKey],
}

pub fn compare(left: &Row, right: &Row, keys: &[SortKey]) -> Ordering {
    for key in keys {
        let a = &left[key.column];
        let b = &right[key.column];
        let order = match (a, b) {
            (Value::Null, Value::Null) => Ordering::Equal,
            (Value::Null, _) => {
                if key.nulls_first {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (_, Value::Null) => {
                if key.nulls_first {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            _ if key.ascending => a.cmp(b),
            _ => b.cmp(a),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

impl Ord for Candidate<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        compare(&self.row, &other.row, self.keys).then_with(|| self.ordinal.cmp(&other.ordinal))
    }
}

impl PartialOrd for Candidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Eq for Candidate<'_> {}

impl PartialEq for Candidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_best_rows_with_mixed_keys_and_null_ordering() {
        use Value::{Int, Null};
        let keys = [
            SortKey {
                column: 0,
                ascending: false,
                nulls_first: false,
            },
            SortKey {
                column: 1,
                ascending: true,
                nulls_first: true,
            },
        ];
        let mut top = TopN::new(&keys, 3, 2);
        for (ordinal, row) in [
            vec![Null, Int(0), Int(0)],
            vec![Int(4), Int(5), Int(1)],
            vec![Int(4), Int(2), Int(2)],
            vec![Int(4), Null, Int(3)],
            vec![Int(4), Int(2), Int(4)],
            vec![Int(4), Int(2), Int(5)],
        ]
        .into_iter()
        .enumerate()
        {
            top.push(row, ordinal).unwrap();
        }
        let mut actual = Vec::new();
        assert!(
            top.finish(0, |row| {
                actual.push(row);
                Ok(())
            })
            .unwrap()
                > 0
        );
        assert_eq!(
            actual,
            [
                vec![Int(4), Null, Int(3)],
                vec![Int(4), Int(2), Int(2)],
                vec![Int(4), Int(2), Int(4)],
            ]
        );
    }
}
