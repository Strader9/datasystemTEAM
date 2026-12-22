use super::*;

// A rule becomes active at its inclusive threshold. Multiple matching
// rules for one key/group collapse to the earliest threshold at scan time.
pub(super) fn solve(items: &[Item], thresholds: &[Vec<i64>], need: Vec<i128>) -> Result<Path> {
    if need.iter().all(|v| *v == 0) {
        return Ok(Path::default());
    }
    // A nonzero final contribution fixes the only possible value. If
    // all contributions must vanish, use zero or the nearest inactive value.
    let changed = need.iter().filter(|&&v| v != 0).count();
    let mut single: Option<Path> = None;
    for (id, r) in items.iter().enumerate() {
        let rules = || r.groups.iter().copied().zip(thresholds[id].iter().copied());
        if rules().filter(|&(g, _)| need[g] != 0).count() != changed {
            continue;
        }
        let fixed = rules()
            .map(|(g, t)| contribution(r.old, t) + need[g])
            .find(|&v| v != 0);
        let inactive = rules()
            .map(|(_, t)| i128::from(t) - 1)
            .min()
            .unwrap_or(i128::MIN)
            .min(r.hi.into());
        for v in [fixed.unwrap_or(0), inactive] {
            if v < i128::from(r.lo) || v > i128::from(r.hi) {
                continue;
            }
            let d = v - i128::from(r.old);
            if single.as_ref().is_some_and(|p| p.movement <= d.abs()) {
                continue;
            }
            if rules().all(|(g, t)| contribution(v as i64, t) - contribution(r.old, t) == need[g]) {
                single = Some(Path {
                    edits: vec![(id, d)],
                    movement: d.abs(),
                });
            }
        }
    }
    if let Some(p) = single {
        return Ok(p);
    }
    let mut low = vec![0; need.len()];
    let mut high = low.clone();
    let mut rows = Vec::new();
    for (id, r) in items.iter().enumerate() {
        if r.lo == r.hi {
            continue;
        }
        let mut limits = vec![];
        let mut cuts = vec![i128::from(r.lo), i128::from(r.hi) + 1];
        for (&g, &t) in r.groups.iter().zip(&thresholds[id]) {
            let old = contribution(r.old, t);
            let mut a = contribution(r.lo, t);
            let b = contribution(r.hi, t).max(a);
            if r.lo < t && t <= r.hi {
                cuts.push(t.into());
                a = a.min(t.into());
            }
            low[g] += a - old;
            high[g] += b - old;
            limits.push((g, t, old, a - old, b - old));
        }
        cuts.sort_unstable();
        cuts.dedup();
        rows.push((id, cuts, limits));
    }
    let feasible = |v: &[i128], lo: &[i128], hi: &[i128]| {
        v.iter()
            .enumerate()
            .all(|(i, n)| (lo[i]..=hi[i]).contains(n))
    };
    let impossible = "no feasible threshold adjustment within row bounds";
    if !feasible(&need, &low, &high) {
        return Err(impossible.into());
    }
    rows.sort_by_key(|(id, _, _)| i128::from(items[*id].hi) - i128::from(items[*id].lo));
    let mut states = BTreeMap::from([(need, Path::default())]);
    let mut work = 0usize;
    let mut best: Option<Path> = None;
    for (id, cuts, limits) in rows {
        for &(g, _, _, a, b) in &limits {
            low[g] -= a;
            high[g] -= b;
        }
        let mut next = BTreeMap::<Vec<i128>, Path>::new();
        for (state, path) in states {
            'band: for band in cuts.windows(2) {
                let (mut l, mut h) = (band[0], band[1] - 1);
                let mut active = false;
                for &(g, t, old, _, _) in &limits {
                    let n = state[g] + old;
                    if band[0] >= i128::from(t) {
                        active = true;
                        l = l.max(n - high[g]);
                        h = h.min(n - low[g]);
                    } else if !(low[g]..=high[g]).contains(&n) {
                        continue 'band;
                    }
                }
                if l > h {
                    continue;
                }
                let original = i128::from(items[id].old);
                if !active {
                    l = original.clamp(l, h);
                    h = l;
                }
                for v in l..=h {
                    work += 1;
                    if work > 2_000_000
                        || next.len() >= 100_000
                        || next.len().saturating_mul(state.len() + path.edits.len()) > 2_000_000
                    {
                        return Err("threshold search budget exceeded".into());
                    }
                    let mut rest = state.clone();
                    for &(g, t, old, _, _) in &limits {
                        rest[g] += old - contribution(v as i64, t);
                    }
                    let mut p = path.clone();
                    if v != original {
                        p.edits.push((id, v - original));
                        p.movement += (v - original).abs();
                    }
                    if best.as_ref().is_some_and(|b| b.cost() <= p.cost()) {
                        continue;
                    }
                    if rest.iter().all(|v| *v == 0) {
                        best = Some(p)
                    } else if next.get(&rest).is_none_or(|b| p.cost() < b.cost()) {
                        next.insert(rest, p);
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_signed_thresholds() {
        for a in -2..=3 {
            for b in -2..=3 {
                let items = [-1, 1].map(|old| Item {
                    old,
                    lo: -2,
                    hi: 2,
                    groups: vec![0, 1],
                    key: vec![],
                });
                let ts = [vec![a, b], vec![b, a]];
                let mut expected = BTreeMap::new();
                for x in -2..=2 {
                    for y in -2..=2 {
                        let target = [0, 1].map(|i| {
                            contribution(x, ts[0][i]) + contribution(y, ts[1][i])
                                - contribution(-1, ts[0][i])
                                - contribution(1, ts[1][i])
                        });
                        let cost = (
                            usize::from(x != -1) + usize::from(y != 1),
                            i128::from((x + 1).abs() + (y - 1).abs()),
                        );
                        expected
                            .entry(target)
                            .and_modify(|v: &mut (usize, i128)| *v = (*v).min(cost))
                            .or_insert(cost);
                    }
                }
                for i in -5..=5 {
                    for j in -5..=5 {
                        assert_eq!(
                            solve(&items, &ts, vec![i, j]).ok().map(|p| p.cost()),
                            expected.get(&[i, j]).copied()
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn large_threshold_exit() {
        let rows = [1_000_000_001, 1_000_000_001].map(|old| Item {
            old,
            lo: 0,
            hi: i64::MAX,
            groups: vec![0],
            key: vec![],
        });
        let p = solve(&rows, &[vec![1], vec![1_000_000_000]], vec![-1_000_000_001]).unwrap();
        assert_eq!(p.edits, vec![(1, -2)]);
    }
    #[test]
    fn billion_scale_compensation() {
        let n = 1_000_000_000;
        let rows = [vec![0, 1], vec![0], vec![1]].map(|groups| Item {
            old: 0,
            lo: -n,
            hi: n,
            groups,
            key: vec![],
        });
        assert_eq!(
            search(&rows, vec![1_500_000_000, 0], None, 0)
                .unwrap()
                .cost(),
            (3, 2_000_000_000)
        );
    }
}
