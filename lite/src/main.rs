mod query;
mod storage;
use sqlparser::{
    ast::{DataType, Expr, ObjectName, SetExpr, Statement, Value},
    dialect::GenericDialect,
    parser::Parser,
};
use std::{fs, io::Read, path::Path};
use storage::Cell;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn name(object: &ObjectName) -> Result<String> {
    let [id] = object.0.as_slice() else {
        return Err("use a simple table name".into());
    };
    Ok(id.value.to_lowercase())
}

fn literal(expr: &Expr) -> Result<Cell> {
    match expr {
        Expr::Value(Value::Number(n, false)) => Ok(Cell::Int(n.parse()?)),
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Minus,
            expr,
        } => {
            let Expr::Value(Value::Number(n, false)) = expr.as_ref() else {
                return Err("expected integer".into());
            };
            Ok(Cell::Int(format!("-{n}").parse()?))
        }
        Expr::Value(Value::SingleQuotedString(s)) => Ok(Cell::Text(s.clone())),
        _ => Err("expected integer or string literal".into()),
    }
}

fn run(db: &Path, sql: &str) -> Result<()> {
    let statements = Parser::parse_sql(&GenericDialect {}, sql.trim_start_matches('\u{feff}'))?;
    let gui = std::env::var_os("DATASYSTEM_LITE_GUI").is_some();
    if gui && statements.len() != 1 {
        return Err("工作台每次执行一条 SQL".into());
    }
    fs::create_dir_all(db)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(false)
        .create(true)
        .open(db.join("lite.lock"))?;
    lock.lock()?;
    for stmt in statements {
        match stmt {
            Statement::CreateTable(t) => {
                if t.columns.is_empty()
                    || !t.constraints.is_empty()
                    || t.query.is_some()
                    || t.or_replace
                    || t.temporary
                    || t.if_not_exists
                {
                    return Err("use plain CREATE TABLE".into());
                }
                let mut columns = Vec::new();
                for col in t.columns {
                    let id = col.name.value.to_lowercase();
                    if !col.options.is_empty() || columns.iter().any(|(n, _)| n == &id) {
                        return Err("use distinct column names without constraints".into());
                    }
                    let int = match col.data_type {
                        DataType::Int(None) => true,
                        DataType::Text => false,
                        _ => return Err("use INT or TEXT".into()),
                    };
                    columns.push((id, int));
                }
                storage::create(db, &name(&t.name)?, columns)?;
                println!("CREATE TABLE {}", t.name);
            }
            Statement::Insert(i) => {
                if !i.columns.is_empty()
                    || i.returning.is_some()
                    || i.on.is_some()
                    || i.overwrite
                    || i.replace_into
                    || i.or.is_some()
                {
                    return Err("use INSERT INTO table VALUES (...)".into());
                }
                let src = i.source.ok_or("missing VALUES")?;
                query::plain(&src)?;
                let SetExpr::Values(values) = *src.body else {
                    return Err("use VALUES".into());
                };
                let rows = values
                    .rows
                    .iter()
                    .map(|row| row.iter().map(literal).collect())
                    .collect::<Result<Vec<_>>>()?;
                let count = rows.len();
                storage::insert(db, &name(&i.table_name)?, rows)?;
                println!("INSERT {count}");
            }
            Statement::Query(q) => {
                let result = query::execute(db, &q)?;
                if gui {
                    let preview = result
                        .rows
                        .iter()
                        .take(500)
                        .map(|row| {
                            row.iter()
                                .map(|v| match v {
                                    Cell::Int(n) => n.to_string(),
                                    Cell::Text(s) => s.clone(),
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>();
                    println!(
                        "{}",
                        serde_json::json!({"headers":result.headers,"rows":preview,"total":result.rows.len()})
                    );
                    continue;
                }
                println!("{}", result.headers.join("\t"));
                for row in result.rows {
                    println!(
                        "{}",
                        row.into_iter()
                            .map(|v| match v {
                                Cell::Int(n) => n.to_string(),
                                Cell::Text(s) => s,
                            })
                            .collect::<Vec<_>>()
                            .join("\t")
                    );
                }
            }
            _ => return Err("Lite supports CREATE TABLE, INSERT VALUES and SELECT".into()),
        }
    }
    Ok(())
}

fn start() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let base = args.next().unwrap_or_else(|| "data".into());
    if base == "--demo" {
        let tmp = tempfile::tempdir()?;
        let sql = include_str!("../demo.sql");
        println!("DataSystem Lite\n{sql}");
        return run(tmp.path(), sql);
    }
    let sql = if let Some(path) = args.next() {
        fs::read_to_string(path)?
    } else {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        text
    };
    if args.next().is_some() {
        return Err("usage: datasystem_lite DB [file.sql]".into());
    }
    run(Path::new(&base), &sql)
}

fn main() {
    if let Err(error) = start() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
