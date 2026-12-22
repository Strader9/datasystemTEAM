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
