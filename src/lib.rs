//! Optional, process-free C ABI for sandboxed hosts. The bin and library
//! compile the same SQL implementation. No global database or session.
#![cfg(all(feature = "embedded", not(target_os = "wasi")))]
#![allow(dead_code)]
include!("main.rs");

use serde_json::{Value as Json, json};
use std::ffi::{CStr, CString, c_char};

fn embedded_sql(directory: &Path, sql: &str) -> Result<Json> {
    if directory.as_os_str().is_empty() {
        return Err("expected database directory".into());
    }
    let mut stmts = Parser::parse_sql(&GenericDialect {}, sql.trim_start_matches('\u{feff}'))?;
    if stmts.len() != 1 {
        return Err("expected one SQL statement".into());
    }
    let stmt = stmts.pop().unwrap();
    match stmt {
        Statement::Query(q) => {
            let store = Store::open(directory, true)?;
            select_page(&store, &q, 0, 500, false)
        }
        Statement::Insert(_) | Statement::Update { .. } | Statement::Delete { .. } => {
            let status = Transaction::autocommit(directory, |s| execute_dml(s, &stmt, true))?;
            Ok(json!({"status":status}))
        }
        Statement::CreateTable(_) | Statement::CreateIndex(_) => {
            let tx = Transaction::begin(directory)?;
            execute(&tx.store, stmt, true, OutputFormat::Text)?;
            tx.commit()?;
            Ok(json!({"status":"OK"}))
        }
        _ => Err(
            "embedded API supports CREATE TABLE/INDEX, INSERT, UPDATE, DELETE and SELECT".into(),
        ),
    }
}

fn select_page(
    store: &Store,
    q: &sqlparser::ast::Query,
    offset: u64,
    limit: u32,
    typed: bool,
) -> Result<Json> {
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    let mut total = 0u64;
    query::execute(
        store,
        q,
        true,
        Some(&mut |o| {
            match o {
                query::QueryOutput::Headings(h) => columns = h.to_vec(),
                query::QueryOutput::Row(row) => {
                    total += 1;
                    if total > offset && rows.len() < limit as usize {
                        rows.push(
                            row.iter()
                                .map(|v| {
                                    if typed {
                                        match v {
                                            storage::Value::Int(x) => json!(x),
                                            storage::Value::Null => Json::Null,
                                            storage::Value::Text(t) => json!(t),
                                        }
                                    } else {
                                        Json::String(v.to_string())
                                    }
                                })
                                .collect::<Vec<_>>(),
                        );
                    }
                }
            }
            Ok(())
        }),
    )?;
    Ok(
        json!({"columns":columns,"rows":rows,"total":total,"truncated":total>offset.saturating_add(rows.len() as u64)}),
    )
}

fn batch(directory: &Path, sql: &str) -> Result<Json> {
    let statements = Parser::parse_sql(&GenericDialect {}, sql.trim_start_matches('\u{feff}'))?;
    if statements.is_empty()
        || !statements.iter().all(|s| {
            matches!(
                s,
                Statement::Insert(_) | Statement::Update { .. } | Statement::Delete { .. }
            )
        })
    {
        return Err("batch requires one or more INSERT, UPDATE or DELETE statements".into());
    }
    let tx = Transaction::begin(directory)?;
    let mut statuses = Vec::with_capacity(statements.len());
    for stmt in &statements {
        statuses.push(execute_dml(&tx.store, stmt, true)?);
        tx.store.validate_rules()?;
    }
    tx.commit()?;
    Ok(json!({"statuses":statuses}))
}

/// Get the runtime profile. The optional filesystem probe runs inside the directory.
///
/// # Safety
/// Same string ownership as scale_sql. Set probe to 0 for no I/O in the directory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scale_capabilities(directory: *const c_char, probe: u8) -> *mut c_char {
    unsafe {
        respond(directory, c"".as_ptr(), |dir, _| {
            Ok(platform::capabilities((probe != 0).then_some(dir)))
        })
    }
}

/// Bind one SQL statement using a JSON request.
///
/// # Safety
/// Same arguments and ownership as scale_sql, with JSON instead of SQL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scale_request(
    directory: *const c_char,
    request: *const c_char,
) -> *mut c_char {
    unsafe { respond(directory, request, request::run) }
}

/// Execute DML as one transaction. No nested transaction commands.
///
/// # Safety
/// Same arguments and ownership as scale_sql.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scale_batch(directory: *const c_char, sql: *const c_char) -> *mut c_char {
    unsafe { respond(directory, sql, batch) }
}

/// Return typed JSON values from one SELECT. Each call reads a new snapshot.
///
/// # Safety
/// Same arguments and ownership as scale_sql.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scale_page(
    directory: *const c_char,
    sql: *const c_char,
    offset: u64,
    limit: u32,
) -> *mut c_char {
    unsafe {
        respond(directory, sql, |dir, text| {
            if !(1..=500).contains(&limit) {
                return Err("page size must be 1..500".into());
            }
            let statements =
                Parser::parse_sql(&GenericDialect {}, text.trim_start_matches('\u{feff}'))?;
            let [Statement::Query(q)] = statements.as_slice() else {
                return Err("page requires one SELECT".into());
            };
            let store = Store::open(dir, true)?;
            select_page(&store, q, offset, limit, true)
        })
    }
}

/// Execute one statement and return a JSON result owned by Scale.
///
/// # Safety
/// Non-null arguments must be valid NUL-terminated strings throughout this call.
/// Release the returned pointer exactly once with scale_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scale_sql(directory: *const c_char, sql: *const c_char) -> *mut c_char {
    unsafe { respond(directory, sql, embedded_sql) }
}

unsafe fn respond(
    directory: *const c_char,
    sql: *const c_char,
    run: impl FnOnce(&Path, &str) -> Result<Json> + std::panic::UnwindSafe,
) -> *mut c_char {
    let result = std::panic::catch_unwind(move || -> Result<Json> {
        if directory.is_null() || sql.is_null() {
            return Err("null argument".into());
        }
        let directory = unsafe { CStr::from_ptr(directory) }.to_str()?;
        let sql = unsafe { CStr::from_ptr(sql) }.to_str()?;
        if directory.is_empty() {
            return Err("expected database directory".into());
        }
        run(Path::new(directory), sql)
    });
    let response = match result {
        Ok(Ok(v)) => {
            let mut out = json!({"ok":true});
            out["result"] = v;
            out
        }
        Ok(Err(e)) => json!({"ok":false,"error":e.to_string()}),
        Err(_) => {
            json!({"ok":false,"error":"internal error; verify database state before retrying"})
        }
    };
    CString::new(response.to_string()).unwrap().into_raw()
}

/// # Safety
/// Only pass null or an unreleased pointer returned by scale_sql.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scale_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) })
    }
}
#[cfg(test)]
mod embedded_tests {
    use super::*;
    #[test]
    fn atomic_batch_and_pages() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let db = CString::new(dir.to_str().unwrap()).unwrap();
        embedded_sql(dir, "CREATE TABLE p(id INT PRIMARY KEY, v TEXT)").unwrap();
        embedded_sql(dir, "CREATE TABLE tags(id INT PRIMARY KEY, label TEXT)").unwrap();
        let decode = |ptr: *mut c_char| unsafe {
            let v: Json = serde_json::from_slice(CStr::from_ptr(ptr).to_bytes()).unwrap();
            scale_free(ptr);
            v
        };
        let write = |text: &str| unsafe {
            decode(scale_batch(
                db.as_ptr(),
                CString::new(text).unwrap().as_ptr(),
            ))
        };
        let read = |offset, limit| unsafe {
            decode(scale_page(
                db.as_ptr(),
                c"SELECT p.id,tags.label FROM p LEFT JOIN tags ON p.id=tags.id ORDER BY p.id"
                    .as_ptr(),
                offset,
                limit,
            ))
        };
        assert_eq!(
            write("INSERT INTO p VALUES(1,'a');INSERT INTO p VALUES(1,'duplicate')")["ok"],
            false
        );
        assert_eq!(read(0, 1)["result"]["total"], 0);
        assert_eq!(write("INSERT INTO p VALUES(1,'a');COMMIT")["ok"], false);
        let values = (1..=501)
            .map(|i| format!("({i},'NULL')"))
            .collect::<Vec<_>>()
            .join(",");
        let r = write(&format!(
            "INSERT INTO p VALUES {values};INSERT INTO tags VALUES(1,'NULL')"
        ));
        assert_eq!(r["ok"], true, "{r}");
        let first = read(0, 500);
        assert_eq!(first["result"]["truncated"], true);
        assert_eq!(first["result"]["rows"][0], json!([1, "NULL"]));
        let last = read(500, 500);
        assert_eq!(last["result"]["rows"], json!([[501, null]]));
        assert_eq!(last["result"]["truncated"], false);
        assert_eq!(read(0, 501)["ok"], false);
        assert_eq!(read(u64::MAX, 1)["result"]["rows"], json!([]));
    }
    #[test]
    fn ffi_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let db = CString::new(tmp.path().join("数据 space").to_str().unwrap()).unwrap();
        let run = |s: &str| {
            let sql = CString::new(s).unwrap();
            unsafe {
                let ptr = scale_sql(db.as_ptr(), sql.as_ptr());
                let value: Json = serde_json::from_slice(CStr::from_ptr(ptr).to_bytes()).unwrap();
                scale_free(ptr);
                value
            }
        };
        for s in [
            "CREATE TABLE t(id INT PRIMARY KEY, label TEXT);",
            "INSERT INTO t VALUES(1,'绿色');",
            "CREATE INDEX ix ON t(id);",
        ] {
            let r = run(s);
            assert_eq!(r["ok"], true, "{r}");
        }
        assert_eq!(
            run("SELECT label FROM t WHERE id=1;")["result"]["rows"],
            json!([["绿色"]])
        );
        assert_eq!(run("DELETE FROM t; SELECT * FROM t;")["ok"], false);
        assert_eq!(run("SELECT id FROM t;")["result"]["total"], 1);
    }
}
