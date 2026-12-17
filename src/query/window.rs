use super::*;
use sqlparser::ast::WindowType;

enum Ranking {
    RowNumber,
    Rank,
    Dense,
}

pub(super) struct Window {
    partition: Vec<SortKey>,
    order: Vec<SortKey>,
    function: Ranking,
}

impl Window {
    pub(super) fn bind(expr: &Expr, fields: &[Field]) -> Result<Option<Self>> {
        let Expr::Function(f) = expr else {
            return Ok(None);
        };
        let Some(WindowType::WindowSpec(spec)) = &f.over else {
            return Ok(None);
        };
        if !matches!(&f.args,FunctionArguments::List(args) if args.args.is_empty() && args.clauses.is_empty() && args.duplicate_treatment.is_none())
            || f.filter.is_some()
            || f.null_treatment.is_some()
            || !f.within_group.is_empty()
            || spec.window_name.is_some()
            || spec.window_frame.is_some()
        {
            return Err("unsupported window arguments or frame".into());
        }
        let function = match f.name.to_string().to_ascii_uppercase().as_str() {
            "ROW_NUMBER" => Ranking::RowNumber,
            "RANK" => Ranking::Rank,
            "DENSE_RANK" => Ranking::Dense,
            _ => return Err("expected ROW_NUMBER, RANK or DENSE_RANK".into()),
        };
        let column = |e: &Expr| -> Result<usize> {
            match bind(e, fields)? {
                Scalar::Column(i) => Ok(i),
                _ => Err("window keys must be columns".into()),
            }
        };
        let partition = spec
            .partition_by
            .iter()
            .map(|e| {
                Ok(SortKey {
                    column: column(e)?,
                    ascending: true,
                    nulls_first: false,
                })
            })
            .collect::<Result<_>>()?;
        let order = spec
            .order_by
            .iter()
            .map(|k| {
                if k.with_fill.is_some() {
                    return Err("WITH FILL is unsupported".into());
                }
                let ascending = k.asc.unwrap_or(true);
                Ok(SortKey {
                    column: column(&k.expr)?,
                    ascending,
                    nulls_first: k.nulls_first.unwrap_or(!ascending),
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(Self {
            partition,
            order,
            function,
        }))
    }

    pub(super) fn apply(&self, rows: &mut [Row]) -> Result<()> {
        use crate::topn::compare;
        let mut ids: Vec<_> = (0..rows.len()).collect();
        // Sort row positions so separate windows never reorder one another.
        ids.sort_by(|&a, &b| {
            compare(&rows[a], &rows[b], &self.partition)
                .then_with(|| compare(&rows[a], &rows[b], &self.order))
        });
        let (mut start, mut rank, mut dense) = (0, 1, 1);
        for (i, &id) in ids.iter().enumerate() {
            if i > 0 {
                let prev = &rows[ids[i - 1]];
                if !compare(prev, &rows[id], &self.partition).is_eq() {
                    start = i;
                    rank = 1;
                    dense = 1;
                } else if !compare(prev, &rows[id], &self.order).is_eq() {
                    rank = i - start + 1;
                    dense += 1;
                }
            }
            let n = match self.function {
                Ranking::RowNumber => i - start + 1,
                Ranking::Rank => rank,
                Ranking::Dense => dense,
            };
            rows[id].push(Value::Int(i64::try_from(n)?));
        }
        Ok(())
    }
}
