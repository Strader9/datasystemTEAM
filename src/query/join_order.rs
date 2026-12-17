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

pub(super) struct Step {
    pub left: usize,
    pub right: usize,
    pub op: BinaryOperator,
    pub keep_left: bool,
    pub keep_right: bool,
}

// Prove rejection only for direct column references. In particular,
// IS NULL and a disjunction with a nullable branch cannot remove padding.
fn rejects(p: &Predicate, columns: &std::ops::Range<usize>) -> bool {
    let inside = |s: &Scalar| matches!(s,Scalar::Column(i) if columns.contains(i));
    match p {
        Predicate::Compare(a, _, b) => inside(a) || inside(b),
        Predicate::Like(a, ..) | Predicate::In(a, ..) | Predicate::IsNull(a, true) => inside(a),
        Predicate::IsNull(_, false) => false,
        Predicate::And(a, b) => rejects(a, columns) || rejects(b, columns),
        Predicate::Or(a, b) => rejects(a, columns) && rejects(b, columns),
    }
}

pub(super) fn plan(
    store: &Store,
    fields: &[Field],
    inputs: Vec<(String, usize)>,
    mut steps: Vec<Step>,
    filter: Option<&Predicate>,
    use_indexes: bool,
) -> Result<Plan> {
    let enabled = std::env::var_os("DATASYSTEM_FIXED_JOIN_ORDER").is_none();
    if enabled && let Some(p) = filter {
        for (i, step) in steps.iter_mut().enumerate() {
            let boundary = inputs[i].1;
            step.keep_left &= !rejects(p, &(boundary..inputs[i + 1].1));
            step.keep_right &= !rejects(p, &(0..boundary));
        }
    }
    let mut ranges = IndexRanges::new();
    if enabled
        && use_indexes
        && let Some(predicate) = filter
    {
        predicate.ranges(&mut ranges);
    }
    let mut start = 0;
    let mut tables = Vec::new();
    for (name, end) in inputs {
        let (mut rows, samples) = if enabled && steps.len() > 1 {
            store.join_statistics(&name)?
        } else {
            (1.0, BTreeMap::new())
        };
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

    let prefix = if enabled {
        steps
            .iter()
            .take_while(|s| !s.keep_left && !s.keep_right && s.op == BinaryOperator::Eq)
            .count()
    } else {
        0
    };
    let prefix = if prefix >= 2 { prefix } else { 0 };
    let mut plan = if prefix > 0 {
        let keys = steps[..prefix].iter().map(|s| (s.left, s.right)).collect();
        optimize(&fields[..tables[prefix].end], &tables[..=prefix], keys)?
    } else {
        Plan::Input {
            table: tables[0].name.clone(),
            ranges: tables[0].ranges.clone(),
        }
    };
    let mut layout: Vec<_> = (0..fields.len()).collect();
    let mut width = tables[prefix].end;
    let mut order: Vec<_> = (0..=prefix).collect();
    let mut remaining: Vec<_> = (prefix + 1..tables.len()).collect();
    let parent = |id: usize| tables.partition_point(|t| t.end <= steps[id - 1].left);
    // LEFT joins commute when their ON dependencies have been met.
    // Stop at every RIGHT, FULL, inner or non-equality barrier.
    while !remaining.is_empty() {
        let mut slot = 0;
        if enabled {
            let available = remaining.iter().copied().take_while(|&id| {
                let s = &steps[id - 1];
                s.keep_left && !s.keep_right && s.op == BinaryOperator::Eq
            });
            let mut best = f64::INFINITY;
            for (pos, id) in available.enumerate() {
                let from = parent(id);
                if !order.contains(&from) {
                    continue;
                }
                let s = &steps[id - 1];
                let cost =
                    tables[id].rows * selectivity(&tables[from], s.left, &tables[id], s.right);
                if cost < best {
                    best = cost;
                    slot = pos;
                }
            }
        }
        let id = remaining.remove(slot);
        let t = &tables[id];
        let s = &steps[id - 1];
        let right_width = t.end - t.start;
        plan = Plan::Join {
            left: Box::new(plan),
            right: t.name.clone(),
            right_ranges: t.ranges.clone(),
            keys: (layout[s.left], s.right - t.start),
            op: s.op.clone(),
            outer: (s.keep_left || s.keep_right || s.op != BinaryOperator::Eq).then_some(
                crate::join::Outer {
                    left_width: width,
                    right_width,
                    keep_left: s.keep_left,
                    keep_right: s.keep_right,
                },
            ),
        };
        for pos in &mut layout[t.start..t.end] {
            *pos = width;
            width += 1;
        }
        order.push(id);
    }
    if !order.is_sorted() {
        let names = order
            .iter()
            .map(|&id| fields[tables[id].start].relation.as_str())
            .collect::<Vec<_>>();
        plan = Plan::Ordered {
            inner: Box::new(plan),
            layout,
            description: format!(
                "Join Order method=left-dependencies order={}",
                names.join(" -> ")
            ),
        };
    }
    Ok(plan)
}

fn optimize(fields: &[Field], tables: &[Relation], keys: Vec<(usize, usize)>) -> Result<Plan> {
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
    let choice = choose(tables, &edges)?;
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
                op: BinaryOperator::Eq,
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
