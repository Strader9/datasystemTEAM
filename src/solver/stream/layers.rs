use super::*;
#[derive(Default)]
pub(super) struct Stats {
    pub steps: usize,
    pub reused: usize,
}
fn save(path: &FsPath, layer: usize, states: Frontier) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(path.parent().unwrap())?;
    let mut out = BufWriter::new(&mut tmp);
    let mut crc = crc32fast::Hasher::new();
    let header = (layer as u64).to_le_bytes();
    crc.update(&header);
    account(12)?;
    out.write_all(&[0; 4])?;
    out.write_all(&header)?;
    states.visit(|s, p| {
        let mut line = serde_json::to_vec(&(s, p))?;
        line.push(b'\n');
        account(line.len())?;
        crc.update(&line);
        out.write_all(&line)?;
        Ok(())
    })?;
    out.flush()?;
    drop(out);
    tmp.rewind()?;
    tmp.write_all(&crc.finalize().to_le_bytes())?;
    tmp.as_file().sync_all()?;
    crate::storage::wal::replace(tmp, path)?;
    crate::storage::sync_directory(path.parent().unwrap())?;
    Ok(())
}
fn load(path: &FsPath, width: usize) -> Result<(usize, Frontier)> {
    let mut input = BufReader::new(File::open(path)?);
    let mut expected = [0; 4];
    let mut header = [0; 8];
    input.read_exact(&mut expected)?;
    input.read_exact(&mut header)?;
    let mut crc = crc32fast::Hasher::new();
    crc.update(&header);
    let mut states = Frontier::new(limits().states);
    let mut line = vec![];
    while input.read_until(b'\n', &mut line)? > 0 {
        crc.update(&line);
        let (key, p): (Vec<i128>, Path) = serde_json::from_slice(&line)?;
        if key.len() != width {
            return Err("invalid checkpoint width".into());
        }
        states.insert(key, p)?;
        line.clear()
    }
    if expected != crc.finalize().to_le_bytes() {
        return Err("stream checkpoint checksum mismatch".into());
    }
    Ok((usize::try_from(u64::from_le_bytes(header))?, states))
}
fn bounds(choices: &[Choice], dims: &[usize], lo: &mut [i128], hi: &mut [i128], sign: i128) {
    for (j, &i) in dims.iter().enumerate() {
        let (a, b) = choices.iter().fold((0i64, 0i64), |(a, b), c| {
            (a.min(c.effects[i]), b.max(c.effects[i]))
        });
        lo[j] += sign * i128::from(a);
        hi[j] += sign * i128::from(b);
    }
}
// Clip only residuals indistinguishable for all remaining assignments.
fn normalize(key: &mut [i128], dims: &[usize], lo: &[i128], hi: &[i128], spec: &Spec) -> bool {
    let mut forced = 0;
    for (j, &i) in dims.iter().enumerate() {
        if spec.shared_first && i == 0 {
            continue;
        }
        if i < spec.exact.len() {
            if key[j] < lo[j] || key[j] > hi[j] {
                return false;
            }
        } else {
            if key[j] > hi[j] {
                if i < spec.exact.len() + spec.minimum.len() {
                    return false;
                }
                forced += 1;
                key[j] = hi[j] + 1;
            }
            key[j] = key[j].max(lo[j]);
        }
    }
    forced < spec.rank
}
pub(super) fn solve(
    reader: &mut BufReader<File>,
    path: &FsPath,
    part: &Part,
    target: &[i128],
    spec: &Spec,
    stats: &mut Stats,
) -> Result<Summary> {
    let dims = &part.dims;
    let (mut layer, mut states) = if path.try_exists()? {
        let saved = load(path, dims.len())?;
        if saved.0 > part.offsets.len() {
            return Err("invalid checkpoint position".into());
        }
        stats.reused += saved.0;
        saved
    } else {
        (
            0,
            Frontier::start(dims.iter().map(|&i| target[i]).collect(), limits().states),
        )
    };
    let mut line = String::new();
    let mut lo = vec![0; dims.len()];
    let mut hi = lo.clone();
    for &offset in &part.offsets[layer..] {
        reader.seek(SeekFrom::Start(offset))?;
        line.clear();
        reader.read_line(&mut line)?;
        let (_, choices): Variable = serde_json::from_str(&line)?;
        bounds(&choices, dims, &mut lo, &mut hi, 1);
    }
    while layer < part.offsets.len() {
        reader.seek(SeekFrom::Start(part.offsets[layer]))?;
        line.clear();
        reader.read_line(&mut line)?;
        let (id, choices): Variable = serde_json::from_str(&line)?;
        bounds(&choices, dims, &mut lo, &mut hi, -1);
        let mut next = Frontier::new(limits().states);
        states.visit(|mut s, p| {
            for choice in &choices {
                stats.steps += 1;
                if stats.steps > limits().steps {
                    return Err(
                        "stream search budget exceeded; resume with a larger step budget".into(),
                    );
                }
                let mut key = dims
                    .iter()
                    .zip(&s)
                    .map(|(&i, &r)| r - i128::from(choice.effects[i]))
                    .collect::<Vec<_>>();
                if !normalize(&mut key, dims, &lo, &hi, spec) {
                    continue;
                }
                let delta = i128::from(choice.delta);
                let mut q = p.clone();
                q.edits.push((id, delta));
                q.movement += delta.abs();
                next.insert(key, q)?;
            }
            if normalize(&mut s, dims, &lo, &hi, spec) {
                next.insert(s, p)?
            }
            Ok(())
        })?;
        layer += 1;
        save(path, layer, next)?;
        crate::storage::failpoint("after_solver_checkpoint");
        states = load(path, dims.len())?.1;
    }
    let mut local = BTreeMap::new();
    states.visit(|s, p| {
        let mut ahead = 0;
        for (&i, &r) in dims.iter().zip(&s) {
            if spec.shared_first && i == 0 {
                continue;
            }
            if i < spec.exact.len() {
                if r != 0 {
                    return Ok(());
                }
            } else if i < spec.exact.len() + spec.minimum.len() {
                if r > 0 {
                    return Ok(());
                }
            } else {
                ahead += usize::from(r > 0)
            }
        }
        let amount = if spec.shared_first {
            target[0] - s[dims.len() - 1]
        } else {
            0
        };
        keep(&mut local, (ahead, amount), p);
        Ok(())
    })?;
    Ok(local)
}
