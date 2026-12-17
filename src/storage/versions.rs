use super::*;

// A TableFile captures an immutable prefix and the deletion set visible at
// first access. INSERT and UPDATE only append. DDL and compaction disable
// this rebase path. A savepoint rollback never discards observed predicates.
pub(super) type Test = Box<dyn Fn(&Row) -> Result<bool>>;
pub(super) struct Observation {
    original: TableFile,
    filters: Vec<Test>,
}
pub(super) type Observations = BTreeMap<String, Observation>;

impl Observation {
    fn matching(&self, file: &mut TableFile, id: u64) -> Result<Vec<(usize, Row)>> {
        let mut matches = Vec::new();
        if id < file.count {
            for (offset, row) in file.read(id, None, usize::MAX)? {
                for test in &self.filters {
                    if test(&row)? {
                        matches.push((offset, row));
                        break;
                    }
                }
            }
        }
        Ok(matches)
    }
}

impl Store {
    pub fn require_table_validation(&self) {
        self.observations.replace(None);
    }

    pub fn observe(&self, table: &str, test: Option<Test>) -> Result<()> {
        let mut tracking = self.observations.borrow_mut();
        let Some(tables) = tracking.as_mut() else {
            return Ok(());
        };
        if !tables.contains_key(table) {
            tables.insert(
                table.to_owned(),
                Observation {
                    original: self.table_file(table)?,
                    filters: vec![],
                },
            );
        }
        if let Some(test) = test {
            tables.get_mut(table).unwrap().filters.push(test);
        }
        Ok(())
    }

    pub(super) fn merge_versions(&self, latest: &Store, table: &str) -> Result<bool> {
        let mut tracking = self.observations.borrow_mut();
        let Some(observed) = tracking.as_mut().and_then(|m| m.remove(table)) else {
            return Ok(false);
        };
        let mut current = latest.table_file(table)?;
        let mut original = self.segment_layout(table)?;
        original.count = observed.original.count;
        original.deleted.clone_from(&observed.original.deleted);
        // Compare both membership and complete row images. Even an empty
        // original range must be rechecked for phantoms on newly added pages.
        if !observed.filters.is_empty() {
            for id in 0..original.count.max(current.count) {
                if observed.matching(&mut original, id)? != observed.matching(&mut current, id)? {
                    return Ok(false);
                }
            }
        }
        if !self.writes.borrow().contains(table) {
            return Ok(true);
        }
        let mut mine = self.table_file(table)?;
        let end = original
            .count
            .checked_mul(PAGE_SIZE as u64)
            .ok_or("page limit exceeded")?;
        let removed: Vec<_> = mine
            .deleted
            .difference(&original.deleted)
            .copied()
            .filter(|p| *p < end)
            .collect();
        // Never reuse private page numbers: concurrent appends can have
        // identical offsets. Repack only the live tail and rebuild its indexes.
        let mut appended = Vec::new();
        for id in original.count..mine.count {
            appended.extend(
                mine.read(id, None, usize::MAX)?
                    .into_iter()
                    .map(|(_, row)| row),
            );
        }
        if !removed.is_empty() {
            latest.apply_changes(table, &removed, &appended)?;
        } else if !appended.is_empty() {
            latest.insert(table, &appended)?;
        }
        Ok(true)
    }
}
