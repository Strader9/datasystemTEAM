mod analysis;
pub(crate) mod assertion;
mod join_order;
mod linked;
mod predicate_join;
mod scenario;
mod solve;
mod stability;
mod window;
use crate::aggregate::{GroupState, Groups};
use crate::storage::{IndexRanges, Kind, Result, Row, Store, Value};
use crate::topn::{SortKey, TopN};
use sqlparser::ast::{
    Assignment, AssignmentTarget, BinaryOperator, Expr, FunctionArg, FunctionArgExpr,
    FunctionArguments, GroupByExpr, Ident, JoinConstraint, JoinOperator, ObjectName, Query,
    SelectItem, SetExpr, TableFactor, TableWithJoins, UnaryOperator, Value as SqlValue,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};

struct Field {
    relation: String,
    name: String,
    kind: Kind,
}

#[derive(Clone, PartialEq)]
enum Scalar {
    Column(usize),
    Literal(Value),
    Arithmetic(Box<Self>, BinaryOperator, Box<Self>),
}

impl Scalar {
    fn kind<'a>(&self, fields: &'a [Field]) -> &'a Kind {
        match self {
            Self::Column(index) => &fields[*index].kind,
            Self::Arithmetic(..) | Self::Literal(Value::Int(_)) => &Kind::Int,
            Self::Literal(Value::Text(_)) => &Kind::Text,
            Self::Literal(Value::Null) => unreachable!("NULL is only an aggregate result"),
        }
    }
    fn covered_by(&self, column: usize) -> bool {
        match self {
            Self::Column(index) => *index == column,
            Self::Literal(_) => true,
            Self::Arithmetic(a, _, b) => a.covered_by(column) && b.covered_by(column),
        }
    }

    fn get<'a>(&'a self, row: &'a Row) -> Result<Cow<'a, Value>> {
        Ok(match self {
            Self::Column(index) => Cow::Borrowed(&row[*index]),
            Self::Literal(value) => Cow::Borrowed(value),
            Self::Arithmetic(left, op, right) => {
                let (a, b) = (left.get(row)?, right.get(row)?);
                if matches!(a.as_ref(), Value::Null) || matches!(b.as_ref(), Value::Null) {
                    return Ok(Cow::Owned(Value::Null));
                }
                let (Value::Int(x), Value::Int(y)) = (a.as_ref(), b.as_ref()) else {
                    return Err("expected integers".into());
                };
                use BinaryOperator::*;
                let n = match op {
                    Plus => x.checked_add(*y),
                    Minus => x.checked_sub(*y),
                    Multiply => x.checked_mul(*y),
                    Divide | Modulo if *y == 0 => return Err("division by zero".into()),
                    Divide => x.checked_div(*y),
                    Modulo => x.checked_rem(*y),
                    _ => unreachable!(),
                }
                .ok_or("integer arithmetic overflow")?;
                Cow::Owned(Value::Int(n))
            }
        })
    }
}

#[derive(Clone)]
enum PatternPart {
    One,
    Many,
    Char(char),
}

// Match Unicode scalar values without expanding % into recursive alternatives.
fn like(text: &str, pattern: &[PatternPart]) -> bool {
    let mut states = vec![false; pattern.len() + 1];
    states[0] = true;
    for (i, part) in pattern.iter().enumerate() {
        states[i + 1] = states[i] && matches!(part, PatternPart::Many);
    }
    for c in text.chars() {
        let mut previous = std::mem::replace(&mut states[0], false);
        for (i, part) in pattern.iter().enumerate() {
            let next = match part {
                PatternPart::Many => states[i] || states[i + 1],
                PatternPart::One => previous,
                PatternPart::Char(expected) => previous && *expected == c,
            };
            previous = std::mem::replace(&mut states[i + 1], next);
        }
    }
    states[pattern.len()]
}

#[derive(Clone)]
enum Predicate {
    Like(Scalar, Vec<PatternPart>, bool),
    IsNull(Scalar, bool),
    Compare(Scalar, BinaryOperator, Scalar),
    In(Scalar, BTreeSet<Value>, bool),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

impl Predicate {
    fn bind(expr: &Expr, fields: &[Field]) -> Result<Self> {
        match expr {
            Expr::Nested(inner) => Self::bind(inner, fields),
            Expr::IsNull(e) | Expr::IsNotNull(e) => Ok(Self::IsNull(
                bind(e, fields)?,
                matches!(expr, Expr::IsNotNull(_)),
            )),
            Expr::Like {
                expr,
                pattern,
                negated,
                any: false,
                escape_char,
            } => {
                let subject = bind(expr, fields)?;
                let Value::Text(pattern) = literal(pattern)? else {
                    return Err("LIKE expects a text pattern".into());
                };
                if subject.kind(fields) != &Kind::Text {
                    return Err("LIKE expects a text column".into());
                }
                let escape = match escape_char {
                    Some(s) if s.chars().count() == 1 => s.chars().next(),
                    Some(_) => return Err("ESCAPE requires one character".into()),
                    None => None,
                };
                let mut chars = pattern.chars();
                let mut parts = Vec::new();
                while let Some(c) = chars.next() {
                    parts.push(match c {
                        c if Some(c) == escape => {
                            PatternPart::Char(chars.next().ok_or("incomplete LIKE escape")?)
                        }
                        '%' => PatternPart::Many,
                        '_' => PatternPart::One,
                        c => PatternPart::Char(c),
                    });
                }
                Ok(Self::Like(subject, parts, *negated))
            }
            Expr::Between {
                expr,
                negated,
                low,
                high,
            } => {
                use BinaryOperator::{Gt, GtEq, Lt, LtEq};
                let value = bind(expr, fields)?;
                let low = bind(low, fields)?;
                let high = bind(high, fields)?;
                if value.kind(fields) != low.kind(fields) || value.kind(fields) != high.kind(fields)
                {
                    return Err("BETWEEN operands must have the same type".into());
                }
                let lower = Box::new(Self::Compare(
                    value.clone(),
                    if *negated { Lt } else { GtEq },
                    low,
                ));
                let upper = Box::new(Self::Compare(value, if *negated { Gt } else { LtEq }, high));
                Ok(if *negated {
                    Self::Or(lower, upper)
                } else {
                    Self::And(lower, upper)
                })
            }
            Expr::InList {
                expr,
                list,
                negated,
            } => {
                let subject = bind(expr, fields)?;
                let mut values = BTreeSet::new();
                for item in list {
                    let value = literal(item)?;
                    let matching = matches!(
                        (&value, subject.kind(fields)),
                        (Value::Int(_), Kind::Int) | (Value::Text(_), Kind::Text)
                    );
                    if !matching {
                        return Err("IN values must match the type of the expression".into());
                    }
                    values.insert(value);
                }
                Ok(Self::In(subject, values, *negated))
            }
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

    fn ranges(&self, ranges: &mut IndexRanges) {
        use BinaryOperator::{Eq, Gt, GtEq, Lt, LtEq};
        let (column, op, value) = match self {
            Self::And(left, right) => {
                left.ranges(ranges);
                right.ranges(ranges);
                return;
            }
            Self::Or(left, right) => {
                let mut lhs = IndexRanges::new();
                let mut rhs = IndexRanges::new();
                left.ranges(&mut lhs);
                right.ranges(&mut rhs);
                for (column, mut bounds) in lhs {
                    if let Some(other) = rhs.remove(&column) {
                        bounds.extend(other);
                        bounds.sort_unstable();
                        let mut union: Vec<(i64, i64)> = Vec::new();
                        for (lo, hi) in bounds {
                            if let Some(last) = union.last_mut()
                                && lo <= last.1.saturating_add(1)
                            {
                                last.1 = last.1.max(hi);
                            } else {
                                union.push((lo, hi));
                            }
                        }
                        intersect_ranges(ranges, column, union);
                    }
                }
                return;
            }
            Self::In(Scalar::Column(column), values, false)
                if values.iter().all(|value| matches!(value, Value::Int(_))) =>
            {
                let points = values
                    .iter()
                    .filter_map(|value| match value {
                        Value::Int(n) => Some((*n, *n)),
                        _ => None,
                    })
                    .collect();
                intersect_ranges(ranges, *column, points);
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
        intersect_ranges(
            ranges,
            column,
            if low <= high {
                vec![(low, high)]
            } else {
                Vec::new()
            },
        );
    }

    fn covered_by(&self, column: usize) -> bool {
        match self {
            Self::Compare(a, _, b) => a.covered_by(column) && b.covered_by(column),
            Self::IsNull(subject, _) | Self::Like(subject, _, _) | Self::In(subject, _, _) => {
                subject.covered_by(column)
            }
            Self::And(a, b) | Self::Or(a, b) => a.covered_by(column) && b.covered_by(column),
        }
    }

    fn matches(&self, row: &Row) -> Result<bool> {
        use std::cmp::Ordering::{Equal, Greater, Less};
        match self {
            Self::IsNull(subject, negated) => {
                Ok(matches!(subject.get(row)?.as_ref(), Value::Null) != *negated)
            }
            Self::Like(subject, pattern, negated) => match subject.get(row)?.as_ref() {
                Value::Text(text) => Ok(like(text, pattern) != *negated),
                Value::Null => Ok(false),
                _ => Err("LIKE expects text".into()),
            },
            Self::Compare(left, op, right) => {
                let (a, b) = (left.get(row)?, right.get(row)?);
                let order = match (a.as_ref(), b.as_ref()) {
                    (Value::Null, _) | (_, Value::Null) => return Ok(false),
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
            Self::In(subject, values, negated) => Ok({
                let v = subject.get(row)?;
                !matches!(v.as_ref(), Value::Null) && values.contains(v.as_ref()) != *negated
            }),
            Self::And(a, b) => Ok(a.matches(row)? && b.matches(row)?),
            Self::Or(a, b) => Ok(a.matches(row)? || b.matches(row)?),
        }
    }
}

fn intersect_ranges(ranges: &mut IndexRanges, column: usize, incoming: Vec<(i64, i64)>) {
    use std::collections::btree_map::Entry;
    match ranges.entry(column) {
        Entry::Vacant(entry) => {
            entry.insert(incoming);
        }
        Entry::Occupied(mut entry) => {
            let existing = entry.get_mut();
            let mut common = Vec::new();
            let (mut i, mut j) = (0, 0);
            while i < existing.len() && j < incoming.len() {
                let (a, b) = existing[i];
                let (c, d) = incoming[j];
                let (low, high) = (a.max(c), b.min(d));
                if low <= high {
                    common.push((low, high));
                }
                if b < d {
                    i += 1;
                } else {
                    j += 1;
                }
            }
            *existing = common;
        }
    }
}

#[derive(PartialEq)]
enum Output {
    Scalar(Scalar),
    Count,
    CountValue(Scalar),
    Sum(Scalar),
    Extreme(Scalar, bool),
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
        Expr::BinaryOp { left, op, right }
            if matches!(
                op,
                BinaryOperator::Plus
                    | BinaryOperator::Minus
                    | BinaryOperator::Multiply
                    | BinaryOperator::Divide
                    | BinaryOperator::Modulo
            ) =>
        {
            let (a, b) = (bind(left, fields)?, bind(right, fields)?);
            if a.kind(fields) != &Kind::Int || b.kind(fields) != &Kind::Int {
                return Err("arithmetic requires integers".into());
            }
            return Ok(Scalar::Arithmetic(Box::new(a), op.clone(), Box::new(b)));
        }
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

fn observe_filter(store: &Store, table: &str, filter: &Option<Predicate>) -> Result<()> {
    let predicate = filter.clone();
    store.observe(
        table,
        Some(Box::new(move |row| match &predicate {
            Some(predicate) => predicate.matches(row),
            None => Ok(true),
        })),
    )
}

pub fn modify(
    store: &Store,
    source: &TableWithJoins,
    selection: Option<&Expr>,
    assignments: Option<&[Assignment]>,
    use_indexes: bool,
) -> Result<usize> {
    if !source.joins.is_empty() {
        return Err("modifications support a single table".into());
    }
    let mut fields = Vec::new();
    let table = bind_table(store, &source.relation, &mut fields)?;
    let filter = selection
        .map(|expr| Predicate::bind(expr, &fields))
        .transpose()?;
    let updates = assignments
        .map(|assignments| bind_assignments(assignments, &fields))
        .transpose()?;

    observe_filter(store, &table, &filter)?;
    let mut replacement = Vec::new();
    let mut deleted = Vec::new();
    let mut matched = 0;
    let mut ranges = BTreeMap::new();
    if use_indexes && let Some(filter) = &filter {
        filter.ranges(&mut ranges);
    }
    store.visit_records(&table, ranges, None, &mut |pointer, mut row| {
        if let Some(filter) = &filter
            && !filter.matches(&row)?
        {
            return Ok(());
        }
        matched += 1;
        if let Some(updates) = &updates {
            // Evaluate against the original row before applying any assignment.
            let values = updates
                .iter()
                .map(|(_, v)| v.get(&row).map(Cow::into_owned))
                .collect::<Result<Vec<_>>>()?;
            if updates
                .iter()
                .zip(&values)
                .all(|((col, _), v)| &row[*col] == v)
            {
                return Ok(());
            }
            for ((column, _), value) in updates.iter().zip(values) {
                row[*column] = value;
            }
            replacement.push(row);
        }
        deleted.push(pointer);
        Ok(())
    })?;
    if !deleted.is_empty() {
        store.apply_changes(&table, &deleted, &replacement)?;
    }
    Ok(matched)
}

fn bind_assignments(assignments: &[Assignment], fields: &[Field]) -> Result<Vec<(usize, Scalar)>> {
    let mut updates = Vec::new();
    for assignment in assignments {
        let AssignmentTarget::ColumnName(name) = &assignment.target else {
            return Err("tuple assignments are unsupported".into());
        };
        let target = match name.0.as_slice() {
            [column] => Expr::Identifier(column.clone()),
            [_, _] => Expr::CompoundIdentifier(name.0.clone()),
            _ => return Err("expected a column name in SET".into()),
        };
        let Scalar::Column(column) = bind(&target, fields)? else {
            unreachable!("SET target is a column reference");
        };
        if updates.iter().any(|(previous, _)| *previous == column) {
            return Err(format!("duplicate SET target: {target}").into());
        }
        let value = bind(&assignment.value, fields)?;
        if value.kind(fields) != &fields[column].kind {
            return Err(format!("SET value has the wrong type for {target}").into());
        }
        updates.push((column, value));
    }
    Ok(updates)
}

pub fn plain_query(query: &Query) -> Result<()> {
    if query.order_by.is_some() || query.limit.is_some() || query.offset.is_some() {
        return Err("ORDER BY, LIMIT and OFFSET are unsupported in INSERT".into());
    }
    check_query(query)
}

fn check_query(query: &Query) -> Result<()> {
    if query.with.is_some()
        || query.fetch.is_some()
        || !query.limit_by.is_empty()
        || !query.locks.is_empty()
    {
        return Err("WITH, FETCH, LIMIT BY and locking clauses are unsupported".into());
    }
    Ok(())
}

pub struct Stats {
    detail: String,
    children: Vec<Stats>,
}

impl Stats {
    fn scan(table: &str, scan: &crate::storage::ScanStats) -> Self {
        let name = if scan.index_fallback {
            "Sequential Scan (index cost fallback)"
        } else if scan.index_only {
            "Index Only Scan"
        } else if scan.index_pages == 0 {
            "Sequential Scan"
        } else {
            "B+ Tree Scan"
        };
        let estimate = scan.estimate.map_or_else(String::new, |(column, rows)| {
            format!(" candidate_column={} estimated_rows={rows}", column + 1)
        });
        Self {
            detail: format!(
                "{name} [{table}] rows_out={} data_pages={} index_pages={} index_probes={} decoded_rows={}{estimate}",
                scan.rows,
                scan.data_pages,
                scan.index_pages,
                scan.index_probes,
                if scan.index_only { 0 } else { scan.rows }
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

pub enum QueryOutput<'a> {
    Headings(&'a [String]),
    Row(&'a [Value]),
}

type OutputSink<'a> = dyn FnMut(QueryOutput<'_>) -> Result<()> + 'a;

// Independent subqueries run once against the same snapshot as the outer scan.
fn bind_where(expr: &Expr, fields: &[Field], store: &Store, indexes: bool) -> Result<Predicate> {
    let recurse = |e: &Expr| bind_where(e, fields, store, indexes).map(Box::new);
    match expr {
        Expr::Nested(e) => bind_where(e, fields, store, indexes),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => Ok(Predicate::And(recurse(left)?, recurse(right)?)),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Or,
            right,
        } => Ok(Predicate::Or(recurse(left)?, recurse(right)?)),
        Expr::InSubquery {
            expr,
            subquery,
            negated,
        } => {
            let subject = bind(expr, fields)?;
            let mut values = BTreeSet::new();
            execute(
                store,
                subquery,
                indexes,
                Some(&mut |out| {
                    match out {
                        QueryOutput::Headings(cols) if cols.len() != 1 => {
                            return Err("IN subquery requires one column".into());
                        }
                        QueryOutput::Row(row) => {
                            if !matches!(
                                (&row[0], subject.kind(fields)),
                                (Value::Int(_), Kind::Int)
                                    | (Value::Text(_), Kind::Text)
                                    | (Value::Null, _)
                            ) {
                                return Err("incompatible IN subquery type".into());
                            }
                            values.insert(row[0].clone());
                        }
                        _ => (),
                    }
                    Ok(())
                }),
            )?;
            if *negated && values.contains(&Value::Null) {
                values.clear();
                return Ok(Predicate::In(subject, values, false));
            }
            values.remove(&Value::Null);
            Ok(Predicate::In(subject, values, *negated))
        }
        Expr::Exists { subquery, negated } => {
            let mut found = false;
            execute(
                store,
                subquery,
                indexes,
                Some(&mut |out| {
                    found |= matches!(out, QueryOutput::Row(_));
                    Ok(())
                }),
            )?;
            Ok(Predicate::Compare(
                Scalar::Literal(Value::Int(i64::from(found != *negated))),
                BinaryOperator::Eq,
                Scalar::Literal(Value::Int(1)),
            ))
        }
        _ => Predicate::bind(expr, fields),
    }
}

pub fn execute(
    store: &Store,
    query: &Query,
    use_indexes: bool,
    mut sink: Option<&mut OutputSink<'_>>,
) -> Result<Stats> {
    check_query(query)?;
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err("expected SELECT".into());
    };
    let distinct = matches!(select.distinct, Some(sqlparser::ast::Distinct::Distinct));
    if select.distinct.is_some() && !distinct
        || select.top.is_some()
        || select.into.is_some()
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
    let mut inputs = vec![(table.clone(), fields.len())];
    // A mandatory cross-table comparison drives the join. Other ON
    // conjuncts may be applied after joining only in an all-inner tree.
    fn anchor(p: &Predicate, boundary: usize) -> Option<(usize, BinaryOperator, usize)> {
        match p {
            Predicate::And(a, b) => match (anchor(a, boundary), anchor(b, boundary)) {
                (_, Some(t)) if t.1 == BinaryOperator::Eq => Some(t),
                (x, y) => x.or(y),
            },
            Predicate::Compare(Scalar::Column(a), op, Scalar::Column(b))
                if (*a < boundary) != (*b < boundary) =>
            {
                Some((*a, op.clone(), *b))
            }
            _ => None,
        }
    }
    let dynamic_join =
        if let [SelectItem::UnnamedExpr(Expr::Function(f))] = select.projection.as_slice() {
            matches!(
                f.name.to_string().to_ascii_uppercase().as_str(),
                "SOLVE_JOINT"
                    | "PROJECT_JOINT"
                    | "TRACE_JOINT"
                    | "SOLVE_JOINT_RANK"
                    | "PROJECT_JOINT_RANK"
                    | "TRACE_JOINT_RANK"
                    | "SOLVE_JOINT_LEAD"
                    | "PROJECT_JOINT_LEAD"
                    | "TRACE_JOINT_LEAD"
                    | "TRACE_REJOIN"
                    | "TRACE_REJOIN_LEAD"
                    | "TRACE_REJOIN_RANK"
                    | "SOLVE_REJOIN_RANK"
                    | "PROJECT_REJOIN_RANK"
                    | "SOLVE_REJOIN"
                    | "PROJECT_REJOIN"
                    | "SOLVE_REJOIN_LEAD"
                    | "PROJECT_REJOIN_LEAD"
            )
        } else {
            false
        };
    let mut generic = false;
    let mut join_tests = vec![];
    let mut residuals = vec![];
    let mut edges = Vec::new();
    for join in &source.joins {
        let (constraint, keep_left, keep_right) = match &join.join_operator {
            JoinOperator::Inner(c) => (c, false, false),
            JoinOperator::LeftOuter(c) => (c, true, false),
            JoinOperator::RightOuter(c) => (c, false, true),
            JoinOperator::FullOuter(c) => (c, true, true),
            _ => return Err("unsupported join type".into()),
        };
        let JoinConstraint::On(on) = constraint else {
            return Err("JOIN requires a column comparison".into());
        };
        let boundary = fields.len();
        let right_table = bind_table(store, &join.relation, &mut fields)?;
        let predicate = Predicate::bind(on, &fields)?;
        join_tests.push((predicate.clone(), keep_left, keep_right));
        inputs.push((right_table, fields.len()));
        if dynamic_join {
            continue;
        }
        let Some((left, operator, right)) = anchor(&predicate, boundary) else {
            generic = true;
            continue;
        };
        if matches!(predicate, Predicate::And(..)) {
            residuals.push(predicate)
        }
        let op = &operator;
        use BinaryOperator::{Eq, Gt, GtEq, Lt, LtEq, NotEq};
        let op = match op {
            Lt if left > right => Gt,
            LtEq if left > right => GtEq,
            Gt if left > right => Lt,
            GtEq if left > right => LtEq,
            Eq | NotEq | Lt | LtEq | Gt | GtEq => op.clone(),
            _ => return Err("unsupported JOIN comparison".into()),
        };
        let (left, right) = (left.min(right), left.max(right));
        if left >= boundary || right < boundary {
            return Err("JOIN expects one column from each side".into());
        }
        if fields[left].kind != fields[right].kind {
            return Err("JOIN columns must have the same type".into());
        }

        edges.push(join_order::Step {
            left,
            right,
            op,
            keep_left,
            keep_right,
        });
    }
    let mut filter = select
        .selection
        .as_ref()
        .map(|expr| bind_where(expr, &fields, store, use_indexes))
        .transpose()?;
    if !residuals.is_empty() && edges.iter().any(|e| e.keep_left || e.keep_right) {
        generic = true;
    }
    if generic {
        residuals.clear()
    }
    for p in residuals {
        filter = Some(match filter {
            Some(f) => Predicate::And(Box::new(p), Box::new(f)),
            None => p,
        })
    }
    if let [SelectItem::UnnamedExpr(Expr::Function(f))] = select.projection.as_slice()
        && (dynamic_join
            || matches!(
                f.name.to_string().to_ascii_uppercase().as_str(),
                "STABILITY"
                    | "STABILITY_PATH"
                    | "RANK_TARGETS"
                    | "WHAT_IF"
                    | "WHAT_IF_EACH"
                    | "WHAT_IF_NET"
                    | "WHAT_IF_EACH_NET"
                    | "TRACE_SUM"
                    | "SOLVE_SUM"
                    | "SOLVE_LEAD"
                    | "SUM_BOUNDS"
                    | "TRACE_SUM_ONCE"
                    | "SOLVE_SUM_ONCE"
                    | "SUM_BOUNDS_ONCE"
                    | "SOLVE_THRESHOLDS"
                    | "PROJECT_THRESHOLDS"
                    | "SOLVE_GROUPS"
                    | "PROJECT_GROUPS"
                    | "SOLVE_LEAD_ONCE"
                    | "PROJECT_LEAD_ONCE"
            ))
    {
        if generic {
            return Err("use REJOIN analysis for general join predicates".into());
        }
        return stability::analyze(
            store,
            query,
            &fields,
            analysis::Source {
                join_tests,
                inputs,
                edges,
                indexed: use_indexes,
            },
            filter.as_ref(),
            sink,
        );
    }

    let mut plan = if generic {
        Plan::Predicates {
            inputs,
            tests: join_tests,
        }
    } else if edges.is_empty() {
        Plan::Scan {
            table,
            ranges: BTreeMap::new(),
            covered: None,
        }
    } else {
        join_order::plan(store, &fields, inputs, edges, filter.as_ref(), use_indexes)?
    };
    match &plan {
        Plan::Scan { table, .. } => observe_filter(store, table, &filter)?,
        _ => store.require_table_validation(),
    }
    if use_indexes && let (Plan::Scan { ranges, .. }, Some(filter)) = (&mut plan, &filter) {
        filter.ranges(ranges);
    }

    let mut windows = Vec::new();
    let mut headings = Vec::new();
    let mut output = Vec::new();
    for item in &select.projection {
        let (expr, heading) = match item {
            SelectItem::UnnamedExpr(expr) => (expr, expr.to_string()),
            SelectItem::ExprWithAlias { expr, alias } => (expr, identifier(alias)),
            SelectItem::QualifiedWildcard(name, options) if options == &Default::default() => {
                let relation = table_name(name)?;
                let before = output.len();
                for (index, field) in fields
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.relation == relation)
                {
                    headings.push(field.name.clone());
                    output.push(Output::Scalar(Scalar::Column(index)));
                }
                if before == output.len() {
                    return Err(format!("unknown relation: {relation}").into());
                }
                continue;
            }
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
        if let Some(window) = window::Window::bind(expr, &fields)? {
            output.push(Output::Scalar(Scalar::Column(fields.len() + windows.len())));
            windows.push(window);
        } else {
            output.push(bind_output(expr, &fields)?);
        }
    }
    let limit = query.limit.as_ref().map(nonnegative_integer).transpose()?;
    let offset = query
        .offset
        .as_ref()
        .map(|clause| nonnegative_integer(&clause.value))
        .transpose()?
        .unwrap_or(0);
    let sort_keys = if let Some(order) = &query.order_by {
        if order.interpolate.is_some() || order.exprs.is_empty() {
            return Err("ORDER BY requires explicit sort keys".into());
        }
        order
            .exprs
            .iter()
            .map(|key| {
                if key.with_fill.is_some() {
                    return Err("ORDER BY WITH FILL is unsupported".into());
                }
                let ascending = key.asc.unwrap_or(true);
                Ok(SortKey {
                    column: order_column(&key.expr, &headings, &mut output, &fields, distinct)?,
                    ascending,
                    nulls_first: key.nulls_first.unwrap_or(!ascending),
                })
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let max_sort_rows = std::env::var("DATASYSTEM_SORT_MAX_ROWS")
        .map_or(Ok(crate::platform::default_limit(100_000, 2048)), |n| {
            n.parse::<usize>()
        })?;
    if max_sort_rows == 0 {
        return Err("sort row limit must be positive".into());
    }
    let top = (!sort_keys.is_empty()).then(|| {
        let n = limit.unwrap_or(usize::MAX);
        TopN::new(
            &sort_keys,
            if n == 0 { 0 } else { offset.saturating_add(n) },
            max_sort_rows,
        )
    });
    let group_keys = match &select.group_by {
        GroupByExpr::Expressions(keys, modifiers) if modifiers.is_empty() => keys
            .iter()
            .map(|key| bind(key, &fields))
            .collect::<Result<Vec<_>>>()?,
        _ => return Err("unsupported GROUP BY clause".into()),
    };
    if !windows.is_empty() && select.having.is_some() {
        return Err("window functions over grouped output are unsupported".into());
    }
    let having = select
        .having
        .as_ref()
        .map(|expr| bind_having(expr, &fields, &headings, &mut output))
        .transpose()?;
    if let Plan::Scan {
        ranges, covered, ..
    } = &mut plan
    {
        *covered = ranges
            .keys()
            .copied()
            .find(|&column| {
                filter
                    .as_ref()
                    .is_none_or(|predicate| predicate.covered_by(column))
                    && group_keys.iter().all(|key| key.covered_by(column))
                    && output.iter().all(|item| match item {
                        Output::Scalar(expr)
                        | Output::Sum(expr)
                        | Output::Extreme(expr, _)
                        | Output::CountValue(expr) => expr.covered_by(column),
                        Output::Count => true,
                    })
            })
            .map(|column| (column, fields.len()));
    }
    let aggregate = having.is_some()
        || !group_keys.is_empty()
        || output.iter().any(|item| !matches!(item, Output::Scalar(_)));
    if aggregate && !windows.is_empty() {
        return Err("window functions over grouped output are unsupported".into());
    }
    if aggregate {
        for item in &output {
            if let Output::Scalar(expr) = item
                && !matches!(expr, Scalar::Literal(_))
                && !group_keys.contains(expr)
            {
                return Err("selected columns must appear in GROUP BY".into());
            }
        }
    }
    let budget = std::env::var("DATASYSTEM_JOIN_BUDGET_BYTES").map_or(
        Ok(crate::platform::default_limit(
            64 * 1024 * 1024,
            4 * 1024 * 1024,
        )),
        |value| value.parse::<usize>(),
    )?;
    if budget == 0 {
        return Err("join budget must be positive".into());
    }
    let group_limit = std::env::var("DATASYSTEM_GROUP_MAX_ACTIVE")
        .map_or(Ok(crate::platform::default_limit(100_000, 2048)), |value| {
            value.parse::<usize>()
        })?;
    if group_limit == 0 {
        return Err("active group limit must be positive".into());
    }
    let mut groups = Groups::new(group_limit, output.len());
    if aggregate && group_keys.is_empty() {
        groups.entry(Vec::new())?;
    }
    if let Some(sink) = &mut sink {
        sink(QueryOutput::Headings(&headings))?;
    }
    let mut result = ResultStream {
        sink,
        width: headings.len(),
        seen: distinct.then(HashSet::new),
        limit,
        top,
        offset,
    };
    let mut scanned = 0;
    let mut kept = 0;
    let mut buffered = Vec::new();
    let mut consume = |row: Row| {
        scanned += 1;
        if let Some(filter) = &filter
            && !filter.matches(&row)?
        {
            return Ok(());
        }
        kept += 1;
        if aggregate {
            let key = group_keys
                .iter()
                .map(|expr| expr.get(&row).map(Cow::into_owned))
                .collect::<Result<Row>>()?;
            groups.entry(key)?.add(&row, &output)?;
        } else if !windows.is_empty() {
            buffered.push(row);
        } else if result.wants_row(kept - 1) {
            result.push(project_scalars(&output, &row)?, kept - 1)?;
        }
        Ok(())
    };
    let mut stats = match (&plan, limit) {
        (Plan::Scan { table, .. }, Some(n))
            if windows.is_empty()
                && filter.is_none()
                && !aggregate
                && !distinct
                && sort_keys.is_empty() =>
        {
            let needed = if n == 0 { 0 } else { offset.saturating_add(n) };
            Stats::scan(table, &store.visit_prefix(table, needed, &mut consume)?)
        }
        _ => plan.run(store, budget, &mut consume)?,
    };
    if filter.is_some() {
        stats = Stats::operator("Filter", scanned, kept, vec![stats]);
    }
    if !windows.is_empty() {
        window::Window::apply_all(&windows, &mut buffered)?;
        for (ordinal, row) in buffered.iter().enumerate() {
            if result.wants_row(ordinal) {
                result.push(project_scalars(&output, row)?, ordinal)?;
            }
        }
        stats = Stats::operator("Window", kept, kept, vec![stats]);
    }
    if !aggregate {
        return result.finish(Stats::operator("Projection", kept, kept, vec![stats]), kept);
    }
    let mut group_ordinal = 0;
    let (group_count, spill_bytes) = groups.finish(|key, group| {
        let row = output
            .iter()
            .enumerate()
            .map(|(slot, item)| {
                let value = match item {
                    Output::Scalar(Scalar::Literal(value)) => value.clone(),
                    Output::Scalar(expr) => {
                        let index = group_keys
                            .iter()
                            .position(|key| key == expr)
                            .expect("grouping columns were validated");
                        key[index].clone()
                    }
                    Output::Count => Value::Int(group.count),
                    Output::CountValue(_) => Value::Int(group.present[slot]),
                    Output::Extreme(..) => group
                        .extrema
                        .get(slot)
                        .and_then(Option::as_ref)
                        .map_or(Value::Null, |(v, _)| v.clone()),
                    Output::Sum(_) if group.present[slot] == 0 => Value::Null,
                    Output::Sum(_) => {
                        Value::Int(i64::try_from(group.sums[slot]).map_err(|_| "SUM overflow")?)
                    }
                };
                Ok(value)
            })
            .collect::<Result<Row>>()?;
        if let Some(filter) = &having
            && !filter.matches(&row)?
        {
            return Ok(());
        }
        let ordinal = group_ordinal;
        group_ordinal += 1;
        if result.wants_row(ordinal) {
            result.push(row, ordinal)?;
        }
        Ok(())
    })?;
    let name = if spill_bytes > 0 {
        "External Group Aggregate"
    } else {
        "Group Aggregate"
    };
    let mut stats = Stats::operator(name, kept, group_count, vec![stats]);
    if spill_bytes > 0 {
        stats
            .detail
            .push_str(&format!(" spill_bytes={spill_bytes}"));
    }
    if having.is_some() {
        stats = Stats::operator("Having", group_count, group_ordinal, vec![stats]);
    }
    result.finish(stats, group_ordinal)
}

fn project_scalars(output: &[Output], row: &Row) -> Result<Row> {
    output
        .iter()
        .map(|item| {
            let Output::Scalar(expr) = item else {
                unreachable!("projection has only scalars")
            };
            expr.get(row).map(Cow::into_owned)
        })
        .collect()
}

fn nonnegative_integer(expr: &Expr) -> Result<usize> {
    let Expr::Value(SqlValue::Number(text, false)) = expr else {
        return Err("expected a nonnegative integer literal".into());
    };
    Ok(text.parse()?)
}

// Bind HAVING against the grouped row. Aggregates not in SELECT are
// appended as internal slots and removed before returning the result.
fn bind_having(
    expr: &Expr,
    fields: &[Field],
    headings: &[String],
    output: &mut Vec<Output>,
) -> Result<Predicate> {
    fn lower(
        expr: &mut Expr,
        fields: &[Field],
        headings: &[String],
        output: &mut Vec<Output>,
    ) -> Result<()> {
        match expr {
            Expr::Nested(e) => lower(e, fields, headings, output)?,
            Expr::BinaryOp { left, right, .. } => {
                lower(left, fields, headings, output)?;
                lower(right, fields, headings, output)?;
            }
            Expr::Between {
                expr, low, high, ..
            } => {
                for part in [expr, low, high] {
                    lower(part, fields, headings, output)?;
                }
            }
            Expr::Like { expr, .. }
            | Expr::IsNull(expr)
            | Expr::IsNotNull(expr)
            | Expr::InList { expr, .. } => lower(expr, fields, headings, output)?,
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Function(_) => {
                let slot = order_column(expr, headings, output, fields, false)?;
                *expr = Expr::Identifier(Ident::new(format!("slot{slot}")));
            }
            _ => (),
        }
        Ok(())
    }
    let mut expr = expr.clone();
    lower(&mut expr, fields, headings, output)?;
    let grouped = output
        .iter()
        .enumerate()
        .map(|(i, item)| Field {
            relation: String::new(),
            name: format!("slot{i}"),
            kind: match item {
                Output::Scalar(v) | Output::Extreme(v, _) => v.kind(fields).clone(),
                _ => Kind::Int,
            },
        })
        .collect::<Vec<_>>();
    Predicate::bind(&expr, &grouped)
}

fn order_column(
    expr: &Expr,
    headings: &[String],
    output: &mut Vec<Output>,
    fields: &[Field],
    distinct: bool,
) -> Result<usize> {
    if matches!(expr, Expr::Value(SqlValue::Number(_, _))) {
        return nonnegative_integer(expr)?
            .checked_sub(1)
            .filter(|&index| index < headings.len())
            .ok_or_else(|| "ORDER BY position is outside the SELECT list".into());
    }
    if let Expr::Identifier(id) = expr {
        let name = identifier(id);
        let mut matches = headings
            .iter()
            .enumerate()
            .filter(|(_, heading)| **heading == name);
        if let Some((index, _)) = matches.next() {
            if matches.next().is_some() {
                return Err(format!("ambiguous ORDER BY name: {name}").into());
            }
            return Ok(index);
        }
    }
    let key = bind_output(expr, fields)?;
    if let Some(slot) = output.iter().position(|item| *item == key) {
        return Ok(slot);
    }
    if distinct {
        return Err("SELECT DISTINCT requires projected sort keys".into());
    }
    output.push(key);
    Ok(output.len() - 1)
}

struct ResultStream<'a, 'sink, 'keys> {
    width: usize,
    seen: Option<HashSet<Row>>,
    sink: Option<&'a mut OutputSink<'sink>>,
    limit: Option<usize>,
    top: Option<TopN<'keys>>,
    offset: usize,
}

impl ResultStream<'_, '_, '_> {
    fn wants_row(&self, ordinal: usize) -> bool {
        if self.seen.is_some() {
            true
        } else if self.top.is_some() {
            self.limit != Some(0)
        } else {
            self.sink.is_some()
                && ordinal >= self.offset
                && self.limit.is_none_or(|limit| ordinal - self.offset < limit)
        }
    }

    fn push(&mut self, mut row: Row, mut ordinal: usize) -> Result<()> {
        if self.top.is_none() {
            row.truncate(self.width);
        }
        if let Some(seen) = &mut self.seen {
            ordinal = seen.len();
            if !seen.insert(row[..self.width].to_vec()) {
                return Ok(());
            }
            if self.top.is_none()
                && (ordinal < self.offset || self.limit.is_some_and(|n| ordinal - self.offset >= n))
            {
                return Ok(());
            }
        }
        if let Some(top) = &mut self.top {
            top.push(row, ordinal)?;
        } else if let Some(sink) = &mut self.sink {
            sink(QueryOutput::Row(&row))?;
        }
        Ok(())
    }

    fn finish(mut self, child: Stats, count: usize) -> Result<Stats> {
        let (child, count) = if let Some(seen) = self.seen.take() {
            (
                Stats::operator("Distinct", count, seen.len(), vec![child]),
                seen.len(),
            )
        } else {
            (child, count)
        };
        if self.top.is_none() && self.limit.is_none() && self.offset == 0 {
            return Ok(child);
        }
        let mut spill_bytes = 0;
        let name = if let Some(top) = self.top {
            spill_bytes = top.finish(self.offset, |mut row| {
                row.truncate(self.width);
                if let Some(sink) = &mut self.sink {
                    sink(QueryOutput::Row(&row))?;
                }
                Ok(())
            })?;
            if spill_bytes > 0 {
                "External Sort"
            } else if self.limit.is_some() {
                "Top N"
            } else {
                "Sort"
            }
        } else {
            "Limit"
        };
        let remaining = count.saturating_sub(self.offset);
        let returned = self.limit.map_or(remaining, |limit| remaining.min(limit));
        let mut stats = Stats::operator(name, count, returned, vec![child]);
        if spill_bytes > 0 {
            stats
                .detail
                .push_str(&format!(" spill_bytes={spill_bytes}"));
        }
        if self.offset > 0 {
            stats.detail.push_str(&format!(" offset={}", self.offset));
        }
        Ok(stats)
    }
}

enum Plan {
    Predicates {
        inputs: Vec<(String, usize)>,
        tests: Vec<(Predicate, bool, bool)>,
    },
    Input {
        table: String,
        ranges: IndexRanges,
    },
    Ordered {
        inner: Box<Plan>,
        layout: Vec<usize>,
        description: String,
    },
    Scan {
        table: String,
        ranges: IndexRanges,
        covered: Option<(usize, usize)>,
    },
    Join {
        left: Box<Plan>,
        right: String,
        right_ranges: IndexRanges,
        keys: (usize, usize),
        op: BinaryOperator,
        outer: Option<crate::join::Outer>,
    },
}

impl Plan {
    fn run(self, store: &Store, budget: usize, emit: &mut crate::join::Emit<'_>) -> Result<Stats> {
        let (left, right, keys, outer, right_ranges, op) = match self {
            Self::Join {
                left,
                right,
                keys,
                outer,
                right_ranges,
                op,
            } => (left, right, keys, outer, right_ranges, op),
            Self::Predicates { inputs, tests } => {
                return predicate_join::run(store, inputs, tests, emit);
            }
            Self::Input { table, ranges } => return join_order::scan(store, &table, ranges, emit),
            Self::Scan {
                table,
                ranges,
                covered,
            } => {
                return Ok(Stats::scan(
                    &table,
                    &store.visit(&table, ranges, covered, emit)?,
                ));
            }
            Self::Ordered {
                inner,
                layout,
                description,
            } => {
                let child = inner.run(store, budget, &mut |mut physical| {
                    let logical = layout
                        .iter()
                        .map(|&i| std::mem::replace(&mut physical[i], Value::Null))
                        .collect();
                    emit(logical)
                })?;
                return Ok(Stats {
                    detail: description,
                    children: vec![child],
                });
            }
        };

        let mut left_stats = None;
        let mut right_stats = None;
        let mut input = 0;
        let mut output = 0;
        let mut ranges = Some(right_ranges);
        let mut read_right = |emit: &mut crate::join::Emit<'_>| {
            right_stats = Some(join_order::scan(
                store,
                &right,
                ranges.take().expect("right input runs once"),
                &mut |row| {
                    input += 1;
                    emit(row)
                },
            )?);
            Ok(())
        };
        let mut left = Some(left);
        let mut left_count = 0;
        let mut read_left = |emit: &mut crate::join::Emit<'_>| {
            left_stats = Some(left.take().expect("left input runs once").run(
                store,
                budget,
                &mut |row| {
                    left_count += 1;
                    emit(row)
                },
            )?);
            Ok(())
        };
        let mut count_output = |row| {
            output += 1;
            emit(row)
        };
        let spill = store
            .page_count(&right)?
            .saturating_mul(crate::storage::PAGE_SIZE as u64)
            > budget as u64;
        let bytes = if op != BinaryOperator::Eq {
            outer.as_ref().ok_or("missing range join widths")?.range(
                &mut read_right,
                &mut read_left,
                keys,
                &op,
                &mut count_output,
            )?;
            0
        } else if let Some(ref outer) = outer {
            outer.run(&mut read_right, &mut read_left, keys, &mut count_output)?;
            0
        } else if spill {
            crate::join::partitioned(
                &mut read_right,
                &mut read_left,
                keys,
                budget,
                &mut count_output,
            )?
        } else {
            crate::join::in_memory(&mut read_right, &mut read_left, keys, &mut count_output)?;
            0
        };
        let children = vec![
            left_stats.expect("left side executed"),
            right_stats.expect("right side executed"),
        ];
        let mut stats = Stats::operator(
            if op != BinaryOperator::Eq {
                "Sorted Range Join"
            } else if outer.is_some() {
                "Outer Hash Join"
            } else if spill {
                "Partitioned Hash Join"
            } else {
                "Hash Join"
            },
            input + left_count,
            output,
            children,
        );
        if spill && outer.is_none() {
            stats.detail.push_str(&format!(" spill_bytes={bytes}"));
        }
        Ok(stats)
    }
}

impl GroupState {
    fn add(&mut self, row: &Row, output: &[Output]) -> Result<()> {
        self.count = self.count.checked_add(1).ok_or("COUNT overflow")?;
        for (slot, item) in output.iter().enumerate() {
            let (Output::Extreme(expr, _) | Output::Sum(expr) | Output::CountValue(expr)) = item
            else {
                continue;
            };
            let value = expr.get(row)?;
            if matches!(value.as_ref(), Value::Null) {
                continue;
            }
            self.present[slot] += 1;
            match item {
                Output::Extreme(_, max) => self.extreme(slot, value.into_owned(), *max),
                Output::Sum(_) => {
                    let Value::Int(n) = *value else {
                        return Err("SUM requires integer values".into());
                    };
                    self.sums[slot] = self.sums[slot]
                        .checked_add(i128::from(n))
                        .ok_or("SUM overflow")?;
                }
                _ => (),
            }
        }
        Ok(())
    }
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
            ("COUNT", [FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))]) => {
                return Ok(Output::CountValue(bind(expr, fields)?));
            }
            (op @ ("MIN" | "MAX"), [FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))]) => {
                return Ok(Output::Extreme(bind(expr, fields)?, op == "MAX"));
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
