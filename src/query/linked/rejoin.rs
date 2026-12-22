use super::*;
type Choices = BTreeMap<i64, Vec<usize>>;

fn local(s: &Scalar, end: usize) -> bool {
    match s {
        Scalar::Column(i) => *i < end,
        Scalar::Literal(_) => true,
        Scalar::Arithmetic(a, _, b) => local(a, end) && local(b, end),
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
    ) -> Result<Stats> {
        let [(left, end), (right, _)] = source.inputs.as_slice() else {
            return Err("rejoin requires two tables".into());
        };
        let [edge] = source.edges.as_slice() else {
            return Err("expected one join".into());
        };
        if left == right
            || edge.keep_left
            || edge.keep_right
            || self.amount >= *end
            || self.group < *end
        {
            return Err(
                "rejoin requires distinct inner tables, amount on left and group on right".into(),
            );
        }
        let Bounds::Interval(lo, hi) = &self.bounds else {
            unreachable!()
        };
        if !local(lo, *end) || !local(hi, *end) {
            return Err("use bounds from the editable left table".into());
        }
        let primary = store
            .primary_columns(left)?
            .ok_or("editable table requires primary key")?;
        if primary.contains(&self.amount) {
            return Err("cannot adjust a primary key".into());
        }
        store.require_table_validation();
        let mut ids = BTreeMap::new();
        let mut rules = BTreeMap::<Value, Vec<(usize, Row)>>::new();
        let right_scan = store.visit(right, IndexRanges::new(), None, &mut |row| {
            let next = ids.len();
            let g = *ids.entry(row[self.group - end].clone()).or_insert(next);
            rules
                .entry(row[edge.right - end].clone())
                .or_default()
                .push((g, row));
            Ok(())
        })?;
        let lookup = |k: &Value| ids.get(k).copied().ok_or("unknown rejoin group");
        let leader = self.leader.as_ref().map(lookup).transpose()?;
        let mut totals = vec![0i128; ids.len()];
        let cmp = Predicate::Compare(
            Scalar::Column(edge.left),
            edge.op.clone(),
            Scalar::Column(edge.right),
        );
        let equality = edge.op == BinaryOperator::Eq;
        let sparse = equality && edge.left == self.amount;
        let mut items = vec![];
        let mut options = vec![];
        let mut work = 0usize;
        let mut seen = 0;
        let left_scan = store.visit(left, IndexRanges::new(), None, &mut |mut row| {
            let old = integer(&row[self.amount])?;
            let (mut lo, hi) = self.bounds.limits(&row, old)?;
            if leader.is_some() {
                lo = old
            }
            let mut values = BTreeSet::from([old]);
            if sparse {
                // All nonmatching integers have an empty footprint. Only the
                // closest on either side can minimize movement.
                for (key, _) in rules.range(Int(lo)..=Int(hi)) {
                    values.insert(integer(key)?);
                }
                for step in [-1, 1] {
                    let mut v = old;
                    while let Some(n) = v.checked_add(step) {
                        if n < lo || n > hi {
                            break;
                        }
                        if !values.contains(&n) {
                            values.insert(n);
                            break;
                        }
                        v = n;
                    }
                }
            } else {
                if i128::from(hi) - i128::from(lo) > 2_000_000 {
                    return Err("rejoin candidate budget exceeded".into());
                }
                values.extend(lo..=hi);
            }
            let join_key = row[edge.left].clone();
            let mut choices = Choices::new();
            for v in values {
                row[self.amount] = Int(v);
                let mut groups = BTreeSet::new();
                work += 1;
                if work > 2_000_000 {
                    return Err("rejoin candidate budget exceeded".into());
                }
                let mut visit = |(g, r): &(usize, Row)| -> Result<()> {
                    work += 1;
                    if work > 2_000_000 {
                        return Err("rejoin candidate budget exceeded".into());
                    }
                    row.extend_from_slice(r);
                    if cmp.matches(&row)?
                        && match filter {
                            Some(p) => p.matches(&row)?,
                            None => true,
                        }
                    {
                        groups.insert(*g);
                    }
                    row.truncate(*end);
                    Ok(())
                };
                if equality {
                    // For a stable join key, re-evaluate WHERE with each value.
                    let key = if sparse { Int(v) } else { join_key.clone() };
                    if let Some(bucket) = rules.get(&key) {
                        for rule in bucket {
                            visit(rule)?
                        }
                    }
                } else {
                    for rule in rules.values().flatten() {
                        visit(rule)?
                    }
                }
                if v != old && leader.is_some_and(|i| !groups.contains(&i)) {
                    continue;
                }
                choices.insert(v, groups.into_iter().collect());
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
        let mut need = vec![0; ids.len()];
        if let Some(main) = leader {
            for (i, &t) in totals.iter().enumerate() {
                if i != main {
                    need[i] = t + 1 - totals[main]
                }
            }
        } else {
            for (k, t) in self.targets {
                let i = lookup(&k)?;
                need[i] = i128::from(t) - totals[i];
            }
        }
        let path = solve(&items, &options, &need, leader)?;
        let mut after = totals.clone();
        let mut entered = vec![0i64; ids.len()];
        let mut exited = entered.clone();
        let mut touches = entered.clone();
        let mut affected = vec![0i64; items.len()];
        for &(id, d) in &path.edits {
            let old = items[id].old;
            let v = (i128::from(old) + d) as i64;
            let before = &items[id].groups;
            let next = &options[id][&v];
            for i in 0..ids.len() {
                let was = before.binary_search(&i).is_ok();
                let now = next.binary_search(&i).is_ok();
                if !was && !now {
                    continue;
                }
                after[i] += i128::from(v) * i128::from(now) - i128::from(old) * i128::from(was);
                entered[i] += i64::from(!was);
                exited[i] += i64::from(!now);
                affected[id] += 1;
                touches[i] += 1;
            }
        }
        for (i, &v) in after.iter().enumerate() {
            if match leader {
                Some(main) => i != main && v >= after[main],
                None => v != totals[i] + need[i],
            } {
                return Err("rejoin verification failed".into());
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
                names.extend(primary.iter().map(|&i| format!("key_{}", fields[i].name)));
                out(QueryOutput::Headings(&names))?;
                for (step, &(id, d)) in path.edits.iter().enumerate() {
                    let item = &items[id];
                    let v = (i128::from(item.old) + d) as i64;
                    for (k, &g) in &ids {
                        let was = item.groups.binary_search(&g).is_ok();
                        let now = options[id][&v].binary_search(&g).is_ok();
                        let change = match (was, now) {
                            (false, false) => continue,
                            (true, true) => "STAY",
                            (true, false) => "EXIT",
                            (false, true) => "ENTER",
                        };
                        let old = if was { item.old } else { 0 };
                        let new = if now { v } else { 0 };
                        let mut row = vec![
                            Int(step as i64 + 1),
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
                fields,
                &primary,
                &ids,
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
            &format!("Rejoin candidates_and_checks={work}"),
            seen,
            if self.trace {
                touches.iter().sum::<i64>() as usize
            } else if self.report {
                ids.len()
            } else {
                path.edits.len()
            },
            vec![
                Stats::scan(left, &left_scan),
                Stats::scan(right, &right_scan),
            ],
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
) -> Result<Path> {
    let done = |s: &[i128]| {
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
    let mut cells = 0usize;
    for (id, (item, choices)) in items.iter().zip(options).enumerate() {
        if choices.len() == 1 {
            continue;
        }
        cells = cells.saturating_add(choices.len().saturating_mul(need.len()));
        if cells > 4_000_000 {
            return Err("rejoin effect budget exceeded".into());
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
                for i in 0..rest.len() {
                    rest[i] -= diff[i];
                    if rest[i] > high[i] {
                        continue 'choice;
                    }
                    if rest[i] < low[i] {
                        if leader.is_none() {
                            continue 'choice;
                        }
                        rest[i] = low[i];
                    }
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
                if total[0] > total[1] && total[0] > total[2] {
                    lead = Some(lead.map_or(cost, |c| c.min(cost)))
                }
                let need = [total[0] + 1, total[1], total[2] - 1];
                exact
                    .entry(need)
                    .and_modify(|v: &mut (usize, i128)| *v = (*v).min(cost))
                    .or_insert(cost);
            }
            for (target, cost) in exact {
                assert_eq!(solve(&items, &options, &target, None).unwrap().cost(), cost)
            }
            assert_eq!(
                solve(&items, &options, &[0, 2, 3], Some(0))
                    .ok()
                    .map(|p| p.cost()),
                lead
            );
        }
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
