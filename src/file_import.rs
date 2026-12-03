use crate::storage::{Column, Kind, Result, Row, Transaction, Value};
use calamine::{Data, Reader, open_workbook_auto};
use serde_json::{Value as Json, json};
use std::{collections::HashSet, ffi::OsString, fs, path::Path};

struct Dataset {
    names: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn csv_data(path: &Path) -> Result<Dataset> {
    let mut csv = csv::Reader::from_path(path)?;
    let names = csv.headers()?.iter().map(str::to_owned).collect();
    let rows = csv
        .records()
        .map(|record| Ok(record?.iter().map(str::to_owned).collect()))
        .collect::<Result<_>>()?;
    Ok(Dataset { names, rows })
}

fn json_data(path: &Path) -> Result<Dataset> {
    let text = fs::read_to_string(path)?;
    let records: Vec<serde_json::Map<String, Json>> =
        serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    let names: Vec<_> = records
        .first()
        .ok_or("JSON 需要非空的对象数组")?
        .keys()
        .cloned()
        .collect();
    let mut rows = Vec::with_capacity(records.len());
    for (index, mut record) in records.into_iter().enumerate() {
        if record.len() != names.len() {
            return Err(format!("JSON 第 {} 条记录字段不一致", index + 1).into());
        }
        let mut row = Vec::with_capacity(names.len());
        for name in &names {
            let value = match record.remove(name) {
                Some(Json::String(v)) => v,
                Some(Json::Number(v)) => v.to_string(),
                Some(Json::Bool(v)) => v.to_string(),
                _ => {
                    return Err(format!(
                        "JSON 第 {} 条记录的 {name} 缺失、为 null 或不是标量",
                        index + 1
                    )
                    .into());
                }
            };
            row.push(value);
        }
        rows.push(row);
    }
    Ok(Dataset { names, rows })
}

fn excel_cell(cell: &Data) -> Result<String> {
    match cell {
        Data::Error(e) => Err(format!("Excel 单元格包含错误 {e:?}").into()),
        Data::DateTime(date) if !date.is_duration() => {
            let (y, m, d, h, min, s, ms) = date.to_ymd_hms_milli();
            Ok(format!(
                "{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}.{ms:03}"
            ))
        }
        _ => Ok(cell.to_string()),
    }
}

fn excel_data(path: &Path, sheet: Option<&str>) -> Result<Dataset> {
    let mut book = open_workbook_auto(path)?;
    let first = book
        .sheet_names()
        .first()
        .ok_or("工作簿没有工作表")?
        .clone();
    let range = book.worksheet_range(sheet.unwrap_or(&first))?;
    let mut records = range.rows();
    let names = records
        .next()
        .ok_or("工作表为空")?
        .iter()
        .map(excel_cell)
        .collect::<Result<_>>()?;
    let rows = records
        .filter(|row| row.iter().any(|cell| cell != &Data::Empty))
        .map(|row| row.iter().map(excel_cell).collect())
        .collect::<Result<_>>()?;
    Ok(Dataset { names, rows })
}

fn canonical_integer(text: &str) -> Option<i64> {
    text.parse::<i64>().ok().filter(|n| n.to_string() == text)
}

pub fn command(mode: &str, args: Vec<OsString>) -> Result<()> {
    let importing = mode == "--import-file";
    let positional = if importing { 3 } else { 1 };
    if !(positional..=positional + 1).contains(&args.len())
        || (mode == "--file-sheets" && args.len() != 1)
    {
        return Err("usage: --preview-file FILE [SHEET] | --import-file DB TABLE FILE [SHEET] | --file-sheets FILE".into());
    }
    let path = Path::new(&args[positional - 1]);
    if mode == "--file-sheets" {
        println!("{}", json!(open_workbook_auto(path)?.sheet_names()));
        return Ok(());
    }
    let sheet = args
        .get(positional)
        .map(|s| s.to_str().ok_or("工作表名编码无效"))
        .transpose()?;
    let data = match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "csv" if sheet.is_none() => csv_data(path)?,
        "json" if sheet.is_none() => json_data(path)?,
        "xls" | "xlsx" => excel_data(path, sheet)?,
        _ => return Err("请选择 CSV、JSON、XLS 或 XLSX 文件；只有 Excel 可指定工作表".into()),
    };
    let mut seen = HashSet::new();
    if data.names.is_empty()
        || data
            .names
            .iter()
            .any(|name| name.trim().is_empty() || !seen.insert(name))
    {
        return Err("列名不能为空或重复".into());
    }
    let schema: Vec<_> = data
        .names
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let integer = !data.rows.is_empty()
                && data
                    .rows
                    .iter()
                    .all(|row| canonical_integer(&row[i]).is_some());
            Column {
                name,
                kind: if integer { Kind::Int } else { Kind::Text },
            }
        })
        .collect();
    let count = data.rows.len();
    if !importing {
        let preview: Vec<_> = data.rows.into_iter().take(8).collect();
        println!("{}", json!({"columns":schema,"rows":preview,"count":count}));
        return Ok(());
    }
    let table = args[1].to_str().ok_or("表名编码无效")?;
    if table.trim().is_empty() || table.len() > 100 {
        return Err("表名必须为 1 至 100 个 UTF-8 字节".into());
    }
    let tx = Transaction::begin(Path::new(&args[0]))?;
    if tx.store.tables()?.iter().any(|existing| existing == table) {
        return Err(format!("表 {table} 已存在，请使用新表名").into());
    }
    tx.store.create(table, &schema)?;
    let mut batch = Vec::with_capacity(1024);
    for row in data.rows {
        let values: Row = row
            .into_iter()
            .zip(&schema)
            .map(|(text, col)| match col.kind {
                Kind::Int => Ok(Value::Int(text.parse()?)),
                Kind::Text => Ok(Value::Text(text)),
            })
            .collect::<Result<_>>()?;
        batch.push(values);
        if batch.len() == 1024 {
            tx.store.insert(table, &batch)?;
            batch.clear();
        }
    }
    if !batch.is_empty() {
        tx.store.insert(table, &batch)?;
    }
    tx.commit()?;
    println!("{}", json!({"table":table,"count":count}));
    Ok(())
}
