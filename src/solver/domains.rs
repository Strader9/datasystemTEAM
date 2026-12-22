//! Store ordered alternatives in a single sequential file during DP.
//! Width and counts stay in memory, so the decoder never trusts a disk length.
use super::{Result, account};
use std::io::{BufReader, BufWriter, Read, Seek, Write};
type Effects = std::collections::BTreeMap<Vec<i128>, i128>;
type Row = (usize, Effects, Vec<i128>, Vec<i128>);
pub(super) struct Domains {
    input: Option<BufReader<tempfile::NamedTempFile>>,
    counts: Vec<usize>,
}
impl Domains {
    pub(super) fn prepare(rows: &mut [Row], threshold: usize) -> Result<Self> {
        let cells = rows.iter().fold(0usize, |n, (_, effects, min, _)| {
            n.saturating_add(effects.len().saturating_mul(min.len() + 1))
        });
        if cells <= threshold {
            return Ok(Self {
                input: None,
                counts: vec![],
            });
        }
        let mut file = tempfile::Builder::new()
            .prefix("scale-domains-")
            .tempfile()?;
        let mut output = BufWriter::new(&mut file);
        let mut counts = Vec::with_capacity(rows.len());
        let mut bytes = vec![];
        for (_, effects, _, _) in rows {
            counts.push(effects.len());
            let mut hash = crc32fast::Hasher::new();
            for (key, d) in std::mem::take(effects) {
                bytes.clear();
                for n in key.into_iter().chain([d]) {
                    bytes.extend_from_slice(&n.to_le_bytes())
                }
                account(bytes.len())?;
                hash.update(&bytes);
                output.write_all(&bytes)?;
            }
            account(4)?;
            output.write_all(&hash.finalize().to_le_bytes())?;
        }
        output.flush()?;
        drop(output);
        file.rewind()?;
        counts.reverse();
        Ok(Self {
            input: Some(BufReader::new(file)),
            counts,
        })
    }
    pub(super) fn load(&mut self, width: usize, effects: &mut Effects) -> Result<()> {
        let Some(input) = self.input.as_mut() else {
            return Ok(());
        };
        let mut hash = crc32fast::Hasher::new();
        let mut bytes = vec![0; 16 * (width + 1)];
        for _ in 0..self.counts.pop().unwrap() {
            input.read_exact(&mut bytes)?;
            hash.update(&bytes);
            let mut numbers = bytes
                .chunks_exact(16)
                .map(|b| i128::from_le_bytes(b.try_into().unwrap()));
            let d = numbers.next_back().unwrap();
            effects.insert(numbers.collect(), d);
        }
        let mut crc = [0; 4];
        input.read_exact(&mut crc)?;
        if hash.finalize().to_le_bytes() != crc {
            return Err("solver domain checksum mismatch".into());
        }
        Ok(())
    }
}
