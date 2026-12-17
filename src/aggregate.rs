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

const FAN_IN: usize = 16;

pub struct Groups {
    active: BTreeMap<Row, GroupState>,
    runs: Vec<Vec<NamedTempFile>>,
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
        // Compact only full levels. Each open run holds at most one head during merge.
        for level in &mut self.runs {
            level.push(run);
            if level.len() < FAN_IN {
                return Ok(());
            }
            run = merge_runs(std::mem::take(level), &mut self.spill_bytes)?;
        }
        self.runs.push(vec![run]);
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
            let mut runs = std::collections::VecDeque::from_iter(self.runs.into_iter().flatten());
            while runs.len() > FAN_IN {
                // Reduce small levels first and reserve the last merge for direct output.
                let n = (runs.len() - 2) % (FAN_IN - 1) + 2;
                let merged = merge_runs(runs.drain(..n).collect(), &mut self.spill_bytes)?;
                runs.push_front(merged);
            }
            merge_records(runs.into(), |(key, state)| {
                emit(key, state)?;
                count += 1;
                Ok(())
            })?;
        }
        Ok((count, self.spill_bytes))
    }
}

fn read_run(run: &NamedTempFile) -> Result<impl Iterator<Item = Result<Record>> + use<>> {
    Ok(BufReader::new(run.reopen()?)
        .lines()
        .map(|line| Ok(serde_json::from_str(&line?)?)))
}

fn write_record(writer: &mut impl Write, record: &Record) -> Result<()> {
    serde_json::to_writer(&mut *writer, record)?;
    writer.write_all(b"\n")?;
    Ok(())
}

fn merge_runs(runs: Vec<NamedTempFile>, bytes: &mut u64) -> Result<NamedTempFile> {
    let mut merged = tempfile::Builder::new()
        .prefix("datasystem-groups-")
        .tempfile()?;
    let mut writer = BufWriter::new(merged.as_file_mut());
    merge_records(runs, |record| write_record(&mut writer, &record))?;
    writer.flush()?;
    drop(writer);
    *bytes += merged.as_file().metadata()?.len();
    Ok(merged)
}

fn merge_records(
    runs: Vec<NamedTempFile>,
    mut emit: impl FnMut(Record) -> Result<()>,
) -> Result<()> {
    debug_assert!(runs.len() <= FAN_IN);
    let mut inputs = runs.iter().map(read_run).collect::<Result<Vec<_>>>()?;
    // The source index keeps equal keys from different files distinct until folded.
    let mut heads = BTreeMap::new();
    for (i, input) in inputs.iter_mut().enumerate() {
        if let Some((key, state)) = input.next().transpose()? {
            heads.insert((key, i), state);
        }
    }
    let mut pending: Option<Record> = None;
    while let Some(((key, i), state)) = heads.pop_first() {
        if let Some((previous, combined)) = &mut pending
            && *previous == key
        {
            combined.merge(state)?;
        } else if let Some(record) = pending.replace((key, state)) {
            emit(record)?;
        }
        if let Some((next, state)) = inputs[i].next().transpose()? {
            heads.insert((next, i), state);
        }
    }
    if let Some(record) = pending {
        emit(record)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Value;

    #[test]
    fn many_runs_preserve_counts_extrema_and_wide_sums() -> Result<()> {
        let mut groups = Groups::new(1, 1);
        let wide = i128::from(i64::MAX) + 1;
        for i in 0..(FAN_IN * FAN_IN + FAN_IN * 2 - 1) {
            let state = groups.entry(vec![Value::Int((i % 3) as i64)])?;
            state.count += 1;
            state.present[0] += 1;
            state.sums[0] += wide;
            state.extreme(0, Value::Int(i as i64), true);
        }
        let mut found = 0;
        let (n, _) = groups.finish(|key, state| {
            let expected: Vec<_> = (0..(FAN_IN * FAN_IN + FAN_IN * 2 - 1))
                .filter(|i| key[0] == Value::Int((i % 3) as i64))
                .collect();
            assert_eq!(state.count, expected.len() as i64);
            assert_eq!(state.present[0], state.count);
            assert_eq!(state.sums[0], wide * i128::from(state.count));
            assert_eq!(
                state.extrema[0],
                Some((Value::Int(*expected.last().unwrap() as i64), true))
            );
            found += state.count;
            Ok(())
        })?;
        assert_eq!(n, 3);
        assert_eq!(found, (FAN_IN * FAN_IN + FAN_IN * 2 - 1) as i64);
        Ok(())
    }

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
