use super::analysis::{Source, wide};
use super::solve::{Bounds, expression, integer, scalar};
use super::*;
use Value::Int;

mod rejoin;
// Each group constrains x, y, x+y or neither. After ruling out one
// edit, a feasible pair with the least movement is globally optimal.
fn pair_plan(vars: &[(usize, i128, i128, Vec<usize>)], need: &[i128]) -> Option<Path> {
    if vars
        .len()
        .saturating_mul(vars.len())
        .saturating_mul(need.len())
        > 4_000_000
    {
        return None;
    }
    let mut best: Option<Path> = None;
    let mut mask = vec![0usize; need.len()];
    for (k, (a, al, ah, ga)) in vars.iter().enumerate() {
        for &i in ga {
            mask[i] = 1
        }
        'pair: for (b, bl, bh, gb) in &vars[k + 1..] {
            for &i in gb {
                mask[i] |= 2
            }
            let mut rhs = [Some(0), None, None, None];
            let mut consistent = true;
            for (&bits, &v) in mask.iter().zip(need) {
                if *rhs[bits].get_or_insert(v) != v {
                    consistent = false;
                    break;
                }
            }
            for &i in gb {
                mask[i] &= 1
            }
            if !consistent {
                continue 'pair;
            }
            let (x, y) = match rhs {
                [_, Some(x), Some(y), sum] if sum.is_none_or(|s| s == x + y) => (x, y),
                [_, Some(x), None, Some(s)] => (x, s - x),
                [_, None, Some(y), Some(s)] => (s - y, y),
                [_, None, None, Some(s)] => {
                    let lo = (*al).max(s - bh);
                    let hi = (*ah).min(s - bl);
                    if lo > hi {
                        continue;
                    }
                    let x = 0i128.clamp(lo, hi);
                    (x, s - x)
                }
                _ => continue,
            };
            let movement = x.abs() + y.abs();
            if x != 0
                && y != 0
                && (*al..=*ah).contains(&x)
                && (*bl..=*bh).contains(&y)
                && best.as_ref().is_none_or(|p| movement < p.movement)
            {
                best = Some(Path {
                    edits: vec![(*a, x), (*b, y)],
                    movement,
                })
            }
        }
        for &i in ga {
            mask[i] = 0
        }
    }
    best
}

mod threshold;
#[allow(clippy::too_many_arguments)]
fn emit_plan(
    mut sink: Option<&mut OutputSink<'_>>,
    report: bool,
    dynamic: bool,
    ranks: bool,
    keys: &[String],
    ids: &BTreeMap<Value, usize>,
    totals: &[i128],
    after: &[i128],
    touches: &[i64],
    entered: &[i64],
    exited: &[i64],
    affected: &[i64],
    items: &[Item],
    path: &Path,
) -> Result<()> {
    if let Some(out) = &mut sink {
        if report {
            let mut names = [
                "group_key",
                "old_total",
                "delta",
                "new_total",
                "changed_rows",
            ]
            .map(String::from)
            .to_vec();
            if dynamic {
                names.extend(["entered".to_owned(), "exited".to_owned()]);
                if ranks {
                    names.extend(["old_rank".to_owned(), "new_rank".to_owned()]);
                }
            }
            out(QueryOutput::Headings(&names))?;
            let sorted = |values: &[i128]| {
                let mut v = values.to_vec();
                v.sort_unstable();
                v
            };
            let rankings = ranks.then(|| (sorted(totals), sorted(after)));
            for (key, &i) in ids {
                let mut row = vec![
                    key.clone(),
                    wide(totals[i]),
                    wide(after[i] - totals[i]),
                    wide(after[i]),
                    Int(touches[i]),
                ];
                if dynamic {
                    row.extend([Int(entered[i]), Int(exited[i])]);
                    if let Some((old, new)) = &rankings {
                        let rank = |values: &[i128], v: i128| {
                            Int(1 + (values.len() - values.partition_point(|&x| x <= v)) as i64)
                        };
                        row.extend([rank(old, totals[i]), rank(new, after[i])]);
                    }
                }
                out(QueryOutput::Row(&row))?;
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
            names.extend_from_slice(keys);
            out(QueryOutput::Headings(&names))?;
            for (idx, &(id, d)) in path.edits.iter().enumerate() {
                let item = &items[id];
                let mut row = vec![
                    Int(idx as i64 + 1),
                    Int(item.old),
                    wide(d),
                    wide(i128::from(item.old) + d),
                    Int(affected[id]),
                ];
                row.extend(item.key.clone());
                out(QueryOutput::Row(&row))?;
            }
        }
    }
    Ok(())
}
fn contribution(v: i64, t: i64) -> i128 {
    if v >= t { v.into() } else { 0 }
}
// When all shared edits have the same footprint, choose their net delta x.
// The remaining per-group edits are independent. Minimum edit counts change
// only at cumulative capacities, movement is linear between these points.
fn star(vars: &[(usize, i128, i128, Vec<usize>)], need: &[i128]) -> Option<Result<Path>> {
    let shared = &vars.iter().find(|v| v.3.len() > 1)?.3;
    let mut buckets = vec![Vec::new(); need.len() + 1];
    let root = need.len();
    let mut linked = vec![false; root];
    for &i in shared {
        linked[i] = true
    }
    for (id, l, h, g) in vars {
        let i = if g.len() == 1 {
            g[0]
        } else if g == shared {
            root
        } else {
            return None;
        };
        buckets[i].push((*id, -*l, *h));
    }
    let mut points = vec![0];
    let mut plans = vec![];
    for (i, b) in buckets.iter().enumerate() {
        let mut sides = vec![];
        for sign in [-1, 1] {
            let mut caps: Vec<_> = b
                .iter()
                .map(|&(id, l, h)| (id, if sign < 0 { l } else { h }))
                .collect();
            caps.sort_by_key(|v| std::cmp::Reverse(v.1));
            let mut sum = 0;
            let mut prefix = vec![];
            for (id, c) in caps {
                if c == 0 {
                    break;
                }
                sum += c;
                prefix.push((sum, id));
                if i == root {
                    points.push(sign * sum)
                } else if linked[i] {
                    points.push(need[i] - sign * sum)
                }
            }
            sides.push(prefix);
        }
        if i != root && linked[i] {
            points.push(need[i])
        }
        plans.push(sides);
    }
    points.sort_unstable();
    points.dedup();
    if points.len().saturating_mul(plans.len()) > 2_000_000 {
        return None;
    }
    let delta = |i: usize, x: i128| {
        if i == root {
            x
        } else if linked[i] {
            need[i] - x
        } else {
            need[i]
        }
    };
    let mut best = None;
    'candidate: for x in points {
        let mut cost = (0usize, 0i128);
        for (i, sides) in plans.iter().enumerate() {
            let d = delta(i, x);
            if d == 0 {
                continue;
            }
            let caps = &sides[usize::from(d > 0)];
            let k = caps.partition_point(|v| v.0 < d.abs());
            if k == caps.len() {
                continue 'candidate;
            }
            cost.0 += k + 1;
            cost.1 += d.abs();
        }
        best = Some(best.map_or((cost, x), |v: ((usize, i128), i128)| v.min((cost, x))));
    }
    let Some(((_, movement), x)) = best else {
        return Some(Err("no feasible linked adjustment within row bounds".into()));
    };
    let mut edits = vec![];
    for (i, sides) in plans.iter().enumerate() {
        let d = delta(i, x);
        let mut prev = 0;
        for &(total, id) in &sides[usize::from(d > 0)] {
            if prev >= d.abs() {
                break;
            }
            edits.push((id, (total.min(d.abs()) - prev) * d.signum()));
            prev = total;
        }
    }
    Some(Ok(Path { edits, movement }))
}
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
    if leader.is_none()
        && let Some(result) = star(&vars, &need)
    {
        return result;
    }
    if leader.is_none()
        && let Some(path) = pair_plan(&vars, &need)
    {
        return Ok(path);
    } // Larger capacities first for ranking. For equality, settle the most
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

// Exact targets have additive costs across connected components. Locked
// records contribute to the baseline but cannot couple two decisions.
fn components(items: &[Item], thresholds: &[Vec<i64>], need: &[i128]) -> Result<Path> {
    let mut by_group = vec![vec![]; need.len()];
    for (id, r) in items.iter().enumerate() {
        if r.lo == r.hi {
            continue;
        }
        for (&g, &t) in r.groups.iter().zip(&thresholds[id]) {
            if r.hi >= t {
                by_group[g].push(id)
            }
        }
    }
    let mut used = vec![false; items.len()];
    let mut local = vec![None; need.len()];
    let mut result = Path::default();
    for seed in 0..need.len() {
        if local[seed].is_some() || need[seed] == 0 {
            continue;
        }
        let mut queue = vec![seed];
        local[seed] = Some(0);
        let mut rows = vec![];
        let mut keys = vec![];
        let mut gates = vec![];
        let mut dynamic = false;
        let mut cursor = 0;
        while cursor < queue.len() {
            let group = queue[cursor];
            cursor += 1;
            for &id in &by_group[group] {
                if used[id] {
                    continue;
                }
                used[id] = true;
                let r = &items[id];
                let mut groups = vec![];
                let mut ts = vec![];
                for (&g, &t) in r.groups.iter().zip(&thresholds[id]) {
                    if t > r.hi {
                        continue;
                    }
                    dynamic |= t > r.lo;
                    let index = *local[g].get_or_insert_with(|| {
                        queue.push(g);
                        queue.len() - 1
                    });
                    groups.push(index);
                    ts.push(t);
                }
                keys.push(id);
                gates.push(ts);
                rows.push(Item {
                    key: vec![],
                    old: r.old,
                    lo: r.lo,
                    hi: r.hi,
                    groups,
                });
            }
        }
        let target = queue.iter().map(|&g| need[g]).collect();
        let path = if dynamic {
            threshold::solve(&rows, &gates, target)?
        } else {
            search(&rows, target, None, 0)?
        };
        result.movement += path.movement;
        result
            .edits
            .extend(path.edits.into_iter().map(|(i, d)| (keys[i], d)));
    }
    Ok(result)
}
pub(super) struct Linked {
    pub group: usize,
    pub amount: usize,
    pub bounds: Bounds,
    pub targets: BTreeMap<Value, i64>,
    pub leader: Option<Value>,
    pub report: bool,
    rejoin: bool,
    extras: Vec<(usize, Bounds)>,
    rank: Option<usize>,
    trace: bool,
    threshold: Option<Scalar>,
}
impl Linked {
    pub fn bind(
        name: &str,
        args: &[FunctionArg],
        group: usize,
        amount: usize,
        fields: &[Field],
    ) -> Result<Option<Self>> {
        let (threshold, args) = if matches!(name, "SOLVE_THRESHOLDS" | "PROJECT_THRESHOLDS") {
            if args.len() < 5 {
                return Err("expected membership threshold, bounds and targets".into());
            }
            (Some(scalar(&args[0], fields)?), &args[1..])
        } else {
            (None, args)
        };
        let mut extras = vec![];
        let joint = name.contains("_JOINT");
        let mut rest = args;
        if joint {
            // Each source contributes a column and two local bounds.
            // The first literal begins the target list.
            if args.len() < 6 {
                return Err("expected two source triples and a goal".into());
            }
            rest = &args[2..];
            while rest.len() >= 4 && literal(expression(&rest[0])?).is_err() {
                let Scalar::Column(col) = scalar(&rest[0], fields)? else {
                    return Err("expected joint amount column".into());
                };
                extras.push((
                    col,
                    Bounds::Interval(scalar(&rest[1], fields)?, scalar(&rest[2], fields)?),
                ));
                rest = &rest[3..];
            }
            if extras.is_empty() {
                return Err("expected another editable source".into());
            }
        }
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
        let mut rank = None;
        let (leader, lo, hi) = match name {
            "SOLVE_JOINT_RANK" | "PROJECT_JOINT_RANK" | "TRACE_JOINT_RANK" => {
                let [g, n] = rest else {
                    return Err("expected group and target rank".into());
                };
                rank = Some(
                    usize::try_from(integer(&literal(expression(n)?)?)?)
                        .map_err(|_| "invalid rank")?,
                );
                (Some(key(g)?), &args[0], &args[1])
            }
            "SOLVE_JOINT_LEAD" | "PROJECT_JOINT_LEAD" | "TRACE_JOINT_LEAD" => {
                let [g] = rest else {
                    return Err("expected lead group".into());
                };
                (Some(key(g)?), &args[0], &args[1])
            }
            "TRACE_REJOIN_RANK" | "SOLVE_REJOIN_RANK" | "PROJECT_REJOIN_RANK" => {
                let [g, n, lo, hi] = args else {
                    return Err("expected group, target rank, lower, upper".into());
                };
                rank = Some(
                    usize::try_from(integer(&literal(expression(n)?)?)?)
                        .map_err(|_| "invalid rank")?,
                );
                (Some(key(g)?), lo, hi)
            }
            "SOLVE_JOINT" | "PROJECT_JOINT" | "TRACE_JOINT" | "TRACE_REJOIN" | "SOLVE_REJOIN"
            | "PROJECT_REJOIN" | "SOLVE_GROUPS" | "PROJECT_GROUPS" | "SOLVE_THRESHOLDS"
            | "PROJECT_THRESHOLDS" => {
                let pairs = if joint {
                    rest
                } else {
                    args.get(2..).unwrap_or_default()
                };
                if pairs.len() < 2 || pairs.len() % 2 != 0 {
                    return Err("expected lower, upper, group, target pairs".into());
                }
                for pair in pairs.chunks_exact(2) {
                    if targets
                        .insert(key(&pair[0])?, integer(&literal(expression(&pair[1])?)?)?)
                        .is_some()
                    {
                        return Err("duplicate target group".into());
                    }
                }
                (None, &args[0], &args[1])
            }
            "TRACE_REJOIN_LEAD"
            | "SOLVE_REJOIN_LEAD"
            | "PROJECT_REJOIN_LEAD"
            | "SOLVE_LEAD_ONCE"
            | "PROJECT_LEAD_ONCE" => {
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
            threshold,
            trace: name.starts_with("TRACE"),
            rank,
            extras,
            rejoin: joint || name.contains("REJOIN"),
            report: name.starts_with("PROJECT"),
        }))
    }
    pub fn run(
        self,
        store: &Store,
        fields: &[Field],
        source: Source,
        filter: Option<&Predicate>,
        sink: Option<&mut OutputSink<'_>>,
        limit: usize,
    ) -> Result<Stats> {
        if self.rejoin {
            return self.rejoin(store, fields, source, filter, sink, limit);
        }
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
            if let Some(t) = &self.threshold {
                state.extreme(3, Int(integer(t.get(&row)?.as_ref())?), false);
            }
            seen += 1;
            Ok(())
        })?;
        let mut items = Vec::<Item>::new();
        let mut thresholds: Vec<Vec<i64>> = vec![];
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
            let t = if self.threshold.is_some() {
                get(3)?
            } else {
                i64::MIN
            };
            totals[id] += contribution(old, t);
            if let Some(item) = items.last_mut()
                && item.key == key
            {
                thresholds.last_mut().unwrap().push(t);
                item.groups.push(id);
                item.lo = item.lo.max(lo);
                item.hi = item.hi.min(hi);
            } else {
                thresholds.push(vec![t]);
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
        let path = if leader.is_none() {
            components(&items, &thresholds, &need)?
        } else {
            search(&items, need.clone(), leader, room)?
        };
        let mut entered = vec![0i64; ids.len()];
        let mut exited = entered.clone();
        let mut affected = vec![0i64; items.len()];
        let mut after = totals.clone();
        let mut touches = vec![0i64; ids.len()];
        for &(id, d) in &path.edits {
            let old = items[id].old;
            let new = (i128::from(old) + d) as i64;
            for (&i, &t) in items[id].groups.iter().zip(&thresholds[id]) {
                if old < t && new < t {
                    continue;
                }
                entered[i] += i64::from(old < t);
                exited[i] += i64::from(new < t);
                affected[id] += 1;
                after[i] += contribution(new, t) - contribution(old, t);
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
        emit_plan(
            sink,
            self.report,
            self.threshold.is_some(),
            false,
            &primary
                .iter()
                .map(|&i| format!("key_{}", fields[i].name))
                .collect::<Vec<_>>(),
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
    fn disjoint_ledgers() {
        let mut rows = vec![];
        let mut gates = vec![];
        let mut need = vec![];
        for i in 0..64 {
            for groups in [vec![2 * i, 2 * i + 1], vec![2 * i], vec![2 * i + 1]] {
                gates.push(vec![i64::MIN; groups.len()]);
                rows.push(Item {
                    key: vec![],
                    old: 0,
                    lo: -1_000_000_000,
                    hi: 1_000_000_000,
                    groups,
                });
            }
            need.extend([1_500_000_000, 0]);
        }
        assert_eq!(
            components(&rows, &gates, &need).unwrap().cost(),
            (192, 128_000_000_000)
        );
    }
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
