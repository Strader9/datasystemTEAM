use super::analysis::{Source, wide};
use super::solve::{Bounds, expression, integer, scalar};
use super::*;
use Value::Int;

struct Item {
    key: Row,
    old: i64,
    lo: i64,
    hi: i64,
    groups: Vec<usize>,
}
#[derive(Clone, Default)]
struct Path {
    edits: Vec<(usize, i128)>,
    movement: i128,
}
impl Path {
    fn cost(&self) -> (usize, i128) {
        (self.edits.len(), self.movement)
    }
}

// State = outstanding deltas, or outstanding lead over each rival. Equal
// states have the same future choices. Keep the cheapest prefix per state.
fn search(
    items: &[Item],
    mut need: Vec<i128>,
    leader: Option<usize>,
    headroom: i128,
) -> Result<Path> {
    let mut down = vec![0i128; need.len()];
    let mut up = down.clone();
    let mut vars = Vec::new();
    for (id, item) in items.iter().enumerate() {
        let mut lo = i128::from(item.lo) - i128::from(item.old);
        let mut hi = i128::from(item.hi) - i128::from(item.old);
        let affected = if let Some(main) = leader {
            if !item.groups.contains(&main) {
                continue;
            }
            lo = 0;
            let rivals: Vec<_> = (0..need.len())
                .filter(|i| need[*i] > 0 && !item.groups.contains(i))
                .collect();
            hi = hi.min(rivals.iter().map(|&i| need[i]).max().unwrap_or(0));
            rivals
        } else {
            item.groups.clone()
        };
        if lo == 0 && hi == 0 {
            continue;
        }
        for &i in &affected {
            down[i] += lo;
            up[i] += hi;
        }
        vars.push((id, lo, hi, affected));
    }
    let impossible = "no feasible linked adjustment within row bounds";
    if (0..need.len()).any(|i| need[i] > up[i] || need[i] < down[i]) {
        return Err(impossible.into());
    }
    if need.iter().all(|&v| v == 0) {
        return Ok(Path::default());
    }
    // One edit is optimal if it covers every outstanding component.
    let count = need.iter().filter(|&&d| d != 0).count();
    let delta = *need.iter().max_by_key(|d| d.abs()).unwrap();
    if leader.is_some() && delta > headroom {
        return Err(impossible.into());
    }
    let covers = |g: &[usize]| {
        g.len() == count
            && g.iter().all(|&i| {
                if leader.is_some() {
                    need[i] > 0
                } else {
                    need[i] == delta
                }
            })
    };
    for (id, low, high, g) in &vars {
        if *low <= delta && delta <= *high && covers(g) {
            return Ok(Path {
                edits: vec![(*id, delta)],
                movement: delta.abs(),
            });
        }
    }
    // Identical effects reduce to filling the largest capacities first.
    if vars.iter().all(|v| v.3 == vars[0].3) {
        if !covers(&vars[0].3) {
            return Err(impossible.into());
        }
        let mut capacities: Vec<_> = vars
            .iter()
            .map(|(id, l, h, _)| (*id, if delta > 0 { *h } else { -*l }))
            .collect();
        capacities.sort_by_key(|v| std::cmp::Reverse(v.1));
        let mut left = delta.abs();
        let mut edits = vec![];
        for (id, capacity) in capacities {
            let take = capacity.min(left);
            edits.push((id, take * delta.signum()));
            left -= take;
            if left == 0 {
                return Ok(Path {
                    edits,
                    movement: delta.abs(),
                });
            }
        }
        return Err(impossible.into());
    }
    // Larger capacities first for ranking. For equality, settle the most
    // coupled rows first and force the last contributor to each group.
    vars.sort_by_key(|(_, lo, hi, g)| std::cmp::Reverse((g.len(), hi - lo)));
    let width = need.len();
    if leader.is_some() {
        need.push(0)
    }
    let mut states = BTreeMap::from([(need, Path::default())]);
    let mut work = 0usize;
    let mut best: Option<Path> = None;
    for (id, low, high, affected) in vars {
        for &i in &affected {
            down[i] -= low;
            up[i] -= high;
        }
        let mut next = BTreeMap::<Vec<i128>, Path>::new();
        for (state, path) in states {
            let mut lo = low;
            let mut hi = high;
            for &i in &affected {
                lo = lo.max(state[i] - up[i]);
                if leader.is_none() {
                    hi = hi.min(state[i] - down[i])
                }
            }
            if leader.is_some() {
                hi = hi
                    .min(affected.iter().map(|&i| state[i]).max().unwrap_or(0))
                    .min(headroom - state[width]);
                if affected.iter().all(|&i| up[i] == 0) {
                    hi = hi.min(lo)
                }
            }
            for delta in lo..=hi {
                work += 1;
                if work > 2_000_000
                    || next.len() > 100_000
                    || next.len().saturating_mul(width + path.edits.len()) > 2_000_000
                {
                    return Err(
                        "linked search budget exceeded; narrow bounds or filter the input".into(),
                    );
                }
                let cost = (
                    path.edits.len() + usize::from(delta != 0),
                    path.movement + delta.abs(),
                );
                if best.as_ref().is_some_and(|p| p.cost() <= cost) {
                    continue;
                }
                let mut rest = state.clone();
                for &i in &affected {
                    rest[i] -= delta;
                    if leader.is_some() {
                        rest[i] = rest[i].max(0)
                    }
                }
                if leader.is_some() {
                    rest[width] += delta
                }
                if next.get(&rest).is_some_and(|p| p.cost() <= cost) {
                    continue;
                }
                let mut chosen = path.clone();
                if delta != 0 {
                    chosen.edits.push((id, delta));
                    chosen.movement += delta.abs();
                }
                if rest[..width].iter().all(|v| *v == 0) {
                    best = Some(chosen)
                } else {
                    next.insert(rest, chosen);
                }
            }
        }
        states = next;
        if states.is_empty() {
            break;
        }
    }
    best.ok_or_else(|| impossible.into())
}

pub(super) struct Linked {
    pub group: usize,
    pub amount: usize,
    pub bounds: Bounds,
    pub targets: BTreeMap<Value, i64>,
    pub leader: Option<Value>,
    pub report: bool,
}
impl Linked {
    pub fn bind(
        name: &str,
        args: &[FunctionArg],
        group: usize,
        amount: usize,
        fields: &[Field],
    ) -> Result<Option<Self>> {
        let mut targets = BTreeMap::new();
        let key = |arg: &FunctionArg| -> Result<Value> {
            let v = literal(expression(arg)?)?;
            if !matches!(
                (&v, &fields[group].kind),
                (Int(_), Kind::Int) | (Value::Text(_), Kind::Text)
            ) {
                return Err("linked group type mismatch".into());
            }
            Ok(v)
        };
        let (leader, lo, hi) = match name {
            "SOLVE_GROUPS" | "PROJECT_GROUPS" => {
                if args.len() < 4 || args.len() % 2 != 0 {
                    return Err("expected lower, upper, group, target pairs".into());
                }
                for pair in args[2..].chunks_exact(2) {
                    if targets
                        .insert(key(&pair[0])?, integer(&literal(expression(&pair[1])?)?)?)
                        .is_some()
                    {
                        return Err("duplicate target group".into());
                    }
                }
                (None, &args[0], &args[1])
            }
            "SOLVE_LEAD_ONCE" | "PROJECT_LEAD_ONCE" => {
                let [g, lo, hi] = args else {
                    return Err("expected group, lower, upper".into());
                };
                (Some(key(g)?), lo, hi)
            }
            _ => return Ok(None),
        };
        Ok(Some(Self {
            group,
            amount,
            bounds: Bounds::Interval(scalar(lo, fields)?, scalar(hi, fields)?),
            leader,
            targets,
            report: name.starts_with("PROJECT"),
        }))
    }
    pub fn run(
        self,
        store: &Store,
        fields: &[Field],
        source: Source,
        filter: Option<&Predicate>,
        mut sink: Option<&mut OutputSink<'_>>,
        limit: usize,
    ) -> Result<Stats> {
        let primary = source.keys(store, self.amount, false, true)?;
        if self.amount == self.group || primary.contains(&self.amount) {
            return Err("cannot edit group or primary key".into());
        }
        let mut groups = Groups::new(limit, 0);
        let mut seen = 0;
        let scan = source.scan(store, fields, filter, None, &mut |row| {
            let old = integer(&row[self.amount])?;
            let (lo, hi) = self.bounds.limits(&row, old)?;
            let mut key: Row = primary.iter().map(|&i| row[i].clone()).collect();
            key.push(row[self.group].clone());
            let state = groups.entry(key)?;
            state.extreme(0, Int(old), true);
            state.extreme(1, Int(lo), true);
            state.extreme(2, Int(hi), false);
            seen += 1;
            Ok(())
        })?;
        let mut items = Vec::<Item>::new();
        let mut ids = BTreeMap::new();
        let mut totals = vec![];
        let (pairs, bytes) = groups.finish(|mut key, state| {
            let group = key.pop().unwrap();
            let id = *ids.entry(group).or_insert_with(|| {
                totals.push(0i128);
                totals.len() - 1
            });
            let get = |i: usize| integer(&state.extrema[i].as_ref().unwrap().0);
            let (old, lo, hi) = (get(0)?, get(1)?, get(2)?);
            totals[id] += i128::from(old);
            if let Some(item) = items.last_mut()
                && item.key == key
            {
                item.groups.push(id);
                item.lo = item.lo.max(lo);
                item.hi = item.hi.min(hi);
            } else {
                items.push(Item {
                    key,
                    old,
                    lo,
                    hi,
                    groups: vec![id],
                })
            }
            Ok(())
        })?;
        for &v in &totals {
            i64::try_from(v).map_err(|_| "linked SUM overflow")?;
        }
        let lookup = |key: &Value| {
            ids.get(key)
                .copied()
                .ok_or("group absent from filtered input")
        };
        let leader = self.leader.as_ref().map(lookup).transpose()?;
        let mut need = vec![0; ids.len()];
        let mut room = 0;
        if let Some(main) = leader {
            room = i128::from(i64::MAX) - totals[main];
            for (i, &n) in totals.iter().enumerate() {
                if i != main {
                    need[i] = (n + 1 - totals[main]).max(0)
                }
            }
        } else {
            for (key, target) in self.targets {
                let i = lookup(&key)?;
                need[i] = i128::from(target) - totals[i];
            }
        }
        let path = search(&items, need.clone(), leader, room)?;
        let mut after = totals.clone();
        let mut touches = vec![0i64; ids.len()];
        for &(id, d) in &path.edits {
            for &i in &items[id].groups {
                after[i] += d;
                touches[i] += 1;
            }
        }
        for (i, &v) in after.iter().enumerate() {
            if let Some(main) = leader {
                if i != main && v >= after[main] {
                    return Err("linked lead verification failed".into());
                }
            } else if v != totals[i] + need[i] {
                return Err("linked target verification failed".into());
            }
        }
        if let Some(out) = &mut sink {
            if self.report {
                let names = [
                    "group_key",
                    "old_total",
                    "delta",
                    "new_total",
                    "changed_rows",
                ]
                .map(String::from);
                out(QueryOutput::Headings(&names))?;
                for (key, &i) in &ids {
                    out(QueryOutput::Row(&[
                        key.clone(),
                        wide(totals[i]),
                        wide(after[i] - totals[i]),
                        wide(after[i]),
                        Int(touches[i]),
                    ]))?;
                }
            } else {
                let mut names = [
                    "step",
                    "old_amount",
                    "delta",
                    "new_amount",
                    "affected_groups",
                ]
                .map(String::from)
                .to_vec();
                names.extend(primary.iter().map(|&i| format!("key_{}", fields[i].name)));
                out(QueryOutput::Headings(&names))?;
                for (idx, &(id, d)) in path.edits.iter().enumerate() {
                    let item = &items[id];
                    let mut row = vec![
                        Int(idx as i64 + 1),
                        Int(item.old),
                        wide(d),
                        wide(i128::from(item.old) + d),
                        Int(item.groups.len() as i64),
                    ];
                    row.extend(item.key.clone());
                    out(QueryOutput::Row(&row))?;
                }
            }
        }
        Ok(Stats::operator(
            &format!(
                "LinkedSolve pairs={pairs} sources={} spill_bytes={bytes}",
                items.len()
            ),
            seen,
            if self.report {
                ids.len()
            } else {
                path.edits.len()
            },
            vec![scan],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_shared_capacities() {
        let items = [3, 5, 7].map(|n| Item {
            key: vec![],
            old: 0,
            lo: -n * 1_000_000_000,
            hi: n * 1_000_000_000,
            groups: vec![0, 1],
        });
        let d = 11_000_000_000;
        assert_eq!(
            search(&items, vec![-d, -d], None, 0).unwrap().cost(),
            (2, d)
        );
        assert_eq!(
            search(&items, vec![0, 0, d, d - 1], Some(0), d)
                .unwrap()
                .cost(),
            (2, d)
        );
        assert!(search(&items, vec![0, 0, d], Some(0), d - 1).is_err());
    }
    #[test]
    fn exhaustive_small_ledgers() {
        for mask in 1..=343 {
            let mut code = mask - 1;
            let mut items = vec![];
            for _ in 0..3 {
                let bits = code % 7 + 1;
                code /= 7;
                items.push(Item {
                    key: vec![],
                    old: 0,
                    lo: -1,
                    hi: 2,
                    groups: (0..3).filter(|i| bits & (1 << i) != 0).collect(),
                });
            }
            let mut opt = BTreeMap::new();
            let mut lead = None::<(usize, i128)>;
            for a in -1i128..=2 {
                for b in -1i128..=2 {
                    for c in -1i128..=2 {
                        let ds = [a, b, c];
                        let mut changes = vec![0; 3];
                        for (row, d) in items.iter().zip(ds) {
                            for &g in &row.groups {
                                changes[g] += d;
                            }
                        }
                        let cost = (
                            ds.iter().filter(|&&v| v != 0).count(),
                            a.abs() + b.abs() + c.abs(),
                        );
                        if items
                            .iter()
                            .zip(ds)
                            .all(|(r, d)| d >= 0 && (d == 0 || r.groups.contains(&0)))
                            && changes[0] > changes[1]
                            && changes[0] > changes[2] + 1
                        {
                            lead = Some(lead.map_or(cost, |v| v.min(cost)));
                        }
                        opt.entry(changes)
                            .and_modify(|v: &mut (usize, i128)| *v = (*v).min(cost))
                            .or_insert(cost);
                    }
                }
            }
            for (target, cost) in opt {
                assert_eq!(search(&items, target, None, 0).unwrap().cost(), cost);
            }
            assert_eq!(
                search(&items, vec![0, 1, 2], Some(0), 10)
                    .ok()
                    .map(|p| p.cost()),
                lead
            );
        }
    }
}
