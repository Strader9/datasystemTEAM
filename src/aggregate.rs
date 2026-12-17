use crate::storage::{Result, Row, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, BufWriter, Write};
use tempfile::NamedTempFile;

#[derive(Deserialize, Serialize)]
pub struct GroupState {
    pub count: i64,
    pub present: Vec<i64>,
    pub sums: Vec<i128>,
    pub extrema: Vec<Option<(Value, bool)>>,
}

impl GroupState {
    fn new(columns: usize) -> Self {
        Self {
            count: 0,
            present: vec![0; columns],
            sums: vec![0; columns],
            extrema: Vec::new(),
        }
    }

    pub fn extreme(&mut self, slot: usize, value: Value, max: bool) {
        if self.extrema.len() <= slot {
            self.extrema.resize(slot + 1, None);
        }
        if self.extrema[slot]
            .as_ref()
            .is_none_or(|(old, _)| if max { value > *old } else { value < *old })
        {
            self.extrema[slot] = Some((value, max));
        }
    }

    fn merge(&mut self, other: Self) -> Result<()> {
        for (slot, item) in other.extrema.into_iter().enumerate() {
            if let Some((value, max)) = item {
                self.extreme(slot, value, max);
            }
        }
        self.count = self
            .count
            .checked_add(other.count)
            .ok_or("COUNT overflow")?;
        for (n, value) in self.present.iter_mut().zip(other.present) {
            *n = n.checked_add(value).ok_or("COUNT overflow")?;
        }
        for (sum, value) in self.sums.iter_mut().zip(other.sums) {
            *sum = sum.checked_add(value).ok_or("SUM overflow")?;
        }
        Ok(())
    }
}

type Record = (Row, GroupState);

pub struct Groups {
    active: BTreeMap<Row, GroupState>,
    runs: Vec<Option<NamedTempFile>>,
    limit: usize,
    columns: usize,
    spill_bytes: u64,
}

impl Groups {
    pub fn new(limit: usize, columns: usize) -> Self {
        Self {
            active: BTreeMap::new(),
            runs: Vec::new(),
            limit,
            columns,
            spill_bytes: 0,
        }
    }

    pub fn entry(&mut self, key: Row) -> Result<&mut GroupState> {
        if self.active.len() == self.limit && !self.active.contains_key(&key) {
            let run = self.flush()?;
            self.add_run(run)?;
        }
        Ok(self
            .active
            .entry(key)
            .or_insert_with(|| GroupState::new(self.columns)))
    }

    fn flush(&mut self) -> Result<NamedTempFile> {
        let mut run = tempfile::Builder::new()
            .prefix("datasystem-groups-")
            .tempfile()?;
        let mut writer = BufWriter::new(run.as_file_mut());
        for record in std::mem::take(&mut self.active) {
            write_record(&mut writer, &record)?;
        }
        writer.flush()?;
        drop(writer);
        self.spill_bytes += run.as_file().metadata()?.len();
        Ok(run)
    }

    fn add_run(&mut self, mut run: NamedTempFile) -> Result<()> {
        // One run per level bounds the number of pending files.
        for slot in &mut self.runs {
            match slot.take() {
                Some(previous) => run = merge_runs(previous, run, &mut self.spill_bytes)?,
                None => {
                    *slot = Some(run);
                    return Ok(());
                }
            }
        }
        self.runs.push(Some(run));
        Ok(())
    }

    pub fn finish(
        mut self,
        mut emit: impl FnMut(Row, GroupState) -> Result<()>,
    ) -> Result<(usize, u64)> {
        let mut count = 0;
        if self.runs.is_empty() {
            for (key, state) in self.active {
                emit(key, state)?;
                count += 1;
            }
        } else {
            if !self.active.is_empty() {
                let run = self.flush()?;
                self.add_run(run)?;
            }
            let mut runs = self.runs.into_iter().flatten().peekable();
            let mut merged = runs.next().expect("at least one spilled run");
            while let Some(run) = runs.next() {
                if runs.peek().is_none() {
                    merge_records(&merged, &run, |(key, state)| {
                        emit(key, state)?;
                        count += 1;
                        Ok(())
                    })?;
                    return Ok((count, self.spill_bytes));
                }
                merged = merge_runs(merged, run, &mut self.spill_bytes)?;
            }
            let mut records = read_run(&merged)?;
            while let Some((key, state)) = next_record(&mut records)? {
                emit(key, state)?;
                count += 1;
            }
        }
        Ok((count, self.spill_bytes))
    }
}

fn read_run(run: &NamedTempFile) -> Result<impl Iterator<Item = Result<Record>> + use<>> {
    Ok(BufReader::new(run.reopen()?)
        .lines()
        .map(|line| Ok(serde_json::from_str(&line?)?)))
}

fn next_record(records: &mut impl Iterator<Item = Result<Record>>) -> Result<Option<Record>> {
    records.next().transpose()
}

fn write_record(writer: &mut impl Write, record: &Record) -> Result<()> {
    serde_json::to_writer(&mut *writer, record)?;
    writer.write_all(b"\n")?;
    Ok(())
}

fn merge_runs(left: NamedTempFile, right: NamedTempFile, bytes: &mut u64) -> Result<NamedTempFile> {
    let mut merged = tempfile::Builder::new()
        .prefix("datasystem-groups-")
        .tempfile()?;
    let mut writer = BufWriter::new(merged.as_file_mut());
    merge_records(&left, &right, |record| write_record(&mut writer, &record))?;
    writer.flush()?;
    drop(writer);
    *bytes += merged.as_file().metadata()?.len();
    Ok(merged)
}

fn merge_records(
    left: &NamedTempFile,
    right: &NamedTempFile,
    mut emit: impl FnMut(Record) -> Result<()>,
) -> Result<()> {
    let mut left_records = read_run(left)?;
    let mut right_records = read_run(right)?;
    let mut a = next_record(&mut left_records)?;
    let mut b = next_record(&mut right_records)?;
    while let (Some((left_key, _)), Some((right_key, _))) = (&a, &b) {
        let record = match left_key.cmp(right_key) {
            std::cmp::Ordering::Less => {
                std::mem::replace(&mut a, next_record(&mut left_records)?).unwrap()
            }
            std::cmp::Ordering::Greater => {
                std::mem::replace(&mut b, next_record(&mut right_records)?).unwrap()
            }
            std::cmp::Ordering::Equal => {
                let (key, mut state) =
                    std::mem::replace(&mut a, next_record(&mut left_records)?).unwrap();
                let (_, other) =
                    std::mem::replace(&mut b, next_record(&mut right_records)?).unwrap();
                state.merge(other)?;
                (key, state)
            }
        };
        emit(record)?;
    }
    for record in a
        .into_iter()
        .map(Ok)
        .chain(b.into_iter().map(Ok))
        .chain(left_records)
        .chain(right_records)
    {
        emit(record?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Value;

    #[test]
    fn external_merge_combines_groups_across_compaction_levels() -> Result<()> {
        let mut groups = Groups::new(1, 1);
        let wide = i128::from(i64::MAX) + 1;
        for (key, amount) in [(7, wide), (2, 1), (7, -wide), (3, 1), (7, 9)] {
            let state = groups.entry(vec![Value::Int(key)])?;
            state.count += 1;
            state.sums[0] += amount;
        }
        let mut actual = Vec::new();
        let (count, bytes) = groups.finish(|key, group| {
            actual.push((key, group.count, group.sums[0]));
            Ok(())
        })?;
        assert_eq!(count, 3);
        assert!(bytes > 0);
        assert_eq!(
            actual,
            vec![
                (vec![Value::Int(2)], 1, 1),
                (vec![Value::Int(3)], 1, 1),
                (vec![Value::Int(7)], 3, 9),
            ]
        );
        Ok(())
    }
}
