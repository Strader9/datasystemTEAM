use super::*;
use crate::query::{identifier, table_name};
use sqlparser::ast::{ColumnOption, CreateTable, Ident, ReferentialAction, TableConstraint};

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Rules {
    pub primary: Option<Vec<usize>>,
    unique: Vec<Vec<usize>>,
    foreign: Vec<Foreign>,
}

#[derive(Serialize, Deserialize)]
struct Foreign {
    local: Vec<usize>,
    table: String,
    target: Vec<usize>,
}

fn positions(columns: &[Column], ids: &[Ident]) -> Result<Vec<usize>> {
    let mut keys = Vec::new();
    for id in ids {
        let index = columns
            .iter()
            .position(|c| c.name == identifier(id))
            .ok_or_else(|| format!("unknown key column {id}"))?;
        if keys.contains(&index) {
            return Err("duplicate key column".into());
        }
        keys.push(index);
    }
    if keys.is_empty() {
        return Err("empty key".into());
    }
    Ok(keys)
}

impl Rules {
    fn key(&mut self, cols: Vec<usize>, primary: bool) -> Result<()> {
        if primary && self.primary.replace(cols.clone()).is_some() {
            return Err("multiple primary keys".into());
        }
        self.unique.push(cols);
        Ok(())
    }
}

fn action(value: &Option<ReferentialAction>) -> bool {
    matches!(
        value,
        None | Some(ReferentialAction::NoAction | ReferentialAction::Restrict)
    )
}

impl Store {
    pub(crate) fn primary_columns(&self, table: &str) -> Result<Option<Vec<usize>>> {
        Ok(self.rules(table)?.primary)
    }

    pub(super) fn rules(&self, name: &str) -> Result<Rules> {
        match fs::read(self.path(name, "rules")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Rules::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn define_rules(&self, name: &str, table: &CreateTable) -> Result<()> {
        let columns = self.schema(name)?;
        let mut rules = Rules::default();
        let mut pending = Vec::new();
        for (i, col) in table.columns.iter().enumerate() {
            for option in &col.options {
                match &option.option {
                    ColumnOption::NotNull => (),
                    ColumnOption::Unique {
                        is_primary,
                        characteristics: None,
                    } => rules.key(vec![i], *is_primary)?,
                    ColumnOption::ForeignKey {
                        foreign_table,
                        referred_columns,
                        on_delete,
                        on_update,
                        characteristics: None,
                    } if action(on_delete) && action(on_update) => {
                        pending.push((vec![i], foreign_table, referred_columns))
                    }
                    other => return Err(format!("unsupported column option: {other}").into()),
                }
            }
        }
        for key in &table.constraints {
            match key {
                TableConstraint::PrimaryKey {
                    columns: ids,
                    characteristics: None,
                    index_type: None,
                    index_options,
                    ..
                } if index_options.is_empty() => rules.key(positions(&columns, ids)?, true)?,
                TableConstraint::Unique {
                    columns: ids,
                    characteristics: None,
                    index_type: None,
                    index_options,
                    ..
                } if index_options.is_empty() => rules.key(positions(&columns, ids)?, false)?,
                TableConstraint::ForeignKey {
                    name: _,
                    columns: ids,
                    foreign_table,
                    referred_columns,
                    on_delete,
                    on_update,
                    characteristics: None,
                } if action(on_delete) && action(on_update) => {
                    pending.push((positions(&columns, ids)?, foreign_table, referred_columns))
                }
                other => return Err(format!("unsupported constraint: {other}").into()),
            }
        }
        for (local, parent, ids) in pending {
            let table = table_name(parent)?;
            let schema = self.schema(&table)?;
            let stored;
            let parent = if table == name {
                &rules
            } else {
                stored = self.rules(&table)?;
                &stored
            };
            let target = if ids.is_empty() {
                parent
                    .primary
                    .clone()
                    .ok_or("reference needs a primary key")?
            } else {
                positions(&schema, ids)?
            };
            if !parent.unique.contains(&target)
                || local.len() != target.len()
                || local
                    .iter()
                    .zip(&target)
                    .any(|(&a, &b)| columns[a].kind != schema[b].kind)
            {
                return Err("foreign key requires a matching unique key and types".into());
            }
            rules.foreign.push(Foreign {
                local,
                table,
                target,
            });
        }
        if !rules.unique.is_empty() || !rules.foreign.is_empty() {
            let mut file = File::create_new(self.path(name, "rules"))?;
            serde_json::to_writer(&mut file, &rules)?;
            file.sync_all()?;
        }
        Ok(())
    }

    fn key_values(&self, table: &str, columns: &[usize]) -> Result<HashSet<Row>> {
        let mut keys = HashSet::new();
        self.visit(table, BTreeMap::new(), None, &mut |row| {
            if !keys.insert(project(&row, columns)?) {
                return Err(format!("23505: duplicate unique or primary key on {table}").into());
            }
            Ok(())
        })?;
        Ok(keys)
    }

    // Check final statement state (including key swaps) and the merged commit image.
    pub fn validate_rules(&self) -> Result<()> {
        let writes = self.writes.borrow();
        if writes.is_empty() {
            return Ok(());
        }
        let catalog_read = self.catalog_read.get();
        let tables = self.tables()?;
        self.catalog_read.set(catalog_read);
        for name in tables {
            let rules = self.rules(&name)?;
            if writes.contains(&name) {
                for key in &rules.unique {
                    self.key_values(&name, key)?;
                }
            }
            for fk in rules.foreign {
                if !writes.contains(&name) && !writes.contains(&fk.table) {
                    continue;
                }
                self.reads
                    .borrow_mut()
                    .extend([name.clone(), fk.table.clone()]);
                let parent = self.key_values(&fk.table, &fk.target)?;
                self.visit(&name, BTreeMap::new(), None, &mut |row| {
                    if !parent.contains(&project(&row, &fk.local)?) {
                        return Err(format!(
                            "23503: {name} references a missing key in {}",
                            fk.table
                        )
                        .into());
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
}

fn project(row: &Row, columns: &[usize]) -> Result<Row> {
    columns
        .iter()
        .map(|&i| {
            row.get(i)
                .cloned()
                .ok_or_else(|| "invalid constraint column".into())
        })
        .collect()
}
