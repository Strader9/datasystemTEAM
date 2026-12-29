use super::*;

struct Savepoint {
    name: String,
    files: tempfile::TempDir,
    writes: HashSet<String>,
}

/// An explicit SQL transaction owns a private snapshot, never a long-lived writer lock.
pub struct Session {
    pub store: Store,
    pub read_only: bool,
    pub failed: bool,
    base: PathBuf,
    savepoints: Vec<Savepoint>,
    catalog: Vec<String>,
}

impl Store {
    pub(super) fn revision(&self, table: &str) -> Result<u64> {
        match fs::read(self.path(table, "revision")) {
            Ok(bytes) => Ok(u64::from_le_bytes(
                bytes.try_into().map_err(|_| "invalid table revision")?,
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e.into()),
        }
    }
}

impl Session {
    pub fn begin(base: &Path, read_only: bool) -> Result<Self> {
        let store = Store::open(base, true)?;
        store.observations.replace(Some(Default::default()));
        let catalog = store.tables()?;
        store.catalog_read.set(false);
        Ok(Self {
            store,
            read_only,
            failed: false,
            base: base.to_owned(),
            savepoints: Vec::new(),
            catalog,
        })
    }

    pub fn savepoint(&mut self, name: String) -> Result<()> {
        let files = tempfile::tempdir_in(&self.store.root)?;
        link_database(&self.store.root, files.path())?;
        self.savepoints.push(Savepoint {
            name,
            files,
            writes: self.store.writes.borrow().clone(),
        });
        Ok(())
    }

    pub fn restore(&mut self, name: &str, release: bool) -> Result<()> {
        let index = self
            .savepoints
            .iter()
            .rposition(|s| s.name == name)
            .ok_or_else(|| format!("unknown savepoint: {name}"))?;
        if !release {
            let saved = &self.savepoints[index];
            for entry in fs::read_dir(&self.store.root)? {
                let entry = entry?;
                if entry.file_type()?.is_file() && entry.file_name() != ".reader-snapshot" {
                    fs::remove_file(entry.path())?;
                }
            }
            link_database(saved.files.path(), &self.store.root)?;
            // Reads before rollback can still influence later client decisions.
            self.store.writes.replace(saved.writes.clone());
            self.failed = false;
        }
        self.savepoints
            .truncate(if release { index } else { index + 1 });
        Ok(())
    }

    pub fn commit(self) -> Result<()> {
        let writes = self.store.writes.borrow();
        if writes.is_empty() {
            return Ok(());
        }
        #[cfg(not(target_os = "wasi"))]
        let (_permit, attempts) = Transaction::admit(&self.base)?;
        #[cfg(not(target_os = "wasi"))]
        for attempt in 0..attempts {
            if self.publish(Transaction::optimistic(&self.base)?)? {
                return Ok(());
            }
            Transaction::pause_after_collision(attempt);
        }
        // Under sustained contention finish under the regular writer lock.
        self.publish(Transaction::begin(&self.base)?)?;
        Ok(())
    }

    fn publish(&self, tx: Transaction) -> Result<bool> {
        let writes = self.store.writes.borrow();
        if self.store.catalog_read.get() && self.catalog != tx.store.tables()? {
            return Err("40001: catalog changed; retry entire transaction".into());
        }
        let mut overlay = writes.clone();
        let reads = self.store.reads.borrow();
        for table in reads.union(&writes) {
            if self.store.revision(table)? != tx.store.revision(table)? {
                if self.store.merge_versions(&tx.store, table)? {
                    overlay.remove(table);
                    continue;
                }
                return Err(format!(
                    "40001: concurrent change to {table}; retry entire transaction"
                )
                .into());
            }
        }
        let stems = |tables: &HashSet<String>| {
            tables
                .iter()
                .map(|name| {
                    self.store
                        .path(name, "schema")
                        .file_stem()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect::<HashSet<_>>()
        };
        let dirty = stems(&overlay);
        let include = |path: &Path| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| dirty.contains(s))
        };
        for entry in fs::read_dir(&tx.store.root)? {
            let path = entry?.path();
            if include(&path) {
                fs::remove_file(path)?;
            }
        }
        link_selected(&self.store.root, &tx.store.root, include)?;
        tx.store.writes.replace(writes.clone());
        tx.store.compact_hot_tables()?;
        #[cfg(target_os = "wasi")]
        fs::write(
            "/access",
            serde_json::to_vec(&(stems(&reads), stems(&writes), self.store.catalog_read.get()))?,
        )?;
        tx.try_commit()
    }
}
