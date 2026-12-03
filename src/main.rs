mod aggregate;
mod index;
mod join;
mod query;
mod storage;
mod topn;

use sqlparser::ast::{DataType, Expr, FromTable, SetExpr, Statement};
use sqlparser::{dialect::GenericDialect, parser::Parser};
use std::{
    io::{self, BufWriter, Read, Write},
    path::PathBuf,
};
use storage::{Column, Kind, Result, Store, Transaction};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let use_indexes = args.next_if(|arg| arg == "--no-index").is_none();
    let workbench = args.next_if(|arg| arg == "--workbench").is_some();
    let compare = args.next_if(|arg| arg == "--compare").is_some();
    let directory = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| "data".into());
    let mut sql = String::new();
    if let Some(file) = args.next() {
        sql = std::fs::read_to_string(file)?;
    } else {
        io::stdin().read_to_string(&mut sql)?;
    }
    if args.next().is_some() {
        return Err(
            "usage: datasystem_team [--no-index] [--workbench] [--compare] [data-directory] [sql-file]".into(),
        );
    }

    let statements = Parser::parse_sql(&GenericDialect {}, &sql)?;
    if workbench
        && statements.len() != 1
        && !matches!(statements.first(), Some(Statement::StartTransaction { .. }))
    {
        return Err("the workbench executes one SQL statement at a time".into());
    }
    if compare {
        let [Statement::Query(query)] = statements.as_slice() else {
            return Err("plan comparison accepts one SELECT statement".into());
        };
        let snapshot = Store::open(&directory, true)?;
        query::execute(&snapshot, query, true, None)?.print(0);
        println!("PLAN_SEPARATOR");
        query::execute(&snapshot, query, false, None)?.print(0);
        return Ok(());
    }
    let mut transaction = None;
    for statement in statements {
        match statement {
            Statement::StartTransaction { modes, .. } if modes.is_empty() => {
                if transaction.is_some() {
                    return Err("nested transactions are unsupported".into());
                }
                transaction = Some(Transaction::begin(&directory)?);
                println!("BEGIN");
            }
            Statement::Commit { chain: false } => {
                transaction
                    .take()
                    .ok_or("COMMIT requires an active transaction")?
                    .commit()?;
                println!("COMMIT");
            }
            Statement::Rollback {
                chain: false,
                savepoint: None,
            } => {
                drop(
                    transaction
                        .take()
                        .ok_or("ROLLBACK requires an active transaction")?,
                );
                println!("ROLLBACK");
            }
            statement => {
                if let Some(transaction) = &transaction {
                    execute(&transaction.store, statement, use_indexes, false)?;
                } else if is_read_only(&statement) {
                    let store = Store::open(&directory, true)?;
                    execute(&store, statement, use_indexes, workbench)?;
                } else {
                    let transaction = Transaction::begin(&directory)?;
                    execute(&transaction.store, statement, use_indexes, false)?;
                    transaction.commit()?;
                }
            }
        }
    }
    if transaction.is_some() {
        return Err("transaction ended without COMMIT or ROLLBACK; changes discarded".into());
    }
    Ok(())
}

fn is_read_only(statement: &Statement) -> bool {
    match statement {
        Statement::Query(_) => true,
        Statement::Explain { statement, .. } => matches!(statement.as_ref(), Statement::Query(_)),
        _ => false,
    }
}

fn execute(store: &Store, statement: Statement, use_indexes: bool, workbench: bool) -> Result<()> {
    match statement {
        Statement::CreateTable(table) => {
            let name = query::table_name(&table.name)?;
            let mut columns: Vec<Column> = Vec::new();
            for column in table.columns {
                if !column.options.is_empty() {
                    return Err("column constraints are unsupported".into());
                }
                let name = query::identifier(&column.name);
                if columns.iter().any(|column| column.name == name) {
                    return Err(format!("duplicate column {name}").into());
                }
                let kind = match column.data_type {
                    DataType::Int(None) | DataType::Integer(None) | DataType::BigInt(None) => {
                        Kind::Int
                    }
                    DataType::Text => Kind::Text,
                    other => return Err(format!("unsupported type {other}").into()),
                };
                columns.push(Column { name, kind });
            }
            if columns.is_empty()
                || table.query.is_some()
                || !table.constraints.is_empty()
                || table.or_replace
                || table.temporary
                || table.external
                || table.if_not_exists
            {
                return Err("only plain CREATE TABLE with columns is supported".into());
            }
            store.create(&name, &columns)?;
            println!("CREATE TABLE");
        }
        Statement::Insert(insert) => {
            if !insert.columns.is_empty()
                || insert.on.is_some()
                || insert.returning.is_some()
                || insert.overwrite
                || insert.replace_into
                || insert.or.is_some()
            {
                return Err("only positional INSERT INTO ... VALUES is supported".into());
            }
            let name = query::table_name(&insert.table_name)?;
            let source = insert.source.ok_or("INSERT requires VALUES")?;
            query::plain_query(&source)?;
            let SetExpr::Values(values) = *source.body else {
                return Err("INSERT requires VALUES".into());
            };
            let rows = values
                .rows
                .iter()
                .map(|row| row.iter().map(query::literal).collect())
                .collect::<Result<Vec<storage::Row>>>()?;
            store.insert(&name, &rows)?;
            println!("INSERT {}", rows.len());
        }
        Statement::Update {
            table,
            assignments,
            from,
            selection,
            returning,
            or,
        } => {
            if from.is_some() || returning.is_some() || or.is_some() {
                return Err("only single-table UPDATE is supported".into());
            }
            let affected = query::modify(
                store,
                &table,
                selection.as_ref(),
                Some(&assignments),
                use_indexes,
            )?;
            println!("UPDATE {affected}");
        }
        Statement::Delete(delete) => {
            let FromTable::WithFromKeyword(tables) = delete.from else {
                return Err("DELETE requires FROM".into());
            };
            let [table] = tables.as_slice() else {
                return Err("DELETE requires exactly one table".into());
            };
            if !delete.tables.is_empty()
                || delete.using.is_some()
                || delete.returning.is_some()
                || !delete.order_by.is_empty()
                || delete.limit.is_some()
            {
                return Err("only single-table DELETE is supported".into());
            }
            let affected =
                query::modify(store, table, delete.selection.as_ref(), None, use_indexes)?;
            println!("DELETE {affected}");
        }
        Statement::OptimizeTable {
            name,
            on_cluster: None,
            partition: None,
            include_final: false,
            deduplicate: None,
        } => {
            let table = query::table_name(&name)?;
            let (rows, before, after) = store.compact(&table)?;
            println!(
                "OPTIMIZE TABLE {table}: live_rows={rows} pages_before={before} pages_after={after} reclaimed_pages={}",
                before.saturating_sub(after)
            );
        }
        Statement::CreateIndex(index) => {
            let [key] = index.columns.as_slice() else {
                return Err("CREATE INDEX requires one column".into());
            };
            let Expr::Identifier(column) = &key.expr else {
                return Err("CREATE INDEX requires a column name".into());
            };
            if index.unique
                || index.concurrently
                || index.if_not_exists
                || index.using.is_some()
                || index.predicate.is_some()
                || index.nulls_distinct.is_some()
                || !index.include.is_empty()
                || !index.with.is_empty()
                || key.asc.is_some()
                || key.nulls_first.is_some()
            {
                return Err("only plain single-column CREATE INDEX is supported".into());
            }
            if let Some(name) = &index.name {
                query::table_name(name)?;
            }
            let table = query::table_name(&index.table_name)?;
            store.create_index(&table, &query::identifier(column))?;
            println!("CREATE INDEX");
        }
        Statement::Explain {
            analyze: true,
            statement,
            ..
        } => {
            let Statement::Query(select) = *statement else {
                return Err("EXPLAIN ANALYZE only supports SELECT".into());
            };
            query::execute(store, &select, use_indexes, None)?.print(0);
        }
        Statement::Query(select) => {
            let mut stdout = BufWriter::new(io::stdout().lock());
            query::execute(
                store,
                &select,
                use_indexes,
                Some(&mut |output| {
                    match output {
                        query::QueryOutput::Headings(headings) => {
                            if workbench {
                                writeln!(stdout, "RESULT_TABLE")?;
                            }
                            writeln!(stdout, "{}", headings.join("\t"))?;
                        }
                        query::QueryOutput::Row(row) => {
                            for (index, value) in row.iter().enumerate() {
                                if index > 0 {
                                    stdout.write_all(b"\t")?;
                                }
                                write!(stdout, "{}", value.to_string().escape_debug())?;
                            }
                            stdout.write_all(b"\n")?;
                        }
                    }
                    Ok(())
                }),
            )?;
            stdout.flush()?;
        }
        other => return Err(format!("unsupported statement: {other}").into()),
    }
    Ok(())
}
