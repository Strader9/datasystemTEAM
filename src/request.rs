//! Parameter binding uses parser tokens, never a formatted SQL string.
use super::*;
use serde::Deserialize;
use serde_json::{Value as Json, json};
use sqlparser::tokenizer::{Token, Tokenizer};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    sql: String,
    #[serde(default)]
    params: Vec<Json>,
    #[serde(default)]
    offset: u64,
    limit: Option<usize>,
    row_bytes: Option<usize>,
    generation: Option<String>,
    cursor: Option<String>,
    #[serde(default)]
    compact: bool,
}
fn bind(sql: &str, params: Vec<Json>) -> Result<Statement> {
    let dialect = GenericDialect {};
    let mut tokens = Tokenizer::new(&dialect, sql.trim_start_matches('\u{feff}')).tokenize()?;
    // Validate syntax with placeholders intact, so data cannot stand for names.
    let raw = Parser::new(&dialect)
        .with_tokens(tokens.clone())
        .parse_statements()?;
    if !matches!(
        raw.as_slice(),
        [Statement::Query(_)
            | Statement::Insert(_)
            | Statement::Update { .. }
            | Statement::Delete { .. }]
    ) {
        return Err("expected one SELECT, INSERT, UPDATE or DELETE".into());
    }
    drop(raw);
    let mut params = params.into_iter();
    for t in &mut tokens {
        if let Token::Placeholder(marker) = t {
            if marker != "?" {
                return Err("only positional ? parameters are supported".into());
            }
            *t = match params.next().ok_or("missing parameter")? {
                Json::String(s) => Token::SingleQuotedString(s),
                Json::Number(n) if n.is_i64() => Token::Number(n.to_string(), false),
                _ => return Err("expected a signed 64-bit integer or string".into()),
            };
        }
    }
    if params.next().is_some() {
        return Err("extra parameter".into());
    }
    let mut result = Parser::new(&dialect)
        .with_tokens(tokens)
        .parse_statements()?;
    if result.len() != 1 {
        return Err("expected one statement".into());
    }
    Ok(result.pop().unwrap())
}

// Reject accidental reuse with a different query or page position.
// CRC is a consistency check; the cursor is not an access credential.
fn identity(sql: &str, params: &[Json]) -> Result<crc32fast::Hasher> {
    let mut hash = crc32fast::Hasher::new();
    hash.update(sql.as_bytes());
    hash.update(&[0]);
    for value in params {
        match value {
            Json::String(s) => {
                hash.update(b"s");
                hash.update(&(s.len() as u64).to_le_bytes());
                hash.update(s.as_bytes());
            }
            Json::Number(n) if n.is_i64() => {
                hash.update(b"i");
                hash.update(&n.as_i64().unwrap().to_le_bytes());
            }
            _ => return Err("expected integer or string parameter".into()),
        }
    }
    Ok(hash)
}
fn cursor(mut hash: crc32fast::Hasher, generation: &str, offset: u64) -> String {
    hash.update(generation.as_bytes());
    hash.update(&offset.to_le_bytes());
    format!("v1:{generation}:{offset}:{:08x}", hash.finalize())
}
fn resume(value: &str, hash: &crc32fast::Hasher) -> Result<(String, u64)> {
    let pieces: Vec<_> = value.splitn(4, ':').collect();
    if pieces.len() != 4 {
        return Err("invalid page cursor".into());
    }
    let pos = pieces[2].parse()?;
    if cursor(hash.clone(), pieces[1], pos) != value {
        return Err("page cursor does not match query or parameters".into());
    }
    Ok((pieces[1].to_string(), pos))
}

// Calculate the exact JSON size before allocating any returned row.
fn row_size(row: &[storage::Value], max: usize) -> Option<usize> {
    let mut size = 2 + row.len().saturating_sub(1);
    for cell in row {
        let n = match cell {
            storage::Value::Int(n) => n.to_string().len(),
            storage::Value::Null => 4,
            storage::Value::Text(s) => {
                if s.len() > max.saturating_sub(size) {
                    return None;
                }
                2 + s
                    .bytes()
                    .map(|b| match b {
                        b'"' | b'\\' | 8 | 9 | 10 | 12 | 13 => 2,
                        0..=31 => 6,
                        _ => 1,
                    })
                    .sum::<usize>()
            }
        };
        size = size.checked_add(n)?;
        if size > max {
            return None;
        }
    }
    Some(size)
}

pub(crate) fn run(directory: &Path, text: &str) -> Result<Json> {
    authorized(directory, text, false)
}

// The trusted host supplies policy separately from the client's projection.
pub(crate) fn scoped(directory: &Path, text: &str) -> Result<Json> {
    use std::collections::BTreeMap;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope {
        policy: Policy,
        request: Operation,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Operation {
        Read(Projection),
        Write(Change),
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Change {
        table: String,
        key: Json,
        changes: BTreeMap<String, Json>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct UpdateGrant {
        key: String,
        columns: Vec<String>,
        #[serde(default)]
        allowed_values: BTreeMap<String, Vec<Json>>,
        #[serde(rename = "where")]
        predicates: BTreeMap<String, Json>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Policy {
        #[serde(default)]
        select: BTreeMap<String, Grant>,
        #[serde(default)]
        update: BTreeMap<String, UpdateGrant>,
    }
    #[derive(Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum Grant {
        Columns(Vec<String>),
        Rows {
            columns: Vec<String>,
            #[serde(rename = "where")]
            predicates: BTreeMap<String, Json>,
        },
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Projection {
        table: String,
        columns: Vec<String>,
        limit: Option<usize>,
        cursor: Option<String>,
    }
    fn ident(s: &str) -> bool {
        s.bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || i > 0 && b.is_ascii_digit())
            && !s.is_empty()
    }
    let denied = "42501: scoped request denied";
    let Envelope { policy, request: r } = serde_json::from_str(text).map_err(|_| denied)?;
    let r = match r {
        Operation::Read(r) => r,
        Operation::Write(change) => {
            let rule = policy.update.get(&change.table).ok_or(denied)?;
            if !ident(&change.table)
                || !ident(&rule.key)
                || rule.predicates.is_empty()
                || change.changes.is_empty()
            {
                return Err(denied.into());
            }
            let mut sets = Vec::new();
            let mut params = Vec::new();
            for (name, value) in change.changes {
                if !ident(&name)
                    || !rule.columns.contains(&name)
                    || (!rule.allowed_values.is_empty()
                        && !rule
                            .allowed_values
                            .get(&name)
                            .is_some_and(|values| values.contains(&value)))
                    || name.eq_ignore_ascii_case(&rule.key)
                    || rule
                        .predicates
                        .keys()
                        .any(|k| k.eq_ignore_ascii_case(&name))
                {
                    return Err(denied.into());
                }
                sets.push(format!("\"{name}\"=?"));
                params.push(value);
            }
            let mut conditions = vec![format!("\"{}\"=?", rule.key)];
            params.push(change.key);
            for (column, value) in &rule.predicates {
                if !ident(column) {
                    return Err(denied.into());
                }
                conditions.push(format!("\"{column}\"=?"));
                params.push(value.clone());
            }
            if params.iter().any(|v| !v.is_string() && !v.is_i64()) {
                return Err(denied.into());
            }
            let sql = format!(
                "UPDATE \"{}\" SET {} WHERE {}",
                change.table,
                sets.join(","),
                conditions.join(" AND ")
            );
            let stmt = bind(&sql, params)?;
            return Transaction::autocommit(directory, |store| {
                let status = execute_dml(store, &stmt, true)?;
                if status != "UPDATE 1" {
                    return Err(denied.into());
                }
                Ok(json!({"status":status}))
            });
        }
    };
    let mut sql = String::from("SELECT ");
    let mut params = Vec::new();
    let grant = policy.select.get(&r.table).ok_or(denied)?;
    let allowed = match grant {
        Grant::Columns(c) | Grant::Rows { columns: c, .. } => c,
    };
    if !ident(&r.table)
        || r.columns.is_empty()
        || r.columns.iter().any(|c| !ident(c) || !allowed.contains(c))
    {
        return Err(denied.into());
    }
    sql.push_str(&format!(
        "\"{}\" FROM \"{}\"",
        r.columns.join("\",\""),
        r.table
    ));
    if let Grant::Rows { predicates, .. } = grant {
        if predicates.is_empty() {
            return Err(denied.into());
        }
        for (column, value) in predicates {
            if !ident(column) || !(value.is_string() || value.is_i64()) {
                return Err(denied.into());
            }
            sql.push_str(if params.is_empty() {
                " WHERE "
            } else {
                " AND "
            });
            sql.push_str(&format!("\"{column}\"=?"));
            params.push(value);
        }
    }
    authorized(
        directory,
        &json!({"sql":sql,"params":params,"cursor":r.cursor,"limit":r.limit}).to_string(),
        true,
    )
}

pub(crate) fn authorized(directory: &Path, text: &str, read_only: bool) -> Result<Json> {
    let mut req: Request = serde_json::from_str(text)?;
    let _guard = platform::constrain(req.compact);
    let hash = identity(&req.sql, &req.params)?;
    if let Some(mark) = &req.cursor {
        if req.offset != 0 || req.generation.is_some() {
            return Err("cursor conflicts with offset or generation".into());
        }
        let (generation, offset) = resume(mark, &hash)?;
        req.generation = Some(generation);
        req.offset = offset;
    }
    let stmt = bind(&req.sql, req.params)?;
    let Statement::Query(q) = stmt else {
        if read_only {
            return Err("42501: reader requires a query".into());
        }
        if req.generation.is_some()
            || req.offset != 0
            || req.limit.is_some()
            || req.row_bytes.is_some()
        {
            return Err("paging options require SELECT".into());
        }
        let status = Transaction::autocommit(directory, |store| execute_dml(store, &stmt, true))?;
        return Ok(json!({"status":status}));
    };
    let limit = req.limit.unwrap_or(platform::default_limit(500, 64));
    let max = req
        .row_bytes
        .unwrap_or(platform::default_limit(4 << 20, 256 << 10));
    if !(1..=500).contains(&limit) || !(2..=16 << 20).contains(&max) {
        return Err("limit must be 1..500 and row_bytes 2..16777216".into());
    }
    let store = Store::open(directory, true)?;
    let generation = store
        ._source
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.starts_with(".generation-"))
        .unwrap_or("initial");
    if req.generation.as_deref().is_some_and(|v| v != generation) {
        return Err("40001: database changed; restart paging".into());
    }
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    let mut bytes = 0usize;
    let mut total = 0u64;
    let mut full = false;
    query::execute(
        &store,
        &q,
        true,
        Some(&mut |out| {
            match out {
                query::QueryOutput::Headings(h) => columns = h.to_vec(),
                query::QueryOutput::Row(row) => {
                    total += 1;
                    if total <= req.offset || rows.len() >= limit || full {
                        return Ok(());
                    }
                    if let Some(size) = row_size(row, max - bytes) {
                        bytes += size;
                        rows.push(Json::Array(
                            row.iter()
                                .map(|v| match v {
                                    storage::Value::Int(n) => json!(n),
                                    storage::Value::Null => Json::Null,
                                    storage::Value::Text(t) => Json::String(t.clone()),
                                })
                                .collect(),
                        ));
                    } else {
                        full = true
                    }
                    if full && rows.is_empty() {
                        return Err("first row exceeds row_bytes".into());
                    }
                }
            }
            Ok(())
        }),
    )?;
    let end = req.offset.saturating_add(rows.len() as u64);
    let mut result = json!({"columns":columns,"total":total,"generation":generation,
        "next_offset":(end<total).then_some(end),"row_bytes":bytes,
        "cursor":(end<total).then(||cursor(hash,generation,end))});
    result["rows"] = Json::Array(rows);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_bytes_match_json() {
        let text = String::from("中文🌍\n\r\t\u{8}\u{c}\0\\\"\u{1f}");
        let size = serde_json::to_vec(&json!([text, i64::MIN, null]))
            .unwrap()
            .len();
        let row = [
            storage::Value::Text(text),
            storage::Value::Int(i64::MIN),
            storage::Value::Null,
        ];
        assert_eq!(row_size(&row, size), Some(size));
        assert_eq!(row_size(&row, size - 1), None);
    }
    #[test]
    fn bindings_and_resume() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let go = |v: Json| run(dir, &v.to_string());
        let tx = Transaction::begin(dir)?;
        let create = Parser::parse_sql(
            &GenericDialect {},
            "CREATE TABLE t(id INT PRIMARY KEY, v TEXT)",
        )?
        .pop()
        .unwrap();
        execute(&tx.store, create, true, OutputFormat::Text)?;
        tx.commit()?;
        let payload = "北?'; DELETE FROM t; --";
        for (id, s) in [(i64::MIN, payload), (1, "a"), (2, "b")] {
            go(json!({"sql":"INSERT INTO t VALUES(?,?)","params":[id,s]}))?;
        }
        let first = go(json!({"sql":"SELECT v FROM t WHERE id=? /* ? */","params":[i64::MIN]}))?;
        assert_eq!(first["rows"], json!([[payload]]));
        let sql = "SELECT id,v FROM t WHERE id>0 ORDER BY id";
        let p = go(json!({"sql":sql,"row_bytes":7}))?;
        assert_eq!(p["next_offset"], 1);
        let mark = p["cursor"].as_str().unwrap();
        let resumed = go(json!({"sql":sql,"cursor":mark,"compact":true}))?;
        assert_eq!(resumed["rows"], json!([[2, "b"]]));
        assert!(resumed["cursor"].is_null());
        for bad in [
            json!({"sql":sql,"cursor":format!("{}0",mark)}),
            json!({"sql":sql,"cursor":mark,"offset":1}),
            json!({"sql":"DELETE FROM t","cursor":mark}),
            json!({"sql":"SELECT id FROM t","cursor":mark}),
        ] {
            assert!(go(bad).is_err())
        }
        let mut param =
            json!({"sql":"SELECT id FROM t WHERE id>? ORDER BY id","params":[0],"limit":1});
        param["cursor"] = go(param.clone())?["cursor"].clone();
        param["params"] = json!([1]);
        assert!(go(param).is_err());
        let next = json!({"sql":sql,"offset":1,"generation":p["generation"]});
        assert_eq!(go(next.clone())?["rows"], json!([[2, "b"]]));
        assert!(go(json!({"sql":sql,"row_bytes":2})).is_err());
        for invalid in [
            json!([]),
            json!([false]),
            json!([null]),
            json!([1.5]),
            json!([1, 2]),
            json!([u64::MAX]),
        ] {
            assert!(go(json!({"sql":"DELETE FROM t WHERE id=?","params":invalid})).is_err())
        }
        assert!(go(json!({"sql":"SELECT * FROM ?","params":["t"]})).is_err());
        assert!(go(json!({"sql":"DELETE FROM t; DELETE FROM t"})).is_err());
        go(json!({"sql":"UPDATE t SET v='?' WHERE id=?","params":[1]}))?;
        assert!(go(next).unwrap_err().to_string().contains("40001"));
        assert!(
            go(json!({"sql":sql,"cursor":mark}))
                .unwrap_err()
                .to_string()
                .contains("40001")
        );
        assert_eq!(
            go(json!({"sql":"SELECT v FROM t WHERE id=1"}))?["rows"],
            json!([["?"]])
        );
        Ok(())
    }
}
