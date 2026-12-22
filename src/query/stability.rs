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
    fn accept(&mut self, row: &[Value], gap: i64) {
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
                row.iter()
                    .skip(1)
                    .map(|v| match v {
                        Value::Int(n) => (*n).into(),
                        Value::Text(s) => s.clone().into(),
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
    source: analysis::Source,
    filter: Option<&Predicate>,
    mut sink: Option<&mut OutputSink<'_>>,
) -> Result<Stats> {
    let SetExpr::Select(s) = query.body.as_ref() else {
        unreachable!()
    };
    let [SelectItem::UnnamedExpr(Expr::Function(f))] = s.projection.as_slice() else {
        unreachable!()
    };
    let name = f.name.to_string().to_ascii_uppercase();
    let path = name == "STABILITY_PATH";
    let usage = "expected one standalone ranking function with group and amount columns, optionally filtered by WHERE";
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
    if args.args.len() < 2 || !args.clauses.is_empty() || args.duplicate_treatment.is_some() {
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
        return Err("ranking analysis requires an integer amount".into());
    }
    let group_limit = std::env::var("DATASYSTEM_GROUP_MAX_ACTIVE")
        .map_or(Ok(crate::platform::default_limit(100_000, 2048)), |n| {
            n.parse::<usize>()
        })?;
    let max_rows = std::env::var("DATASYSTEM_SORT_MAX_ROWS")
        .map_or(Ok(crate::platform::default_limit(100_000, 2048)), |s| {
            s.parse::<usize>()
        })?;
    if group_limit == 0 || max_rows == 0 {
        return Err("group and sort limits must be positive".into());
    }
    if let Some(request) = linked::Linked::bind(&name, &args.args[2..], group, amount, fields)? {
        return request.run(store, fields, source, filter, sink, group_limit);
    }
    if let Some(request) = solve::Request::bind(&name, &args.args[2..], group, amount, fields)? {
        return request.run(store, fields, source, filter, sink, (group_limit, max_rows));
    }
    let signed = name.ends_with("_NET") || name == "RANK_TARGETS";
    let scenario = scenario::Scenario::bind(
        name.trim_end_matches("_NET"),
        &args.args[2..],
        &fields[group].kind,
        fields,
    )?;
    let replacement = match &scenario {
        Some(scenario::Scenario::Reprice(e)) => Some(e),
        _ => None,
    };
    let mut totals = Groups::new(group_limit, 1 + usize::from(replacement.is_some()));
    let mut kept = 0;
    let table = source.inputs[0].0.clone();
    let indexed = source.indexed;
    if scenario.is_none() && !source.edges.is_empty() {
        return Err("withdrawal analysis requires a single table".into());
    }
    let scan = source.scan(store, fields, filter, None, &mut |row| {
        let Value::Int(n) = row[amount] else {
            unreachable!()
        };
        if !signed && n < 0 {
            return Err("ranking analysis requires nonnegative amounts".into());
        }
        let sums = &mut totals.entry(vec![row[group].clone()])?.sums;
        sums[0] += i128::from(n);
        if let Some(expr) = replacement {
            let Value::Int(new) = *expr.get(&row)? else {
                return Err("expected integer replacement".into());
            };
            if !signed && new < 0 {
                return Err("negative WHAT_IF_EACH replacement".into());
            }
            sums[1] += i128::from(new);
        }
        kept += 1;
        Ok(())
    })?;
    let mut children = vec![scan];
    if let Some(scenario) = scenario {
        return scenario.run(totals, sink, kept, children, max_rows, signed);
    }
    let table = table.as_str();
    let mut ranges = IndexRanges::new();
    if indexed && let Some(p) = filter {
        p.ranges(&mut ranges);
    }
    let primary = store
        .primary_columns(table)?
        .ok_or("STABILITY requires a primary key for reproducible witnesses")?;
    // Groups yields keys in ascending order, including after external merges.
    let mut best = None;
    let mut second = None;
    let (_, mut spill) = totals.finish(|mut group, state| {
        let key = group.pop().unwrap();
        let total = state.sums[0];
        let total = i64::try_from(total).map_err(|_| "STABILITY SUM overflow")?;
        if best.as_ref().is_none_or(|(_, v)| total > *v) {
            second = best.take();
            best = Some((key, total));
        } else if second.as_ref().is_none_or(|(_, v)| total > *v) {
            second = Some((key, total));
        }
        Ok(())
    })?;
    let mut steps = 0;
    if path && let Some(out) = &mut sink {
        let mut names = [
            "step",
            "leader",
            "amount",
            "removed_sum",
            "remaining",
            "gap_after",
        ]
        .map(String::from)
        .to_vec();
        names.extend(primary.iter().map(|&i| format!("key_{}", fields[i].name)));
        out(QueryOutput::Headings(&names))?;
    }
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
                spill += sorted.finish(0, |row| {
                    if witness.removed >= gap {
                        return Ok(());
                    }
                    witness.accept(&row, gap);
                    if path {
                        steps += 1;
                        if let Some(out) = &mut sink {
                            let mut detail = vec![
                                Value::Int(witness.count),
                                leader.clone(),
                                row[0].clone(),
                                Value::Int(witness.removed),
                                Value::Int(total - witness.removed),
                                Value::Int(gap - witness.removed),
                            ];
                            detail.extend(row.into_iter().skip(1));
                            out(QueryOutput::Row(&detail))?;
                        }
                    }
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
    if path {
        return Ok(Stats::operator(
            &format!("StabilityPath spill_bytes={spill}"),
            kept,
            steps,
            children,
        ));
    }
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
