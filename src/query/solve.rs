use super::analysis::{Source, wide};
use super::*;
use Value::Int;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, Write};

enum Goal {
    Trace,
    Total(i64),
    Lead,
    Range,
}
pub(super) enum Bounds {
    Trace,
    Cap(Scalar),
    Interval(Scalar, Scalar),
}
pub(super) fn expression(a: &FunctionArg) -> Result<&Expr> {
    let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a else {
        return Err("expected positional argument".into());
    };
    Ok(e)
}
pub(super) fn scalar(a: &FunctionArg, fields: &[Field]) -> Result<Scalar> {
    let e = bind(expression(a)?, fields)?;
    if e.kind(fields) != &Kind::Int {
        return Err("expected integer bound".into());
    }
    Ok(e)
}
pub(super) fn integer(v: &Value) -> Result<i64> {
    if let Int(n) = v {
        Ok(*n)
    } else {
        Err("expected integer".into())
    }
}
impl Bounds {
    pub(super) fn limits(&self, row: &Row, n: i64) -> Result<(i64, i64)> {
        let (lo, hi) = match self {
            Self::Trace => (n, n),
            Self::Cap(expr) => {
                let cap = integer(expr.get(row)?.as_ref())?;
                if cap < 0 || n < 0 {
                    return Err(
                        "use explicit lower and upper bounds for signed contributions".into(),
                    );
                }
                (n.saturating_sub(cap).max(0), n.saturating_add(cap))
            }
            Self::Interval(low, high) => (
                integer(low.get(row)?.as_ref())?,
                integer(high.get(row)?.as_ref())?,
            ),
        };
        if lo > n || hi < n {
            return Err("each original amount must lie within its bounds".into());
        }
        Ok((lo, hi))
    }
}

// Keep just the editable values, limits and keys. Replay them once the
// direction is known without repeating a join or rereading the source table.
#[derive(Default)]
struct Candidates {
    memory: Vec<Row>,
    int_width: Option<usize>,
    rows: usize,
    file: Option<BufWriter<std::fs::File>>,
}
impl Candidates {
    fn push(&mut self, row: Row, limit: usize) -> Result<()> {
        if self.rows == 0 && row.iter().all(|v| matches!(v, Int(_))) {
            self.int_width = Some(row.len())
        }
        self.rows += 1;
        if self.file.is_none() && self.memory.len() == limit {
            let mut writer = BufWriter::new(tempfile::tempfile()?);
            for item in std::mem::take(&mut self.memory) {
                Self::write(&mut writer, item, self.int_width)?;
            }
            self.file = Some(writer);
        }
        if let Some(file) = &mut self.file {
            Self::write(file, row, self.int_width)?
        } else {
            self.memory.push(row)
        }
        Ok(())
    }
    fn write(file: &mut impl Write, row: Row, width: Option<usize>) -> Result<()> {
        // A fixed-width row has only integer primary keys. Mixed/text keys
        // retain their type tags and escaping via the existing JSON codec.
        if let Some(width) = width {
            debug_assert_eq!(row.len(), width);
            for v in row {
                file.write_all(&integer(&v)?.to_le_bytes())?;
            }
            return Ok(());
        }
        serde_json::to_writer(&mut *file, &row)?;
        file.write_all(b"\n")?;
        Ok(())
    }
    fn replay(self, mut accept: impl FnMut(Row) -> Result<()>) -> Result<u64> {
        if let Some(mut writer) = self.file {
            writer.flush()?;
            let mut file = writer.into_inner().map_err(|e| e.into_error())?;
            let bytes = file.metadata()?.len();
            file.rewind()?;
            let mut reader = BufReader::new(file);
            if let Some(width) = self.int_width {
                for _ in 0..self.rows {
                    let mut row = Vec::with_capacity(width);
                    for _ in 0..width {
                        let mut buf = [0; 8];
                        reader.read_exact(&mut buf)?;
                        row.push(Int(i64::from_le_bytes(buf)));
                    }
                    accept(row)?;
                }
            } else {
                for line in reader.lines() {
                    accept(serde_json::from_str(&line?)?)?;
                }
            }
            Ok(bytes)
        } else {
            for row in self.memory {
                accept(row)?
            }
            Ok(0)
        }
    }
}
pub(super) struct Request {
    group: usize,
    amount: usize,
    selected: Value,
    goal: Goal,
    bounds: Bounds,
    once: bool,
}
impl Request {
    pub(super) fn bind(
        name: &str,
        args: &[FunctionArg],
        group: usize,
        amount: usize,
        fields: &[Field],
    ) -> Result<Option<Self>> {
        let once = name.ends_with("_ONCE");
        let name = name.strip_suffix("_ONCE").unwrap_or(name);
        let (key, goal, limits) = match (name, args) {
            ("TRACE_SUM", [key]) => (key, Goal::Trace, &args[1..]),
            ("SOLVE_SUM", [key, total, rest @ ..]) => (
                key,
                Goal::Total(integer(&literal(expression(total)?)?)?),
                rest,
            ),
            ("SUM_BOUNDS", [key, rest @ ..]) => (key, Goal::Range, rest),
            ("SOLVE_LEAD", [key, rest @ ..]) => (key, Goal::Lead, rest),
            ("TRACE_SUM" | "SOLVE_SUM" | "SOLVE_LEAD" | "SUM_BOUNDS", _) => {
                return Err("invalid sum analysis arguments".into());
            }
            _ => return Ok(None),
        };
        let bounds = match limits {
            [] if matches!(goal, Goal::Trace) => Bounds::Trace,
            [cap] => {
                let expr = scalar(cap, fields)?;
                if matches!(expr,Scalar::Literal(Int(n)) if n<=0) {
                    return Err("constant cap must be positive".into());
                }
                Bounds::Cap(expr)
            }
            [low, high] => Bounds::Interval(scalar(low, fields)?, scalar(high, fields)?),
            _ => return Err("expected adjustment cap or lower and upper bounds".into()),
        };
        let selected = literal(expression(key)?)?;
        if !matches!(
            (&selected, &fields[group].kind),
            (Int(_), Kind::Int) | (Value::Text(_), Kind::Text)
        ) {
            return Err("group key type mismatch".into());
        }
        Ok(Some(Self {
            group,
            amount,
            selected,
            goal,
            bounds,
            once,
        }))
    }
    pub(super) fn run(
        self,
        store: &Store,
        fields: &[Field],
        source: Source,
        filter: Option<&Predicate>,
        mut sink: Option<&mut OutputSink<'_>>,
        limits: (usize, usize),
    ) -> Result<Stats> {
        let (group_limit, sort_limit) = limits;
        let trace = matches!(self.goal, Goal::Trace);
        let lead = matches!(self.goal, Goal::Lead);
        let joined = !source.edges.is_empty();
        let primary = source.keys(store, self.amount, trace, self.once)?;
        if !trace && (self.amount == self.group || primary.contains(&self.amount)) {
            return Err("cannot adjust the group or primary key".into());
        }
        let keys: Vec<_> = (0..=primary.len())
            .map(|column| SortKey {
                column,
                ascending: column != 0,
                nulls_first: false,
            })
            .collect();
        let mut trace_rows = TopN::new(&keys, usize::MAX, sort_limit);
        let mut candidates = Candidates::default();
        let mut rivals = Groups::new(group_limit, 1);
        let (mut sum, mut lower, mut upper) = (0i128, 0i128, 0i128);
        let mut count = 0;
        let (mut can_raise, mut can_lower) = (0usize, 0usize);
        let mut locked = 0usize;
        let mut seen = 0;
        let selected = (!lead).then_some((self.group, &self.selected));
        let mut absorb = |key: Row, n: i64, lo: i64, hi: i64, matches: i64| -> Result<()> {
            sum += i128::from(n);
            lower += i128::from(lo);
            upper += i128::from(hi);
            can_raise += usize::from(n < hi);
            can_lower += usize::from(n > lo);
            count += 1;
            locked += usize::from(lo == hi);
            if matches!(self.goal, Goal::Range) || (!trace && lo == hi) {
                return Ok(());
            }
            let mut item = vec![Int(n)];
            item.extend(key);
            if trace {
                if self.once {
                    item.push(Int(matches));
                }
                trace_rows.push(item, count - 1)?
            } else {
                item.extend([Int(lo), Int(hi)]);
                candidates.push(item, sort_limit)?;
            }
            Ok(())
        };
        let mut unique = Groups::new(group_limit, 0);
        let scan = source.scan(store, fields, filter, selected, &mut |row| {
            seen += 1;
            let n = integer(&row[self.amount])?;
            if row[self.group] != self.selected {
                rivals.entry(vec![row[self.group].clone()])?.sums[0] += i128::from(n);
                return Ok(());
            }
            let (lo, hi) = self.bounds.limits(&row, n)?;
            let key = primary.iter().map(|&i| row[i].clone()).collect::<Row>();
            if !self.once {
                return absorb(key, n, lo, hi, 1);
            }
            // All matches refer to the same editable row. Every applicable
            // bound must hold, including when a group spans temporary runs.
            let state = unique.entry(key)?;
            state.count = state.count.checked_add(1).ok_or("match count overflow")?;
            state.extreme(0, Int(n), true);
            state.extreme(1, Int(lo), true);
            state.extreme(2, Int(hi), false);
            Ok(())
        })?;
        let (distinct, bytes) = unique.finish(|key, state| {
            let val = |i: usize| integer(&state.extrema[i].as_ref().unwrap().0);
            absorb(key, val(0)?, val(1)?, val(2)?, state.count)
        })?;
        let scan = if self.once {
            Stats::operator(
                &format!("DistinctSource spill_bytes={bytes}"),
                seen,
                distinct,
                vec![scan],
            )
        } else {
            scan
        };

        if count == 0 {
            return Err("group absent from filtered input".into());
        }
        let total = i64::try_from(sum).map_err(|_| "SUM overflow")?;
        let mut highest = None;
        let (_, mut spill) = rivals.finish(|_, s| {
            let n = i64::try_from(s.sums[0]).map_err(|_| "rival SUM overflow")?;
            highest = Some(highest.map_or(n, |v: i64| v.max(n)));
            Ok(())
        })?;
        let target = match self.goal {
            Goal::Range => {
                if let Some(out) = &mut sink {
                    let names = [
                        "group_key",
                        "total",
                        "min_total",
                        "max_total",
                        "row_count",
                        "locked",
                        "can_raise",
                        "can_lower",
                    ]
                    .map(String::from);
                    out(QueryOutput::Headings(&names))?;
                    out(QueryOutput::Row(&[
                        self.selected,
                        Int(total),
                        wide(lower.max(i128::from(i64::MIN))),
                        wide(upper.min(i128::from(i64::MAX))),
                        Int(count.try_into()?),
                        Int(locked.try_into()?),
                        Int(can_raise.try_into()?),
                        Int(can_lower.try_into()?),
                    ]))?;
                }
                return Ok(Stats::operator("SumBounds", seen, 1, vec![scan]));
            }
            Goal::Trace => total,
            Goal::Total(t) => t,
            Goal::Lead => match highest {
                Some(n) => total.max(n.checked_add(1).ok_or("unreachable lead: INT limit")?),
                None => total,
            },
        };
        let goal = i128::from(target);
        if !(lower..=upper).contains(&goal) {
            return Err(format!(
                "target {target} unreachable within row bounds [{lower}, {upper}]"
            )
            .into());
        }
        let diff = goal - sum;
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
        names.extend(primary.iter().map(|&i| {
            if joined {
                format!("key_{}_{}", fields[i].relation, fields[i].name)
            } else {
                format!("key_{}", fields[i].name)
            }
        }));
        if diff == 0
            && let Some(writer) = &mut candidates.file
        {
            writer.flush()?;
            spill += writer.get_ref().metadata()?.len();
        }
        if self.once && trace {
            names.push("matches".into());
        }
        let mut steps = 0i64;
        if let Some(out) = &mut sink {
            out(QueryOutput::Headings(&names))?;
        }
        if trace || diff != 0 {
            let sort = if trace {
                trace_rows
            } else {
                // The largest k capacities have at least the overall average.
                // For feasible targets, ceil(|gap| * n / total_capacity) candidates
                // suffice. A 64-bit gap times a row count fits in u128.
                let (available, n) = if diff > 0 {
                    (upper.abs_diff(sum), can_raise)
                } else {
                    (sum.abs_diff(lower), can_lower)
                };
                let required =
                    usize::try_from((diff.unsigned_abs() * n as u128).div_ceil(available))?;
                let mut sorted = TopN::new(&keys, required, sort_limit);
                let mut ordinal = 0;
                spill += candidates.replay(|mut item| {
                    let hi = integer(&item.pop().unwrap())?;
                    let lo = integer(&item.pop().unwrap())?;
                    let old = integer(&item[0])?;
                    let capacity = if diff > 0 {
                        i128::from(hi) - i128::from(old)
                    } else {
                        i128::from(old) - i128::from(lo)
                    };
                    if capacity > 0 {
                        // Bias a full unsigned 64-bit range into signed sort order.
                        item[0] = Int((capacity + i128::from(i64::MIN)) as i64);
                        item.push(Int(old));
                        sorted.push(item, ordinal)?;
                        ordinal += 1;
                    }
                    Ok(())
                })?;
                sorted
            };
            let mut running = if trace { 0 } else { sum };
            spill += sort.finish(0, |mut row| {
                if !trace && running == goal {
                    return Ok(());
                }
                steps += 1;
                let mut result = if trace {
                    let old = integer(&row[0])?;
                    running += i128::from(old);
                    vec![
                        Int(steps),
                        self.selected.clone(),
                        Int(old),
                        wide(running),
                        Int(total),
                        wide(sum - i128::from(old)),
                    ]
                } else {
                    let old = integer(&row.pop().unwrap())?;
                    let capacity = i128::from(integer(&row[0])?) - i128::from(i64::MIN);
                    let delta = (goal - running).clamp(-capacity, capacity);
                    running += delta;
                    let new = i64::try_from(i128::from(old) + delta)?;
                    vec![
                        Int(steps),
                        self.selected.clone(),
                        Int(old),
                        wide(delta),
                        Int(new),
                        wide(running),
                        Int(target),
                    ]
                };
                if let Some(out) = &mut sink {
                    result.extend(row.into_iter().skip(1));
                    out(QueryOutput::Row(&result))?;
                }
                Ok(())
            })?;
            if running != goal {
                return Err("inconsistent adjustment total".into());
            }
        }
        let op = match self.goal {
            Goal::Range => unreachable!(),
            Goal::Trace => "TraceSum",
            Goal::Lead => "SolveLead",
            Goal::Total(_) => "SolveSum",
        };
        Ok(Stats::operator(
            &format!("{op} spill_bytes={spill}"),
            seen,
            steps as usize,
            vec![scan],
        ))
    }
}
