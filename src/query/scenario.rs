use super::analysis::wide;
use super::*;

pub(super) enum Scenario {
    Targets(Option<i64>),
    Simulate(BTreeMap<Value, i64>),
    Reprice(Scalar),
}

fn argument(arg: &FunctionArg) -> Result<Value> {
    let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg else {
        return Err("expected a literal".into());
    };
    literal(e)
}

impl Scenario {
    pub(super) fn bind(
        name: &str,
        args: &[FunctionArg],
        kind: &Kind,
        fields: &[Field],
    ) -> Result<Option<Self>> {
        match name {
            "RANK_TARGETS" => {
                let cap = match args {
                    [] => None,
                    [a] => match argument(a)? {
                        Value::Int(n) if n > 0 => Some(n),
                        _ => return Err("expected a positive per-entry cap".into()),
                    },
                    _ => {
                        return Err(
                            "RANK_TARGETS expects an optional positive per-entry cap".into()
                        );
                    }
                };
                Ok(Some(Self::Targets(cap)))
            }
            "WHAT_IF_EACH" => {
                let [FunctionArg::Unnamed(FunctionArgExpr::Expr(e))] = args else {
                    return Err("WHAT_IF_EACH requires a replacement amount expression".into());
                };
                let expr = super::bind(e, fields)?;
                if expr.kind(fields) != &Kind::Int {
                    return Err("expected integer replacement amount".into());
                }
                Ok(Some(Self::Reprice(expr)))
            }
            "WHAT_IF" => {
                if args.is_empty() || !args.len().is_multiple_of(2) {
                    return Err("WHAT_IF expects group, delta pairs".into());
                }
                let mut changes = BTreeMap::new();
                for pair in args.chunks_exact(2) {
                    let key = argument(&pair[0])?;
                    if !matches!(
                        (&key, kind),
                        (Value::Int(_), Kind::Int) | (Value::Text(_), Kind::Text)
                    ) {
                        return Err("WHAT_IF group type mismatch".into());
                    }
                    let Value::Int(delta) = argument(&pair[1])? else {
                        return Err("WHAT_IF requires integer deltas".into());
                    };
                    if changes.insert(key, delta).is_some() {
                        return Err("duplicate WHAT_IF group".into());
                    }
                }
                Ok(Some(Self::Simulate(changes)))
            }
            _ if args.is_empty() => Ok(None),
            _ => Err("expected only group and amount columns".into()),
        }
    }

    pub(super) fn run(
        mut self,
        groups: Groups,
        mut sink: Option<&mut OutputSink<'_>>,
        kept: usize,
        children: Vec<Stats>,
        max_rows: usize,
        signed: bool,
    ) -> Result<Stats> {
        use Value::Int;
        let keys = [
            SortKey {
                column: 0,
                ascending: false,
                nulls_first: false,
            },
            SortKey {
                column: 1,
                ascending: true,
                nulls_first: false,
            },
        ];
        let mut baseline = TopN::new(&keys, usize::MAX, max_rows);
        let mut ordinal = 0;
        let mut highest = i64::MIN;
        let mut leaders = 0usize;
        let (count, mut spill) = groups.finish(|mut key, state| {
            let group = key.pop().unwrap();
            let total = i64::try_from(state.sums[0]).map_err(|_| "group SUM overflow")?;
            let after = match &mut self {
                Self::Targets(_) => total,
                Self::Reprice(_) => {
                    i64::try_from(state.sums[1]).map_err(|_| "WHAT_IF_EACH SUM overflow")?
                }
                Self::Simulate(changes) => total
                    .checked_add(changes.remove(&group).unwrap_or(0))
                    .ok_or("WHAT_IF total overflow")?,
            };
            if !signed && after < 0 {
                return Err("negative simulation total: use WHAT_IF_NET".into());
            }
            let delta = i128::from(after) - i128::from(total);
            if after > highest {
                highest = after;
                leaders = 0;
            }
            if after == highest {
                leaders += 1;
            }
            baseline.push(vec![Int(total), group, wide(delta), Int(after)], ordinal)?;
            ordinal += 1;
            Ok(())
        })?;
        if let Self::Simulate(changes) = &self
            && !changes.is_empty()
        {
            return Err("WHAT_IF group absent from filtered input".into());
        }

        // A total of i64::MAX cannot be overtaken in the storage domain.
        let need = |total: i64| -> Option<i128> {
            if highest == total && leaders == 1 {
                Some(0)
            } else {
                highest
                    .checked_add(1)
                    .map(|v| i128::from(v) - i128::from(total))
            }
        };
        let mut rank = Ranking::default();
        let name = match self {
            Self::Targets(cap) => {
                if let Some(out) = &mut sink {
                    out(QueryOutput::Headings(
                        &[
                            "group_key",
                            "total",
                            "rank",
                            "to_match",
                            "to_lead",
                            "min_additions",
                        ]
                        .map(String::from),
                    ))?;
                }
                spill += baseline.finish(0, |row| {
                    let Int(total) = row[0] else { unreachable!() };
                    let lead = need(total);
                    let additions = cap.zip(lead).map(|(cap, n)| {
                        let cap = i128::from(cap);
                        n / cap + i128::from(n % cap != 0)
                    });
                    let pos = rank.next(total);
                    if let Some(out) = &mut sink {
                        out(QueryOutput::Row(&[
                            row[1].clone(),
                            Int(total),
                            Int(pos),
                            wide(i128::from(highest) - i128::from(total)),
                            lead.map_or(Value::Null, wide),
                            additions.map_or(Value::Null, wide),
                        ]))?;
                    }
                    Ok(())
                })?;
                "RankTargets"
            }
            Self::Simulate(_) | Self::Reprice(_) => {
                // Sort a second time to track rank movement without retaining a rank map.
                let mut projected = TopN::new(&keys, usize::MAX, max_rows);
                let mut index = 0;
                spill += baseline.finish(0, |mut row| {
                    let Int(total) = row[0] else { unreachable!() };
                    row.swap(0, 3);
                    row.push(Int(rank.next(total)));
                    projected.push(row, index)?;
                    index += 1;
                    Ok(())
                })?;
                if let Some(out) = &mut sink {
                    out(QueryOutput::Headings(
                        &[
                            "group_key",
                            "old_total",
                            "old_rank",
                            "delta",
                            "new_total",
                            "new_rank",
                            "to_lead",
                        ]
                        .map(String::from),
                    ))?;
                }
                let mut new_rank = Ranking::default();
                spill += projected.finish(0, |row| {
                    let Int(total) = row[0] else { unreachable!() };
                    let pos = new_rank.next(total);
                    if let Some(out) = &mut sink {
                        out(QueryOutput::Row(&[
                            row[1].clone(),
                            row[3].clone(),
                            row[4].clone(),
                            row[2].clone(),
                            Int(total),
                            Int(pos),
                            need(total).map_or(Value::Null, wide),
                        ]))?;
                    }
                    Ok(())
                })?;
                "WhatIf"
            }
        };
        Ok(Stats::operator(
            &format!("{name} spill_bytes={spill}"),
            kept,
            count,
            children,
        ))
    }
}

#[derive(Default)]
struct Ranking {
    previous: Option<i64>,
    seen: i64,
    rank: i64,
}
impl Ranking {
    fn next(&mut self, total: i64) -> i64 {
        self.seen += 1;
        if self.previous != Some(total) {
            self.rank = self.seen;
            self.previous = Some(total);
        }
        self.rank
    }
}
