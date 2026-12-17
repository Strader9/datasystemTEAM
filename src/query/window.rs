use super::*;
use crate::topn::compare;
use sqlparser::ast::{WindowFrameBound as Bound, WindowFrameUnits, WindowType};

enum Function {
    RowNumber,
    Rank,
    Dense,
    Ntile(usize),
    Shift {
        column: usize,
        lead: bool,
        offset: usize,
        default: Value,
    },
    Edge {
        column: usize,
        last: bool,
    },
    Count(Option<usize>),
    Sum(usize),
    Extreme(usize, bool),
}

// None on a side denotes an unbounded endpoint. Offsets are signed row distances.
enum Frame {
    Peers,
    Rows(Option<i128>, Option<i128>),
}

fn distance(bound: &Bound, start: bool) -> Result<Option<i128>> {
    match bound {
        Bound::CurrentRow => Ok(Some(0)),
        Bound::Preceding(None) if start => Ok(None),
        Bound::Following(None) if !start => Ok(None),
        Bound::Preceding(Some(n)) => Ok(Some(-(nonnegative_integer(n)? as i128))),
        Bound::Following(Some(n)) => Ok(Some(nonnegative_integer(n)? as i128)),
        _ => Err("invalid unbounded window endpoint".into()),
    }
}

pub(super) struct Window {
    partition: Vec<SortKey>,
    order: Vec<SortKey>,
    function: Function,
    frame: Frame,
}
impl Window {
    pub(super) fn bind(expr: &Expr, fields: &[Field]) -> Result<Option<Self>> {
        let Expr::Function(f) = expr else {
            return Ok(None);
        };
        let Some(WindowType::WindowSpec(spec)) = &f.over else {
            return Ok(None);
        };
        let FunctionArguments::List(args) = &f.args else {
            return Err("expected window arguments".into());
        };
        if !args.clauses.is_empty()
            || args.duplicate_treatment.is_some()
            || f.filter.is_some()
            || f.null_treatment.is_some()
            || !f.within_group.is_empty()
            || spec.window_name.is_some()
            || !matches!(f.parameters, FunctionArguments::None)
        {
            return Err("unsupported window modifier".into());
        }
        let frame = if let Some(frame) = &spec.window_frame {
            if frame.units != WindowFrameUnits::Rows {
                return Err("only explicit ROWS frames are supported".into());
            }
            let start = distance(&frame.start_bound, true)?;
            let end = distance(
                frame.end_bound.as_ref().unwrap_or(&Bound::CurrentRow),
                false,
            )?;
            if matches!((start,end),(Some(a),Some(b)) if a>b) {
                return Err("window start exceeds end".into());
            }
            Frame::Rows(start, end)
        } else {
            Frame::Peers
        };
        let column = |e: &Expr| -> Result<usize> {
            match bind(e, fields)? {
                Scalar::Column(i) => Ok(i),
                _ => Err("window keys must be columns".into()),
            }
        };

        let args = &args.args;
        let arg = |i: usize| -> Result<&Expr> {
            match &args[i] {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Ok(e),
                _ => Err("expected positional window argument".into()),
            }
        };
        let name = f.name.to_string().to_ascii_uppercase();
        let function = match (name.as_str(), args.len()) {
            ("ROW_NUMBER", 0) => Function::RowNumber,
            ("RANK", 0) => Function::Rank,
            ("DENSE_RANK", 0) => Function::Dense,
            ("NTILE", 1) => {
                let n = nonnegative_integer(arg(0)?)?;
                if n == 0 {
                    return Err("NTILE requires a positive bucket count".into());
                }
                Function::Ntile(n)
            }
            ("LAG" | "LEAD", 1..=3) => {
                let col = column(arg(0)?)?;
                let offset = if args.len() > 1 {
                    nonnegative_integer(arg(1)?)?
                } else {
                    1
                };
                let default = if args.len() < 3 || matches!(arg(2)?, Expr::Value(SqlValue::Null)) {
                    Value::Null
                } else {
                    literal(arg(2)?)?
                };
                if !matches!(
                    (&default, &fields[col].kind),
                    (Value::Null, _) | (Value::Text(_), Kind::Text) | (Value::Int(_), Kind::Int)
                ) {
                    return Err("window default type mismatch".into());
                }
                Function::Shift {
                    column: col,
                    lead: name == "LEAD",
                    offset,
                    default,
                }
            }
            ("FIRST_VALUE" | "LAST_VALUE", 1) => Function::Edge {
                column: column(arg(0)?)?,
                last: name == "LAST_VALUE",
            },
            ("COUNT", 1) if matches!(args[0], FunctionArg::Unnamed(FunctionArgExpr::Wildcard)) => {
                Function::Count(None)
            }
            ("COUNT", 1) => Function::Count(Some(column(arg(0)?)?)),
            ("SUM", 1) => {
                let col = column(arg(0)?)?;
                if fields[col].kind != Kind::Int {
                    return Err("SUM requires integers".into());
                }
                Function::Sum(col)
            }
            ("MIN" | "MAX", 1) => Function::Extreme(column(arg(0)?)?, name == "MAX"),
            _ => return Err(format!("unsupported window function or arguments: {name}").into()),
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
            frame,
        }))
    }

    pub(super) fn apply_all(windows: &[Self], rows: &mut [Row]) -> Result<()> {
        let mut ids = Vec::new();
        for (i, w) in windows.iter().enumerate() {
            if i == 0 || windows[i - 1].partition != w.partition || windows[i - 1].order != w.order
            {
                ids.clear();
                ids.extend(0..rows.len());
                ids.sort_by(|&a, &b| {
                    compare(&rows[a], &rows[b], &w.partition)
                        .then_with(|| compare(&rows[a], &rows[b], &w.order))
                });
            }
            let mut start = 0;
            for end in 1..=ids.len() {
                if end == ids.len()
                    || !compare(&rows[ids[start]], &rows[ids[end]], &w.partition).is_eq()
                {
                    w.apply_partition(&ids[start..end], rows)?;
                    start = end;
                }
            }
        }
        Ok(())
    }

    fn apply_partition(&self, ids: &[usize], rows: &mut [Row]) -> Result<()> {
        let len = ids.len();
        let mut peer_end = 0;
        let mut rank = 0;
        let mut dense = 0;
        let mut state = Sliding::default();
        let int = |n: usize| -> Result<Value> { Ok(Value::Int(n.try_into()?)) };
        for (i, &id) in ids.iter().enumerate() {
            if i == peer_end {
                rank = i + 1;
                dense += 1;
                peer_end = i + 1;
                while peer_end < len
                    && compare(&rows[id], &rows[ids[peer_end]], &self.order).is_eq()
                {
                    peer_end += 1;
                }
            }
            let clamp = |delta: i128| (i as i128 + delta).clamp(0, len as i128) as usize;
            let (lo, hi) = match self.frame {
                Frame::Peers => (0, peer_end),
                Frame::Rows(a, b) => (a.map_or(0, clamp), b.map_or(len, |n| clamp(n + 1))),
            };
            let value = match &self.function {
                Function::RowNumber => int(i + 1)?,
                Function::Rank => int(rank)?,
                Function::Dense => int(dense)?,
                Function::Ntile(n) => {
                    let size = len / n;
                    let extra = len % n;
                    let split = extra * (size + 1);
                    int(1 + if i < split {
                        i / (size + 1)
                    } else {
                        extra + (i - split) / size
                    })?
                }
                Function::Shift {
                    column,
                    lead,
                    offset,
                    default,
                } => {
                    let pos = if *lead {
                        i.checked_add(*offset)
                    } else {
                        i.checked_sub(*offset)
                    };
                    pos.and_then(|j| ids.get(j))
                        .map_or(default, |&j| &rows[j][*column])
                        .clone()
                }
                Function::Edge { column, last } => {
                    if lo == hi {
                        Value::Null
                    } else {
                        rows[ids[if *last { hi - 1 } else { lo }]][*column].clone()
                    }
                }
                f => state.evaluate(f, ids, rows, lo, hi)?,
            };
            rows[id].push(value);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Sliding {
    left: usize,
    right: usize,
    count: i64,
    sum: i128,
    values: BTreeMap<Value, usize>,
}
impl Sliding {
    // Both endpoints move forward. Each row enters and leaves at most once.
    fn evaluate(
        &mut self,
        f: &Function,
        ids: &[usize],
        rows: &[Row],
        lo: usize,
        hi: usize,
    ) -> Result<Value> {
        if matches!(f, Function::Count(None)) {
            return Ok(Value::Int((hi - lo).try_into()?));
        }
        while self.left < lo && self.left < self.right {
            self.update(f, &rows[ids[self.left]], false);
            self.left += 1;
        }
        self.left = lo;
        self.right = self.right.max(lo);
        while self.right < hi {
            self.update(f, &rows[ids[self.right]], true);
            self.right += 1;
        }
        Ok(match f {
            Function::Count(_) => Value::Int(self.count),
            _ if self.count == 0 => Value::Null,
            Function::Sum(_) => Value::Int(self.sum.try_into().map_err(|_| "window SUM overflow")?),
            Function::Extreme(_, max) => if *max {
                self.values.keys().next_back()
            } else {
                self.values.keys().next()
            }
            .cloned()
            .unwrap_or(Value::Null),
            _ => unreachable!(),
        })
    }
    fn update(&mut self, f: &Function, row: &Row, add: bool) {
        let col = match *f {
            Function::Count(Some(c)) | Function::Sum(c) | Function::Extreme(c, _) => c,
            _ => unreachable!(),
        };
        let v = &row[col];
        if *v == Value::Null {
            return;
        }
        let sign = if add { 1 } else { -1 };
        self.count += sign;
        match f {
            Function::Sum(_) => {
                if let Value::Int(n) = v {
                    self.sum += i128::from(sign) * i128::from(*n)
                }
            }
            Function::Extreme(..) if add => *self.values.entry(v.clone()).or_default() += 1,
            Function::Extreme(..) => {
                let n = self.values.get_mut(v).expect("outgoing value in frame");
                *n -= 1;
                if *n == 0 {
                    self.values.remove(v);
                }
            }
            _ => (),
        }
    }
}
