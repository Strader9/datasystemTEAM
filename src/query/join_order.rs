//! Left-deep plans over a connected tree of equijoins. Binding uses SQL
//! column numbers; only the physical join operators see the permutation.
use super::*;

struct Relation {
    name: String,
    start: usize,
    end: usize,
    rows: f64,
    samples: BTreeMap<usize, Vec<i64>>,
    ranges: IndexRanges,
}

struct Edge {
    a: usize,
    b: usize,
    ca: usize,
    cb: usize,
    fraction: f64,
}

impl Edge {
    fn attach(&self, used: &[usize]) -> Option<(usize, usize, usize)> {
        match (used.contains(&self.a), used.contains(&self.b)) {
            (true, false) => Some((self.b, self.ca, self.cb)),
            (false, true) => Some((self.a, self.cb, self.ca)),
            _ => None,
        }
    }
}

fn selectivity(a: &Relation, ca: usize, b: &Relation, cb: usize) -> f64 {
    let fallback = 1.0 / a.rows.max(b.rows).max(1.0);
    let (Some(x), Some(y)) = (
        a.samples.get(&(ca - a.start)),
        b.samples.get(&(cb - b.start)),
    ) else {
        return fallback;
    };
    if x.is_empty() || y.is_empty() {
        return fallback;
    }
    // Count all pairs including duplicate keys in the sorted samples.
    let pairs: usize = x
        .iter()
        .map(|n| y.partition_point(|v| v <= n) - y.partition_point(|v| v < n))
        .sum();
    let estimate = pairs as f64 / (x.len() * y.len()) as f64;
    if (x.len() as f64) < a.rows || (y.len() as f64) < b.rows {
        estimate.max(fallback)
    } else {
        estimate
    }
}

#[derive(Clone)]
struct Choice {
    order: Vec<usize>,
    rows: f64,
    cost: f64,
}

impl Choice {
    fn seed(i: usize, tables: &[Relation]) -> Self {
        Self {
            order: vec![i],
            rows: tables[i].rows,
            cost: tables[i].rows,
        }
    }

    fn extend(&self, edge: &Edge, tables: &[Relation]) -> Option<Self> {
        let (next, _, _) = edge.attach(&self.order)?;
        let right = tables[next].rows;
        let rows = (self.rows * right * edge.fraction).min(1e100);
        let mut order = self.order.clone();
        order.push(next);
        // Every right input is hashed. Charge for build, probe and materialized pairs.
        Some(Self {
            order,
            rows,
            cost: self.cost + 2.0 * right + self.rows + rows,
        })
    }
}

fn choose(tables: &[Relation], edges: &[Edge]) -> Result<Choice> {
    let n = tables.len();
    let seed = |i| Choice::seed(i, tables);
    if n <= 10 {
        let mut best = vec![None; 1usize << n];
        for i in 0..n {
            best[1 << i] = Some(seed(i));
        }
        for mask in 1..best.len() {
            let Some(previous) = best[mask].clone() else {
                continue;
            };
            for candidate in edges
                .iter()
                .filter_map(|edge| previous.extend(edge, tables))
            {
                let target = mask | (1usize << candidate.order.last().unwrap());
                if best[target]
                    .as_ref()
                    .is_none_or(|old| candidate.cost < old.cost)
                {
                    best[target] = Some(candidate);
                }
            }
        }
        return best
            .pop()
            .flatten()
            .ok_or_else(|| "disconnected join graph".into());
    }
    // Avoid exponential memory on long chains.
    let mut choice = (0..n)
        .map(seed)
        .min_by(|a, b| a.cost.total_cmp(&b.cost))
        .unwrap();
    while choice.order.len() < n {
        choice = edges
            .iter()
            .filter_map(|e| choice.extend(e, tables))
            .min_by(|a, b| a.cost.total_cmp(&b.cost))
            .ok_or("disconnected join graph")?;
    }
    Ok(choice)
}

pub(super) fn optimize(
    store: &Store,
    fields: &[Field],
    inputs: Vec<(String, usize)>,
    keys: Vec<(usize, usize)>,
    filter: Option<&Predicate>,
    use_indexes: bool,
) -> Result<Plan> {
    let mut ranges = IndexRanges::new();
    if use_indexes && let Some(predicate) = filter {
        predicate.ranges(&mut ranges);
    }
    let mut start = 0;
    let mut tables = Vec::new();
    for (name, end) in inputs {
        let (mut rows, samples) = store.join_statistics(&name)?;
        let mut local = IndexRanges::new();
        for (&global, bounds) in ranges.range(start..end) {
            let column = global - start;
            if let Some(values) = samples.get(&column)
                && !values.is_empty()
            {
                let n = values.iter().filter(|v| in_bounds(**v, bounds)).count();
                rows = (rows * n as f64 / values.len() as f64).max(1.0);
            }
            local.insert(column, bounds.clone());
        }
        tables.push(Relation {
            name,
            start,
            end,
            rows,
            samples,
            ranges: local,
        });
        start = end;
    }
    let relation = |col| tables.partition_point(|r| r.end <= col);
    let edges = keys
        .into_iter()
        .map(|(ca, cb)| {
            let (a, b) = (relation(ca), relation(cb));
            Edge {
                a,
                b,
                ca,
                cb,
                fraction: selectivity(&tables[a], ca, &tables[b], cb),
            }
        })
        .collect::<Vec<_>>();
    let choice = choose(&tables, &edges)?;
    let mut layout = vec![0; fields.len()];
    let mut width = 0;
    let mut plan = None;
    let mut names = Vec::new();
    for (slot, &id) in choice.order.iter().enumerate() {
        let t = &tables[id];
        names.push(fields[t.start].relation.clone());
        plan = Some(if let Some(prev) = plan {
            let (_, left, right) = edges
                .iter()
                .filter_map(|edge| edge.attach(&choice.order[..slot]))
                .find(|&(next, _, _)| next == id)
                .ok_or("invalid join order")?;
            Plan::Join {
                left: Box::new(prev),
                right: t.name.clone(),
                keys: (layout[left], right - t.start),
                right_ranges: t.ranges.clone(),
                outer: None,
            }
        } else {
            Plan::Input {
                table: t.name.clone(),
                ranges: t.ranges.clone(),
            }
        });
        for pos in &mut layout[t.start..t.end] {
            *pos = width;
            width += 1;
        }
    }
    let method = if tables.len() <= 10 { "dp" } else { "greedy" };
    let description = format!(
        "Join Order method={method} order={} estimated_rows={:.0} cost={:.1}",
        names.join(" -> "),
        choice.rows,
        choice.cost
    );
    Ok(Plan::Ordered {
        inner: Box::new(plan.unwrap()),
        layout,
        description,
    })
}

fn in_bounds(value: i64, bounds: &[(i64, i64)]) -> bool {
    let i = bounds.partition_point(|&(_, max)| max < value);
    bounds.get(i).is_some_and(|&(min, _)| min <= value)
}

// Ranges are necessary conditions only. The full WHERE still runs after
// the column permutation, including any disjunction spanning two relations.
pub(super) fn scan(
    store: &Store,
    table: &str,
    ranges: IndexRanges,
    emit: &mut crate::join::Emit<'_>,
) -> Result<Stats> {
    let mut kept = 0;
    let scan = store.visit(table, ranges.clone(), None, &mut |row| {
        if ranges
            .iter()
            .all(|(&column, bounds)| matches!(row[column],Value::Int(v) if in_bounds(v,bounds)))
        {
            kept += 1;
            emit(row)?;
        }
        Ok(())
    })?;
    let stats = Stats::scan(table, &scan);
    if ranges.is_empty() {
        Ok(stats)
    } else {
        Ok(Stats::operator(
            "Join Input Filter",
            scan.rows,
            kept,
            vec![stats],
        ))
    }
}
