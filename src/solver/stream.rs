//! Streamed mixed integer targets. The disk model is also the identity
//! of the checkpoint set. Compare bytes before accepting any saved layer.
use super::{Frontier, Path, Result, account, limits};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path as FsPath,
};
use tempfile::NamedTempFile;
mod layers;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    #[serde(default)]
    exact: Vec<i64>,
    #[serde(default)]
    shared_first: bool,
    #[serde(default)]
    minimum: Vec<i64>,
    #[serde(default)]
    gaps: Vec<i64>,
    rank: usize,
    #[serde(default)]
    links: Vec<usize>,
    #[serde(default)]
    profiles: Vec<Vec<i64>>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    delta: i64,
    effects: Vec<i64>,
}
type Variable = (usize, Vec<Choice>);
#[derive(Default)]
struct Part {
    dims: Vec<usize>,
    offsets: Vec<u64>,
}
fn root(p: &mut [usize], mut x: usize) -> usize {
    while p[x] != x {
        p[x] = p[p[x]];
        x = p[x]
    }
    x
}
struct Builder {
    shared: bool,
    parent: Vec<usize>,
    index: Vec<(usize, u64)>,
    file: BufWriter<NamedTempFile>,
    offset: u64,
}
impl Builder {
    fn append(&mut self, v: &impl Serialize) -> Result<()> {
        let mut bytes = serde_json::to_vec(v)?;
        bytes.push(b'\n');
        account(bytes.len())?;
        self.file.write_all(&bytes)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }
    fn add(&mut self, id: usize, choices: Vec<Choice>) -> Result<()> {
        let mut first = None;
        let mut touches_shared = false;
        let mut seen = BTreeSet::new();
        for c in &choices {
            if c.delta == 0 || !seen.insert(c.delta) || c.effects.len() != self.parent.len() {
                return Err("invalid stream choice".into());
            }
            for (j, x) in c.effects.iter().enumerate() {
                if *x != 0 {
                    if self.shared && j == 0 {
                        touches_shared = true;
                        continue;
                    }
                    let r = root(&mut self.parent, j);
                    let a = *first.get_or_insert(r);
                    self.parent[r] = a;
                }
            }
        }
        if let Some(a) = first.or(touches_shared.then_some(0)) {
            self.index.push((a, self.offset));
            self.append(&(id, choices))?;
        }
        Ok(())
    }
}
// Fact -> link -> profile is a pair of dense, many-to-one inner joins.
// For identical nonnegative effects, more than cap copies can never help:
// either an equality overflows or every affected inequality is saturated.
fn join(spec: &Spec, path: &FsPath, b: &mut Builder) -> Result<usize> {
    if spec.links.iter().any(|&p| p >= spec.profiles.len()) || spec.exact.iter().any(|x| *x < 0) {
        return Err("invalid join dimensions or negative exact target".into());
    }
    let mut caps = vec![];
    for profile in &spec.profiles {
        if profile.len() != b.parent.len() || profile.iter().any(|x| *x < 0) {
            return Err("expected nonnegative profile of target width".into());
        }
        let bound = profile
            .iter()
            .zip(&spec.exact)
            .filter(|(x, _)| **x > 0)
            .map(|(x, t)| t / x)
            .min();
        let cap = bound.unwrap_or_else(|| {
            profile
                .iter()
                .skip(spec.exact.len())
                .zip(spec.minimum.iter().chain(&spec.gaps))
                .filter(|(x, _)| **x > 0)
                .map(|(x, t)| t.max(&0) / x + i64::from(*t > 0 && t % x != 0))
                .max()
                .unwrap_or(0)
        });
        caps.push(usize::try_from(cap)?);
    }
    let mut heaps = vec![BinaryHeap::new(); caps.len()];
    let mut input = File::open(path)?;
    input.lock_shared()?;
    let len = input.metadata()?.len();
    if len % 8 != 0 {
        return Err("truncated join facts".into());
    }
    let rows = usize::try_from(len / 8)?;
    let mut buf = vec![0; 8 * 65536];
    let mut retained = 0usize;
    for start in (0..rows).step_by(65536) {
        let chunk = &mut buf[..(rows - start).min(65536) * 8];
        input.read_exact(chunk)?;
        for (j, row) in chunk.chunks_exact(8).enumerate() {
            let key = u32::from_le_bytes(row[..4].try_into()?) as usize;
            let cost = u32::from_le_bytes(row[4..].try_into()?);
            let &p = spec.links.get(key).ok_or("missing join key")?;
            if cost == 0 {
                return Err("zero join delta".into());
            }
            let item = (cost, start + j);
            let h = &mut heaps[p];
            if h.len() < caps[p] {
                retained += 1;
                if retained > 4_000_000 {
                    return Err("join representative budget exceeded".into());
                }
                h.push(item)
            } else if h.peek().is_some_and(|x| item < *x) {
                *h.peek_mut().unwrap() = item
            }
        }
    }
    for (p, h) in heaps.into_iter().enumerate() {
        for (cost, id) in h.into_sorted_vec() {
            b.add(
                id,
                vec![Choice {
                    delta: cost.into(),
                    effects: spec.profiles[p].clone(),
                }],
            )?
        }
    }
    Ok(rows)
}
fn install(mut tmp: NamedTempFile, dir: &FsPath) -> Result<File> {
    let path = dir.join("stream-v1.model");
    tmp.as_file().sync_all()?;
    if !path.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("stream-v1-") && s.ends_with(".state") {
                return Err("missing checkpoint model".into());
            }
        }
        tmp.persist_noclobber(&path)?;
        crate::storage::sync_directory(dir)?;
    } else {
        tmp.rewind()?;
        let mut old = File::open(&path)?;
        let mut a = [0; 65536];
        let mut b = [0; 65536];
        loop {
            let n = tmp.read(&mut a)?;
            if n == 0 {
                break;
            }
            old.read_exact(&mut b[..n])?;
            if a[..n] != b[..n] {
                return Err("checkpoint model changed; use a fresh directory".into());
            }
        }
        if old.read(&mut b)? != 0 {
            return Err("checkpoint model length changed".into());
        }
    }
    Ok(File::open(path)?)
}

// The first equality can act as a separator. Keep one optimum per
// (opponents still ahead, contribution to the shared equality).
type Summary = BTreeMap<(usize, i128), Path>;
fn keep(m: &mut Summary, n: (usize, i128), p: Path) {
    if m.get(&n).is_none_or(|q| p.cost() < q.cost()) {
        m.insert(n, p);
    }
}
pub(crate) fn command(input: &FsPath, dir: &FsPath, facts: Option<&FsPath>) -> Result<()> {
    super::configure()?;
    fs::create_dir_all(dir)?;
    let guard = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("stream.lock"))?;
    guard
        .try_lock()
        .map_err(|_| "cannot lock stream workspace")?;
    let model = File::open(input)?;
    model.lock_shared()?;
    let mut lines = BufReader::new(model).lines();
    let spec: Spec = serde_json::from_str(&lines.next().ok_or("missing stream spec")??)?;
    let target = spec
        .exact
        .iter()
        .chain(&spec.minimum)
        .chain(&spec.gaps)
        .map(|&x| i128::from(x))
        .collect::<Vec<_>>();
    let n = target.len();
    if !(1..=100000).contains(&n) || !(1..=spec.gaps.len() + 1).contains(&spec.rank) {
        return Err("invalid stream target or rank".into());
    }
    if spec.shared_first && spec.exact.is_empty() {
        return Err("shared_first requires an equality".into());
    }
    let mut b = Builder {
        shared: spec.shared_first,
        parent: (0..n).collect(),
        index: vec![],
        file: BufWriter::new(NamedTempFile::new_in(dir)?),
        offset: 0,
    };
    b.append(&spec)?;
    let mut rows = 0;
    if let Some(path) = facts {
        if lines.next().is_some() {
            return Err("unexpected extra rows with join facts".into());
        }
        rows = join(&spec, path, &mut b)?;
    } else {
        if !spec.links.is_empty() || !spec.profiles.is_empty() {
            return Err("expected join facts file".into());
        }
        for line in lines {
            b.add(rows, serde_json::from_str(&line?)?)?;
            rows += 1;
        }
    }
    b.append(&rows)?;
    let mut parts = BTreeMap::<usize, Part>::new();
    for j in 0..n {
        parts
            .entry(root(&mut b.parent, j))
            .or_default()
            .dims
            .push(j)
    }
    let variables = b.index.len();
    for (a, offset) in b.index {
        parts
            .get_mut(&root(&mut b.parent, a))
            .unwrap()
            .offsets
            .push(offset)
    }
    if spec.shared_first {
        for (&id, part) in &mut parts {
            if id != 0 && !part.offsets.is_empty() {
                part.dims.push(0)
            }
        }
    }
    let file = install(b.file.into_inner()?, dir)?;
    let mut reader = BufReader::new(file);
    let mut global = BTreeMap::from([((0, 0i128), Path::default())]);
    let mut combinations = 0usize;
    let mut stats = layers::Stats::default();
    let mut fixed = 0;
    for (&id, part) in &parts {
        if part.offsets.is_empty() {
            let j = part.dims[0];
            if spec.shared_first && j == 0 {
                continue;
            }
            if j < spec.exact.len() {
                if target[j] != 0 {
                    return Err("infeasible stream equality".into());
                }
            } else if j < spec.exact.len() + spec.minimum.len() {
                if target[j] > 0 {
                    return Err("infeasible stream minimum".into());
                }
            } else {
                fixed += usize::from(target[j] > 0)
            }
            continue;
        }
        let local = layers::solve(
            &mut reader,
            dir.join(format!("stream-v1-{id}.state")).as_path(),
            part,
            &target,
            &spec,
            &mut stats,
        )?;
        let mut next = BTreeMap::new();
        for ((a, x), left) in &global {
            for ((b, y), right) in &local {
                combinations += 1;
                if combinations > limits().steps {
                    return Err("stream coordination budget exceeded".into());
                }
                if a + b >= spec.rank {
                    continue;
                }
                let mut p = left.clone();
                p.edits.extend_from_slice(&right.edits);
                p.movement += right.movement;
                keep(&mut next, (a + b, x + y), p);
            }
        }
        global = next;
        if global.is_empty() {
            return Err("infeasible stream component".into());
        }
    }
    let amount = if spec.shared_first { target[0] } else { 0 };
    let mut path = spec
        .rank
        .checked_sub(fixed + 1)
        .and_then(|k| global.remove(&(k, amount)))
        .ok_or("infeasible stream rank")?;
    path.edits.sort_unstable();
    println!(
        "{}",
        serde_json::json!({"rows":rows,"variables":variables,"components":parts.values().filter(|p|!p.offsets.is_empty()).count(),"resumed_layers":stats.reused,"combinations":combinations,"steps":stats.steps,"spill_bytes":super::spill_bytes(),"edits":path.edits,"movement":path.movement})
    );
    Ok(())
}
