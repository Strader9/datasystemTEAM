use crate::query::{self, QueryOutput};
use crate::storage::{Kind, Result, Store, Value};
use serde::{Deserialize, Serialize};
use sqlparser::{ast::Statement, dialect::GenericDialect, parser::Parser};
use std::collections::BTreeSet;

#[derive(Deserialize)]
pub struct Request {
    table: String,
    key: String,
    ids: Vec<String>,
    rule: Option<String>,
}

#[derive(Default, Serialize)]
struct Audit {
    matched: usize,
    extra: usize,
    missing: usize,
    extra_example: Option<String>,
    missing_example: Option<String>,
}

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn rows(store: &Store, sql: &str, mut emit: impl FnMut(&[Value]) -> Result<()>) -> Result<()> {
    let statements = Parser::parse_sql(&GenericDialect {}, sql)?;
    let [Statement::Query(select)] = statements.as_slice() else {
        return Err("需要单条查询".into());
    };
    query::execute(
        store,
        select,
        true,
        Some(&mut |event| {
            if let QueryOutput::Row(row) = event {
                emit(row)?;
            }
            Ok(())
        }),
    )?;
    Ok(())
}

fn audit(store: &Store, prefix: &str, rule: &str, targets: &BTreeSet<i64>) -> Result<Audit> {
    let mut found = BTreeSet::new();
    let mut result = Audit::default();
    rows(store, &format!("{prefix} WHERE {rule}"), |row| {
        let [Value::Int(id)] = row else {
            return Err("标识列必须为整数".into());
        };
        if targets.contains(id) && found.insert(*id) {
            result.matched += 1;
        } else {
            result.extra += 1;
            result.extra_example.get_or_insert_with(|| id.to_string());
        }
        Ok(())
    })?;
    result.missing = targets.len() - found.len();
    result.missing_example = targets.difference(&found).next().map(ToString::to_string);
    Ok(result)
}

pub fn run(store: &Store, request: Request) -> Result<serde_json::Value> {
    let schema = store.schema(&request.table)?;
    let key = schema
        .iter()
        .position(|col| col.name == request.key && col.kind == Kind::Int)
        .ok_or("请选择存在的整数标识列")?;
    if request.ids.is_empty() || request.ids.len() > 256 {
        return Err("请输入 1 至 256 个目标 ID".into());
    }
    let targets = request
        .ids
        .iter()
        .map(|v| v.parse::<i64>())
        .collect::<std::result::Result<BTreeSet<_>, _>>()?;
    let table = ident(&request.table);
    let key_name = ident(&request.key);
    let prefix = format!("SELECT {key_name} FROM {table}");
    if let Some(rule) = request.rule {
        return Ok(serde_json::json!({"audit": audit(store, &prefix, &rule, &targets)?}));
    }

    let list = targets
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let baseline = if targets.len() == 1 {
        format!("{key_name} = {list}")
    } else {
        format!("{key_name} IN ({list})")
    };
    let mut seen = BTreeSet::new();
    let mut values = vec![BTreeSet::new(); schema.len()];
    rows(
        store,
        &format!("SELECT * FROM {table} WHERE {baseline}"),
        |row| {
            let Value::Int(id) = row[key] else {
                return Err("标识列必须为整数".into());
            };
            if !seen.insert(id) {
                return Err(format!("ID {id} 对应多行，请选择唯一标识列").into());
            }
            for (set, value) in values.iter_mut().zip(row) {
                set.insert(value.clone());
            }
            Ok(())
        },
    )?;
    if let Some(id) = targets.difference(&seen).next() {
        return Err(format!("找不到目标 ID {id}").into());
    }

    let mut candidates = vec![baseline.clone()];
    let mut equalities = Vec::new();
    let baseline_length = baseline.chars().count();
    for (col, set) in schema.iter().zip(values) {
        let name = ident(&col.name);
        let literals: Vec<_> = set
            .iter()
            .map(|v| match v {
                Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
                _ => v.to_string(),
            })
            .collect();
        if literals.len() == 1 {
            let equality = format!("{name} = {}", literals[0]);
            let length = equality.chars().count();
            for (previous, previous_length) in &equalities {
                if length + previous_length + 5 <= baseline_length {
                    candidates.push(format!("{previous} AND {equality}"));
                }
            }
            if length < baseline_length {
                equalities.push((equality.clone(), length));
            }
            candidates.push(equality);
        } else {
            candidates.push(format!("{name} IN ({})", literals.join(", ")));
            if col.kind == Kind::Int {
                candidates.push(format!(
                    "{name} BETWEEN {} AND {}",
                    literals[0],
                    literals.last().unwrap()
                ));
            }
        }
    }
    candidates.sort_by_cached_key(|rule| (rule.chars().count(), rule.clone()));
    candidates.dedup();
    let mut counterexample = None;
    for rule in candidates {
        let check = audit(store, &prefix, &rule, &targets)?;
        if check.extra == 0 && check.missing == 0 {
            return Ok(
                serde_json::json!({"rule": rule, "baseline": baseline, "audit": check,
                "sql": format!("SELECT * FROM {table} WHERE {rule};"), "counterexample": counterexample}),
            );
        }
        if counterexample.is_none() {
            counterexample = Some(serde_json::json!({"rule":rule, "audit":check}));
        }
    }
    Err("未能验证 ID 条件".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Column, Transaction};
    use Value::{Int, Text};

    #[test]
    fn combines_two_shared_attributes_when_each_alone_overselects() -> Result<()> {
        let db = tempfile::tempdir()?;
        let tx = Transaction::begin(db.path())?;
        let schema: Vec<_> = ["id", "x", "y"]
            .into_iter()
            .map(|name| Column {
                name: name.into(),
                kind: Kind::Int,
            })
            .collect();
        tx.store.create("t", &schema)?;
        let ids = [100001, 200001, 300001, 400001];
        let mut rows: Vec<_> = ids
            .iter()
            .map(|&id| vec![Int(id), Int(1), Int(2)])
            .collect();
        rows.extend([
            vec![Int(150000), Int(1), Int(0)],
            vec![Int(350000), Int(0), Int(2)],
        ]);
        tx.store.insert("t", &rows)?;
        let result = run(
            &tx.store,
            Request {
                table: "t".into(),
                key: "id".into(),
                ids: ids.iter().map(ToString::to_string).collect(),
                rule: None,
            },
        )?;
        assert_eq!(result["rule"], "\"x\" = 1 AND \"y\" = 2");
        assert_eq!(result["audit"]["extra"], 0);
        Ok(())
    }

    #[test]
    fn finds_exact_rule_then_detects_drift_and_duplicate_keys() -> Result<()> {
        let db = tempfile::tempdir()?;
        let tx = Transaction::begin(db.path())?;
        let table = "shipments";
        tx.store.create(
            table,
            &[
                Column {
                    name: "id".into(),
                    kind: Kind::Int,
                },
                Column {
                    name: "lot".into(),
                    kind: Kind::Text,
                },
            ],
        )?;
        tx.store.insert(
            table,
            &[
                vec![Int(103), Text("a'b".into())],
                vec![Int(2407), Text("a'b".into())],
                vec![Int(404), Text("z".into())],
            ],
        )?;
        let request = |rule| Request {
            table: table.into(),
            key: "id".into(),
            ids: vec!["103".into(), "2407".into()],
            rule,
        };
        let result = run(&tx.store, request(None))?;
        let rule = result["rule"].as_str().unwrap();
        assert_eq!(rule, "\"lot\" = 'a''b'");
        assert_eq!(result["audit"]["matched"], 2);
        tx.store
            .insert(table, &[vec![Int(5000), Text("a'b".into())]])?;
        let audit = run(&tx.store, request(Some(rule.into())))?;
        assert_eq!(audit["audit"]["extra_example"], "5000");
        let fallback = run(&tx.store, request(None))?;
        assert_eq!(fallback["rule"], fallback["baseline"]);
        tx.store
            .insert(table, &[vec![Int(103), Text("z".into())]])?;
        assert!(run(&tx.store, request(None)).is_err());
        Ok(())
    }
}
