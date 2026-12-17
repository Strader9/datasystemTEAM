use super::{
    Result, literal, name,
    storage::{Cell, Row, Table},
};
use sqlparser::ast::{
    BinaryOperator as Op, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr,
    JoinConstraint, JoinOperator, Query, SelectItem, SetExpr, TableFactor,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

pub struct Output {
    pub headers: Vec<String>,
    pub rows: Vec<Row>,
}
type Fields = Vec<(String, String, bool)>;

pub fn plain(q: &Query) -> Result<()> {
    if q.with.is_some()
        || q.order_by.is_some()
        || q.limit.is_some()
        || q.offset.is_some()
        || q.fetch.is_some()
        || !q.locks.is_empty()
        || !q.limit_by.is_empty()
    {
        return Err("unsupported query clause in Lite".into());
    }
    Ok(())
}

fn bind(db: &Path, source: &TableFactor, fields: &mut Fields) -> Result<Table> {
    let TableFactor::Table {
        name: object,
        alias,
        args: None,
        version: None,
        with_hints,
        ..
    } = source
    else {
        return Err("expected table".into());
    };
    let id = name(object)?;
    let label = alias
        .as_ref()
        .map_or_else(|| id.clone(), |a| a.name.value.to_lowercase());
    if !with_hints.is_empty()
        || alias.as_ref().is_some_and(|a| !a.columns.is_empty())
        || fields.iter().any(|f| f.0 == label)
    {
        return Err("unsupported or duplicate table alias".into());
    }
    let table = Table::open(db, &id)?;
    fields.extend(
        table
            .dir
            .columns
            .iter()
            .map(|(n, int)| (label.clone(), n.clone(), *int)),
    );
    Ok(table)
}

fn column(expr: &Expr, fields: &[(String, String, bool)]) -> Result<usize> {
    let (alias, key) = match expr {
        Expr::Identifier(k) => (None, k.value.to_lowercase()),
        Expr::CompoundIdentifier(parts) if parts.len() == 2 => (
            Some(parts[0].value.to_lowercase()),
            parts[1].value.to_lowercase(),
        ),
        _ => return Err(format!("expected column: {expr}").into()),
    };
    let mut matches = fields
        .iter()
        .enumerate()
        .filter(|(_, f)| f.1 == key && alias.as_ref().is_none_or(|a| a == &f.0));
    let (i, _) = matches
        .next()
        .ok_or_else(|| format!("unknown column: {expr}"))?;
    if matches.next().is_some() {
        return Err(format!("ambiguous column: {expr}").into());
    }
    Ok(i)
}

struct Filter {
    slot: usize,
    op: Op,
    values: Vec<Cell>,
}
impl Filter {
    fn bind(e: &Expr, fields: &[(String, String, bool)]) -> Result<Self> {
        let (slot, op, values) = match e {
            Expr::InList {
                expr,
                list,
                negated: false,
            } => (
                column(expr, fields)?,
                Op::Eq,
                list.iter().map(literal).collect::<Result<Vec<_>>>()?,
            ),
            Expr::BinaryOp { left, op, right }
                if matches!(
                    op,
                    Op::Eq | Op::NotEq | Op::Gt | Op::GtEq | Op::Lt | Op::LtEq
                ) =>
            {
                (column(left, fields)?, op.clone(), vec![literal(right)?])
            }
            _ => return Err("use one comparison or IN list".into()),
        };
        if values.is_empty()
            || values
                .iter()
                .any(|v| matches!(v, Cell::Int(_)) != fields[slot].2)
        {
            return Err("filter type mismatch".into());
        }
        Ok(Self { slot, op, values })
    }
    fn matches(&self, row: &Row) -> bool {
        let a = &row[self.slot];
        let b = &self.values[0];
        match self.op {
            Op::Eq => self.values.contains(a),
            Op::Gt => a > b,
            Op::GtEq => a >= b,
            Op::Lt => a < b,
            Op::LtEq => a <= b,
            Op::NotEq => a != b,
            _ => unreachable!(),
        }
    }
    fn page_keys(&self) -> Option<Vec<i64>> {
        if self.slot != 0 || self.op != Op::Eq {
            return None;
        }
        self.values
            .iter()
            .map(|v| if let Cell::Int(n) = v { Some(*n) } else { None })
            .collect()
    }
}

fn join(
    rows: Vec<Row>,
    right: Table,
    edge: &JoinOperator,
    fields: &[(String, String, bool)],
) -> Result<Vec<Row>> {
    let JoinOperator::Inner(JoinConstraint::On(Expr::BinaryOp {
        left,
        op: Op::Eq,
        right: other,
    })) = edge
    else {
        return Err("use INNER JOIN ON left.key = right.key".into());
    };
    let (a, b) = (column(left, fields)?, column(other, fields)?);
    let (l, r) = (a.min(b), a.max(b));
    let boundary = fields.len() - right.dir.columns.len();
    if l >= boundary || r < boundary || fields[l].2 != fields[r].2 {
        return Err("expected compatible join keys from different sides".into());
    }
    let mut buckets: HashMap<Cell, Vec<Row>> = HashMap::new();
    for row in right.scan(None)? {
        buckets
            .entry(row[r - boundary].clone())
            .or_default()
            .push(row);
    }
    let mut out = Vec::new();
    for row in rows {
        if let Some(hits) = buckets.get(&row[l]) {
            for hit in hits {
                let mut combined = row.clone();
                combined.extend_from_slice(hit);
                out.push(combined);
            }
        }
    }
    eprintln!("Hash Join · {} rows", out.len());
    Ok(out)
}

enum Item {
    Field(usize),
    Count,
    Sum(usize),
}
fn project(expr: &Expr, fields: &[(String, String, bool)]) -> Result<Item> {
    let Expr::Function(f) = expr else {
        return Ok(Item::Field(column(expr, fields)?));
    };
    if let FunctionArguments::List(args) = &f.args
        && args.duplicate_treatment.is_none()
        && args.clauses.is_empty()
        && f.over.is_none()
        && f.filter.is_none()
        && f.within_group.is_empty()
    {
        match (name(&f.name)?.as_str(), args.args.as_slice()) {
            ("count", [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)]) => return Ok(Item::Count),
            ("sum", [FunctionArg::Unnamed(FunctionArgExpr::Expr(e))]) => {
                let slot = column(e, fields)?;
                if fields[slot].2 {
                    return Ok(Item::Sum(slot));
                }
            }
            _ => {}
        }
    }
    Err("expected COUNT(*) or SUM(integer_column)".into())
}

pub fn execute(db: &Path, q: &Query) -> Result<Output> {
    plain(q)?;
    let SetExpr::Select(s) = q.body.as_ref() else {
        return Err("expected SELECT".into());
    };
    if s.distinct.is_some()
        || s.having.is_some()
        || s.top.is_some()
        || s.into.is_some()
        || s.qualify.is_some()
        || s.prewhere.is_some()
        || !s.sort_by.is_empty()
        || !s.cluster_by.is_empty()
        || !s.distribute_by.is_empty()
        || !s.named_window.is_empty()
        || !s.lateral_views.is_empty()
        || s.connect_by.is_some()
    {
        return Err("unsupported SELECT clause in Lite".into());
    }
    let [source] = s.from.as_slice() else {
        return Err("use FROM table".into());
    };
    let mut fields = Fields::new();
    let left = bind(db, &source.relation, &mut fields)?;
    let mut rights = Vec::new();
    for edge in &source.joins {
        let table = bind(db, &edge.relation, &mut fields)?;
        rights.push((table, &edge.join_operator, fields.len()));
    }
    let filter = s
        .selection
        .as_ref()
        .map(|e| Filter::bind(e, &fields))
        .transpose()?;
    let keys = filter.as_ref().and_then(Filter::page_keys);
    let mut rows = left.scan(keys.as_deref())?;
    for (table, op, end) in rights {
        rows = join(rows, table, op, &fields[..end])?;
    }
    if let Some(test) = filter {
        rows.retain(|r| test.matches(r));
        eprintln!("Filter · {} rows", rows.len());
    }
    let GroupByExpr::Expressions(group, extra) = &s.group_by else {
        return Err("use GROUP BY column".into());
    };
    if !extra.is_empty() {
        return Err("unsupported grouping modifiers".into());
    }
    let groups = group
        .iter()
        .map(|g| column(g, &fields))
        .collect::<Result<Vec<_>>>()?;
    let mut headers = Vec::new();
    let mut items = Vec::new();
    for item in &s.projection {
        let (expr, title) = match item {
            SelectItem::UnnamedExpr(e) => (e, e.to_string()),
            SelectItem::ExprWithAlias { expr, alias } => (expr, alias.value.clone()),
            SelectItem::Wildcard(opts) if opts == &Default::default() => {
                for (i, f) in fields.iter().enumerate() {
                    headers.push(f.1.clone());
                    items.push(Item::Field(i));
                }
                continue;
            }
            _ => return Err("unsupported projection".into()),
        };
        headers.push(title);
        items.push(project(expr, &fields)?);
    }
    if groups.is_empty() && items.iter().all(|i| matches!(i, Item::Field(_))) {
        let rows = rows
            .iter()
            .map(|r| {
                items
                    .iter()
                    .map(|i| match i {
                        Item::Field(k) => r[*k].clone(),
                        _ => unreachable!(),
                    })
                    .collect()
            })
            .collect();
        return Ok(Output { headers, rows });
    }
    if items
        .iter()
        .any(|i| matches!(i,Item::Field(k) if !groups.contains(k)))
    {
        return Err("ungrouped output column".into());
    }
    let mut buckets = BTreeMap::<Row, Vec<Row>>::new();
    if groups.is_empty() {
        buckets.insert(vec![], vec![]);
    }
    for row in rows {
        let key = groups.iter().map(|&k| row[k].clone()).collect();
        buckets.entry(key).or_default().push(row);
    }
    let mut out = Vec::new();
    for bucket in buckets.values() {
        let mut row = Vec::new();
        for item in &items {
            row.push(match item {
                Item::Field(k) => bucket[0][*k].clone(),
                Item::Count => Cell::Int(bucket.len().try_into()?),
                Item::Sum(k) => {
                    let mut sum = 0i64;
                    for r in bucket {
                        let Cell::Int(n) = r[*k] else { unreachable!() };
                        sum = sum.checked_add(n).ok_or("SUM overflow")?;
                    }
                    if bucket.is_empty() {
                        Cell::Text("NULL".into())
                    } else {
                        Cell::Int(sum)
                    }
                }
            });
        }
        out.push(row);
    }
    eprintln!("Aggregate · {} groups", out.len());
    Ok(Output { headers, rows: out })
}
