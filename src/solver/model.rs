use super::*;
use serde::Deserialize;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    goal: String,
    target: Vec<i64>,
    rank: Option<usize>,
    variables: Vec<Vec<Choice>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    delta: i64,
    effects: Vec<i64>,
}

pub(crate) fn command() -> Result<()> {
    configure()?;
    let model: Model = serde_json::from_reader(std::io::stdin().lock())?;
    let n = model.target.len();
    if n == 0 || n > 100_000 {
        return Err("expected 1..100000 target coordinates".into());
    }
    let goal = match (model.goal.as_str(), model.rank) {
        ("exact", None) => Goal::Exact,
        ("at_least", None) => Goal::Lead,
        ("rank", Some(k)) if (1..=n + 1).contains(&k) => Goal::Rank(k),
        _ => return Err("expected exact, at_least, or rank with a valid rank number".into()),
    };
    let mut domains = vec![];
    let mut cells = 0usize;
    for (id, choices) in model.variables.into_iter().enumerate() {
        cells = cells.saturating_add((choices.len() + 1).saturating_mul(n));
        if cells > 4_000_000 {
            return Err("model effect budget exceeded".into());
        }
        let mut effects = BTreeMap::from([(vec![0i128; n], 0i128)]);
        let mut seen = std::collections::BTreeSet::new();
        for choice in choices {
            if choice.effects.len() != n || choice.delta == 0 || !seen.insert(choice.delta) {
                return Err(
                    "expected unique nonzero deltas per variable and one effect per target".into(),
                );
            }
            let delta = i128::from(choice.delta);
            let diff = choice
                .effects
                .into_iter()
                .map(i128::from)
                .collect::<Vec<_>>();
            let d = effects.entry(diff).or_insert(delta);
            if delta.abs() < d.abs() {
                *d = delta
            }
        }
        if effects.len() > 1 {
            domains.push((id, effects))
        }
    }
    let target = model.target.into_iter().map(i128::from).collect::<Vec<_>>();
    let mut path = execute(domains, &target, goal)?;
    path.edits.sort_unstable();
    println!(
        "{}",
        serde_json::json!({"edits":path.edits,"movement":path.movement,"spill_bytes":spill_bytes()})
    );
    Ok(())
}
