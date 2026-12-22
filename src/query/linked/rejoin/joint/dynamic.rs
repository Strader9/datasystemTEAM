use super::*;
use crate::query::predicate_join::Stage;

// A single snapshot per physical table. Every alias reads the same
// patched cells, including aliases used exclusively by a predicate.
struct Snapshot<'a> {
    source: &'a Source,
    tables: BTreeMap<String, Vec<Row>>,
    slots: Vec<(String, usize, usize)>,
    projections: Vec<(Vec<usize>, BTreeMap<Row, usize>)>,
    group: usize,
    ids: &'a BTreeMap<Value, usize>,
    filter: Option<&'a Predicate>,
    work: usize,
}
impl Snapshot<'_> {
    fn memberships(&mut self, values: &[i64]) -> Result<Vec<Vec<usize>>> {
        for ((table, row, col), &v) in self.slots.iter().zip(values) {
            self.tables.get_mut(table).unwrap()[*row][*col] = Int(v);
        }
        let mut groups = vec![vec![]; values.len()];
        let mut emit = |row: Row| -> Result<()> {
            if let Some(&g) = self.ids.get(&row[self.group])
                && self.filter.map_or(Ok(true), |p| p.matches(&row))?
            {
                for (pk, index) in &self.projections {
                    if matches!(row[pk[0]], Value::Null) {
                        continue;
                    }
                    let key: Row = pk.iter().map(|&i| row[i].clone()).collect();
                    groups[index[&key]].push(g);
                }
            }
            Ok(())
        };
        let mut prefix = vec![];
        let mut start = 0;
        for (i, (table, end)) in self.source.inputs.iter().enumerate() {
            self.work = self.work.saturating_add(self.tables[table].len() + 1);
            if self.work > 2_000_000 {
                return Err("joint replay budget exceeded".into());
            }
            let rows = self.tables[table].clone();
            if i == 0 {
                prefix = rows
            } else {
                let (test, left, right) = &self.source.join_tests[i - 1];
                let stage = Stage::new(start..*end, test, *left, rows, usize::MAX);
                if i == self.source.join_tests.len() {
                    stage.stream(prefix, *right, &mut self.work, &mut emit)?;
                    prefix = vec![];
                } else {
                    prefix = stage.join(prefix, *right, &mut self.work)?
                }
            }
            start = *end;
        }
        for row in prefix {
            emit(row)?;
        }
        for g in &mut groups {
            g.sort_unstable();
            g.dedup()
        }
        Ok(groups)
    }
}
struct Search<'a> {
    snapshot: Snapshot<'a>,
    rows: Vec<Item>,
    vars: Vec<usize>,
    ranges: Vec<(i64, i64)>,
    values: Vec<i64>,
    target: Vec<i128>,
    leader: Option<usize>,
    rank: Option<usize>,
    best: Option<Path>,
}
impl Search<'_> {
    fn evaluate(&mut self, path: &Path) -> Result<()> {
        let groups = self.snapshot.memberships(&self.values)?;
        if let Some(main) = self.leader
            && self.rank.is_none()
            && path.edits.iter().any(|&(i, _)| !groups[i].contains(&main))
        {
            return Ok(());
        }
        let mut totals = vec![0i128; self.target.len()];
        for ((item, g), &v) in self.rows.iter_mut().zip(groups).zip(&self.values) {
            for &i in &g {
                totals[i] += i128::from(v)
            }
            item.groups = g;
            item.old = v;
        }
        for &id in &self.vars {
            let item = &mut self.rows[id];
            item.lo = item.old;
            item.hi = item.old;
        }
        let mut need: Vec<_> = self
            .target
            .iter()
            .zip(&totals)
            .map(|(t, n)| t - n)
            .collect();
        if let Some(main) = self.leader {
            for i in 0..need.len() {
                need[i] = if i == main {
                    0
                } else {
                    totals[i] - totals[main] + i128::from(self.rank.is_none())
                }
            }
        }
        let mut options = self
            .rows
            .iter()
            .map(|r| Choices::from([(r.old, r.groups.clone())]))
            .collect::<Vec<_>>();
        let tail = match fixed_plan(
            &self.rows,
            &mut options,
            &need,
            self.leader,
            self.rank,
            &totals,
        ) {
            Ok(p) => p,
            Err(e)
                if matches!(
                    e.to_string().as_str(),
                    "no feasible linked adjustment within row bounds"
                        | "no feasible rejoin adjustment"
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let mut plan = path.clone();
        plan.edits.extend(tail.edits);
        plan.movement += tail.movement;
        if self.best.as_ref().is_none_or(|p| plan.cost() < p.cost()) {
            self.best = Some(plan)
        }
        Ok(())
    }

    // Freeze only predicate-dependent values. For each patch solve the
    // remaining columns analytically or by component, never grid-search them.
    fn visit(&mut self, start: usize, left: usize, path: &mut Path) -> Result<()> {
        if self
            .best
            .as_ref()
            .is_some_and(|p| (path.edits.len() + left, path.movement + left as i128) >= p.cost())
        {
            return Ok(());
        }
        if left == 0 {
            return self.evaluate(path);
        }
        for j in start..=self.vars.len() - left {
            let id = self.vars[j];
            let old = self.values[id];
            let (lo, hi) = self.ranges[j];
            let up = i128::from(hi) - i128::from(old);
            let down = i128::from(old) - i128::from(lo);
            for n in 1..=up.max(down) {
                if self.best.as_ref().is_some_and(|p| {
                    (
                        path.edits.len() + left,
                        path.movement + n + left as i128 - 1,
                    ) >= p.cost()
                }) {
                    break;
                }
                if path.edits.len() >= 64 {
                    return Err("joint edit depth budget exceeded".into());
                }
                for d in [-n, n] {
                    if d < -down || d > up {
                        continue;
                    }
                    self.values[id] = (i128::from(old) + d) as i64;
                    path.edits.push((id, d));
                    path.movement += n;
                    self.visit(j + 1, left - 1, path)?;
                    path.edits.pop();
                    path.movement -= n;
                    self.values[id] = old;
                }
            }
        }
        Ok(())
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    request: &Linked,
    store: &Store,
    fields: &[Field],
    source: &Source,
    filter: Option<&Predicate>,
    sink: Option<&mut OutputSink<'_>>,
    sources: &[Contribution<'_>],
    keys: Vec<String>,
    width: usize,
    columns: bool,
    changing: &BTreeSet<(String, usize)>,
    ids: BTreeMap<Value, usize>,
    mut scans: Vec<Stats>,
) -> Result<Stats> {
    let mut tables = BTreeMap::new();
    for (table, _) in &source.inputs {
        if tables.contains_key(table) {
            continue;
        }
        let mut rows = vec![];
        let scan = store.visit(table, IndexRanges::new(), None, &mut |r| {
            rows.push(r);
            Ok(())
        })?;
        scans.push(Stats::scan(table, &scan));
        tables.insert(table.clone(), rows);
    }
    let mut cells = BTreeMap::new();
    let mut slots = vec![];
    let mut projections = vec![];
    let mut rows = Vec::<Item>::new();
    for src in sources {
        let owner = source.inputs.partition_point(|(_, end)| *end <= src.column);
        let start = if owner == 0 {
            0
        } else {
            source.inputs[owner - 1].1
        };
        let mut index = BTreeMap::new();
        for (n, r) in tables[src.table].iter().enumerate() {
            let mut row = vec![Value::Null; fields.len()];
            row[start..start + r.len()].clone_from_slice(r);
            let old = integer(&row[src.column])?;
            let (lo, hi) = src.bounds.limits(&row, old)?;
            let pk: Row = src.key.iter().map(|&i| row[i].clone()).collect();
            let slot = (src.table.to_owned(), n, src.column - start);
            let id = *cells.entry(slot.clone()).or_insert_with(|| {
                let mut key = pk.clone();
                if !request.extras.is_empty() {
                    key.insert(0, Value::Text(src.table.to_owned()));
                    key.resize(width + 1, Value::Null);
                }
                if columns {
                    key.push(Value::Text(fields[src.column].name.clone()))
                }
                slots.push(slot);
                rows.push(Item {
                    old,
                    lo,
                    hi,
                    key,
                    groups: vec![],
                });
                rows.len() - 1
            });
            rows[id].lo = rows[id].lo.max(lo);
            rows[id].hi = rows[id].hi.min(hi);
            index.insert(pk, id);
        }
        projections.push((src.key.clone(), index));
    }
    let leader = request
        .leader
        .as_ref()
        .map(|k| ids.get(k).copied().ok_or("unknown rejoin group"))
        .transpose()?;
    if request.rank.is_some_and(|k| k == 0 || k > ids.len()) {
        return Err("rank outside group count".into());
    }
    let mut vars = vec![];
    let mut ranges = vec![];
    for (i, (t, _, c)) in slots.iter().enumerate() {
        if changing.contains(&(t.clone(), *c)) {
            let r = &rows[i];
            let lo = if leader.is_some() && request.rank.is_none() {
                r.old
            } else {
                r.lo
            };
            if lo < r.hi {
                vars.push(i);
                ranges.push((lo, r.hi))
            } else {
                rows[i].lo = lo
            }
        }
    }
    let mut snapshot = Snapshot {
        source,
        tables,
        slots,
        projections,
        group: request.group,
        ids: &ids,
        filter,
        work: 0,
    };
    let values: Vec<_> = rows.iter().map(|r| r.old).collect();
    let before = snapshot.memberships(&values)?;
    let mut totals = vec![0i128; ids.len()];
    for (g, &v) in before.iter().zip(&values) {
        for &i in g {
            totals[i] += i128::from(v)
        }
    }
    let mut target = totals.clone();
    for (k, &v) in &request.targets {
        target[*ids.get(k).ok_or("unknown rejoin group")?] = v.into()
    }
    let mut search = Search {
        snapshot,
        rows,
        vars,
        ranges,
        values,
        target,
        leader,
        rank: request.rank,
        best: None,
    };
    for depth in 0..=search.vars.len() {
        if search.best.as_ref().is_some_and(|p| p.edits.len() < depth) {
            break;
        }
        search.visit(0, depth, &mut Path::default())?;
    }
    let path = search.best.ok_or("no feasible joint adjustment")?;
    for (i, item) in search.rows.iter_mut().enumerate() {
        item.old = search.values[i];
        item.groups = before[i].clone();
    }
    for &(id, d) in &path.edits {
        search.values[id] = (i128::from(search.values[id]) + d) as i64
    }
    let after = search.snapshot.memberships(&search.values)?;
    let options = search
        .values
        .into_iter()
        .zip(after)
        .map(|pair| Choices::from([pair]))
        .collect();
    let seen = search.rows.len();
    request.finish(
        sink,
        keys,
        &ids,
        totals,
        search.rows,
        options,
        false,
        Some(path),
        scans,
        seen,
        format!("JointReplay checks={}", search.snapshot.work),
    )
}
