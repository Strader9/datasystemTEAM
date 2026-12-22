use super::*;

/// Logical input order is independent of the physical join order.
pub(super) struct Source {
    pub join_tests: Vec<(Predicate, bool, bool)>,
    pub inputs: Vec<(String, usize)>,
    pub edges: Vec<join_order::Step>,
    pub indexed: bool,
}
impl Source {
    pub fn scan(
        self,
        store: &Store,
        fields: &[Field],
        filter: Option<&Predicate>,
        selected: Option<(usize, &Value)>,
        emit: &mut crate::join::Emit<'_>,
    ) -> Result<Stats> {
        let only = selected.map(|(column, key)| {
            Predicate::Compare(
                Scalar::Column(column),
                BinaryOperator::Eq,
                Scalar::Literal(key.clone()),
            )
        });
        let combined = match (filter, only) {
            (Some(p), Some(eq)) => Some(Predicate::And(Box::new(p.clone()), Box::new(eq))),
            (Some(p), None) => Some(p.clone()),
            (None, p) => p,
        };
        let mut visit = |row: Row| {
            if let Some((col, key)) = selected
                && row[col] != *key
            {
                return Ok(());
            }
            if let Some(p) = filter
                && !p.matches(&row)?
            {
                return Ok(());
            }
            emit(row)
        };
        if self.edges.is_empty() {
            let table = &self.inputs[0].0;
            observe_filter(store, table, &combined)?;
            let mut ranges = IndexRanges::new();
            if self.indexed
                && let Some(p) = combined
            {
                p.ranges(&mut ranges);
            }
            return Ok(Stats::scan(
                table,
                &store.visit(table, ranges, None, &mut visit)?,
            ));
        }
        if self.edges.iter().any(|e| e.keep_left || e.keep_right) {
            return Err("analysis requires inner joins".into());
        }
        store.require_table_validation();
        let plan = join_order::plan(
            store,
            fields,
            self.inputs,
            self.edges,
            combined.as_ref(),
            self.indexed,
        )?;
        let budget = std::env::var("DATASYSTEM_JOIN_BUDGET_BYTES").map_or(
            Ok(crate::platform::default_limit(
                64 * 1024 * 1024,
                4 * 1024 * 1024,
            )),
            |v| v.parse::<usize>(),
        )?;
        if budget == 0 {
            return Err("join budget must be positive".into());
        }
        plan.run(store, budget, &mut visit)
    }

    // Follow the join tree outward from the editable table. Each newly visited
    // relation must match at most one row, regardless of the optimizer's order.
    pub fn keys(
        &self,
        store: &Store,
        amount: usize,
        trace: bool,
        once: bool,
    ) -> Result<Vec<usize>> {
        let relation = |col| self.inputs.partition_point(|(_, end)| *end <= col);
        let owner = relation(amount);
        let mut primary = Vec::new();
        let mut start = 0;
        let mut names = HashSet::new();
        for (name, end) in &self.inputs {
            if !trace && !names.insert(name) {
                return Err("solver cannot edit a self-join".into());
            }
            let key = store
                .primary_columns(name)?
                .ok_or("source tables require primary keys")?;
            primary.push(key.into_iter().map(|i| start + i).collect::<Vec<_>>());
            start = *end;
        }
        if trace && !once {
            return Ok(primary.into_iter().flatten().collect());
        }
        let mut reached = vec![false; self.inputs.len()];
        reached[owner] = true;
        for edge in &self.edges {
            if !trace && (edge.left == amount || edge.right == amount) {
                return Err("cannot adjust a join key".into());
            }
        }
        if once {
            return Ok(primary.swap_remove(owner));
        }
        for _ in 0..self.edges.len() {
            let mut progress = false;
            for edge in &self.edges {
                let (a, b) = (relation(edge.left), relation(edge.right));
                let (next, col) = match (reached[a], reached[b]) {
                    (true, false) => (b, edge.right),
                    (false, true) => (a, edge.left),
                    _ => continue,
                };
                if edge.op != BinaryOperator::Eq || primary[next] != [col] {
                    return Err("solver needs a single primary-key match per editable row; join may duplicate contributions".into());
                }
                reached[next] = true;
                progress = true;
            }
            if !progress {
                break;
            }
        }
        if reached.contains(&false) {
            return Err("disconnected analysis inputs".into());
        }
        Ok(primary.swap_remove(owner))
    }
}

// Quantities such as a difference of two INTs can exceed the storage type.
// Workbench output is textual. Keep wide diagnostics exact instead of wrapping.
pub(super) fn wide(n: i128) -> Value {
    i64::try_from(n).map_or_else(|_| Value::Text(n.to_string()), Value::Int)
}
