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

pub(crate) fn run(directory: &Path, text: &str) -> Result<Json> {
    let req: Request = serde_json::from_str(text)?;
    let stmt = bind(&req.sql, req.params)?;
    let Statement::Query(q) = stmt else {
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
                    let mut cells = Vec::new();
                    for v in row {
                        cells.push(match v {
                            storage::Value::Int(n) => json!(n),
                            storage::Value::Null => Json::Null,
                            storage::Value::Text(t) => {
                                if t.len() > max - bytes {
                                    full = true;
                                    break;
                                }
                                Json::String(t.clone())
                            }
                        });
                    }
                    if !full {
                        let size = serde_json::to_vec(&cells)?.len();
                        if size <= max - bytes {
                            bytes += size;
                            rows.push(cells)
                        } else {
                            full = true
                        }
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
    Ok(
        json!({"columns":columns,"rows":rows,"total":total,"generation":generation,
 "next_offset":(end<total).then_some(end),"row_bytes":bytes}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(
            go(json!({"sql":"SELECT v FROM t WHERE id=1"}))?["rows"],
            json!([["?"]])
        );
        Ok(())
    }
}
