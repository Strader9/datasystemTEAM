use super::*;

// With fixed membership, changing one row moves the target relative to
// every rival in the same direction or leaves the gap unchanged. Search
// the closest crossing, rejecting a jump over the requested rank.
pub(super) fn fixed_rank(
    items: &[Item],
    options: &mut [Choices],
    gaps: &[i128],
    main: usize,
    k: usize,
) -> Result<Path> {
    let current = 1 + gaps.iter().filter(|&&n| n > 0).count();
    if current == k {
        return Ok(Path::default());
    }
    let mut sorted = gaps.to_vec();
    sorted.sort_unstable();
    let mut best: Option<Path> = None;
    for (id, item) in items.iter().enumerate() {
        if item.groups.is_empty() || item.lo == item.hi {
            continue;
        }
        let own = item.groups.contains(&main);
        let sign = if own == (current > k) { 1i128 } else { -1 };
        let mut hi = if sign > 0 {
            i128::from(item.hi) - i128::from(item.old)
        } else {
            i128::from(item.old) - i128::from(item.lo)
        };
        if let Some(p) = &best {
            hi = hi.min(p.movement - 1)
        }
        if hi == 0 {
            continue;
        }
        let rank = |distance: i128| {
            let d = distance * sign;
            let threshold = if own { d } else { 0 };
            let all = gaps.len() - sorted.partition_point(|&v| v <= threshold);
            let moved = item.groups.iter().filter(|&&i| gaps[i] > threshold).count();
            let actual = item
                .groups
                .iter()
                .filter(|&&i| gaps[i] + d > threshold)
                .count();
            1 + all - moved + actual
        };
        let mut lo = 1;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let at = rank(mid);
            if (current > k && at <= k) || (current < k && at >= k) {
                hi = mid
            } else {
                lo = mid + 1
            }
        }
        if rank(lo) == k {
            best = Some(Path {
                edits: vec![(id, lo * sign)],
                movement: lo,
            });
        }
    }
    if let Some(p) = best {
        return Ok(p);
    }
    if let Some(result) = rank::independent(items, gaps, main, k) {
        return result;
    } // Shared groups use the general exact search.
    let mut cells = 0i128;
    for (item, choices) in items.iter().zip(options.iter_mut()) {
        if item.groups.is_empty() || item.lo == item.hi {
            continue;
        }
        cells += (i128::from(item.hi) - i128::from(item.lo) + 1) * gaps.len() as i128;
        if cells > 4_000_000 {
            return Err("rejoin effect budget exceeded".into());
        }
        for v in item.lo..=item.hi {
            choices.insert(v, item.groups.clone());
        }
    }
    solve(items, options, gaps, Some(main), Some(k))
}

// Connectivity includes all potential destinations, even if a row has
// no original membership. Components with no outstanding targets need no edits.
pub(super) fn targets(items: &[Item], options: &[Choices], need: &[i128]) -> Result<Path> {
    let mut links = vec![vec![]; need.len()];
    let mut memberships = vec![];
    for (i, c) in options.iter().enumerate() {
        let mut groups = vec![];
        if c.len() > 1 {
            groups.extend(c.values().flatten().copied());
            groups.sort_unstable();
            groups.dedup();
            for &g in &groups {
                links[g].push(i)
            }
        }
        memberships.push(groups);
    }
    let mut local = vec![None; need.len()];
    let mut used = vec![false; items.len()];
    let mut plan = Path::default();
    for seed in 0..need.len() {
        if need[seed] == 0 || local[seed].is_some() {
            continue;
        }
        local[seed] = Some(0);
        let mut queue = vec![seed];
        let mut ids = vec![];
        let mut index = 0;
        while index < queue.len() {
            for &id in &links[queue[index]] {
                if used[id] {
                    continue;
                }
                used[id] = true;
                ids.push(id);
                for &g in &memberships[id] {
                    local[g].get_or_insert_with(|| {
                        queue.push(g);
                        queue.len() - 1
                    });
                }
            }
            index += 1;
        }
        if queue.len() == need.len() {
            return solve(items, options, need, None, None);
        }
        let mut rows = vec![];
        let mut choices = vec![];
        let remap = |g: &[usize]| g.iter().map(|&i| local[i].unwrap()).collect::<Vec<_>>();
        for &id in &ids {
            let r = &items[id];
            rows.push(Item {
                old: r.old,
                lo: r.lo,
                hi: r.hi,
                key: vec![],
                groups: remap(&r.groups),
            });
            choices.push(options[id].iter().map(|(&v, g)| (v, remap(g))).collect());
        }
        let gaps: Vec<_> = queue.iter().map(|&g| need[g]).collect();
        let part = solve(&rows, &choices, &gaps, None, None)?;
        plan.movement += part.movement;
        plan.edits
            .extend(part.edits.into_iter().map(|(i, d)| (ids[i], d)));
    }
    Ok(plan)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnected_dynamic_destinations() {
        let n = 2000;
        let items: Vec<_> = (0..n)
            .map(|_| Item {
                key: vec![],
                groups: vec![],
                old: 0,
                lo: 0,
                hi: 1,
            })
            .collect();
        let choices: Vec<_> = (0..n)
            .map(|i| Choices::from([(0, vec![]), (1, vec![i])]))
            .collect();
        assert_eq!(
            targets(&items, &choices, &vec![1; n]).unwrap().cost(),
            (n, n as i128)
        );
    }
    #[test]
    fn rank_crossings_match_enumeration() {
        for mask in 1..8 {
            let groups: Vec<usize> = (0..3).filter(|i| mask & (1 << i) != 0).collect();
            let item = Item {
                key: vec![],
                groups: groups.clone(),
                old: 0,
                lo: -5,
                hi: 5,
            };
            for a in -2..=2 {
                for b in -2..=2 {
                    let gaps = [0, a, b];
                    for k in 1..=3 {
                        let expected = (-5i128..=5)
                            .filter(|&d| {
                                let gain = if groups.contains(&0) { d } else { 0 };
                                1 + (0..3)
                                    .filter(|i| {
                                        gaps[*i] + (if groups.contains(i) { d } else { 0 }) > gain
                                    })
                                    .count()
                                    == k
                            })
                            .map(i128::abs)
                            .min();
                        let mut choices = [Choices::from([(0, groups.clone())])];
                        assert_eq!(
                            fixed_rank(std::slice::from_ref(&item), &mut choices, &gaps, 0, k)
                                .ok()
                                .map(|p| p.movement),
                            expected
                        );
                    }
                }
            }
        }
    }
}
