use super::*;

// A stable logical key names the row across immutable file generations.
// Preserve the FIRST observed version across repeated edits and savepoint rollback.
type Image = (u64, Row);
type Versions = BTreeMap<Value, Option<Image>>;
pub(super) type Points = BTreeMap<String, (usize, Versions)>;

impl Store {
    pub fn require_table_validation(&self) {
        self.points.replace(None);
    }

    fn images(&self, table: &str, column: usize, keys: &Versions) -> Result<Versions> {
        let mut result: Versions = keys.keys().cloned().map(|k| (k, None)).collect();
        let mut ranges = BTreeMap::new();
        if keys.len() <= 256 && keys.keys().all(|k| matches!(k, Value::Int(_))) {
            ranges.insert(
                column,
                keys.keys()
                    .filter_map(|k| {
                        if let Value::Int(n) = k {
                            Some((*n, *n))
                        } else {
                            None
                        }
                    })
                    .collect(),
            );
        }
        self.visit_records(table, ranges, None, &mut |pointer, row| {
            if let Some(slot) = result.get_mut(&row[column]) {
                *slot = Some((pointer, row));
            }
            Ok(())
        })?;
        Ok(result)
    }

    pub fn track_read(&self, table: &str, column: usize, key: &Value) -> Result<()> {
        {
            let tracking = self.points.borrow();
            let Some(points) = tracking.as_ref() else {
                return Ok(());
            };
            if let Some((c, seen)) = points.get(table)
                && *c == column
                && seen.contains_key(key)
            {
                return Ok(());
            }
        }
        if self.rules(table)?.primary.as_deref() != Some(&[column]) {
            self.require_table_validation();
            return Ok(());
        }
        let mut images = self.images(table, column, &BTreeMap::from([(key.clone(), None)]))?;
        self.track_point(table, column, key, images.remove(key).flatten())
    }

    pub fn track_insert(&self, table: &str, rows: &[Row]) -> Result<()> {
        if self.points.borrow().is_none() {
            return Ok(());
        }
        let Some(primary) = self.rules(table)?.primary else {
            self.require_table_validation();
            return Ok(());
        };
        if primary.len() != 1 {
            self.require_table_validation();
            return Ok(());
        }
        let column = primary[0];
        for row in rows {
            let Some(key) = row.get(column) else {
                return Err("missing primary key".into());
            };
            // A successful INSERT proves this key was absent unless already touched.
            self.track_point(table, column, key, None)?;
        }
        Ok(())
    }

    pub fn track_point(
        &self,
        table: &str,
        column: usize,
        key: &Value,
        before: Option<(u64, Row)>,
    ) -> Result<()> {
        let mut tracking = self.points.borrow_mut();
        let Some(points) = tracking.as_mut() else {
            return Ok(());
        };
        if !points.contains_key(table) && self.rules(table)?.primary.as_deref() != Some(&[column]) {
            *tracking = None;
            return Ok(());
        }
        let (pk, versions) = points
            .entry(table.to_owned())
            .or_insert_with(|| (column, BTreeMap::new()));
        if column != *pk {
            *tracking = None;
            return Ok(());
        }
        versions.entry(key.clone()).or_insert(before);
        Ok(())
    }

    pub(super) fn merge_points(&self, latest: &Store, table: &str) -> Result<bool> {
        let tracking = self.points.borrow();
        let Some((column, base)) = tracking.as_ref().and_then(|p| p.get(table)) else {
            return Ok(false);
        };
        if &latest.images(table, *column, base)? != base {
            return Ok(false);
        }
        let mine = self.images(table, *column, base)?;
        let mut deletes = Vec::new();
        let mut replacements = Vec::new();
        for (key, after) in mine {
            let before = &base[&key];
            if before == &after {
                continue;
            }
            if let Some((pointer, _)) = before {
                deletes.push(*pointer);
            }
            if let Some((_, row)) = after {
                replacements.push(row);
            }
        }
        if deletes.is_empty() {
            if !replacements.is_empty() {
                latest.insert(table, &replacements)?;
            }
        } else {
            latest.apply_changes(table, &deletes, &replacements)?;
        }
        Ok(true)
    }
}
