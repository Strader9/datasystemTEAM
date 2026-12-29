mod aggregate;
mod discover;
mod file_import;
mod index;
mod join;
mod platform;
mod query;
mod request;
mod solver;
mod storage;
mod topn;

use sqlparser::ast::{DataType, Expr, FromTable, SetExpr, Statement};
use sqlparser::{dialect::GenericDialect, parser::Parser};
use std::{
    io::{self, BufRead, BufWriter, Read, Write},
    path::{Path, PathBuf},
};
use storage::{Column, Kind, Result, Session, Store, Transaction};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum OutputFormat {
    Text,
    Workbench,
    JsonLines,
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let scoped = args.next_if(|s| s == "--request-scoped").is_some();
    let reader = !scoped && args.next_if(|s| s == "--request-read-only").is_some();
    if scoped || reader || args.next_if(|s| s == "--request").is_some() {
        let dir = args.next().ok_or("expected --request DIRECTORY")?;
        if args.next().is_some() {
            return Err("expected --request DIRECTORY".into());
        }
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        let result = if scoped {
            request::scoped(Path::new(&dir), &text)?
        } else if reader {
            request::authorized(Path::new(&dir), &text, true)?
        } else {
            request::run(Path::new(&dir), &text)?
        };
        println!("{result}");
        return Ok(());
    }
    if args.next_if(|s| s == "--capabilities").is_some() {
        let dir = args.next();
        if args.next().is_some() {
            return Err("expected --capabilities [existing-directory]".into());
        }
        println!("{}", platform::capabilities(dir.as_ref().map(Path::new)));
        return Ok(());
    }
    #[cfg(not(target_os = "wasi"))]
    if args.next_if(|s| s == "--solve-stream").is_some() {
        let a = args.collect::<Vec<_>>();
        if !(2..=3).contains(&a.len()) {
            return Err("expected --solve-stream MODEL.jsonl WORK_DIR [FACTS.bin]".into());
        }
        return solver::stream::command(
            Path::new(&a[0]),
            Path::new(&a[1]),
            a.get(2).map(Path::new),
        );
    }
    #[cfg(not(target_os = "wasi"))]
    if args.next_if(|s| s == "--solve-quota").is_some() {
        let usage = "expected --solve-quota COSTS.u32 K CHECKPOINT_DIR WORKERS";
        let a = args.collect::<Vec<_>>();
        if a.len() != 4 {
            return Err(usage.into());
        }
        return solver::quota::command(
            Path::new(&a[0]),
            a[1].to_str().ok_or(usage)?.parse()?,
            Path::new(&a[2]),
            a[3].to_str().ok_or(usage)?.parse()?,
        );
    }
    if args.next_if(|s| s == "--solve-model").is_some() {
        if args.next().is_some() {
            return Err("expected --solve-model with JSON on stdin".into());
        }
        return solver::command();
    }
    if let Some(mode) =
        args.next_if(|s| s == "--preview-file" || s == "--import-file" || s == "--file-sheets")
    {
        return file_import::command(&mode.to_string_lossy(), args.collect());
    }
    #[cfg(target_os = "linux")]
    if args.next_if(|s| s == "--scrub").is_some() {
        let path = args.next().ok_or("expected database directory")?;
        if args.next().is_some() {
            return Err("expected database directory".into());
        }
        return storage::wal::scrub::run(Path::new(&path));
    }
    #[cfg(target_os = "linux")]
    if args.next_if(|s| s == "--verify-publication").is_some() {
        let path = args.next().ok_or("expected publication directory")?;
        if args.next().is_some() {
            return Err("expected publication directory".into());
        }
        return storage::wal::verify_publication(Path::new(&path));
    }
    #[cfg(not(target_os = "wasi"))]
    if args.next_if(|s| s == "--verify").is_some() {
        let usage = "expected --verify DATABASE";
        let path = args.next().ok_or(usage)?;
        if args.next().is_some() {
            return Err(usage.into());
        }
        let files = storage::wal::verify(Path::new(&path))?;
        println!("VERIFY files={files}");
        return Ok(());
    }
    #[cfg(not(target_os = "wasi"))]
    if args.next_if(|s| s == "--backup").is_some() {
        let usage = "expected --backup DATABASE NEW_DIRECTORY";
        let source = args.next().ok_or(usage)?;
        let target = args.next().ok_or(usage)?;
        if args.next().is_some() {
            return Err(usage.into());
        }
        let files = storage::wal::backup(Path::new(&source), Path::new(&target))?;
        println!("BACKUP files={files}");
        return Ok(());
    }
    #[cfg(not(target_os = "wasi"))]
    if args.next_if(|s| s == "--recover").is_some() {
        let path = PathBuf::from(args.next().ok_or("expected --recover <database>")?);
        if args.next().is_some() {
            return Err("expected --recover <database>".into());
        }
        let repaired = storage::wal::scrub(&path)?;
        println!("RECOVER repaired_files={repaired}");
        return Ok(());
    }
    let use_indexes = args.next_if(|arg| arg == "--no-index").is_none();
    let format = if args.next_if(|arg| arg == "--workbench-json").is_some() {
        OutputFormat::JsonLines
    } else if args.next_if(|arg| arg == "--workbench").is_some() {
        OutputFormat::Workbench
    } else {
        OutputFormat::Text
    };
    let workbench = format != OutputFormat::Text;
    let discover = args.next_if(|arg| arg == "--discover").is_some();
    let gui_shell = args.next_if(|arg| arg == "--gui-shell").is_some();
    let shell = args.next_if(|arg| arg == "--shell").is_some();
    let maintain = args.next_if(|arg| arg == "--maintain").is_some();
    let simulate = args.next_if(|arg| arg == "--simulate").is_some();
    if simulate && (workbench || shell || gui_shell || maintain || discover) {
        return Err("--simulate cannot be combined with other modes".into());
    }
    let compare = args.next_if(|arg| arg == "--compare").is_some();
    if simulate && (compare || args.peek().is_none()) {
        return Err("expected --simulate <database> [sql-file]".into());
    }
    let directory = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| "data".into());
    if discover {
        if args.next().is_some() || workbench || gui_shell || shell || maintain || compare {
            return Err("usage: datasystem_team --discover [data-directory]".into());
        }
        let request = serde_json::from_reader(io::stdin().lock())?;
        let snapshot = Store::open(&directory, true)?;
        println!("{}", discover::run(&snapshot, request)?);
        return Ok(());
    }
    if shell || maintain || gui_shell {
        if args.next().is_some() || compare || workbench {
            return Err(
                "usage: datasystem_team [--no-index] --shell|--maintain [data-directory]".into(),
            );
        }
        return if gui_shell {
            gui_terminal(&directory, use_indexes)
        } else if shell {
            interactive(&directory, use_indexes)
        } else {
            maintenance(&directory)
        };
    }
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

    let statements = Parser::parse_sql(&GenericDialect {}, sql.trim_start_matches('\u{feff}'))?;
    if simulate {
        return simulate_batch(&directory, statements, use_indexes);
    }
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
    let mut transaction: Option<Session> = None;
    run_statements(
        &directory,
        statements,
        use_indexes,
        format,
        &mut transaction,
    )?;
    if transaction.is_some() {
        return Err("transaction ended without COMMIT or ROLLBACK; changes discarded".into());
    }
    Ok(())
}

// Validate the entire batch before opening a snapshot. No commit or autocommit
// statement can reach the dispatcher, even if a script contains a transaction boundary.
fn simulate_batch(directory: &Path, statements: Vec<Statement>, use_indexes: bool) -> Result<()> {
    if statements.is_empty()
        || !statements.iter().all(|s| {
            matches!(
                s,
                Statement::Query(_)
                    | Statement::Insert(_)
                    | Statement::Update { .. }
                    | Statement::Delete { .. }
                    | Statement::Savepoint { .. }
                    | Statement::ReleaseSavepoint { .. }
                    | Statement::Rollback {
                        chain: false,
                        savepoint: Some(_)
                    }
                    | Statement::Assert { .. }
                    | Statement::Explain { analyze: true, .. }
            )
        })
    {
        return Err(
            "simulation accepts SELECT, ASSERT, EXPLAIN ANALYZE, DML and savepoints only".into(),
        );
    }
    let mut tx = Some(Session::begin(directory, false)?);
    println!("SIMULATION BEGIN");
    let result = run_statements(
        directory,
        statements,
        use_indexes,
        OutputFormat::Text,
        &mut tx,
    );
    drop(tx);
    println!("SIMULATION ROLLBACK");
    result
}

fn run_statements(
    directory: &Path,
    statements: Vec<Statement>,
    use_indexes: bool,
    format: OutputFormat,
    transaction: &mut Option<Session>,
) -> Result<()> {
    #[cfg(target_os = "wasi")]
    let single_commit = matches!(statements.as_slice(), [Statement::Commit { chain: false }]);
    for statement in statements {
        if transaction.as_ref().is_some_and(|tx| tx.failed)
            && !matches!(statement, Statement::Rollback { chain: false, .. })
        {
            return Err("25P02: transaction aborted; ROLLBACK or ROLLBACK TO required".into());
        }
        match statement {
            Statement::StartTransaction {
                modes,
                modifier: None,
                ..
            } => {
                use sqlparser::ast::{
                    TransactionAccessMode::*, TransactionIsolationLevel::*, TransactionMode::*,
                };
                let mut access = None;
                let mut isolation = None;
                for mode in modes {
                    match mode {
                        AccessMode(value) if access.replace(value).is_none() => (),
                        IsolationLevel(value @ (Serializable | RepeatableRead))
                            if isolation.replace(value).is_none() => {}
                        _ => return Err("unsupported or duplicate transaction mode".into()),
                    }
                }
                if transaction.is_some() {
                    return Err("nested transactions are unsupported".into());
                }
                *transaction = Some(Session::begin(directory, access == Some(ReadOnly))?);
                println!("BEGIN");
            }
            Statement::Savepoint { name } => {
                transaction
                    .as_mut()
                    .ok_or("SAVEPOINT requires BEGIN")?
                    .savepoint(query::identifier(&name))?;
                println!("SAVEPOINT");
            }
            Statement::ReleaseSavepoint { name } => {
                transaction
                    .as_mut()
                    .ok_or("RELEASE requires BEGIN")?
                    .restore(&query::identifier(&name), true)?;
                println!("RELEASE");
            }
            Statement::Rollback {
                chain: false,
                savepoint: Some(name),
            } => {
                transaction
                    .as_mut()
                    .ok_or("ROLLBACK TO requires BEGIN")?
                    .restore(&query::identifier(&name), false)?;
                println!("ROLLBACK TO");
            }
            Statement::Commit { chain: false } => {
                transaction
                    .take()
                    .ok_or("COMMIT requires an active transaction")?
                    .commit()?;
                #[cfg(target_os = "wasi")]
                if !single_commit {
                    let _ = std::fs::remove_file("/access");
                }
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
                if let Some(transaction) = transaction.as_ref() {
                    if transaction.read_only && !is_read_only(&statement) {
                        return Err("25006: write in read-only transaction".into());
                    }
                    if !matches!(
                        statement,
                        Statement::Insert(_)
                            | Statement::Update { .. }
                            | Statement::Delete(_)
                            | Statement::Query(_)
                    ) {
                        transaction.store.require_table_validation();
                    }
                    execute(
                        &transaction.store,
                        statement,
                        use_indexes,
                        OutputFormat::Text,
                    )?;
                    transaction.store.validate_rules()?;
                } else if is_read_only(&statement) {
                    let store = Store::open(directory, true)?;
                    execute(&store, statement, use_indexes, format)?;
                } else if matches!(
                    statement,
                    Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_)
                ) {
                    let status = Transaction::autocommit(directory, |store| {
                        execute_dml(store, &statement, use_indexes)
                    })?;
                    println!("{status}");
                } else {
                    let transaction = Transaction::begin(directory)?;
                    execute(
                        &transaction.store,
                        statement,
                        use_indexes,
                        OutputFormat::Text,
                    )?;
                    transaction.commit()?;
                }
            }
        }
    }

    Ok(())
}

#[derive(serde::Deserialize)]
struct TerminalCommand {
    id: String,
    sql: String,
}

fn gui_terminal(directory: &Path, use_indexes: bool) -> Result<()> {
    let mut transaction = None;
    for line in io::stdin().lock().lines() {
        let command: TerminalCommand = serde_json::from_str(&line?)?;
        terminal_step(directory, use_indexes, &mut transaction, &command.sql);
        println!(
            "{} {}",
            command.id,
            if transaction.is_some() { "tx" } else { "db" }
        );
        io::stdout().flush()?;
    }
    Ok(())
}

fn terminal_step(
    directory: &Path,
    use_indexes: bool,
    transaction: &mut Option<Session>,
    sql: &str,
) {
    let result = match sql.trim() {
        ".help" => {
            println!(
                ".tables   列出数据表\n.help     查看帮助\n支持 BEGIN [READ ONLY]、SAVEPOINT、ROLLBACK TO、RELEASE、COMMIT、ROLLBACK、EXPLAIN ANALYZE 和 OPTIMIZE TABLE。"
            );
            Ok(())
        }
        ".tables" => terminal_tables(directory, transaction.as_ref()),
        _ => Parser::parse_sql(&GenericDialect {}, sql)
            .map_err(Into::into)
            .and_then(|statements| {
                run_statements(
                    directory,
                    statements,
                    use_indexes,
                    OutputFormat::Text,
                    transaction,
                )
            }),
    };
    if let Err(error) = result {
        if let Some(tx) = transaction.as_mut() {
            tx.failed = true;
            println!("事务暂停，请执行 ROLLBACK 或 ROLLBACK TO 保存点：{error}");
        } else {
            println!("错误：{error}");
        }
    }
}

#[cfg(target_os = "wasi")]
#[unsafe(no_mangle)]
pub extern "C" fn browser_step() -> u32 {
    thread_local! { static TX: std::cell::RefCell<Option<Session>> = const { std::cell::RefCell::new(None) }; }
    TX.with_borrow_mut(|tx| {
        let sql = std::fs::read_to_string("/command").expect("browser command");
        terminal_step(Path::new("/db"), true, tx, &sql);
        io::stdout().flush().expect("browser output");
        u32::from(tx.is_some())
    })
}

fn terminal_tables(directory: &Path, transaction: Option<&Session>) -> Result<()> {
    let snapshot;
    let store = if let Some(tx) = transaction {
        if tx.failed {
            return Err("25P02: ROLLBACK or ROLLBACK TO required".into());
        }
        &tx.store
    } else {
        snapshot = Store::open(directory, true)?;
        &snapshot
    };
    for table in store.tables()? {
        println!("{table}");
    }
    Ok(())
}

fn interactive(directory: &Path, use_indexes: bool) -> Result<()> {
    use sqlparser::tokenizer::{Token, Tokenizer};
    let mut transaction: Option<Session> = None;
    let mut pending = String::new();
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    println!("DataSystem SQL · {} · .help 查看命令", directory.display());
    loop {
        let prompt = if !pending.is_empty() {
            "...> "
        } else if transaction.is_some() {
            "tx> "
        } else {
            "db> "
        };
        print!("{prompt}");
        io::stdout().flush()?;
        let Some(line) = lines.next().transpose()? else {
            break;
        };
        if pending.is_empty() {
            match line.trim() {
                ".quit" | ".exit" => break,
                ".help" => {
                    println!(
                        ".tables   列出数据表\n.quit     退出终端\nSQL 以分号结束。支持 BEGIN [READ ONLY]、SAVEPOINT、ROLLBACK TO、RELEASE、COMMIT、ROLLBACK、EXPLAIN ANALYZE 和 OPTIMIZE TABLE。"
                    );
                    continue;
                }
                ".tables" => {
                    if let Err(error) = terminal_tables(directory, transaction.as_ref()) {
                        eprintln!("error: {error}");
                    }
                    continue;
                }
                "" => continue,
                _ => {}
            }
        }
        pending.push_str(&line);
        pending.push('\n');
        let terminated = Tokenizer::new(&GenericDialect {}, &pending)
            .tokenize()
            .map(|tokens| {
                matches!(
                    tokens
                        .iter()
                        .rfind(|token| !matches!(token, Token::Whitespace(_))),
                    Some(Token::SemiColon)
                )
            })
            .unwrap_or_else(|_| line.trim_end().ends_with(';'));
        if !terminated {
            continue;
        }
        let result = Parser::parse_sql(&GenericDialect {}, &pending)
            .map_err(Into::into)
            .and_then(|statements| {
                run_statements(
                    directory,
                    statements,
                    use_indexes,
                    OutputFormat::Text,
                    &mut transaction,
                )
            });
        pending.clear();
        if let Err(error) = result {
            if let Some(tx) = transaction.as_mut() {
                tx.failed = true;
                eprintln!("transaction aborted; ROLLBACK or ROLLBACK TO required: {error}");
            } else {
                eprintln!("error: {error}");
            }
        }
    }
    if transaction.is_some() {
        println!("ROLLBACK (exit)");
    }
    Ok(())
}

fn maintenance(directory: &Path) -> Result<()> {
    let threshold = std::env::var("DATASYSTEM_MAINTENANCE_SEGMENTS")
        .map_or(Ok(64), |value| value.parse::<usize>())?;
    let interval = std::env::var("DATASYSTEM_MAINTENANCE_SECONDS")
        .map_or(Ok(30), |value| value.parse::<u64>())?;
    if threshold == 0 || interval == 0 {
        return Err("maintenance settings must be positive".into());
    }
    println!(
        "Maintenance · {} · every {interval}s · threshold {threshold}",
        directory.display()
    );
    loop {
        let snapshot = Store::open(directory, true)?;
        let mut candidates = Vec::new();
        for table in snapshot.tables()? {
            if snapshot.needs_compaction(&table, threshold)? {
                candidates.push(table);
            }
        }
        drop(snapshot);
        for table in candidates {
            let transaction = Transaction::begin(directory)?;
            if transaction.store.needs_compaction(&table, threshold)? {
                let (rows, before, after) = transaction.store.compact(&table)?;
                transaction.commit()?;
                println!(
                    "OPTIMIZE {table}: live_rows={rows} pages_before={before} pages_after={after}"
                );
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(interval));
    }
}

fn is_read_only(statement: &Statement) -> bool {
    match statement {
        Statement::Query(_) | Statement::Assert { .. } => true,
        Statement::Explain { statement, .. } => matches!(statement.as_ref(), Statement::Query(_)),
        _ => false,
    }
}

fn execute_dml(store: &Store, statement: &Statement, use_indexes: bool) -> Result<String> {
    match statement {
        Statement::Insert(insert) => {
            if insert.on.is_some()
                || insert.returning.is_some()
                || insert.overwrite
                || insert.replace_into
                || insert.or.is_some()
            {
                return Err("only INSERT INTO ... VALUES is supported".into());
            }
            let name = query::table_name(&insert.table_name)?;
            let source = insert.source.as_ref().ok_or("INSERT requires VALUES")?;
            query::plain_query(source)?;
            let SetExpr::Values(values) = source.body.as_ref() else {
                return Err("INSERT requires VALUES".into());
            };
            let mut rows = values
                .rows
                .iter()
                .map(|row| row.iter().map(query::literal).collect())
                .collect::<Result<Vec<storage::Row>>>()?;
            if !insert.columns.is_empty() {
                let schema = store.schema(&name)?;
                let names: Vec<_> = insert.columns.iter().map(query::identifier).collect();
                if names.len() != schema.len() {
                    return Err("INSERT requires every column exactly once".into());
                }
                let order: Vec<_> = schema
                    .iter()
                    .map(|column| {
                        names
                            .iter()
                            .position(|name| name == &column.name)
                            .ok_or_else(|| format!("missing INSERT column: {}", column.name))
                    })
                    .collect::<std::result::Result<_, _>>()?;
                for row in &mut rows {
                    if row.len() != names.len() {
                        return Err("INSERT column count mismatch".into());
                    }
                    let mut values = std::mem::take(row);
                    row.extend(
                        order
                            .iter()
                            .map(|&i| std::mem::replace(&mut values[i], storage::Value::Null)),
                    );
                }
            }
            store.observe(&name, None)?;
            store.insert(&name, &rows)?;
            Ok(format!("INSERT {}", rows.len()))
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
                table,
                selection.as_ref(),
                Some(assignments),
                use_indexes,
            )?;
            Ok(format!("UPDATE {affected}"))
        }
        Statement::Delete(delete) => {
            let FromTable::WithFromKeyword(tables) = &delete.from else {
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
            Ok(format!("DELETE {affected}"))
        }
        _ => Err("expected a DML statement".into()),
    }
}

fn execute(
    store: &Store,
    statement: Statement,
    use_indexes: bool,
    format: OutputFormat,
) -> Result<()> {
    match statement {
        Statement::Assert { condition, message } => {
            let label = match message {
                None => None,
                Some(Expr::Value(sqlparser::ast::Value::SingleQuotedString(text))) => Some(text),
                _ => return Err("ASSERT message must be a string literal".into()),
            };
            if !query::assertion::check(store, &condition, use_indexes)? {
                return Err(format!(
                    "ASSERT failed: {}",
                    label.unwrap_or_else(|| condition.to_string())
                )
                .into());
            }
            println!("ASSERT OK");
        }
        Statement::CreateTable(table) => {
            let name = query::table_name(&table.name)?;
            let mut columns: Vec<Column> = Vec::new();
            for column in &table.columns {
                let name = query::identifier(&column.name);
                if columns.iter().any(|column| column.name == name) {
                    return Err(format!("duplicate column {name}").into());
                }
                let kind = match &column.data_type {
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
                || table.or_replace
                || table.temporary
                || table.external
                || table.if_not_exists
            {
                return Err("only plain CREATE TABLE with columns is supported".into());
            }
            store.create(&name, &columns)?;
            store.define_rules(&name, &table)?;
            println!("CREATE TABLE");
        }
        Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_) => {
            println!("{}", execute_dml(store, &statement, use_indexes)?);
        }
        Statement::Analyze {
            table_name,
            partitions: None,
            for_columns: false,
            columns,
            cache_metadata: false,
            noscan: false,
            ..
        } if columns.is_empty() => {
            let name = query::table_name(&table_name)?;
            let n = store.analyze(&name)?;
            println!("ANALYZE TABLE {name}: rows={n}");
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
                            if format == OutputFormat::JsonLines {
                                writeln!(stdout, "RESULT_JSON")?;
                                serde_json::to_writer(&mut stdout, headings)?;
                                writeln!(stdout)?;
                                return Ok(());
                            }
                            if format == OutputFormat::Workbench {
                                writeln!(stdout, "RESULT_TABLE")?;
                            }
                            writeln!(stdout, "{}", headings.join("\t"))?;
                        }
                        query::QueryOutput::Row(row) => {
                            if format == OutputFormat::JsonLines {
                                let cells: Vec<_> = row.iter().map(ToString::to_string).collect();
                                serde_json::to_writer(&mut stdout, &cells)?;
                                writeln!(stdout)?;
                                return Ok(());
                            }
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
