use super::*;
use std::ops::Range;

fn uses(s: &Scalar, cols: &Range<usize>) -> bool {
    match s {
        Scalar::Column(i) => cols.contains(i),
        Scalar::Literal(_) => false,
        Scalar::Arithmetic(a, _, b) => uses(a, cols) || uses(b, cols),
    }
}
pub(super) fn depends(p: &Predicate, col: usize) -> bool {
    let cols = col..col + 1;
    match p {
        Predicate::Compare(a, _, b) => uses(a, &cols) || uses(b, &cols),
        Predicate::Like(a, ..) | Predicate::In(a, ..) | Predicate::IsNull(a, _) => uses(a, &cols),
        Predicate::And(a, b) | Predicate::Or(a, b) => depends(a, col) || depends(b, col),
    }
}

use crate::query::predicate_join::Stage;
pub(super) struct Chain<'a> {
    stages: Vec<Stage<'a>>,
    pub ids: BTreeMap<Value, usize>,
    group: usize,
    filter: Option<&'a Predicate>,
}
impl<'a> Chain<'a> {
    pub fn build(
        source: &'a Source,
        store: &Store,
        owner: usize,
        amount: usize,
        group: usize,
        filter: Option<&'a Predicate>,
        scans: &mut Vec<Stats>,
        work: &mut usize,
    ) -> Result<Self> {
        let mut stages = vec![];
        let mut ids = BTreeMap::new();
        let mut prefix = Vec::<Row>::new();
        for (i, (table, end)) in source.inputs.iter().enumerate() {
            let start = if i == 0 { 0 } else { source.inputs[i - 1].1 };
            if i == owner {
                // The prefix is independent of edits. Probe it in reverse
                // from each real owner row. Null owner rows never contribute.
                if i > 0 {
                    let (test, _, right) = &source.join_tests[i - 1];
                    stages.push(Stage::new(
                        0..start,
                        test,
                        *right,
                        std::mem::take(&mut prefix),
                        amount,
                    ));
                }
                continue;
            }
            let mut rows = vec![];
            let scan = store.visit(table, IndexRanges::new(), None, &mut |r| {
                if (start..*end).contains(&group) {
                    let n = ids.len();
                    ids.entry(r[group - start].clone()).or_insert(n);
                }
                rows.push(r);
                Ok(())
            })?;
            scans.push(Stats::scan(table, &scan));
            if i == 0 {
                prefix = rows;
                continue;
            }
            let (test, left, right) = &source.join_tests[i - 1];
            let stage = Stage::new(start..*end, test, *left, rows, amount);
            if i > owner {
                stages.push(stage);
                continue;
            }
            prefix = stage.join(prefix, *right, work)?;
        }
        Ok(Self {
            stages,
            ids,
            group,
            filter,
        })
    }
    pub fn sparse(&self, amount: usize) -> Option<&BTreeMap<Value, Vec<usize>>> {
        self.stages
            .iter()
            .filter(|s| s.probe == Some(amount) && (!s.keep || s.cols.contains(&self.group)))
            .map(|s| &s.index)
            .min_by_key(|x| x.len())
    }
    pub fn collect(
        &self,
        depth: usize,
        row: &mut Row,
        groups: &mut BTreeSet<usize>,
        work: &mut usize,
    ) -> Result<()> {
        if let Some(stage) = self.stages.get(depth) {
            stage.visit(row, work, |r, _, w| self.collect(depth + 1, r, groups, w))
        } else {
            if let Some(&g) = self.ids.get(&row[self.group])
                && self.filter.map_or(Ok(true), |p| p.matches(row))?
            {
                groups.insert(g);
            }
            Ok(())
        }
    }
}
