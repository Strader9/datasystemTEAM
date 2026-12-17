use super::*;

fn operand(store: &Store, expr: &Expr, indexed: bool) -> Result<Value> {
    match expr {
        Expr::Nested(e) => operand(store, e, indexed),
        Expr::Subquery(q) => {
            let mut cell = None;
            execute(
                store,
                q,
                indexed,
                Some(&mut |output| {
                    match output {
                        QueryOutput::Headings(h) if h.len() != 1 => {
                            return Err("ASSERT needs one column".into());
                        }
                        QueryOutput::Row(row) => {
                            if cell.is_some() {
                                return Err("ASSERT expected at most one row".into());
                            }
                            cell = Some(row[0].clone());
                        }
                        _ => (),
                    }
                    Ok(())
                }),
            )?;
            Ok(cell.unwrap_or(Value::Null))
        }
        _ => literal(expr),
    }
}

pub(crate) fn check(store: &Store, condition: &Expr, indexed: bool) -> Result<bool> {
    use BinaryOperator::*;
    match condition {
        Expr::Nested(e) => check(store, e, indexed),
        Expr::Exists { .. } => bind_where(condition, &[], store, indexed)?.matches(&vec![]),
        Expr::BinaryOp { left, op, right } if matches!(op, Eq | NotEq | Gt | GtEq | Lt | LtEq) => {
            let a = operand(store, left, indexed)?;
            let b = operand(store, right, indexed)?;
            if a == Value::Null || b == Value::Null {
                return Ok(false);
            }
            if std::mem::discriminant(&a) != std::mem::discriminant(&b) {
                return Err("ASSERT operand type mismatch".into());
            }
            Predicate::Compare(Scalar::Literal(a), op.clone(), Scalar::Literal(b)).matches(&vec![])
        }
        _ => Err("ASSERT expects EXISTS or a scalar comparison".into()),
    }
}
