use super::*;

// A witness is a prefix of the leader's rows ordered by decreasing contribution.
// For any k, no other k rows remove more. Equality already ends a strict lead.
#[derive(Default)]
struct Witness {
    removed: i64,
    count: i64,
    keys: Vec<Vec<serde_json::Value>>,
}

impl Witness {
    fn accept(&mut self, row: Row, gap: i64) {
        if self.removed >= gap {
            return;
        }
        let Value::Int(n) = row[0] else {
            unreachable!()
        };
        self.removed += n;
        self.count += 1;
        if self.keys.len() < 20 {
            self.keys.push(
                row.into_iter()
                    .skip(1)
                    .map(|v| match v {
                        Value::Int(n) => n.into(),
                        Value::Text(s) => s.into(),
                        Value::Null => unreachable!(),
                    })
                    .collect(),
            );
        }
    }
}

pub(super) fn analyze(
    store: &Store,
    query: &Query,
    fields: &[Field],
    plan: &Plan,
    filter: Option<&Predicate>,
    mut sink: Option<&mut OutputSink<'_>>,
) -> Result<Stats> {
    let SetExpr::Select(s) = query.body.as_ref() else {
        unreachable!()
    };
    let [SelectItem::UnnamedExpr(Expr::Function(f))] = s.projection.as_slice() else {
        unreachable!()
    };
    let Plan::Scan { table, ranges, .. } = plan else {
        return Err("STABILITY requires one table".into());
    };
    let usage = "expected SELECT STABILITY(group_column, amount_column) FROM table [WHERE ...]";
    if s.distinct.is_some()
        || s.having.is_some()
        || query.order_by.is_some()
        || query.limit.is_some()
        || query.offset.is_some()
        || !matches!(&s.group_by,GroupByExpr::Expressions(g,m) if g.is_empty() && m.is_empty())
        || f.over.is_some()
        || f.filter.is_some()
        || f.null_treatment.is_some()
        || !f.within_group.is_empty()
        || !matches!(f.parameters, FunctionArguments::None)
    {
        return Err(usage.into());
    }
    let FunctionArguments::List(args) = &f.args else {
        return Err(usage.into());
    };
    if args.args.len() != 2 || !args.clauses.is_empty() || args.duplicate_treatment.is_some() {
        return Err(usage.into());
    }
    let column = |a: &FunctionArg| -> Result<usize> {
        if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a
            && let Scalar::Column(i) = bind(e, fields)?
        {
            return Ok(i);
        }
        Err(usage.into())
    };
    let group = column(&args.args[0])?;
    let amount = column(&args.args[1])?;
    if fields[amount].kind != Kind::Int {
        return Err("STABILITY requires an integer amount".into());
    }
    let primary = store
        .primary_columns(table)?
        .ok_or("STABILITY requires a primary key for reproducible witnesses")?;
    let mut totals = BTreeMap::<Value, i128>::new();
    let mut kept = 0;
    let scan = store.visit(table, ranges.clone(), None, &mut |row| {
        if let Some(p) = filter
            && !p.matches(&row)?
        {
            return Ok(());
        }
        let Value::Int(n) = row[amount] else {
            unreachable!()
        };
        if n < 0 {
            return Err("STABILITY requires nonnegative amounts".into());
        }
        *totals.entry(row[group].clone()).or_default() += i128::from(n);
        kept += 1;
        Ok(())
    })?;
    let mut children = vec![Stats::scan(table, &scan)];
    // BTreeMap order breaks equal totals deterministically.
    let mut best = None;
    let mut second = None;
    for (key, total) in totals {
        let total = i64::try_from(total).map_err(|_| "STABILITY SUM overflow")?;
        if best.as_ref().is_none_or(|(_, v)| total > *v) {
            second = best;
            best = Some((key, total));
        } else if second.as_ref().is_none_or(|(_, v)| total > *v) {
            second = Some((key, total));
        }
    }
    let mut spill = 0;
    let result = match (best, second) {
        (None, _) => None,
        (Some((leader, total)), None) => Some(vec![
            Value::Text("NO_RIVAL".into()),
            leader,
            Value::Int(total),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
        ]),
        (Some((leader, total)), Some((rival, next))) => {
            let gap = total - next;
            let mut witness = Witness::default();
            if gap > 0 {
                let max_rows = std::env::var("DATASYSTEM_SORT_MAX_ROWS")
                    .map_or(Ok(100_000), |s| s.parse::<usize>())?;
                if max_rows == 0 {
                    return Err("sort row limit must be positive".into());
                }
                let keys: Vec<_> = (0..=primary.len())
                    .map(|column| SortKey {
                        column,
                        ascending: column != 0,
                        nulls_first: false,
                    })
                    .collect();
                // Each candidate contributes at least one. A small gap bounds the heap
                // even when the leading group contains millions of rows.
                let limit = usize::try_from(gap).unwrap_or(usize::MAX);
                let mut sorted = TopN::new(&keys, limit, max_rows);
                let mut ordinal = 0;
                let scan = store.visit(table, ranges.clone(), None, &mut |row| {
                    if row[group] != leader || row[amount] == Value::Int(0) {
                        return Ok(());
                    }
                    if let Some(p) = filter
                        && !p.matches(&row)?
                    {
                        return Ok(());
                    }
                    let candidate = std::iter::once(row[amount].clone())
                        .chain(primary.iter().map(|&i| row[i].clone()))
                        .collect();
                    sorted.push(candidate, ordinal)?;
                    ordinal += 1;
                    Ok(())
                })?;
                children.push(Stats::scan(table, &scan));
                spill = sorted.finish(0, |row| {
                    witness.accept(row, gap);
                    Ok(())
                })?;
            }
            Some(vec![
                Value::Text(if gap == 0 { "TIED" } else { "LEADING" }.into()),
                leader,
                Value::Int(total),
                rival,
                Value::Int(next),
                Value::Int(gap),
                Value::Int(witness.count),
                Value::Int(witness.removed),
                Value::Text(serde_json::to_string(&witness.keys)?),
            ])
        }
    };
    if let Some(out) = &mut sink {
        let names = [
            "status",
            "leader",
            "total",
            "rival",
            "rival_total",
            "gap",
            "min_removals",
            "removed_sum",
            "first_20_keys",
        ]
        .map(String::from);
        out(QueryOutput::Headings(&names))?;
        if let Some(row) = &result {
            out(QueryOutput::Row(row))?;
        }
    }
    Ok(Stats::operator(
        &format!("Stability spill_bytes={spill}"),
        kept,
        usize::from(result.is_some()),
        children,
    ))
}
