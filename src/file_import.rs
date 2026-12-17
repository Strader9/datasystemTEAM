use crate::storage::{Column, Kind, Result, Row, Transaction, Value};
use calamine::{Data, Reader, open_workbook_auto};
use serde_json::{Value as Json, json};
use std::{collections::HashSet, ffi::OsString, fs, path::Path};

struct Dataset {
    names: Vec<String>,
    rows: Vec<Vec<String>>,
}

// Keep the original handle open for both passes. Verify the second pass
// against the first before publishing, including fields with leading zeroes.
fn csv_rows(path: &Path, target: Option<(&Path, &str)>) -> Result<()> {
    let mut input = csv::Reader::from_path(path)?;
    let header = input.headers()?.clone();
    check_names(header.iter())?;
    let start = input.position().clone();
    let mut integers = vec![true; header.len()];
    let mut preview = Vec::new();
    let mut count = 0;
    let mut digest = crc32fast::Hasher::new();
    for row in input.records() {
        let row = row?;
        fingerprint(&mut digest, &row);
        for (is_int, field) in integers.iter_mut().zip(&row) {
            *is_int = *is_int && canonical_integer(field).is_some();
        }
        if count < 8 {
            preview.push(row.iter().map(str::to_owned).collect::<Vec<_>>());
        }
        count += 1;
    }
    let schema: Vec<_> = header
        .iter()
        .zip(integers)
        .map(|(name, int)| Column {
            name: name.into(),
            kind: if count > 0 && int {
                Kind::Int
            } else {
                Kind::Text
            },
        })
        .collect();
    let Some((db, table)) = target else {
        println!("{}", json!({"columns":schema,"rows":preview,"count":count}));
        return Ok(());
    };
    input.seek(start)?;
    let mut check = crc32fast::Hasher::new();
    let rows = input.records().map(|record| {
        let record = record?;
        fingerprint(&mut check, &record);
        record
            .iter()
            .zip(&schema)
            .map(|(field, col)| match col.kind {
                Kind::Int => Ok(Value::Int(field.parse()?)),
                Kind::Text => Ok(Value::Text(field.to_owned())),
            })
            .collect::<Result<Row>>()
    });
    let tx = Transaction::begin(db)?;
    let written = tx.store.load_new(table, &schema, rows)?;
    if written != count || digest.finalize() != check.finalize() {
        return Err("CSV changed during import".into());
    }
    tx.commit()?;
    println!("{}", json!({"table":table,"count":count}));
    Ok(())
}

fn fingerprint(hash: &mut crc32fast::Hasher, row: &csv::StringRecord) {
    for field in row {
        hash.update(&(field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
}

fn check_names<'a>(names: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = HashSet::new();
    for name in names {
        if name.trim().is_empty() || !seen.insert(name) {
            return Err("列名不能为空或重复".into());
        }
    }
    if seen.is_empty() {
        return Err("需要列名".into());
    }
    Ok(())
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
    let target = if importing {
        let table = args[1].to_str().ok_or("表名编码无效")?;
        if table.trim().is_empty() || table.len() > 100 {
            return Err("表名必须为 1 至 100 个 UTF-8 字节".into());
        }
        Some((Path::new(&args[0]), table))
    } else {
        None
    };
    let data = match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "csv" if sheet.is_none() => return csv_rows(path, target),
        "json" if sheet.is_none() => json_data(path)?,
        "xls" | "xlsx" => excel_data(path, sheet)?,
        _ => return Err("请选择 CSV、JSON、XLS 或 XLSX 文件；只有 Excel 可指定工作表".into()),
    };
    check_names(data.names.iter().map(String::as_str))?;
    if data.rows.iter().any(|row| row.len() != data.names.len()) {
        return Err("row width mismatch".into());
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
    let (db, table) = target.ok_or("missing import target")?;
    let tx = Transaction::begin(db)?;
    let rows = data.rows.into_iter().map(|row| {
        if row.len() != schema.len() {
            return Err("row width mismatch".into());
        }
        row.into_iter()
            .zip(&schema)
            .map(|(text, col)| match col.kind {
                Kind::Int => Ok(Value::Int(text.parse()?)),
                Kind::Text => Ok(Value::Text(text)),
            })
            .collect::<Result<Row>>()
    });
    tx.store.load_new(table, &schema, rows)?;
    tx.commit()?;
    println!("{}", json!({"table":table,"count":count}));
    Ok(())
}
