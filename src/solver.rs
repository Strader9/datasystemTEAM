//! SQL-independent executor for discrete effects and integer target vectors.
use std::{cell::Cell, collections::BTreeMap};
mod domains;
mod frontier;
mod model;
#[cfg(not(target_os = "wasi"))]
pub(crate) mod quota;
#[cfg(not(target_os = "wasi"))]
pub(crate) mod stream;
pub(crate) use frontier::Frontier;
pub(crate) use model::command;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Path {
    pub edits: Vec<(usize, i128)>,
    pub movement: i128,
}
impl Path {
    pub fn cost(&self) -> (usize, i128) {
        (self.edits.len(), self.movement)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub states: usize,
    pub steps: usize,
    disk: usize,
    domain_cells: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            states: crate::platform::default_limit(100_000, 2048),
            steps: 10_000_000,
            disk: 1 << 30,
            domain_cells: crate::platform::default_limit(500_000, 32768),
        }
    }
}
thread_local! {
    static SETTINGS:Cell<Limits>=Cell::new(Limits::default());
    static BYTES:Cell<usize>=const{Cell::new(0)};
}
pub(crate) fn configure() -> Result<()> {
    let mut cfg = Limits::default();
    for (key, out) in [
        ("DATASYSTEM_SOLVER_DOMAIN_CELLS", &mut cfg.domain_cells),
        ("DATASYSTEM_SOLVER_STATES", &mut cfg.states),
        ("DATASYSTEM_SOLVER_STEPS", &mut cfg.steps),
        ("DATASYSTEM_SOLVER_SPILL_BYTES", &mut cfg.disk),
    ] {
        if let Ok(s) = std::env::var(key) {
            *out = s.parse()?;
            if *out == 0 {
                return Err(format!("{key} must be positive").into());
            }
        }
    }
    SETTINGS.set(cfg);
    BYTES.set(0);
    Ok(())
}
pub(crate) fn limits() -> Limits {
    SETTINGS.get()
}
pub(crate) fn spill_bytes() -> usize {
    BYTES.get()
}
fn account(n: usize) -> Result<()> {
    let next = BYTES.get().checked_add(n).ok_or("solver spill overflow")?;
    if next > limits().disk {
        return Err("solver spill budget exceeded".into());
    }
    BYTES.set(next);
    Ok(())
}

pub(crate) type Domain = (usize, BTreeMap<Vec<i128>, i128>);
#[derive(Clone, Copy)]
pub(crate) enum Goal {
    Exact,
    Lead,
    Rank(usize),
}
impl Goal {
    pub fn done(self, s: &[i128]) -> bool {
        match self {
            Self::Exact => s.iter().all(|&n| n == 0),
            Self::Lead => s.iter().all(|&n| n <= 0),
            Self::Rank(k) => s.iter().filter(|&&n| n > 0).count() + 1 == k,
        }
    }
}
fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b)
    }
    a
}

// Each domain includes a zero effect. A remaining exact target must
// be divisible by the gcd of all remaining effects in its coordinate.
pub(crate) fn execute(domains: Vec<Domain>, need: &[i128], goal: Goal) -> Result<Path> {
    if goal.done(need) {
        return Ok(Path::default());
    }
    let mut low = vec![0i128; need.len()];
    let mut high = low.clone();
    let mut rows = Vec::with_capacity(domains.len());
    for (id, effects) in domains {
        let mut min = vec![0; need.len()];
        let mut max = min.clone();
        for diff in effects.keys() {
            for (i, &n) in diff.iter().enumerate() {
                min[i] = min[i].min(n);
                max[i] = max[i].max(n)
            }
        }
        for i in 0..need.len() {
            low[i] += min[i];
            high[i] += max[i]
        }
        rows.push((id, effects, min, max));
    }
    let exact = matches!(goal, Goal::Exact);
    let rank = if let Goal::Rank(k) = goal {
        Some(k)
    } else {
        None
    };
    let mut best: Option<Path> = None;
    let limits = limits();
    // Incremental interval propagation. Exclude this variable's contribution
    // when testing a choice, then immediately tighten bounds for later rows.
    // Keep the implicit zero so early termination remains valid. A bounded
    // pass count only weakens pruning, never changes feasibility.
    for _ in 0..8 {
        let mut changed = false;
        for (_, effects, min, max) in &mut rows {
            let before = effects.len();
            effects.retain(|diff, d| {
                if *d == 0 {
                    return true;
                }
                let mut ahead = 0;
                let mut possible = 0;
                for i in 0..need.len() {
                    let rest = need[i] - diff[i];
                    let floor = low[i] - min[i];
                    if rest > high[i] - max[i] {
                        if rank.is_none() {
                            return false;
                        }
                        ahead += 1;
                    }
                    if exact && rest < floor {
                        return false;
                    }
                    possible += usize::from(rest > floor);
                }
                rank.is_none_or(|k| ahead < k && possible + 1 >= k)
            });
            if effects.len() == before {
                continue;
            }
            for i in 0..need.len() {
                let (a, b) = effects
                    .keys()
                    .fold((0i128, 0i128), |(a, b), x| (a.min(x[i]), b.max(x[i])));
                changed |= a != min[i] || b != max[i];
                low[i] += a - min[i];
                high[i] += b - max[i];
                min[i] = a;
                max[i] = b;
            }
        }
        if !changed {
            break;
        }
    }
    rows.retain(|r| r.1.len() > 1);
    rows.sort_by_key(|r| r.1.len());
    let mut suffix = vec![];
    if exact {
        let mut divisors = vec![0; need.len()];
        for (_, effects, _, _) in rows.iter().rev() {
            suffix.push(divisors.clone());
            for effect in effects.keys() {
                for (g, x) in divisors.iter_mut().zip(effect) {
                    *g = gcd(*g, x.unsigned_abs())
                }
            }
        }
        if divisors
            .iter()
            .zip(need)
            .any(|(&g, &n)| g > 1 && n.unsigned_abs() % g != 0)
        {
            return Err("no feasible rejoin adjustment".into());
        }
    }
    if need
        .iter()
        .enumerate()
        .any(|(i, &n)| rank.is_none() && (n > high[i] || exact && n < low[i]))
    {
        return Err("no feasible rejoin adjustment".into());
    }
    let mut states = Frontier::start(need.to_vec(), limits.states);
    let mut work = 0usize;
    let mut disk = domains::Domains::prepare(&mut rows, limits.domain_cells)?;
    for (id, mut effects, min, max) in rows {
        disk.load(need.len(), &mut effects)?;
        for i in 0..need.len() {
            low[i] -= min[i];
            high[i] -= max[i]
        }
        let mut next = Frontier::new(limits.states);
        let divisors = suffix.pop();
        states.visit(|state, p| {
            'choice: for (diff, &d) in &effects {
                work += 1;
                if work > limits.steps {
                    return Err("rejoin search budget exceeded".into());
                }
                let cost = (p.edits.len() + usize::from(d != 0), p.movement + d.abs());
                if best.as_ref().is_some_and(|b| b.cost() <= cost) {
                    continue;
                }
                let mut rest = state.clone();
                let mut ahead = 0;
                let mut possible = 0;
                for i in 0..rest.len() {
                    rest[i] -= diff[i];
                    if let Some(gs) = &divisors
                        && gs[i] > 1
                        && rest[i].unsigned_abs() % gs[i] != 0
                    {
                        continue 'choice;
                    }
                    if rest[i] > high[i] {
                        if rank.is_none() {
                            continue 'choice;
                        }
                        ahead += 1;
                        rest[i] = high[i] + 1;
                    }
                    if rest[i] > low[i] {
                        possible += 1
                    }
                    if rest[i] < low[i] {
                        if exact {
                            continue 'choice;
                        }
                        rest[i] = low[i];
                    }
                }
                if rank.is_some_and(|k| ahead >= k || possible + 1 < k) {
                    continue;
                }
                if next.get(&rest).is_some_and(|b| b.cost() <= cost) {
                    continue;
                }
                let mut path = p.clone();
                if d != 0 {
                    path.edits.push((id, d));
                    path.movement += d.abs()
                }
                if goal.done(&rest) {
                    best = Some(path)
                } else {
                    next.insert(rest, path)?;
                }
            }
            Ok(())
        })?;
        states = next;
        if states.is_empty() {
            break;
        }
    }
    best.ok_or_else(|| "no feasible rejoin adjustment".into())
}
