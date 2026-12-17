use super::*;
use Value::Int;

enum Goal {
    Trace,
    Total(i64),
    Lead,
}
pub(super) struct Request {
    group: usize,
    amount: usize,
    selected: Value,
    goal: Goal,
    cap: i64,
    indexed: bool,
}
fn arg(a: &FunctionArg) -> Result<Value> {
    let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a else {
        return Err("expected literal".into());
    };
    literal(e)
}
fn nonnegative(a: &FunctionArg) -> Result<i64> {
    match arg(a)? {
        Int(v) if v >= 0 => Ok(v),
        _ => Err("expected nonnegative integer".into()),
    }
}
impl Request {
    pub(super) fn bind(
        name: &str,
        args: &[FunctionArg],
        group: usize,
        amount: usize,
        fields: &[Field],
        indexed: bool,
    ) -> Result<Option<Self>> {
        let (key, goal, cap) = match (name, args) {
            ("TRACE_SUM", [key]) => (key, Goal::Trace, 1),
            ("SOLVE_SUM", [key, total, cap]) => {
                (key, Goal::Total(nonnegative(total)?), nonnegative(cap)?)
            }
            ("SOLVE_LEAD", [key, cap]) => (key, Goal::Lead, nonnegative(cap)?),
            ("TRACE_SUM" | "SOLVE_SUM" | "SOLVE_LEAD", _) => {
                return Err("invalid arguments for sum analysis".into());
            }
            _ => return Ok(None),
        };
        let selected = arg(key)?;
        if !matches!(
            (&selected, &fields[group].kind),
            (Int(_), Kind::Int) | (Value::Text(_), Kind::Text)
        ) {
            return Err("group key type mismatch".into());
        }
        if cap == 0 {
            return Err("per-row adjustment limit must be positive".into());
        }
        Ok(Some(Self {
            group,
            amount,
            selected,
            goal,
            cap,
            indexed,
        }))
    }

    pub(super) fn run(
        self,
        store: &Store,
        fields: &[Field],
        plan: &Plan,
        filter: Option<&Predicate>,
        mut sink: Option<&mut OutputSink<'_>>,
        limits: (usize, usize),
    ) -> Result<Stats> {
        let Plan::Scan { table, ranges, .. } = plan else {
            return Err("expected one table".into());
        };
        let primary = store
            .primary_columns(table)?
            .ok_or("sum analysis requires a primary key")?;
        let trace = matches!(self.goal, Goal::Trace);
        let lead = matches!(self.goal, Goal::Lead);
        if !trace && (self.amount == self.group || primary.contains(&self.amount)) {
            return Err("cannot adjust the group or primary key".into());
        }
        let (group_limit, sort_limit) = limits;
        let mut rivals = Groups::new(group_limit, 1);
        let mut total = 0i64;
        let mut reducible = 0i64;
        let mut count = 0usize;
        let mut seen = 0;
        let mut children = Vec::new();
        let matches = |row: &Row| -> Result<bool> {
            match filter {
                Some(p) => p.matches(row),
                None => Ok(true),
            }
        };
        // Only SOLVE_LEAD needs to see the other groups. Respect --no-index.
        let mut selected_ranges = ranges.clone();
        if self.indexed
            && let Int(key) = self.selected
        {
            intersect_ranges(&mut selected_ranges, self.group, vec![(key, key)]);
        }
        let keys: Vec<_> = (0..=primary.len())
            .map(|column| SortKey {
                column,
                ascending: column != 0,
                nulls_first: false,
            })
            .collect();
        let candidate = |row: &Row| {
            std::iter::once(row[self.amount].clone())
                .chain(primary.iter().map(|&i| row[i].clone()))
                .collect::<Row>()
        };
        let mut trace_rows = TopN::new(&keys, usize::MAX, sort_limit);
        let initial = if lead {
            ranges.clone()
        } else {
            selected_ranges.clone()
        };
        let scan = store.visit(table, initial, None, &mut |row| {
            if !lead && row[self.group] != self.selected {
                return Ok(());
            }
            if !matches(&row)? {
                return Ok(());
            }
            seen += 1;
            let Int(n) = row[self.amount] else {
                unreachable!()
            };
            if row[self.group] == self.selected {
                if n < 0 {
                    return Err("negative contribution".into());
                }
                total = total.checked_add(n).ok_or("SUM overflow")?;
                reducible += n.min(self.cap);
                if trace {
                    trace_rows.push(candidate(&row), count)?;
                }
                count += 1;
            } else if lead {
                if n < 0 {
                    return Err("negative rival contribution".into());
                }
                rivals.entry(vec![row[self.group].clone()])?.sums[0] += i128::from(n);
            }
            Ok(())
        })?;
        children.push(Stats::scan(table, &scan));
        if count == 0 {
            return Err("group absent from filtered input".into());
        }
        let mut highest = None;
        let (_, mut spill) = rivals.finish(|_, s| {
            let amount = i64::try_from(s.sums[0]).map_err(|_| "rival SUM overflow")?;
            highest = Some(highest.map_or(amount, |v: i64| v.max(amount)));
            Ok(())
        })?;
        let target = match self.goal {
            Goal::Trace => total,
            Goal::Total(t) => t,
            Goal::Lead => match highest {
                Some(n) => total.max(n.checked_add(1).ok_or("unreachable lead: INT limit")?),
                None => total,
            },
        };
        let diff = target - total;
        if -diff > reducible || i128::from(diff) > count as i128 * i128::from(self.cap) {
            return Err("target unreachable within per-row adjustment limit".into());
        }
        let mut names = if trace {
            vec![
                "position",
                "group_key",
                "amount",
                "running_sum",
                "total",
                "without_row",
            ]
        } else {
            vec![
                "step",
                "group_key",
                "old_amount",
                "delta",
                "new_amount",
                "running_total",
                "target",
            ]
        }
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        names.extend(primary.iter().map(|&i| format!("key_{}", fields[i].name)));
        if let Some(out) = &mut sink {
            out(QueryOutput::Headings(&names))?;
        }
        let mut steps = 0i64;
        if trace || diff != 0 {
            // Reductions use the largest capacities first. For increases every
            // row can supply the cap up to the remaining target, so use key order.
            let sort = if trace {
                trace_rows
            } else {
                let required = if diff > 0 {
                    usize::try_from((diff - 1) / self.cap + 1)?
                } else {
                    usize::try_from(-diff).unwrap_or(usize::MAX).min(count)
                };
                let mut sorted = TopN::new(&keys[usize::from(diff > 0)..], required, sort_limit);
                let mut ordinal = 0;
                let scan = store.visit(table, selected_ranges, None, &mut |row| {
                    if row[self.group] != self.selected || !matches(&row)? {
                        return Ok(());
                    }
                    sorted.push(candidate(&row), ordinal)?;
                    ordinal += 1;
                    Ok(())
                })?;
                children.push(Stats::scan(table, &scan));
                sorted
            };
            let mut running = if trace { 0 } else { total };
            spill += sort.finish(0, |row| {
                if !trace && running == target {
                    return Ok(());
                }
                let Int(old) = row[0] else { unreachable!() };
                steps += 1;
                let mut result = if trace {
                    running += old;
                    vec![
                        Int(steps),
                        self.selected.clone(),
                        Int(old),
                        Int(running),
                        Int(total),
                        Int(total - old),
                    ]
                } else {
                    let delta = (target - running).clamp(-self.cap.min(old), self.cap);
                    running += delta;
                    vec![
                        Int(steps),
                        self.selected.clone(),
                        Int(old),
                        Int(delta),
                        Int(old + delta),
                        Int(running),
                        Int(target),
                    ]
                };
                if let Some(out) = &mut sink {
                    result.extend(row.into_iter().skip(1));
                    out(QueryOutput::Row(&result))?;
                }
                Ok(())
            })?;
            if running != target {
                return Err("inconsistent adjustment total".into());
            }
        }
        let op = match self.goal {
            Goal::Trace => "TraceSum",
            Goal::Lead => "SolveLead",
            Goal::Total(_) => "SolveSum",
        };
        Ok(Stats::operator(
            &format!("{op} spill_bytes={spill}"),
            seen,
            steps as usize,
            children,
        ))
    }
}
