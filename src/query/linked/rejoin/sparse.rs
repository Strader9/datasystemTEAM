use super::*;

// Keep only changed coordinates. This path is for wide components where
// materializing one vector per candidate would exceed the dense budget.
type Effect = Vec<(usize, i128)>;
fn difference(item: &Item, v: i64, groups: &[usize]) -> Effect {
    let mut delta = BTreeMap::<usize, i128>::new();
    for &g in &item.groups {
        *delta.entry(g).or_default() -= i128::from(item.old);
    }
    for &g in groups {
        *delta.entry(g).or_default() += i128::from(v);
    }
    delta.into_iter().filter(|&(_, x)| x != 0).collect()
}

pub(super) fn short_plan(
    items: &[Item],
    options: &[Choices],
    need: &[i128],
    main: Option<usize>,
    rank: Option<usize>,
) -> Option<Path> {
    let goal: Effect = need
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, v)| v != 0)
        .collect();
    let mut sorted = need.to_vec();
    sorted.sort_unstable();
    let mut best = None::<Path>;
    let mut index = BTreeMap::<Effect, (usize, i128)>::new();
    let mut work = 0usize;
    for (id, (item, choices)) in items.iter().zip(options).enumerate() {
        let mut pending = vec![];
        for (&v, groups) in choices {
            if v == item.old {
                continue;
            }
            work = work.saturating_add(item.groups.len() + groups.len() + 1);
            if work > 4_000_000 {
                return None;
            }
            let d = i128::from(v) - i128::from(item.old);
            let diff = difference(item, v, groups);
            let hit = if let Some(i) = main {
                // Unchanged rivals only shift relative to the main group's
                // gain. Correct that count for the sparse changed set.
                let gain = diff.iter().find(|&&(g, _)| g == i).map_or(0, |&(_, n)| n);
                let mut ahead = need.len() - sorted.partition_point(|&n| n <= gain);
                ahead -= usize::from(need[i] > gain);
                for &(g, n) in &diff {
                    if g == i {
                        continue;
                    }
                    ahead -= usize::from(need[g] > gain);
                    ahead += usize::from(need[g] + n > gain);
                }
                ahead + 1 == rank.unwrap_or(1)
            } else {
                diff == goal
            };
            if hit {
                if best.as_ref().is_none_or(|p| (1, d.abs()) < p.cost()) {
                    best = Some(Path {
                        edits: vec![(id, d)],
                        movement: d.abs(),
                    });
                }
                continue;
            }
            if main.is_some() || best.as_ref().is_some_and(|p| p.edits.len() == 1) {
                continue;
            }
            if diff.is_empty() {
                continue;
            }
            if work.saturating_add(goal.len()) > 4_000_000 {
                return None;
            }
            work += goal.len();
            let mut rest: BTreeMap<_, _> = goal.iter().copied().collect();
            for &(g, n) in &diff {
                *rest.entry(g).or_default() -= n;
            }
            let key: Effect = rest.into_iter().filter(|&(_, x)| x != 0).collect();
            if let Some(&(other, delta)) = index.get(&key) {
                let movement = d.abs() + delta.abs();
                if best.as_ref().is_none_or(|p| movement < p.movement) {
                    best = Some(Path {
                        edits: vec![(other, delta), (id, d)],
                        movement,
                    });
                }
            }
            pending.push((diff, d));
        }
        for (diff, d) in pending {
            index
                .entry(diff)
                .and_modify(|e| {
                    if d.abs() < e.1.abs() {
                        *e = (id, d)
                    }
                })
                .or_insert((id, d));
        }
    }
    best
}

// Propagate exact extrema for binary choices without constructing a
// rows-by-groups matrix. Each edge is retired once. If unresolved rows
// remain, zero residuals mean keeping all of them is optimal.
pub(super) fn forced(items: &[Item], options: &[Choices], need: &[i128]) -> Option<Result<Path>> {
    let mut bounds = vec![(0i128, 0i128); need.len()];
    let mut edges = vec![vec![]; need.len()];
    let mut moves = vec![];
    let mut cells = 0usize;
    for (id, (item, c)) in items.iter().zip(options).enumerate() {
        if c.len() <= 1 {
            continue;
        }
        if c.len() != 2 {
            return None;
        }
        let (&v, g) = c.iter().find(|&(&v, _)| v != item.old)?;
        let diff = difference(item, v, g);
        cells += diff.len();
        if cells > 2_000_000 {
            return None;
        }
        for &(i, x) in &diff {
            bounds[i].0 += x.min(0);
            bounds[i].1 += x.max(0);
            edges[i].push((moves.len(), x));
        }
        moves.push((id, i128::from(v) - i128::from(item.old), diff));
    }
    let mut fixed = vec![false; moves.len()];
    let mut rest = need.to_vec();
    let mut queue: Vec<_> = (0..need.len()).collect();
    let mut path = Path::default();
    while let Some(i) = queue.pop() {
        let (lo, hi) = bounds[i];
        if rest[i] < lo || rest[i] > hi {
            return Some(Err("no feasible rejoin adjustment".into()));
        }
        if rest[i] != lo && rest[i] != hi {
            continue;
        }
        let maximize = rest[i] == hi;
        for (j, x) in std::mem::take(&mut edges[i]) {
            if fixed[j] {
                continue;
            }
            fixed[j] = true;
            let take = (x > 0) == maximize;
            let (id, d, diff) = &moves[j];
            if take {
                path.edits.push((*id, *d));
                path.movement += d.abs();
            }
            for &(g, y) in diff {
                bounds[g].0 -= y.min(0);
                bounds[g].1 -= y.max(0);
                if take {
                    rest[g] -= y
                }
                queue.push(g);
            }
        }
    }
    rest.iter().all(|&n| n == 0).then_some(Ok(path))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_connected_component() {
        let n = 5000;
        let mut items = vec![];
        let mut options = vec![];
        for i in 1..n {
            items.push(Item {
                old: 0,
                lo: 0,
                hi: 1,
                groups: vec![],
                key: vec![],
            });
            options.push(Choices::from([(0, vec![]), (1, vec![0, i])]));
        }
        let mut need = vec![0; n];
        need[0] = 2;
        need[37] = 1;
        need[n - 1] = 1;
        assert_eq!(
            optimize::targets(&items, &options, &need).unwrap().cost(),
            (2, 2)
        );
        let mut all = vec![1; n];
        all[0] = (n - 1) as i128;
        assert_eq!(
            optimize::targets(&items, &options, &all).unwrap().cost(),
            (n - 1, (n - 1) as i128)
        );
        all[0] -= 1;
        assert!(optimize::targets(&items, &options, &all).is_err());
        let mut gaps = vec![1; n];
        gaps[0] = 0;
        assert_eq!(
            solve(&items, &options, &gaps, Some(0), Some(2))
                .unwrap()
                .cost(),
            (1, 1)
        );
    }
}
