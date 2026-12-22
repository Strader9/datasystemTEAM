use super::*;
mod dynamic;

struct Contribution<'a> {
    table: &'a str,
    column: usize,
    key: Vec<usize>,
    bounds: &'a Bounds,
}

impl Linked {
    pub(super) fn joint(
        self,
        store: &Store,
        fields: &[Field],
        source: Source,
        filter: Option<&Predicate>,
        sink: Option<&mut OutputSink<'_>>,
        limit: usize,
    ) -> Result<Stats> {
        let multi = !self.extras.is_empty();
        let mut sources = vec![];
        let mut physical = BTreeMap::new();
        let mut width = 0;
        let mut keys = vec![];
        for (column, bounds) in std::iter::once((self.amount, &self.bounds))
            .chain(self.extras.iter().map(|(i, b)| (*i, b)))
        {
            let owner = source.inputs.partition_point(|(_, end)| *end <= column);
            let (table, end) = &source.inputs[owner];
            let start = if owner == 0 {
                0
            } else {
                source.inputs[owner - 1].1
            };
            let cols = start..*end;
            let Bounds::Interval(lo, hi) = bounds else {
                unreachable!()
            };
            if !local(lo, &cols) || !local(hi, &cols) {
                return Err("each bound must use its own source".into());
            }
            let mut key = store
                .primary_columns(table)?
                .ok_or("joint source requires primary key")?;
            if key.contains(&(column - start)) {
                return Err("cannot edit primary key".into());
            }
            physical
                .entry(table.clone())
                .or_insert_with(BTreeSet::new)
                .insert(column - start);
            width = width.max(key.len());
            for i in &mut key {
                *i += start
            }
            if !multi {
                keys = key
                    .iter()
                    .map(|&i| format!("key_{}", fields[i].name))
                    .collect();
            }
            sources.push(Contribution {
                table: table.as_str(),
                column,
                key,
                bounds,
            });
        }
        if multi {
            keys.push("source_table".to_owned());
            keys.extend((1..=width).map(|i| format!("key_{i}")));
        }
        let columns = physical.values().any(|set| set.len() > 1);
        if columns {
            keys.push("source_column".into())
        }
        let mut changing = BTreeSet::new();
        // An edit is visible through every alias, including read-only aliases.
        let mut start = 0;
        let mut ids = BTreeMap::new();
        let mut scans = vec![];
        store.require_table_validation();
        for (table, end) in &source.inputs {
            for offset in physical.get(table).into_iter().flatten() {
                let col = start + offset;
                if col == self.group {
                    return Err("cannot edit group column".into());
                }
                if filter.is_some_and(|p| chain::depends(p, col))
                    || source
                        .join_tests
                        .iter()
                        .any(|(p, _, _)| chain::depends(p, col))
                {
                    changing.insert((table.clone(), *offset));
                }
            }
            if (start..*end).contains(&self.group) {
                let scan = store.visit(table, IndexRanges::new(), None, &mut |r| {
                    let n = ids.len();
                    ids.entry(r[self.group - start].clone()).or_insert(n);
                    Ok(())
                })?;
                scans.push(Stats::scan(table, &scan));
            }
            start = *end;
        }
        if !changing.is_empty() {
            return dynamic::run(
                &self, store, fields, &source, filter, sink, &sources, keys, width, columns,
                &changing, ids, scans,
            );
        }
        let mut groups = Groups::new(limit, 0);
        let mut seen = 0;
        let scan = crate::query::predicate_join::run(
            store,
            source.inputs.clone(),
            source.join_tests,
            &mut |row| {
                if matches!(row[self.group], Value::Null) {
                    return Ok(());
                }
                if let Some(p) = filter
                    && !p.matches(&row)?
                {
                    return Ok(());
                }
                seen += 1;
                for src in &sources {
                    if matches!(row[src.column], Value::Null) {
                        continue;
                    }
                    let old = integer(&row[src.column])?;
                    let (lo, hi) = src.bounds.limits(&row, old)?;
                    let mut k = vec![];
                    if multi {
                        k.push(Value::Text(src.table.to_owned()))
                    }
                    k.extend(src.key.iter().map(|&i| row[i].clone()));
                    if multi {
                        k.resize(width + 1, Value::Null)
                    }
                    if columns {
                        k.push(Value::Text(fields[src.column].name.clone()));
                    }
                    k.push(row[self.group].clone());
                    let state = groups.entry(k)?;
                    state.extreme(0, Int(old), true);
                    state.extreme(1, Int(lo), true);
                    state.extreme(2, Int(hi), false);
                }
                Ok(())
            },
        )?;
        scans.push(scan);
        let mut items = Vec::<Item>::new();
        let mut totals = vec![0i128; ids.len()];
        let (pairs, bytes) = groups.finish(|mut key, state| {
            let g = ids[&key.pop().unwrap()];
            let get = |i: usize| integer(&state.extrema[i].as_ref().unwrap().0);
            let (old, lo, hi) = (get(0)?, get(1)?, get(2)?);
            totals[g] += i128::from(old);
            if let Some(item) = items.last_mut()
                && item.key == key
            {
                item.groups.push(g);
                item.lo = item.lo.max(lo);
                item.hi = item.hi.min(hi);
            } else {
                items.push(Item {
                    key,
                    old,
                    lo,
                    hi,
                    groups: vec![g],
                })
            }
            Ok(())
        })?;
        let mut options = vec![];
        for r in &mut items {
            r.groups.sort_unstable();
            options.push(Choices::from([(r.old, r.groups.clone())]));
        }
        self.finish(
            sink,
            keys,
            &ids,
            totals,
            items,
            options,
            true,
            None,
            scans,
            seen,
            format!("JointSolve pairs={pairs} spill_bytes={bytes}"),
        )
    }
}
