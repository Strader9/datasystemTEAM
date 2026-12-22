use super::*;
use std::ops::Range;
// An OR can use a union index if every arm probes the same outside column.
fn key(p: &Predicate, cols: &Range<usize>, amount: usize) -> Option<(usize, Vec<usize>)> {
    match p {
        Predicate::Or(a, b) => {
            let (i, mut keys) = key(a, cols, amount)?;
            let (j, other) = key(b, cols, amount)?;
            if i != j {
                return None;
            }
            keys.extend(other);
            keys.sort_unstable();
            keys.dedup();
            Some((i, keys))
        }
        Predicate::And(a, b) => [key(a, cols, amount), key(b, cols, amount)]
            .into_iter()
            .flatten()
            .max_by_key(|(i, _)| *i == amount),
        Predicate::Compare(Scalar::Column(a), BinaryOperator::Eq, Scalar::Column(b))
            if cols.contains(a) != cols.contains(b) =>
        {
            Some(if cols.contains(a) {
                (*b, vec![*a])
            } else {
                (*a, vec![*b])
            })
        }
        _ => None,
    }
}

fn charge(work: &mut usize) -> Result<()> {
    *work += 1;
    if *work > 2_000_000 {
        return Err("predicate join budget exceeded".into());
    }
    Ok(())
}

pub(super) struct Stage<'a> {
    pub(super) cols: Range<usize>,
    test: &'a Predicate,
    pub(super) keep: bool,
    rows: Vec<Row>,
    pub(super) probe: Option<usize>,
    pub(super) index: BTreeMap<Value, Vec<usize>>,
}
impl<'a> Stage<'a> {
    pub(super) fn new(
        cols: Range<usize>,
        test: &'a Predicate,
        keep: bool,
        rows: Vec<Row>,
        amount: usize,
    ) -> Self {
        let pair = key(test, &cols, amount);
        let mut index = BTreeMap::<Value, Vec<usize>>::new();
        if let Some((_, keys)) = &pair {
            for (i, r) in rows.iter().enumerate() {
                for &k in keys {
                    let bucket = index.entry(r[k - cols.start].clone()).or_default();
                    if bucket.last() != Some(&i) {
                        bucket.push(i)
                    }
                }
            }
        }
        Self {
            cols,
            test,
            keep,
            rows,
            probe: pair.map(|x| x.0),
            index,
        }
    }
    pub(super) fn visit(
        &self,
        row: &mut Row,
        work: &mut usize,
        mut emit: impl FnMut(&mut Row, Option<usize>, &mut usize) -> Result<()>,
    ) -> Result<()> {
        let hits = self
            .probe
            .map(|p| self.index.get(&row[p]).map_or(&[][..], Vec::as_slice));
        let mut matched = false;
        for j in 0..hits.map_or(self.rows.len(), |s| s.len()) {
            charge(work)?;
            let i = hits.map_or(j, |s| s[j]);
            row[self.cols.clone()].clone_from_slice(&self.rows[i]);
            if self.test.matches(row)? {
                matched = true;
                emit(row, Some(i), work)?;
            }
        }
        row[self.cols.clone()].fill(Value::Null);
        if self.keep && !matched {
            emit(row, None, work)?;
        }
        Ok(())
    }
}

impl Stage<'_> {
    pub(super) fn join(self, prefix: Vec<Row>, right: bool, work: &mut usize) -> Result<Vec<Row>> {
        let mut rows = vec![];
        self.stream(prefix, right, work, &mut |r| {
            rows.push(r);
            Ok(())
        })?;
        Ok(rows)
    }

    pub(super) fn stream(
        self,
        prefix: Vec<Row>,
        right: bool,
        work: &mut usize,
        emit: &mut crate::join::Emit<'_>,
    ) -> Result<usize> {
        let start = self.cols.start;
        let end = self.cols.end;
        let mut matched = vec![false; self.rows.len()];
        let mut joined = 0;
        for mut r in prefix {
            r.resize(end, Value::Null);
            self.visit(&mut r, work, |r, id, work| {
                charge(work)?;
                if let Some(j) = id {
                    matched[j] = true
                }
                emit(r.clone())?;
                joined += 1;
                Ok(())
            })?;
        }
        if right {
            for (row, hit) in self.rows.into_iter().zip(matched) {
                if !hit {
                    charge(work)?;
                    let mut r = vec![Value::Null; start];
                    r.extend(row);
                    emit(r)?;
                    joined += 1;
                }
            }
        }

        Ok(joined)
    }
}

pub(super) fn run(
    store: &Store,
    inputs: Vec<(String, usize)>,
    tests: Vec<(Predicate, bool, bool)>,
    emit: &mut crate::join::Emit<'_>,
) -> Result<Stats> {
    if inputs.len() == 1 {
        let table = &inputs[0].0;
        return Ok(Stats::scan(
            table,
            &store.visit(table, IndexRanges::new(), None, emit)?,
        ));
    }
    let mut prefix = vec![];
    let mut scans = vec![];
    let mut work = 0;
    let mut start = 0;
    for (i, (table, end)) in inputs.into_iter().enumerate() {
        let mut rows = vec![];
        let scan = store.visit(&table, IndexRanges::new(), None, &mut |r| {
            rows.push(r);
            Ok(())
        })?;
        scans.push(Stats::scan(&table, &scan));
        prefix = if i == 0 {
            rows
        } else {
            let (test, left, right) = &tests[i - 1];
            let stage = Stage::new(start..end, test, *left, rows, usize::MAX);
            if i == tests.len() {
                let count = stage.stream(prefix, *right, &mut work, emit)?;
                return Ok(Stats::operator("Predicate Join", work, count, scans));
            }
            stage.join(prefix, *right, &mut work)?
        };
        start = end;
    }
    Err("expected at least one predicate join".into())
}
