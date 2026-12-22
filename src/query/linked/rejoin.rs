use super::*;
type Choices = BTreeMap<i64, Vec<usize>>;

mod chain;
mod joint;
mod optimize;
mod rank;
mod sparse;
fn local(s: &Scalar, cols: &std::ops::Range<usize>) -> bool {
    match s {
        Scalar::Column(i) => cols.contains(i),
        Scalar::Literal(_) => true,
        Scalar::Arithmetic(a, _, b) => local(a, cols) && local(b, cols),
    }
}
fn fixed_plan(
    items: &[Item],
    options: &mut [Choices],
    need: &[i128],
    leader: Option<usize>,
    rank: Option<usize>,
    totals: &[i128],
) -> Result<Path> {
    if let (Some(main), Some(k)) = (leader, rank) {
        optimize::fixed_rank(items, options, need, main, k)
    } else if let Some(main) = leader {
        search(
            items,
            need.to_vec(),
            leader,
            i128::from(i64::MAX) - totals[main],
        )
    } else {
        let gates: Vec<_> = items
            .iter()
            .map(|r| vec![i64::MIN; r.groups.len()])
            .collect();
        components(items, &gates, need)
    }
}
impl Linked {
    pub(super) fn rejoin(
        self,
        store: &Store,
        fields: &[Field],
        source: Source,
        filter: Option<&Predicate>,
        sink: Option<&mut OutputSink<'_>>,
        limit: usize,
    ) -> Result<Stats> {
        let owner = source
            .inputs
            .partition_point(|(_, end)| *end <= self.amount);
        let (left, end) = &source.inputs[owner];
        let start = if owner == 0 {
            0
        } else {
            source.inputs[owner - 1].1
        };
        let cols = start..*end;
        let mut names = HashSet::new();
        if !self.extras.is_empty() || source.inputs.iter().any(|(t, _)| !names.insert(t)) {
            return self.joint(store, fields, source, filter, sink, limit);
        }
        if source.join_tests.is_empty() || cols.contains(&self.group) {
            return Err("rejoin requires distinct tables and a separate group table".into());
        }
        let Bounds::Interval(lo, hi) = &self.bounds else {
            unreachable!()
        };
        if !local(lo, &cols) || !local(hi, &cols) {
            return Err("use bounds from the editable table".into());
        }
        let mut primary = store
            .primary_columns(left)?
            .ok_or("editable table requires primary key")?;
        for i in &mut primary {
            *i += start
        }
        if primary.contains(&self.amount) {
            return Err("cannot adjust a primary key".into());
        }
        store.require_table_validation();
        let mut scans = vec![];
        let mut work = 0;
        let chain = chain::Chain::build(
            &source,
            store,
            owner,
            self.amount,
            self.group,
            filter,
            &mut scans,
            &mut work,
        )?;
        let stable = !filter.is_some_and(|p| chain::depends(p, self.amount))
            && !source
                .join_tests
                .iter()
                .any(|(p, _, _)| chain::depends(p, self.amount));
        let ids = &chain.ids;
        if self.rank.is_some_and(|k| k == 0 || k > ids.len()) {
            return Err("rank outside group count".into());
        }
        let lookup = |k: &Value| ids.get(k).copied().ok_or("unknown rejoin group");
        let leader = self.leader.as_ref().map(lookup).transpose()?;
        let mut totals = vec![0i128; ids.len()];
        let sparse = chain.sparse(self.amount);
        let mut items = vec![];
        let mut options = vec![];

        let mut seen = 0;
        let left_scan = store.visit(left, IndexRanges::new(), None, &mut |record| {
            let mut row = vec![Value::Null; fields.len()];
            row[cols.clone()].clone_from_slice(&record);
            let old = integer(&row[self.amount])?;
            let (mut lo, hi) = self.bounds.limits(&row, old)?;
            if leader.is_some() && self.rank.is_none() {
                lo = old
            }
            let mut choices = Choices::new();
            let mut empty = None::<i64>;
            let mut visit = |v: i64| -> Result<()> {
                row[self.amount] = Int(v);
                let mut groups = BTreeSet::new();
                work += 1;
                if work > 2_000_000 {
                    return Err("rejoin candidate budget exceeded".into());
                }
                chain.collect(0, &mut row, &mut groups, &mut work)?;
                if v != old && self.rank.is_none() && leader.is_some_and(|i| !groups.contains(&i)) {
                    return Ok(());
                }
                if groups.is_empty() {
                    if empty.is_none_or(|prev| v.abs_diff(old) < prev.abs_diff(old)) {
                        empty = Some(v)
                    }
                } else {
                    choices.insert(v, groups.into_iter().collect());
                }
                Ok(())
            };
            visit(old)?;
            if !stable && lo < hi {
                if let Some(stage) = sparse {
                    for (key, _) in stage.range(Int(lo)..=Int(hi)) {
                        if let Int(v) = key
                            && *v != old
                        {
                            visit(*v)?
                        }
                    }
                    if stage.contains_key(&Int(old)) {
                        for step in [-1, 1] {
                            let mut v = old;
                            while let Some(n) = v.checked_add(step) {
                                if n < lo || n > hi {
                                    break;
                                }
                                if !stage.contains_key(&Int(n)) {
                                    visit(n)?;
                                    break;
                                }
                                v = n;
                            }
                        }
                    }
                } else {
                    if i128::from(hi) - i128::from(lo) > 2_000_000 {
                        return Err("rejoin candidate budget exceeded".into());
                    }
                    for v in lo..=hi {
                        if v != old {
                            visit(v)?
                        }
                    }
                }
            }
            if let Some(v) = empty {
                choices.insert(v, vec![]);
            }
            let groups = choices[&old].clone();
            for &i in &groups {
                totals[i] += i128::from(old)
            }
            let key = primary.iter().map(|&i| row[i].clone()).collect();
            items.push(Item {
                old,
                lo,
                hi,
                groups,
                key,
            });
            options.push(choices);
            seen += 1;
            Ok(())
        })?;
        scans.insert(0, Stats::scan(left, &left_scan));
        let keys = primary
            .iter()
            .map(|&i| format!("key_{}", fields[i].name))
            .collect::<Vec<_>>();
        self.finish(
            sink,
            keys,
            ids,
            totals,
            items,
            options,
            stable,
            None,
            scans,
            seen,
            format!("Rejoin candidates_and_checks={work}"),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        sink: Option<&mut OutputSink<'_>>,
        keys: Vec<String>,
        ids: &BTreeMap<Value, usize>,
        totals: Vec<i128>,
        items: Vec<Item>,
        mut options: Vec<Choices>,
        stable: bool,
        precomputed: Option<Path>,
        scans: Vec<Stats>,
        seen: usize,
        label: String,
    ) -> Result<Stats> {
        if self.rank.is_some_and(|k| k == 0 || k > ids.len()) {
            return Err("rank outside group count".into());
        }
        let lookup = |k: &Value| ids.get(k).copied().ok_or("unknown rejoin group");
        let leader = self.leader.as_ref().map(lookup).transpose()?;
        let mut need = vec![0; ids.len()];
        if let Some(main) = leader {
            for (i, &t) in totals.iter().enumerate() {
                if i != main {
                    need[i] = t + i128::from(self.rank.is_none()) - totals[main]
                }
            }
        } else {
            for (k, &t) in &self.targets {
                let i = lookup(k)?;
                need[i] = i128::from(t) - totals[i];
            }
        }
        let path = if let Some(path) = precomputed {
            path
        } else if stable {
            let path = fixed_plan(&items, &mut options, &need, leader, self.rank, &totals)?;
            for &(id, d) in &path.edits {
                options[id].insert(
                    (i128::from(items[id].old) + d) as i64,
                    items[id].groups.clone(),
                );
            }
            path
        } else if leader.is_none() {
            optimize::targets(&items, &options, &need)?
        } else {
            solve(&items, &options, &need, leader, self.rank)?
        };
        let mut after = totals.clone();
        let mut entered = vec![0i64; ids.len()];
        let mut exited = entered.clone();
        let mut touches = entered.clone();
        let mut affected = vec![0i64; items.len()];
        // Unedited cells can enter or leave via other edits. Keep them
        // in verification and provenance, never in the write proposal.
        let mut effects = path.edits.clone();
        let edited: BTreeSet<_> = effects.iter().map(|v| v.0).collect();
        for (id, item) in items.iter().enumerate() {
            if !edited.contains(&id)
                && options[id]
                    .get(&item.old)
                    .is_some_and(|g| g != &item.groups)
            {
                effects.push((id, 0));
            }
        }
        let by_column = keys.last().is_some_and(|n| n == "source_column");
        let mut counted = BTreeSet::new();
        for &(id, d) in &effects {
            let old = items[id].old;
            let v = (i128::from(old) + d) as i64;
            let before = &items[id].groups;
            let next = &options[id][&v];
            for i in before.iter().copied().chain(
                next.iter()
                    .copied()
                    .filter(|g| before.binary_search(g).is_err()),
            ) {
                let was = before.binary_search(&i).is_ok();
                let now = next.binary_search(&i).is_ok();
                if (!was && !now) || (d == 0 && was == now) {
                    continue;
                }
                after[i] += i128::from(v) * i128::from(now) - i128::from(old) * i128::from(was);
                affected[id] += 1;
                let key = &items[id].key;
                if !by_column || counted.insert((i, &key[..key.len() - 1])) {
                    entered[i] += i64::from(!was);
                    exited[i] += i64::from(!now);
                    touches[i] += 1;
                }
            }
        }
        if let (Some(k), Some(main)) = (self.rank, leader) {
            if 1 + after.iter().filter(|&&x| x > after[main]).count() != k {
                return Err("rank verification failed".into());
            }
        } else {
            for (i, &v) in after.iter().enumerate() {
                if match leader {
                    Some(main) => i != main && v >= after[main],
                    None => v != totals[i] + need[i],
                } {
                    return Err("rejoin verification failed".into());
                }
            }
        }
        if self.trace {
            if let Some(out) = sink {
                let mut names = [
                    "step",
                    "group_key",
                    "change",
                    "old_contribution",
                    "new_contribution",
                    "delta",
                ]
                .map(String::from)
                .to_vec();
                names.extend_from_slice(&keys);
                out(QueryOutput::Headings(&names))?;
                for (step, &(id, d)) in effects.iter().enumerate() {
                    let item = &items[id];
                    let v = (i128::from(item.old) + d) as i64;
                    for (k, &g) in ids {
                        let was = item.groups.binary_search(&g).is_ok();
                        let now = options[id][&v].binary_search(&g).is_ok();
                        if d == 0 && was == now {
                            continue;
                        }
                        let change = match (was, now) {
                            (false, false) => continue,
                            (true, true) => "STAY",
                            (true, false) => "EXIT",
                            (false, true) => "ENTER",
                        };
                        let old = if was { item.old } else { 0 };
                        let new = if now { v } else { 0 };
                        let mut row = vec![
                            Int(if d == 0 { 0 } else { step as i64 + 1 }),
                            k.clone(),
                            Value::Text(change.into()),
                            Int(old),
                            Int(new),
                            wide(i128::from(new) - i128::from(old)),
                        ];
                        row.extend(item.key.clone());
                        out(QueryOutput::Row(&row))?;
                    }
                }
            }
        } else {
            emit_plan(
                sink,
                self.report,
                true,
                leader.is_some(),
                &keys,
                ids,
                &totals,
                &after,
                &touches,
                &entered,
                &exited,
                &affected,
                &items,
                &path,
            )?;
        }
        Ok(Stats::operator(
            &label,
            seen,
            if self.trace {
                affected.iter().sum::<i64>() as usize
            } else if self.report {
                ids.len()
            } else {
                path.edits.len()
            },
            scans,
        ))
    }
}

// A lead state stores the deficit against each rival. Surplus beyond
// the worst remaining loss is interchangeable, even when a row leaves.

fn solve(
    items: &[Item],
    options: &[Choices],
    need: &[i128],
    leader: Option<usize>,
    rank: Option<usize>,
) -> Result<Path> {
    let done = |s: &[i128]| {
        if let Some(k) = rank {
            return s.iter().filter(|&&n| n > 0).count() + 1 == k;
        }
        s.iter()
            .all(|&n| if leader.is_some() { n <= 0 } else { n == 0 })
    };
    if done(need) {
        return Ok(Path::default());
    }
    let mut low = vec![0i128; need.len()];
    let mut high = low.clone();
    let mut rows = vec![];
    let mut best: Option<Path> = None;
    let cells = options.iter().filter(|c| c.len() > 1).fold(0usize, |n, c| {
        n.saturating_add(c.len().saturating_mul(need.len()))
    });
    if cells > 4_000_000 {
        if leader.is_none()
            && let Some(result) = sparse::forced(items, options, need)
        {
            return result;
        }
        return sparse::short_plan(items, options, need, leader, rank)
            .ok_or_else(|| "rejoin effect budget exceeded".into());
    }
    for (id, (item, choices)) in items.iter().zip(options).enumerate() {
        if choices.len() == 1 {
            continue;
        }

        let mut effects = BTreeMap::<Vec<i128>, i128>::new();
        for (&v, groups) in choices {
            let d = i128::from(v) - i128::from(item.old);
            let mut diff = vec![0i128; need.len()];
            for &i in &item.groups {
                diff[i] -= i128::from(item.old)
            }
            for &i in groups {
                diff[i] += i128::from(v)
            }
            if let Some(main) = leader {
                let gain = diff[main];
                for x in &mut diff {
                    *x = gain - *x
                }
            }
            let residual: Vec<_> = need.iter().zip(&diff).map(|(n, x)| n - x).collect();
            if done(&residual) && best.as_ref().is_none_or(|p| d.abs() < p.movement) {
                best = Some(Path {
                    edits: vec![(id, d)],
                    movement: d.abs(),
                })
            }
            effects
                .entry(diff)
                .and_modify(|prev| {
                    if d.abs() < prev.abs() {
                        *prev = d
                    }
                })
                .or_insert(d);
        }
        if effects.len() == 1 {
            continue;
        }
        let mut min = vec![0; need.len()];
        let mut max = min.clone();
        for diff in effects.keys() {
            for (i, &n) in diff.iter().enumerate() {
                min[i] = min[i].min(n);
                max[i] = max[i].max(n)
            }
        }
        for i in 0..need.len() {
            low[i] += min[i];
            high[i] += max[i]
        }
        rows.push((id, effects, min, max));
    }
    if let Some(p) = best {
        return Ok(p);
    }
    // For equality targets, index effects from strictly earlier rows.
    // One complement lookup replaces a Cartesian product of choices.
    if leader.is_none() {
        let mut index = BTreeMap::<&[i128], (usize, i128)>::new();
        for (id, effects, _, _) in &rows {
            for (effect, &d) in effects {
                if d == 0 {
                    continue;
                }
                let complement: Vec<_> = need.iter().zip(effect).map(|(n, x)| n - x).collect();
                if let Some(&(other, delta)) = index.get(complement.as_slice()) {
                    let movement = d.abs() + delta.abs();
                    if best.as_ref().is_none_or(|p| p.movement > movement) {
                        best = Some(Path {
                            edits: vec![(other, delta), (*id, d)],
                            movement,
                        })
                    }
                }
            }
            for (effect, &d) in effects {
                if d == 0 {
                    continue;
                }
                index
                    .entry(effect)
                    .and_modify(|v| {
                        if d.abs() < v.1.abs() {
                            *v = (*id, d)
                        }
                    })
                    .or_insert((*id, d));
            }
        }
        if let Some(path) = best {
            return Ok(path);
        }
    }
    rows.sort_by_key(|r| r.1.len());
    let mut states = BTreeMap::from([(need.to_vec(), Path::default())]);
    let mut work = 0usize;
    for (id, effects, min, max) in rows {
        for i in 0..need.len() {
            low[i] -= min[i];
            high[i] -= max[i]
        }
        let mut next = BTreeMap::<Vec<i128>, Path>::new();
        for (state, p) in states {
            'choice: for (diff, &d) in &effects {
                work += 1;
                if work > 2_000_000
                    || next.len() > 100_000
                    || next.len().saturating_mul(need.len() + p.edits.len()) > 2_000_000
                {
                    return Err("rejoin search budget exceeded".into());
                }
                let cost = (p.edits.len() + usize::from(d != 0), p.movement + d.abs());
                if best.as_ref().is_some_and(|b| b.cost() <= cost) {
                    continue;
                }
                let mut rest = state.clone();
                let mut ahead = 0;
                let mut possible = 0;
                for i in 0..rest.len() {
                    rest[i] -= diff[i];
                    if rest[i] > high[i] {
                        if rank.is_none() {
                            continue 'choice;
                        }
                        ahead += 1;
                        rest[i] = high[i] + 1;
                    }
                    if rest[i] > low[i] {
                        possible += 1
                    }
                    if rest[i] < low[i] {
                        if leader.is_none() {
                            continue 'choice;
                        }
                        rest[i] = low[i];
                    }
                }
                if rank.is_some_and(|k| ahead >= k || possible + 1 < k) {
                    continue;
                }
                if next.get(&rest).is_some_and(|b| b.cost() <= cost) {
                    continue;
                }
                let mut path = p.clone();
                if d != 0 {
                    path.edits.push((id, d));
                    path.movement += d.abs()
                }
                if done(&rest) {
                    best = Some(path)
                } else {
                    next.insert(rest, path);
                }
            }
        }
        states = next;
        if states.is_empty() {
            break;
        }
    }
    best.ok_or_else(|| "no feasible rejoin adjustment".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_dynamic_plans() {
        // Each row may move to any subset of the three groups, including none.
        for mask in 0..512 {
            let mut items = vec![];
            let mut options = vec![];
            for id in 0..3 {
                let before = vec![id];
                let after: Vec<_> = (0..3).filter(|i| mask & (1 << (3 * id + i)) != 0).collect();
                let old = id as i64 - 1;
                let mut choices = Choices::from([(old, before.clone())]);
                if after.contains(&0) {
                    choices.insert(old + 2, after);
                }
                items.push(Item {
                    old,
                    lo: old,
                    hi: old + 2,
                    groups: before,
                    key: vec![],
                });
                options.push(choices);
            }
            let mut ranks = [None::<(usize, i128)>; 3];
            let mut exact = BTreeMap::new();
            let mut lead = None::<(usize, i128)>;
            for subset in 0..8 {
                let mut total = [0i128; 3];
                let mut cost = (0, 0);
                let mut valid = true;
                for (i, item) in items.iter().enumerate() {
                    let change = subset & (1 << i) != 0;
                    let v = item.old + if change { 2 } else { 0 };
                    let Some(groups) = options[i].get(&v) else {
                        valid = false;
                        break;
                    };
                    for &g in groups {
                        total[g] += i128::from(v)
                    }
                    if change {
                        cost.0 += 1;
                        cost.1 += 2;
                    }
                }
                if !valid {
                    continue;
                }
                let above = total.iter().filter(|&&n| n > total[0]).count();
                ranks[above] = Some(ranks[above].map_or(cost, |c| c.min(cost)));
                if total[0] > total[1] && total[0] > total[2] {
                    lead = Some(lead.map_or(cost, |c| c.min(cost)))
                }
                let need = [total[0] + 1, total[1], total[2] - 1];
                exact
                    .entry(need)
                    .and_modify(|v: &mut (usize, i128)| *v = (*v).min(cost))
                    .or_insert(cost);
            }
            for (i, cost) in ranks.into_iter().enumerate() {
                if cost.is_some_and(|c| c.0 == 1) {
                    assert_eq!(
                        sparse::short_plan(&items, &options, &[0, 1, 2], Some(0), Some(i + 1))
                            .map(|p| p.cost()),
                        cost
                    );
                }
                assert_eq!(
                    solve(&items, &options, &[0, 1, 2], Some(0), Some(i + 1))
                        .ok()
                        .map(|p| p.cost()),
                    cost
                );
            }
            for (target, cost) in exact {
                if (1..=2).contains(&cost.0) {
                    assert_eq!(
                        sparse::short_plan(&items, &options, &target, None, None).map(|p| p.cost()),
                        Some(cost)
                    );
                }
                assert_eq!(
                    solve(&items, &options, &target, None, None).unwrap().cost(),
                    cost
                )
            }
            assert_eq!(
                solve(&items, &options, &[0, 2, 3], Some(0), None)
                    .ok()
                    .map(|p| p.cost()),
                lead
            );
        }
    }
    #[test]
    fn indexed_pair_avoids_large_product() {
        let rows = [0, 1].map(|i| Item {
            key: vec![],
            groups: vec![i],
            old: 0,
            lo: 0,
            hi: 5000,
        });
        let choices = [0, 1].map(|i| (0..=5000).map(|v| (v, vec![i])).collect());
        assert_eq!(
            solve(&rows, &choices, &[3500, 4200], None, None)
                .unwrap()
                .cost(),
            (2, 7700)
        );
    }
    #[test]
    fn overlapping_billion_scale_pair() {
        let rows = [vec![0, 1], vec![1, 2], vec![0, 2], vec![0], vec![2]].map(|groups| Item {
            old: 0,
            lo: -2_000_000_000,
            hi: 2_000_000_000,
            groups,
            key: vec![],
        });
        let p = search(
            &rows,
            vec![1_000_000_000, 300_000_000, -700_000_000],
            None,
            0,
        )
        .unwrap();
        assert_eq!(p.cost(), (2, 1_700_000_000));
    }
}
