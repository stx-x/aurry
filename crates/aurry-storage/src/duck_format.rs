//! DuckDB 类型识别、标识符转义、语句切分与全类型值格式化。

use anyhow::{Result, bail};
use aurry_proto::{MutationKind, SensitivityLevel, SheetColumn};
use duckdb::Connection;
use duckdb::types::ValueRef;

use crate::cn_format::classify_column_sensitivity;

pub(crate) fn escape_like_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("\\%"),
            '_' => out.push_str("\\_"),
            other => out.push(other),
        }
    }
    out
}

// DuckDB 业务分析主核公共 SQL 格式化与辅助工具

pub fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// 0 行扫描极速获取任意 SELECT / WITH 查询的列元数据（底层走 DuckDB `DESCRIBE`，毫秒级不执行任何 JOIN/COUNT）
pub(crate) fn describe_query_columns_zero_scan(
    conn: &Connection,
    sql: &str,
    sens_lookup: impl Fn(&str) -> Option<SensitivityLevel>,
) -> Result<Vec<SheetColumn>> {
    let statements = split_sql_statements(sql.trim().trim_end_matches(';'));
    let Some(last_raw) = statements.last() else {
        bail!("未识别到可解析列结构的查询语句");
    };
    let core_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
    if !is_select_like_sql(core_sql) {
        bail!("仅支持解析只读查询的列结构");
    }

    let desc_sql = format!("DESCRIBE ({})", core_sql);
    let mut stmt = conn
        .prepare(&desc_sql)
        .or_else(|_| conn.prepare(&format!("DESCRIBE {}", core_sql)))?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut cols = Vec::new();
    for item in rows {
        let (name, data_type) = item?;
        let is_numeric = is_numeric_duck_type(&data_type);
        let sensitivity =
            sens_lookup(&name).unwrap_or_else(|| classify_column_sensitivity(&name, &[]));
        cols.push(SheetColumn {
            name,
            data_type,
            is_numeric,
            sensitivity,
        });
    }
    Ok(cols)
}

pub(crate) fn is_numeric_duck_type(dtype: &str) -> bool {
    let u = dtype.to_ascii_uppercase();
    u.contains("INT")
        || u.contains("DOUBLE")
        || u.contains("FLOAT")
        || u.contains("DECIMAL")
        || u.contains("NUMERIC")
        || u.contains("REAL")
}

pub(crate) fn is_text_duck_type(dtype: &str) -> bool {
    let u = dtype.to_ascii_uppercase();
    u.contains("CHAR") || u.contains("TEXT") || u.contains("STRING")
}

pub(crate) fn is_select_like_sql(sql: &str) -> bool {
    let upper = sql.trim_start().to_ascii_uppercase();
    upper.starts_with("SELECT")
        || upper.starts_with("WITH")
        || upper.starts_with("VALUES")
        || upper.starts_with("DESCRIBE")
        || upper.starts_with("SUMMARIZE")
        || upper.starts_with("SHOW")
        || upper.starts_with("PRAGMA")
        || upper.starts_with("FROM")
}

pub(crate) fn strip_leading_sql_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            match rest.find('\n') {
                Some(pos) => s = &rest[pos + 1..],
                None => return "",
            }
        } else if let Some(rest) = s.strip_prefix("/*") {
            match rest.find("*/") {
                Some(pos) => s = &rest[pos + 2..],
                None => return "",
            }
        } else {
            return s;
        }
    }
}

/// 解析单表 `UPDATE <target> [AS alias] SET ...` 或 `DELETE FROM <target> [AS alias] ...`
pub(crate) fn parse_single_table_mutation(sql: &str) -> Option<(MutationKind, usize, usize, String, bool)> {
    let bytes = sql.as_bytes();
    let upper = sql.to_ascii_uppercase();

    let (kind, mut idx) = if upper.starts_with("UPDATE")
        && bytes.get(6).is_some_and(u8::is_ascii_whitespace)
    {
        (MutationKind::Update, 6usize)
    } else if upper.starts_with("DELETE") && bytes.get(6).is_some_and(u8::is_ascii_whitespace) {
        let mut p = 6usize;
        while p < bytes.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        if upper[p..].starts_with("FROM") && bytes.get(p + 4).is_some_and(u8::is_ascii_whitespace) {
            (MutationKind::Delete, p + 4)
        } else {
            return None;
        }
    } else {
        return None;
    };

    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    if idx >= bytes.len() {
        return None;
    }

    let target_start = idx;
    let mut in_quotes = false;
    while idx < bytes.len() {
        let ch = sql[idx..].chars().next()?;
        if ch == '"' {
            in_quotes = !in_quotes;
            idx += ch.len_utf8();
            continue;
        }
        if !in_quotes && (ch.is_whitespace() || ch == ';') {
            break;
        }
        idx += ch.len_utf8();
    }
    let target_end = idx;
    if target_end <= target_start {
        return None;
    }
    let raw_target = sql[target_start..target_end].to_string();

    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    let rest_upper = upper[idx..].trim_start();
    let kw_follows = |kw: &str| {
        rest_upper
            .strip_prefix(kw)
            .is_some_and(|r| r.is_empty() || r.starts_with(|c: char| c.is_ascii_whitespace()))
    };
    let has_alias = match kind {
        MutationKind::Update => !kw_follows("SET"),
        MutationKind::Delete => {
            !rest_upper.is_empty()
                && !rest_upper.starts_with(';')
                && !kw_follows("WHERE")
                && !kw_follows("USING")
                && !kw_follows("RETURNING")
        }
    };

    Some((kind, target_start, target_end, raw_target, has_alias))
}

fn format_subsec_trimmed(nanos: u32) -> String {
    if nanos == 0 {
        String::new()
    } else {
        let frac = format!("{:09}", nanos);
        format!(".{}", frac.trim_end_matches('0'))
    }
}

fn format_duck_date32(days: i32) -> Option<String> {
    let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)?;
    let dt = epoch.checked_add_signed(chrono::Duration::days(days as i64))?;
    Some(dt.format("%Y-%m-%d").to_string())
}

fn format_duck_timestamp(unit: duckdb::types::TimeUnit, raw: i64) -> String {
    let dt_opt = match unit {
        duckdb::types::TimeUnit::Second => chrono::DateTime::from_timestamp(raw, 0),
        duckdb::types::TimeUnit::Millisecond => chrono::DateTime::from_timestamp_millis(raw),
        duckdb::types::TimeUnit::Microsecond => chrono::DateTime::from_timestamp_micros(raw),
        duckdb::types::TimeUnit::Nanosecond => Some(chrono::DateTime::from_timestamp_nanos(raw)),
    };
    if let Some(dt) = dt_opt {
        let naive = dt.naive_utc();
        let sub = format_subsec_trimmed(naive.and_utc().timestamp_subsec_nanos());
        format!("{}{}", naive.format("%Y-%m-%d %H:%M:%S"), sub)
    } else {
        raw.to_string()
    }
}

fn format_duck_time64(unit: duckdb::types::TimeUnit, raw: i64) -> String {
    let total_ns: i128 = match unit {
        duckdb::types::TimeUnit::Second => (raw as i128) * 1_000_000_000,
        duckdb::types::TimeUnit::Millisecond => (raw as i128) * 1_000_000,
        duckdb::types::TimeUnit::Microsecond => (raw as i128) * 1_000,
        duckdb::types::TimeUnit::Nanosecond => raw as i128,
    };
    let sign = if total_ns < 0 { "-" } else { "" };
    let abs_ns = total_ns.unsigned_abs();
    let total_secs = abs_ns / 1_000_000_000;
    let sub_ns = (abs_ns % 1_000_000_000) as u32;
    let hh = total_secs / 3600;
    let mm = (total_secs % 3600) / 60;
    let ss = total_secs % 60;
    format!(
        "{}{:02}:{:02}:{:02}{}",
        sign,
        hh,
        mm,
        ss,
        format_subsec_trimmed(sub_ns)
    )
}

fn format_duck_interval(months: i32, days: i32, nanos: i64) -> String {
    let mut parts = Vec::new();
    let years = months / 12;
    let rem_months = months % 12;
    if years != 0 {
        parts.push(if years.abs() == 1 {
            format!("{} year", years)
        } else {
            format!("{} years", years)
        });
    }
    if rem_months != 0 {
        parts.push(if rem_months.abs() == 1 {
            format!("{} month", rem_months)
        } else {
            format!("{} months", rem_months)
        });
    }
    if days != 0 {
        parts.push(if days.abs() == 1 {
            format!("{} day", days)
        } else {
            format!("{} days", days)
        });
    }
    if nanos != 0 || parts.is_empty() {
        parts.push(format_duck_time64(
            duckdb::types::TimeUnit::Nanosecond,
            nanos,
        ));
    }
    parts.join(" ")
}

fn format_duck_owned_value(v: &duckdb::types::Value) -> String {
    use duckdb::types::Value;
    match v {
        Value::Null => "NULL".to_string(),
        Value::Boolean(b) => if *b { "true" } else { "false" }.to_string(),
        Value::TinyInt(n) => n.to_string(),
        Value::SmallInt(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        Value::BigInt(n) => n.to_string(),
        Value::HugeInt(n) => n.to_string(),
        Value::UHugeInt(n) => n.to_string(),
        Value::UTinyInt(n) => n.to_string(),
        Value::USmallInt(n) => n.to_string(),
        Value::UInt(n) => n.to_string(),
        Value::UBigInt(n) => n.to_string(),
        Value::Float(f) => format!("{}", f),
        Value::Double(f) => format!("{}", f),
        Value::Decimal(d) => d.to_string(),
        Value::Date32(days) => format_duck_date32(*days).unwrap_or_else(|| days.to_string()),
        Value::Timestamp(unit, raw) => format_duck_timestamp(*unit, *raw),
        Value::Time64(unit, raw) => format_duck_time64(*unit, *raw),
        Value::Interval {
            months,
            days,
            nanos,
        } => format_duck_interval(*months, *days, *nanos),
        Value::Text(s) | Value::Enum(s) => s.clone(),
        Value::Blob(bytes) => format!("<BLOB {} B>", bytes.len()),
        Value::Geometry(bytes) => format!("<GEOMETRY {} B>", bytes.len()),
        Value::List(items) | Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(format_duck_owned_value).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Struct(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, val)| format!("{}: {}", k, format_duck_owned_value(val)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        Value::Map(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, val)| {
                    format!(
                        "{}: {}",
                        format_duck_owned_value(k),
                        format_duck_owned_value(val)
                    )
                })
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        Value::Union(inner) => format_duck_owned_value(inner),
        other => format!("{:?}", other),
    }
}

pub(crate) fn value_ref_to_string(v: Option<ValueRef<'_>>) -> Option<String> {
    let v = v?;
    match v {
        ValueRef::Null => None,
        ValueRef::Boolean(b) => Some(if b { "true".into() } else { "false".into() }),
        ValueRef::TinyInt(n) => Some(n.to_string()),
        ValueRef::SmallInt(n) => Some(n.to_string()),
        ValueRef::Int(n) => Some(n.to_string()),
        ValueRef::BigInt(n) => Some(n.to_string()),
        ValueRef::HugeInt(n) => Some(n.to_string()),
        ValueRef::UHugeInt(n) => Some(n.to_string()),
        ValueRef::UTinyInt(n) => Some(n.to_string()),
        ValueRef::USmallInt(n) => Some(n.to_string()),
        ValueRef::UInt(n) => Some(n.to_string()),
        ValueRef::UBigInt(n) => Some(n.to_string()),
        ValueRef::Float(f) => Some(format!("{}", f)),
        ValueRef::Double(f) => Some(format!("{}", f)),
        ValueRef::Decimal(d) => Some(d.to_string()),
        ValueRef::Date32(days) => format_duck_date32(days),
        ValueRef::Timestamp(unit, raw) => Some(format_duck_timestamp(unit, raw)),
        ValueRef::Time64(unit, raw) => Some(format_duck_time64(unit, raw)),
        ValueRef::Interval {
            months,
            days,
            nanos,
        } => Some(format_duck_interval(months, days, nanos)),
        ValueRef::Text(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Enum(..) => v
            .as_str()
            .ok()
            .map(|s| s.to_string())
            .or_else(|| Some(format_duck_owned_value(&v.to_owned()))),
        ValueRef::Blob(bytes) => Some(format!("<BLOB {} B>", bytes.len())),
        ValueRef::Geometry(bytes) => Some(format!("<GEOMETRY {} B>", bytes.len())),
        ValueRef::List(..)
        | ValueRef::Array(..)
        | ValueRef::Struct(..)
        | ValueRef::Map(..)
        | ValueRef::Union(..) => Some(format_duck_owned_value(&v.to_owned())),
        other => Some(format!("{:?}", other)),
    }
}

pub(crate) fn split_sql_statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = sql.chars().peekable();

    while let Some(c) = chars.next() {
        if !in_single && !in_double && c == '-' && chars.peek() == Some(&'-') {
            cur.push(c);
            for nc in chars.by_ref() {
                cur.push(nc);
                if nc == '\n' {
                    break;
                }
            }
            continue;
        }
        if c == '\'' && !in_double {
            cur.push(c);
            if in_single && chars.peek() == Some(&'\'') {
                cur.push(chars.next().unwrap());
            } else {
                in_single = !in_single;
            }
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            cur.push(c);
            continue;
        }
        if c == ';' && !in_single && !in_double {
            if !strip_leading_sql_comments(&cur).is_empty() {
                out.push(cur.trim().to_string());
            }
            cur.clear();
            continue;
        }
        cur.push(c);
    }
    if !strip_leading_sql_comments(&cur).is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

pub(crate) fn is_temporal_duck_type(dtype: &str) -> bool {
    let u = dtype.to_ascii_uppercase();
    u.contains("DATE") || u.contains("TIME") || u.contains("INTERVAL")
}

pub(crate) fn parse_numeric_literal(raw: &str) -> Option<f64> {
    let cleaned = raw.trim().replace([',', '_', ' '], "");
    if cleaned.is_empty() {
        return None;
    }
    if let Some(prefix) = cleaned.strip_suffix('万') {
        return prefix.parse::<f64>().ok().map(|v| v * 10_000.0);
    }
    if let Some(prefix) = cleaned.strip_suffix('亿') {
        return prefix.parse::<f64>().ok().map(|v| v * 100_000_000.0);
    }
    cleaned.parse::<f64>().ok()
}

pub(crate) fn escape_sql_str(s: &str) -> String {
    s.replace('\'', "''")
}

pub(crate) fn normalize_streaming_duck_type(raw: &str) -> &'static str {
    match raw.trim().to_ascii_uppercase().as_str() {
        "BIGINT" | "INT8" | "LONG" | "INT" | "INTEGER" | "INT4" | "SMALLINT" | "TINYINT" => {
            "BIGINT"
        }
        "DOUBLE" | "FLOAT8" | "FLOAT" | "FLOAT4" | "REAL" | "NUMERIC" | "DECIMAL" => "DOUBLE",
        "BOOLEAN" | "BOOL" => "BOOLEAN",
        "DATE" => "DATE",
        "TIMESTAMP" | "DATETIME" => "TIMESTAMP",
        _ => "VARCHAR",
    }
}

pub(crate) fn parse_streaming_cell_value(cell: Option<&str>, norm_type: &str) -> duckdb::types::Value {
    use duckdb::types::{TimeUnit, Value};
    let Some(raw) = cell else {
        return Value::Null;
    };
    if norm_type == "VARCHAR" {
        return Value::Text(raw.to_string());
    }
    let s = raw.trim();
    if s.is_empty() {
        return Value::Null;
    }
    match norm_type {
        "BIGINT" => s
            .replace(',', "")
            .parse::<i64>()
            .or_else(|_| s.replace(',', "").parse::<f64>().map(|f| f.round() as i64))
            .map(Value::BigInt)
            .unwrap_or(Value::Null),
        "DOUBLE" => s
            .replace(',', "")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(Value::Double)
            .unwrap_or(Value::Null),
        "BOOLEAN" => match s.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Value::Boolean(true),
            "false" | "0" | "no" => Value::Boolean(false),
            _ => Value::Null,
        },
        "DATE" => {
            let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
            chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .or_else(|_| chrono::NaiveDate::parse_from_str(s, "%Y/%m/%d"))
                .map(|d| Value::Date32((d - epoch).num_days() as i32))
                .unwrap_or(Value::Null)
        }
        "TIMESTAMP" => chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f"))
            .or_else(|_| {
                chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                    .map(|d| d.and_hms_opt(0, 0, 0).unwrap())
            })
            .map(|dt| Value::Timestamp(TimeUnit::Microsecond, dt.and_utc().timestamp_micros()))
            .unwrap_or(Value::Null),
        _ => Value::Text(raw.to_string()),
    }
}

