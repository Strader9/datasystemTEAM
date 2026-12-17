use super::*;

const SAMPLE: usize = 2048;
type Candidate = (usize, Vec<(i64, i64)>);

#[derive(Serialize, Deserialize)]
struct Distribution {
    rows: u64,
    samples: BTreeMap<usize, Vec<i64>>,
}

impl Store {
    pub fn join_statistics(&self, table: &str) -> Result<(f64, BTreeMap<usize, Vec<i64>>)> {
        match fs::read(self.path(table, "stats")) {
            Ok(bytes) => {
                let stats: Distribution = serde_json::from_slice(&bytes)?;
                Ok((stats.rows as f64, stats.samples))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Fallback for an unanalyzed table, in units of 128 rows per page.
                Ok((self.page_count(table)? as f64 * 128.0, BTreeMap::new()))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn analyze(&self, table: &str) -> Result<u64> {
        let columns = self.schema(table)?;
        let mut stats = Distribution {
            rows: 0,
            samples: columns
                .iter()
                .enumerate()
                .filter(|(_, c)| c.kind == Kind::Int)
                .map(|(i, _)| (i, Vec::new()))
                .collect(),
        };
        // Deterministic reservoir: avoid bias from physically ordered rows.
        let mut seed = 0x6173_1d42_2026_12abu64;
        self.visit(table, IndexRanges::new(), None, &mut |row| {
            stats.rows += 1;
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let i = if stats.rows <= SAMPLE as u64 {
                stats.rows - 1
            } else {
                seed % stats.rows
            };
            if i < SAMPLE as u64 {
                for (&column, values) in &mut stats.samples {
                    let Value::Int(n) = row[column] else {
                        return Err("invalid integer column".into());
                    };
                    if stats.rows <= SAMPLE as u64 {
                        values.push(n);
                    } else {
                        values[i as usize] = n;
                    }
                }
            }
            Ok(())
        })?;
        for sample in stats.samples.values_mut() {
            sample.sort_unstable();
        }
        let mut file = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut file, &stats)?;
        file.as_file().sync_all()?;
        file.persist(self.path(table, "stats"))?;
        self.writes.borrow_mut().insert(table.to_owned());
        Ok(stats.rows)
    }

    pub(super) fn plan_ranges(
        &self,
        table: &str,
        ranges: IndexRanges,
        scan: &mut ScanStats,
    ) -> Result<Vec<Candidate>> {
        if ranges.is_empty() {
            return Ok(Vec::new());
        }
        let stats: Distribution = match fs::read(self.path(table, "stats")) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ranges.into_iter().collect());
            }
            Err(e) => return Err(e.into()),
        };
        let mut plans = Vec::new();
        for (column, bounds) in ranges {
            if !self.index_path(table, column).try_exists()? {
                continue;
            }
            let Some(sample) = stats.samples.get(&column) else {
                continue;
            };
            let hits: usize = bounds
                .iter()
                .map(|(lo, hi)| {
                    let from = sample.partition_point(|x| x < lo);
                    let to = sample.partition_point(|x| x <= hi);
                    to.saturating_sub(from)
                })
                .sum();
            let estimate = (hits as u128 * stats.rows as u128 / sample.len().max(1) as u128) as u64;
            plans.push((estimate, column, bounds));
        }
        // Cardinalities only rank alternative access paths. The executor always
        // evaluates the original predicate, even for a zero-hit sample.
        plans.sort_by_key(|(n, c, b)| (*n, b.len(), *c));
        scan.estimate = plans.first().map(|(n, c, _)| (*c, *n));
        Ok(plans.into_iter().map(|(_, c, b)| (c, b)).collect())
    }
}
