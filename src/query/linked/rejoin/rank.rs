use super::*;

// For disjoint groups fix the main group's delta x. Each rival then
// independently needs either no edit or the cheapest crossing of x.
// Between cumulative capacity boundaries, edit counts are constant and
// movement is affine for each feasible subset. Their minimum is concave,
// so testing integer endpoints suffices, including both sides of ties.
#[derive(Default)]
struct Capacity {
    up: Vec<(i128, usize)>,
    down: Vec<(i128, usize)>,
}
impl Capacity {
    fn side(&self, d: i128) -> &[(i128, usize)] {
        if d > 0 { &self.up } else { &self.down }
    }
    fn count(&self, d: i128) -> Option<usize> {
        if d == 0 {
            return Some(0);
        }
        let side = self.side(d);
        let n = side.partition_point(|&(c, _)| c < d.abs());
        (n < side.len()).then_some(n + 1)
    }
    fn apply(&self, d: i128, path: &mut Path) {
        let mut prev = 0;
        for &(sum, id) in self.side(d) {
            if prev >= d.abs() {
                break;
            }
            path.edits
                .push((id, d.signum() * (sum.min(d.abs()) - prev)));
            prev = sum;
        }
    }
}

pub(super) fn independent(
    items: &[Item],
    gaps: &[i128],
    main: usize,
    k: usize,
) -> Option<Result<Path>> {
    let mut caps: Vec<_> = gaps.iter().map(|_| Capacity::default()).collect();
    for (id, r) in items.iter().enumerate() {
        if r.lo == r.hi || r.groups.is_empty() {
            continue;
        }
        let &[g] = r.groups.as_slice() else {
            return None;
        };
        if r.hi > r.old {
            caps[g].up.push((i128::from(r.hi) - i128::from(r.old), id))
        }
        if r.lo < r.old {
            caps[g]
                .down
                .push((i128::from(r.old) - i128::from(r.lo), id))
        }
    }
    let mut points = BTreeSet::from([0]);
    for (g, c) in caps.iter_mut().enumerate() {
        points.extend([gaps[g], gaps[g] - 1]);
        for (sign, side) in [(1, &mut c.up), (-1, &mut c.down)] {
            side.sort_unstable_by_key(|&(n, id)| (std::cmp::Reverse(n), id));
            let mut total = 0;
            for (v, _) in side {
                total += *v;
                *v = total;
                let pivot = gaps[g] + sign * total;
                points.extend([pivot - 1, pivot, pivot + 1]);
            }
        }
    }
    let mut best = None::<Path>;
    let mut work = 0usize;
    for x in points {
        let Some(n) = caps[main].count(x) else {
            continue;
        };
        work = work.saturating_add(gaps.len());
        if work > 4_000_000 {
            return None;
        }
        let rank = 1 + gaps
            .iter()
            .enumerate()
            .filter(|&(i, &gap)| i != main && gap > x)
            .count();
        let required = rank.abs_diff(k);
        let mut flips = vec![];
        for (i, &gap) in gaps.iter().enumerate() {
            if i == main || (gap > x) != (rank > k) {
                continue;
            }
            let d = if rank > k { x - gap } else { x - gap + 1 };
            if let Some(count) = caps[i].count(d) {
                flips.push((count, d.abs(), i, d))
            }
        }
        if flips.len() < required {
            continue;
        }
        flips.sort_unstable();
        flips.truncate(required);
        let cost = flips
            .iter()
            .fold((n, x.abs()), |(r, m), &(a, b, _, _)| (r + a, m + b));
        if best.as_ref().is_some_and(|p| p.cost() <= cost) {
            continue;
        }
        let mut p = Path {
            movement: cost.1,
            edits: vec![],
        };
        caps[main].apply(x, &mut p);
        for (_, _, i, d) in flips {
            caps[i].apply(d, &mut p)
        }
        best = Some(p);
    }
    Some(best.ok_or_else(|| "no feasible rejoin adjustment".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_rank_matches_brute_force() {
        for mask in 0..81 {
            let mut m = mask;
            let rows: Vec<_> = (0..4)
                .map(|i| {
                    let g = m % 3;
                    m /= 3;
                    Item {
                        key: vec![],
                        groups: vec![g],
                        old: 0,
                        lo: if i == 0 { 0 } else { -1 },
                        hi: if i == 3 { 0 } else { 2 },
                    }
                })
                .collect();
            for x in -2..=2 {
                for y in -2..=2 {
                    let gaps = [0, x, y];
                    let mut expected = [None::<(usize, i128)>; 3];
                    for a in 0..=2 {
                        for b in -1..=2 {
                            for c in -1..=2 {
                                for d in -1..=0 {
                                    let mut sums = gaps;
                                    let mut cost = (0, 0);
                                    for (r, n) in rows.iter().zip([a, b, c, d]) {
                                        sums[r.groups[0]] += n;
                                        cost.0 += usize::from(n != 0);
                                        cost.1 += i128::abs(n);
                                    }
                                    let slot = &mut expected
                                        [sums.iter().filter(|&&v| v > sums[0]).count()];
                                    *slot = Some(slot.map_or(cost, |v| v.min(cost)));
                                }
                            }
                        }
                    }
                    for (i, cost) in expected.into_iter().enumerate() {
                        let plan = independent(&rows, &gaps, 0, i + 1).unwrap().ok();
                        assert_eq!(plan.as_ref().map(Path::cost), cost);
                        if let Some(plan) = plan {
                            let mut sums = gaps;
                            for (id, d) in plan.edits {
                                sums[rows[id].groups[0]] += d;
                            }
                            assert_eq!(sums.iter().filter(|&&v| v > sums[0]).count(), i);
                        }
                    }
                }
            }
        }
    }
}
