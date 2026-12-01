use crate::storage::{Kind, Result, Row, Store, Value};
use sqlparser::ast::{
    BinaryOperator, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr, Ident,
    JoinConstraint, JoinOperator, ObjectName, Query, SelectItem, SetExpr, TableFactor,
    UnaryOperator, Value as SqlValue,
};
use std::collections::BTreeMap;

struct Field {
    relation: String,
    name: String,
    kind: Kind,
}

#[derive(PartialEq)]
enum Scalar {
    Column(usize),
    Literal(Value),
}

impl Scalar {
    fn kind<'a>(&self, fields: &'a [Field]) -> &'a Kind {
        match self {
            Self::Column(index) => &fields[*index].kind,
            Self::Literal(Value::Int(_)) => &Kind::Int,
            Self::Literal(Value::Text(_)) => &Kind::Text,
            Self::Literal(Value::Null) => unreachable!("NULL is only an aggregate result"),
        }
    }
    fn get<'a>(&'a self, row: &'a Row) -> &'a Value {
        match self {
            Self::Column(index) => &row[*index],
            Self::Literal(value) => value,
        }
    }
}

enum Predicate {
    Compare(Scalar, BinaryOperator, Scalar),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

impl Predicate {
    fn bind(expr: &Expr, fields: &[Field]) -> Result<Self> {
        match expr {
            Expr::Nested(inner) => Self::bind(inner, fields),
            Expr::BinaryOp { left, op, right } => match op {
                BinaryOperator::And => Ok(Self::And(
                    Box::new(Self::bind(left, fields)?),
                    Box::new(Self::bind(right, fields)?),
                )),
                BinaryOperator::Or => Ok(Self::Or(
                    Box::new(Self::bind(left, fields)?),
                    Box::new(Self::bind(right, fields)?),
                )),
                BinaryOperator::Eq
                | BinaryOperator::NotEq
                | BinaryOperator::Lt
                | BinaryOperator::LtEq
                | BinaryOperator::Gt
                | BinaryOperator::GtEq => {
                    let left = bind(left, fields)?;
                    let right = bind(right, fields)?;
                    if left.kind(fields) != right.kind(fields) {
                        return Err("comparison operands must have the same type".into());
                    }
                    Ok(Self::Compare(left, op.clone(), right))
                }
                _ => Err(format!("unsupported comparison: {expr}").into()),
            },
            _ => Err(format!("unsupported predicate: {expr}").into()),
        }
    }

    fn ranges(&self, ranges: &mut BTreeMap<usize, (i64, i64)>) {
        use BinaryOperator::{Eq, Gt, GtEq, Lt, LtEq};
        let (column, op, value) = match self {
            Self::And(left, right) => {
                left.ranges(ranges);
                right.ranges(ranges);
                return;
            }
            Self::Compare(Scalar::Column(column), op, Scalar::Literal(Value::Int(value))) => {
                (*column, op.clone(), *value)
            }
            Self::Compare(Scalar::Literal(Value::Int(value)), op, Scalar::Column(column)) => {
                let reverse = match op {
                    Gt => Lt,
                    GtEq => LtEq,
                    Lt => Gt,
                    LtEq => GtEq,
                    other => other.clone(),
                };
                (*column, reverse, *value)
            }
            _ => return,
        };
        let (low, high) = match op {
            Eq => (value, value),
            Gt => value.checked_add(1).map_or((1, 0), |n| (n, i64::MAX)),
            GtEq => (value, i64::MAX),
            Lt => value.checked_sub(1).map_or((1, 0), |n| (i64::MIN, n)),
            LtEq => (i64::MIN, value),
            _ => return,
        };
        let bounds = ranges.entry(column).or_insert((i64::MIN, i64::MAX));
        bounds.0 = bounds.0.max(low);
        bounds.1 = bounds.1.min(high);
    }

    fn matches(&self, row: &Row) -> Result<bool> {
        use std::cmp::Ordering::{Equal, Greater, Less};
        match self {
            Self::Compare(left, op, right) => {
                let (a, b) = (left.get(row), right.get(row));
                let order = match (a, b) {
                    (Value::Int(a), Value::Int(b)) => a.cmp(b),
                    (Value::Text(a), Value::Text(b)) => a.cmp(b),
                    _ => return Err("comparison operands must have the same type".into()),
                };
                Ok(match op {
                    BinaryOperator::Eq => order == Equal,
                    BinaryOperator::NotEq => order != Equal,
                    BinaryOperator::Lt => order == Less,
                    BinaryOperator::LtEq => order != Greater,
                    BinaryOperator::Gt => order == Greater,
                    BinaryOperator::GtEq => order != Less,
                    _ => unreachable!("comparison was validated during binding"),
                })
            }
            Self::And(a, b) => Ok(a.matches(row)? && b.matches(row)?),
            Self::Or(a, b) => Ok(a.matches(row)? || b.matches(row)?),
        }
    }
}

enum Output {
    Scalar(Scalar),
    Count,
    Sum(Scalar),
}

pub fn identifier(id: &Ident) -> String {
    if id.quote_style.is_some() {
        id.value.clone()
    } else {
        id.value.to_ascii_lowercase()
    }
}

pub fn table_name(name: &ObjectName) -> Result<String> {
    match name.0.as_slice() {
        [id] if !id.value.is_empty() && id.value.len() <= 100 => Ok(identifier(id)),
        _ => Err("expected an unqualified table name of 1 to 100 bytes".into()),
    }
}

pub fn literal(expr: &Expr) -> Result<Value> {
    match expr {
        Expr::Value(SqlValue::Number(n, false)) => Ok(Value::Int(n.parse()?)),
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => match expr.as_ref() {
            Expr::Value(SqlValue::Number(n, false)) => Ok(Value::Int(format!("-{n}").parse()?)),
            _ => Err("expected an integer after unary minus".into()),
        },
        Expr::Value(SqlValue::SingleQuotedString(s)) => Ok(Value::Text(s.clone())),
        _ => Err(format!("unsupported literal: {expr}").into()),
    }
}

fn bind(expr: &Expr, fields: &[Field]) -> Result<Scalar> {
    let (relation, name) = match expr {
        Expr::Nested(inner) => return bind(inner, fields),
        Expr::Identifier(id) => (None, identifier(id)),
        Expr::CompoundIdentifier(ids) => match ids.as_slice() {
            [relation, name] => (Some(identifier(relation)), identifier(name)),
            _ => return Err(format!("unsupported column reference: {expr}").into()),
        },
        _ => return Ok(Scalar::Literal(literal(expr)?)),
    };
    let mut found = fields.iter().enumerate().filter(|(_, field)| {
        field.name == name
            && relation
                .as_ref()
                .is_none_or(|relation| &field.relation == relation)
    });
    let (index, _) = found
        .next()
        .ok_or_else(|| format!("unknown column: {expr}"))?;
    if found.next().is_some() {
        return Err(format!("ambiguous column: {expr}").into());
    }
    Ok(Scalar::Column(index))
}

fn bind_table(store: &Store, table: &TableFactor, fields: &mut Vec<Field>) -> Result<String> {
    let TableFactor::Table {
        name,
        alias,
        args: None,
        with_hints,
        version: None,
        ..
    } = table
    else {
        return Err("expected a table name with an optional alias".into());
    };
    if !with_hints.is_empty()
        || alias
            .as_ref()
            .is_some_and(|alias| !alias.columns.is_empty())
    {
        return Err("table hints and column aliases are unsupported".into());
    }
    let table = table_name(name)?;
    let relation = alias
        .as_ref()
        .map_or_else(|| table.clone(), |alias| identifier(&alias.name));
    if fields.iter().any(|field| field.relation == relation) {
        return Err(format!("duplicate table alias: {relation}").into());
    }
    fields.extend(store.schema(&table)?.into_iter().map(|column| Field {
        relation: relation.clone(),
        name: column.name,
        kind: column.kind,
    }));
    Ok(table)
}

pub fn plain_query(query: &Query) -> Result<()> {
    if query.with.is_some()
        || query.order_by.is_some()
        || query.limit.is_some()
        || query.offset.is_some()
        || query.fetch.is_some()
        || !query.limit_by.is_empty()
        || !query.locks.is_empty()
    {
        return Err("WITH, ORDER BY, row limits and locking clauses are unsupported".into());
    }
    Ok(())
}

pub struct Stats {
    detail: String,
    children: Vec<Stats>,
}

impl Stats {
    fn scan(table: &str, scan: &crate::storage::Scan) -> Self {
        let name = if scan.index_pages == 0 {
            "Sequential Scan"
        } else {
            "B+ Tree Scan"
        };
        Self {
            detail: format!(
                "{name} [{table}] rows_out={} data_pages={} index_pages={}",
                scan.rows.len(),
                scan.data_pages,
                scan.index_pages
            ),
            children: Vec::new(),
        }
    }

    fn operator(name: &str, input: usize, output: usize, children: Vec<Self>) -> Self {
        Self {
            detail: format!("{name} rows_in={input} rows_out={output}"),
            children,
        }
    }

    pub fn print(&self, depth: usize) {
        println!("{}{}", "  ".repeat(depth), self.detail);
        for child in &self.children {
            child.print(depth + 1);
        }
    }
}

pub struct QueryResult {
    pub headings: Vec<String>,
    pub rows: Vec<Row>,
    pub stats: Stats,
}

pub fn execute(store: &Store, query: &Query, use_indexes: bool) -> Result<QueryResult> {
    plain_query(query)?;
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err("expected SELECT".into());
    };
    if select.distinct.is_some()
        || select.top.is_some()
        || select.into.is_some()
        || select.having.is_some()
        || select.qualify.is_some()
        || select.prewhere.is_some()
        || !select.named_window.is_empty()
        || !select.lateral_views.is_empty()
        || !select.cluster_by.is_empty()
        || !select.distribute_by.is_empty()
        || !select.sort_by.is_empty()
        || select.connect_by.is_some()
    {
        return Err("unsupported SELECT clause".into());
    }
    let [source] = select.from.as_slice() else {
        return Err("SELECT requires one FROM source, optionally with JOINs".into());
    };
    let mut fields = Vec::new();
    let table = bind_table(store, &source.relation, &mut fields)?;
    let mut ranges = BTreeMap::new();
    if use_indexes
        && source.joins.is_empty()
        && let Some(expr) = &select.selection
    {
        Predicate::bind(expr, &fields)?.ranges(&mut ranges);
    }
    let scanned = store.scan(&table, ranges)?;
    let mut stats = Stats::scan(&table, &scanned);
    let mut rows = scanned.rows;
    for join in &source.joins {
        let JoinOperator::Inner(JoinConstraint::On(Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        })) = &join.join_operator
        else {
            return Err("only INNER JOIN with an equality condition is supported".into());
        };
        let boundary = fields.len();
        let right_table = bind_table(store, &join.relation, &mut fields)?;
        let scanned = store.scan(&right_table, BTreeMap::new())?;
        let right_stats = Stats::scan(&right_table, &scanned);
        let right_rows = scanned.rows;
        let input = rows.len() + right_rows.len();
        let (Scalar::Column(left), Scalar::Column(right)) =
            (bind(left, &fields)?, bind(right, &fields)?)
        else {
            return Err("JOIN expects one column from each side".into());
        };
        let (left, right) = (left.min(right), left.max(right));
        if left >= boundary || right < boundary {
            return Err("JOIN expects one column from each side".into());
        }
        if fields[left].kind != fields[right].kind {
            return Err("JOIN columns must have the same type".into());
        }
        let mut joined = Vec::new();
        for a in rows {
            for b in &right_rows {
                if a[left] == b[right - boundary] {
                    let mut row = a.clone();
                    row.extend_from_slice(b);
                    joined.push(row);
                }
            }
        }
        stats = Stats::operator(
            "Nested Loop Join",
            input,
            joined.len(),
            vec![stats, right_stats],
        );
        rows = joined;
    }
    if let Some(expr) = &select.selection {
        let filter = Predicate::bind(expr, &fields)?;
        let input = rows.len();
        let mut filtered = Vec::new();
        for row in rows {
            if filter.matches(&row)? {
                filtered.push(row);
            }
        }
        stats = Stats::operator("Filter", input, filtered.len(), vec![stats]);
        rows = filtered;
    }

    let mut headings = Vec::new();
    let mut output = Vec::new();
    for item in &select.projection {
        let (expr, heading) = match item {
            SelectItem::UnnamedExpr(expr) => (expr, expr.to_string()),
            SelectItem::ExprWithAlias { expr, alias } => (expr, identifier(alias)),
            SelectItem::Wildcard(options) if options == &Default::default() => {
                for (index, field) in fields.iter().enumerate() {
                    headings.push(field.name.clone());
                    output.push(Output::Scalar(Scalar::Column(index)));
                }
                continue;
            }
            _ => return Err(format!("unsupported select item: {item}").into()),
        };
        headings.push(heading);
        output.push(bind_output(expr, &fields)?);
    }
    let group_keys = match &select.group_by {
        GroupByExpr::Expressions(keys, modifiers) if modifiers.is_empty() => keys
            .iter()
            .map(|key| bind(key, &fields))
            .collect::<Result<Vec<_>>>()?,
        _ => return Err("unsupported GROUP BY clause".into()),
    };
    if group_keys.is_empty() && output.iter().all(|item| matches!(item, Output::Scalar(_))) {
        let projected: Vec<Row> = rows
            .iter()
            .map(|row| {
                output
                    .iter()
                    .map(|item| {
                        let Output::Scalar(expr) = item else {
                            unreachable!()
                        };
                        expr.get(row).clone()
                    })
                    .collect()
            })
            .collect();
        let stats = Stats::operator("Projection", rows.len(), projected.len(), vec![stats]);
        return Ok(QueryResult {
            headings,
            rows: projected,
            stats,
        });
    }
    for item in &output {
        if let Output::Scalar(expr @ Scalar::Column(_)) = item
            && !group_keys.contains(expr)
        {
            return Err("selected columns must appear in GROUP BY".into());
        }
    }
    let input = rows.len();
    let mut groups: BTreeMap<Row, Vec<Row>> = BTreeMap::new();
    if group_keys.is_empty() {
        groups.insert(Vec::new(), Vec::new());
    }
    for row in rows {
        let key = group_keys
            .iter()
            .map(|expr| expr.get(&row).clone())
            .collect();
        groups.entry(key).or_default().push(row);
    }
    let mut result = Vec::new();
    for rows in groups.values() {
        let mut row = Vec::new();
        for item in &output {
            let value = match item {
                Output::Scalar(Scalar::Literal(value)) => value.clone(),
                Output::Scalar(expr) => expr.get(&rows[0]).clone(),
                Output::Count => Value::Int(i64::try_from(rows.len())?),
                Output::Sum(expr) => {
                    let mut sum = 0i64;
                    for row in rows {
                        let Value::Int(value) = expr.get(row) else {
                            return Err("SUM requires integer values".into());
                        };
                        sum = sum.checked_add(*value).ok_or("SUM overflow")?;
                    }
                    if rows.is_empty() {
                        Value::Null
                    } else {
                        Value::Int(sum)
                    }
                }
            };
            row.push(value);
        }
        result.push(row);
    }
    let stats = Stats::operator("Group Aggregate", input, result.len(), vec![stats]);
    Ok(QueryResult {
        headings,
        rows: result,
        stats,
    })
}

fn bind_output(expr: &Expr, fields: &[Field]) -> Result<Output> {
    let Expr::Function(function) = expr else {
        return Ok(Output::Scalar(bind(expr, fields)?));
    };
    if function.filter.is_some() || function.over.is_some() || !function.within_group.is_empty() {
        return Err("aggregate modifiers are unsupported".into());
    }
    if let FunctionArguments::List(args) = &function.args
        && args.duplicate_treatment.is_none()
        && args.clauses.is_empty()
    {
        match (
            function.name.to_string().to_ascii_uppercase().as_str(),
            args.args.as_slice(),
        ) {
            ("COUNT", [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)]) => {
                return Ok(Output::Count);
            }
            ("SUM", [FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))]) => {
                let value = bind(expr, fields)?;
                if value.kind(fields) != &Kind::Int {
                    return Err("SUM requires integer values".into());
                }
                return Ok(Output::Sum(value));
            }
            _ => {}
        }
    }
    Err(format!("unsupported function: {function}").into())
}
