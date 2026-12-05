use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use aurry_proto::{
    ExportFormat, ExportOptions, ExportReceipt, SensitivityLevel, SheetColumn, SplitExportMode,
    TableRef,
};
use duckdb::Connection;
use duckdb::types::ValueRef;
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Workbook};

use crate::cn_format::{soften_secret_preview, visual_char_width};
use crate::duck_format::{
    is_select_like_sql, quote_ident, split_sql_statements, strip_leading_sql_comments,
    value_ref_to_string,
};

/// 将任意查询结果按指定格式无损导出为 `.xlsx` / `.csv` / `.parquet` / `.json`
pub fn export_query_with_options(
    conn: &Connection,
    sql: &str,
    columns: &[SheetColumn],
    target_path: &Path,
    options: &ExportOptions,
) -> Result<ExportReceipt> {
    let started = Instant::now();
    let statements = split_sql_statements(sql.trim().trim_end_matches(';'));
    let Some(last_raw) = statements.last() else {
        bail!("未识别到可导出的查询语句");
    };
    let core_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
    if !is_select_like_sql(core_sql) {
        bail!("仅支持导出查询结果视图");
    }

    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let (row_count, col_count) = match options.format {
        ExportFormat::Xlsx => export_single_query_to_xlsx(
            conn,
            core_sql,
            columns,
            target_path,
            options.sheet_name.as_deref().unwrap_or("导出数据"),
            options.mask_secret_columns,
        )?,
        ExportFormat::Csv => export_single_query_to_csv(
            conn,
            core_sql,
            columns,
            target_path,
            options.csv_utf8_bom,
            options.mask_secret_columns,
        )?,
        ExportFormat::Parquet => export_via_duckdb_copy(
            conn,
            core_sql,
            columns,
            target_path,
            "(FORMAT PARQUET)",
            options.mask_secret_columns,
        )?,
        ExportFormat::Json => export_via_duckdb_copy(
            conn,
            core_sql,
            columns,
            target_path,
            "(FORMAT JSON, ARRAY true)",
            options.mask_secret_columns,
        )?,
    };

    Ok(ExportReceipt {
        path: target_path.to_path_buf(),
        format: options.format,
        row_count,
        col_count,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

/// 将多张表批量导出至同一份多 Sheet Excel 工作簿（政企交付标准：长数字文本护航 + 中文自适应列宽）
pub fn export_tables_to_xlsx_workbook(
    conn: &Connection,
    tables_with_cols: &[(TableRef, Vec<SheetColumn>)],
    target_path: &Path,
    mask_secret_columns: bool,
) -> Result<ExportReceipt> {
    if tables_with_cols.is_empty() {
        bail!("未选择可导出的数据表");
    }
    let started = Instant::now();
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut workbook = Workbook::new();
    let mut used_sheet_names = HashSet::new();
    let mut total_rows = 0u64;
    let mut total_cols = 0usize;

    for (tbl, cols) in tables_with_cols {
        let sheet_name = unique_excel_sheet_name(&tbl.name, &mut used_sheet_names);
        let sql = format!("SELECT * FROM {}", tbl.qualified_sql());
        let (rows, col_cnt) = write_query_to_workbook_sheet(
            conn,
            &mut workbook,
            &sql,
            cols,
            &sheet_name,
            mask_secret_columns,
        )?;
        total_rows += rows;
        total_cols = total_cols.max(col_cnt);
    }

    workbook
        .save(target_path)
        .with_context(|| format!("保存 Excel 工作簿失败：{}", target_path.display()))?;

    Ok(ExportReceipt {
        path: target_path.to_path_buf(),
        format: ExportFormat::Xlsx,
        row_count: total_rows,
        col_count: total_cols,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

/// 将多条自定义查询 SQL（按 `(sheet_name, sql, columns)` 顺序）无损导出为同一份多 Sheet Excel 交付工作簿
pub fn export_queries_to_xlsx_workbook(
    conn: &Connection,
    sheets: &[(String, String, Vec<SheetColumn>)],
    target_path: &Path,
    mask_secret_columns: bool,
) -> Result<ExportReceipt> {
    if sheets.is_empty() {
        bail!("工作簿至少需要包含一个 Sheet 查询");
    }
    let started = Instant::now();
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut workbook = Workbook::new();
    let mut used_sheet_names = HashSet::new();
    let mut total_rows = 0u64;
    let mut total_cols = 0usize;

    for (raw_name, raw_sql, cols) in sheets {
        let statements = split_sql_statements(raw_sql.trim().trim_end_matches(';'));
        let Some(last_raw) = statements.last() else {
            bail!("Sheet「{}」未提供有效查询 SQL", raw_name);
        };
        let core_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
        if !is_select_like_sql(core_sql) {
            bail!("Sheet「{}」仅支持导出只读查询结果", raw_name);
        }
        let sheet_name = unique_excel_sheet_name(raw_name, &mut used_sheet_names);
        let (rows, col_cnt) = write_query_to_workbook_sheet(
            conn,
            &mut workbook,
            core_sql,
            cols,
            &sheet_name,
            mask_secret_columns,
        )?;
        total_rows += rows;
        total_cols = total_cols.max(col_cnt);
    }

    workbook
        .save(target_path)
        .with_context(|| format!("保存多 Sheet Excel 工作簿失败：{}", target_path.display()))?;

    Ok(ExportReceipt {
        path: target_path.to_path_buf(),
        format: ExportFormat::Xlsx,
        row_count: total_rows,
        col_count: total_cols,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn export_single_query_to_xlsx(
    conn: &Connection,
    core_sql: &str,
    columns: &[SheetColumn],
    target_path: &Path,
    sheet_name: &str,
    mask_secret_columns: bool,
) -> Result<(u64, usize)> {
    let mut workbook = Workbook::new();
    let mut used = HashSet::new();
    let clean_sheet = unique_excel_sheet_name(sheet_name, &mut used);
    let stats = write_query_to_workbook_sheet(
        conn,
        &mut workbook,
        core_sql,
        columns,
        &clean_sheet,
        mask_secret_columns,
    )?;
    workbook
        .save(target_path)
        .with_context(|| format!("保存 Excel 文件失败：{}", target_path.display()))?;
    Ok(stats)
}

fn write_query_to_workbook_sheet(
    conn: &Connection,
    workbook: &mut Workbook,
    core_sql: &str,
    columns: &[SheetColumn],
    sheet_name: &str,
    mask_secret_columns: bool,
) -> Result<(u64, usize)> {
    let col_count = columns.len().min(16_384);
    let columns = &columns[..col_count];
    // 恒定低内存流式模式：每行写完立刻冲刷至临时磁盘缓冲，百万行导出仅占几十 MB 内存（杜绝 8GB 机器 OOM）
    let worksheet = workbook.add_worksheet_with_constant_memory()?;
    worksheet.set_name(sheet_name)?;

    let header_fmt = Format::new()
        .set_bold()
        .set_font_color(Color::RGB(0x0F172A))
        .set_background_color(Color::RGB(0xEEF2F7))
        .set_border_bottom(FormatBorder::Thin)
        .set_align(FormatAlign::VerticalCenter);

    // 显式文本格式 `@`，彻底阻断 Excel 将身份证/银行卡/长编码变成 3.30E+17！
    let text_shield_fmt = Format::new()
        .set_num_format("@")
        .set_align(FormatAlign::Left);

    let int_fmt = Format::new()
        .set_num_format("#,##0")
        .set_align(FormatAlign::Right);

    let float_fmt = Format::new()
        .set_num_format("#,##0.00")
        .set_align(FormatAlign::Right);

    let mut max_widths: Vec<usize> = Vec::with_capacity(col_count);
    for (c_idx, col) in columns.iter().enumerate() {
        let safe_header = excel_safe_cell_string(&col.name);
        worksheet.write_string_with_format(0, c_idx as u16, &safe_header, &header_fmt)?;
        max_widths.push(visual_char_width(&safe_header));
    }
    let _ = worksheet.set_row_height(0, 24.0);

    let mut stmt = conn.prepare(core_sql)?;
    let mut rows = stmt.query([])?;
    let mut row_idx = 0u64;

    while let Some(row) = rows.next()? {
        if row_idx >= 1_048_575 {
            // Excel 单 Sheet 物理上限 1,048,576 行（含表头第 0 行，最多写 1,048,575 条数据行）
            break;
        }
        row_idx += 1;
        let excel_row = row_idx as u32;
        for (c_idx, col) in columns.iter().enumerate() {
            let val_ref = row.get_ref(c_idx)?;
            let is_secret = mask_secret_columns && col.sensitivity == SensitivityLevel::Secret;

            if matches!(val_ref, ValueRef::Null) {
                continue;
            }

            if is_secret {
                let raw_txt = value_ref_to_export_string(val_ref);
                let masked = excel_safe_cell_string(&soften_secret_preview(&raw_txt));
                max_widths[c_idx] = max_widths[c_idx].max(visual_char_width(&masked));
                worksheet.write_string_with_format(
                    excel_row,
                    c_idx as u16,
                    &masked,
                    &text_shield_fmt,
                )?;
                continue;
            }

            // 数值列且非超长编码：写入原生 Excel 数字，支持直接 SUM/图表；长整数或文本统一显式文本格式防科学计数法
            let wrote_num = if col.is_numeric {
                match val_ref {
                    ValueRef::TinyInt(v) => {
                        let s = v.to_string();
                        max_widths[c_idx] = max_widths[c_idx].max(s.len());
                        worksheet.write_number_with_format(
                            excel_row,
                            c_idx as u16,
                            v as f64,
                            &int_fmt,
                        )?;
                        true
                    }
                    ValueRef::SmallInt(v) => {
                        let s = v.to_string();
                        max_widths[c_idx] = max_widths[c_idx].max(s.len());
                        worksheet.write_number_with_format(
                            excel_row,
                            c_idx as u16,
                            v as f64,
                            &int_fmt,
                        )?;
                        true
                    }
                    ValueRef::Int(v) => {
                        let s = v.to_string();
                        max_widths[c_idx] = max_widths[c_idx].max(s.len());
                        worksheet.write_number_with_format(
                            excel_row,
                            c_idx as u16,
                            v as f64,
                            &int_fmt,
                        )?;
                        true
                    }
                    ValueRef::BigInt(v) if v.abs() < 100_000_000_000 => {
                        let s = v.to_string();
                        max_widths[c_idx] = max_widths[c_idx].max(s.len() + 2);
                        worksheet.write_number_with_format(
                            excel_row,
                            c_idx as u16,
                            v as f64,
                            &int_fmt,
                        )?;
                        true
                    }
                    ValueRef::Float(v) if v.is_finite() => {
                        let s = format!("{:.2}", v);
                        max_widths[c_idx] = max_widths[c_idx].max(s.len() + 2);
                        worksheet.write_number_with_format(
                            excel_row,
                            c_idx as u16,
                            v as f64,
                            &float_fmt,
                        )?;
                        true
                    }
                    ValueRef::Double(v) if v.is_finite() => {
                        let s = format!("{:.2}", v);
                        max_widths[c_idx] = max_widths[c_idx].max(s.len() + 2);
                        worksheet.write_number_with_format(
                            excel_row,
                            c_idx as u16,
                            v,
                            &float_fmt,
                        )?;
                        true
                    }
                    ValueRef::Decimal(d) => {
                        let s = d.to_string();
                        if let Ok(fv) = s.parse::<f64>()
                            && fv.is_finite()
                            && fv.abs() < 1e14
                        {
                            max_widths[c_idx] = max_widths[c_idx].max(s.len() + 2);
                            worksheet.write_number_with_format(
                                excel_row,
                                c_idx as u16,
                                fv,
                                &float_fmt,
                            )?;
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            } else {
                false
            };

            if !wrote_num {
                let raw_text = value_ref_to_export_string(val_ref);
                let text = excel_safe_cell_string(&raw_text);
                max_widths[c_idx] = max_widths[c_idx].max(visual_char_width(&text));
                if needs_excel_text_shield(&text) {
                    worksheet.write_string_with_format(
                        excel_row,
                        c_idx as u16,
                        &text,
                        &text_shield_fmt,
                    )?;
                } else {
                    worksheet.write_string(excel_row, c_idx as u16, &text)?;
                }
            }
        }
    }

    // 按中文双字节视觉宽度自动校准列宽，杜绝 `#####` 遮挡
    for (c_idx, &w) in max_widths.iter().enumerate() {
        let excel_width = ((w as f64) * 1.15 + 4.5).clamp(10.0, 56.0);
        let _ = worksheet.set_column_width(c_idx as u16, excel_width);
    }

    if col_count > 0 {
        let _ = worksheet.set_freeze_panes(1, 0);
        let last_row = row_idx.min(1_048_575) as u32;
        let _ = worksheet.autofilter(0, 0, last_row, (col_count - 1) as u16);
    }

    Ok((row_idx, col_count))
}

fn export_single_query_to_csv(
    conn: &Connection,
    core_sql: &str,
    columns: &[SheetColumn],
    target_path: &Path,
    utf8_bom: bool,
    mask_secret_columns: bool,
) -> Result<(u64, usize)> {
    // 走 DuckDB 原生 C++ 向量化流式 COPY（单遍扫描、零 Rust 每格堆分配、比逐行 csv::Writer 快 10~30 倍）
    if !utf8_bom {
        return export_via_duckdb_copy(
            conn,
            core_sql,
            columns,
            target_path,
            "(FORMAT CSV, HEADER true)",
            mask_secret_columns,
        );
    }

    let tmp_name = format!(
        ".{}.aurry_export_{}.tmp",
        target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("out"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| std::path::PathBuf::from(&tmp_name));

    let copy_res = export_via_duckdb_copy(
        conn,
        core_sql,
        columns,
        &tmp_path,
        "(FORMAT CSV, HEADER true)",
        mask_secret_columns,
    );
    let (row_count, col_count) = match copy_res {
        Ok(stats) => stats,
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
    };

    let prepend_res = (|| -> Result<()> {
        let src = File::open(&tmp_path)
            .with_context(|| format!("读取临时 CSV 失败：{}", tmp_path.display()))?;
        let dst = File::create(target_path)
            .with_context(|| format!("创建 CSV 文件失败：{}", target_path.display()))?;
        let mut reader = BufReader::with_capacity(256 * 1024, src);
        let mut writer = BufWriter::with_capacity(256 * 1024, dst);
        writer.write_all(&[0xEF, 0xBB, 0xBF])?;
        std::io::copy(&mut reader, &mut writer)?;
        writer.flush()?;
        Ok(())
    })();
    let _ = fs::remove_file(&tmp_path);
    prepend_res?;

    Ok((row_count, col_count))
}

fn export_via_duckdb_copy(
    conn: &Connection,
    core_sql: &str,
    columns: &[SheetColumn],
    target_path: &Path,
    copy_opts: &str,
    mask_secret_columns: bool,
) -> Result<(u64, usize)> {
    let escaped = target_path.to_string_lossy().replace('\'', "''");
    let upper = core_sql.trim_start().to_ascii_uppercase();
    let is_subquery_safe =
        upper.starts_with("SELECT") || upper.starts_with("WITH") || upper.starts_with("VALUES");

    let select_expr = if mask_secret_columns
        && columns
            .iter()
            .any(|c| c.sensitivity == SensitivityLevel::Secret)
    {
        let projs: Vec<String> = columns
            .iter()
            .map(|c| {
                let q = quote_ident(&c.name);
                if c.sensitivity == SensitivityLevel::Secret {
                    format!(
                        "CASE \
                            WHEN {q} IS NULL THEN NULL \
                            WHEN LENGTH(TRIM(CAST({q} AS VARCHAR))) <= 1 THEN '·' \
                            WHEN LENGTH(TRIM(CAST({q} AS VARCHAR))) <= 4 THEN CONCAT(LEFT(TRIM(CAST({q} AS VARCHAR)), 1), REPEAT('·', LEAST(LENGTH(TRIM(CAST({q} AS VARCHAR))) - 1, 2))) \
                            ELSE CONCAT(LEFT(TRIM(CAST({q} AS VARCHAR)), 4), '··') \
                         END AS {q}"
                    )
                } else {
                    q
                }
            })
            .collect();
        projs.join(", ")
    } else {
        "*".to_string()
    };

    // 关键：DuckDB 原生 COPY 语句直接返回实际导出行数，彻底免除导出前的重复 `SELECT COUNT(*)`（4表JOIN严格只跑1遍！）
    let row_count: u64 = if is_subquery_safe {
        let copy_sql = if select_expr == "*" {
            format!("COPY ({}) TO '{}' {}", core_sql, escaped, copy_opts)
        } else {
            format!(
                "COPY (SELECT {} FROM ({}) AS __exp_src) TO '{}' {}",
                select_expr, core_sql, escaped, copy_opts
            )
        };
        conn.query_row(&copy_sql, [], |r| {
            Ok(r.get::<_, i64>(0).unwrap_or(0).max(0) as u64)
        })?
    } else {
        conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS temp.__aurry_export_tmp;
             CREATE TEMP TABLE __aurry_export_tmp AS {};",
            core_sql
        ))?;
        let copy_sql = format!(
            "COPY (SELECT {} FROM temp.__aurry_export_tmp) TO '{}' {}",
            select_expr, escaped, copy_opts
        );
        let cnt_res = conn.query_row(&copy_sql, [], |r| {
            Ok(r.get::<_, i64>(0).unwrap_or(0).max(0) as u64)
        });
        let _ = conn.execute_batch("DROP TABLE IF EXISTS temp.__aurry_export_tmp;");
        cnt_res?
    };

    Ok((row_count, columns.len()))
}

fn needs_excel_text_shield(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    let bytes = t.as_bytes();
    if bytes.iter().all(u8::is_ascii_digit) {
        return bytes.len() >= 11 || (bytes.len() >= 2 && bytes[0] == b'0');
    }
    crate::cn_format::is_cn_id_card(t)
        || t.starts_with('=')
        || t.starts_with('+')
        || t.starts_with('@')
        || (t.starts_with('-') && t[1..].parse::<f64>().is_err())
}

/// 保护 Excel 单元格字符串：剔除 XML 非法控制符，并在超出 32,767 UTF-16 上限时安全截断
fn excel_safe_cell_string(raw: &str) -> String {
    const EXCEL_MAX_UTF16: usize = 32_767;
    const TRUNC_SUFFIX: &str = "…[超长已截断]";
    let clean: String = raw
        .chars()
        .filter(|&c| {
            let code = c as u32;
            code >= 0x20 || matches!(c, '\t' | '\n' | '\r')
        })
        .collect();
    if clean.encode_utf16().count() <= EXCEL_MAX_UTF16 {
        return clean;
    }
    let budget = EXCEL_MAX_UTF16.saturating_sub(TRUNC_SUFFIX.encode_utf16().count());
    let mut out = String::new();
    let mut units = 0usize;
    for ch in clean.chars() {
        let u = ch.len_utf16();
        if units + u > budget {
            break;
        }
        out.push(ch);
        units += u;
    }
    out.push_str(TRUNC_SUFFIX);
    out
}

fn truncate_utf16_str(s: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in s.chars() {
        let u = ch.len_utf16();
        if units + u > max_units {
            break;
        }
        out.push(ch);
        units += u;
    }
    out
}

fn unique_excel_sheet_name(raw: &str, used_lower: &mut HashSet<String>) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| (c as u32) >= 0x20)
        .map(|c| match c {
            '[' | ']' | '*' | '?' | ':' | '/' | '\\' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('\'').trim();
    let mut base = if trimmed.is_empty() {
        "数据表".to_string()
    } else {
        truncate_utf16_str(trimmed, 31)
            .trim()
            .trim_matches('\'')
            .trim()
            .to_string()
    };
    if base.is_empty() {
        base = "数据表".to_string();
    }
    // Excel 内置保留工作表名 "History"（不区分大小写）禁止使用
    if base.eq_ignore_ascii_case("history") {
        base = "History_表".to_string();
    }

    let base_key = base.to_lowercase();
    if used_lower.insert(base_key) {
        return base;
    }

    for n in 2..=99_999 {
        let suffix = format!("_{}", n);
        let max_prefix_units = 31usize.saturating_sub(suffix.len());
        let mut prefix = truncate_utf16_str(&base, max_prefix_units)
            .trim()
            .trim_matches('\'')
            .trim()
            .to_string();
        if prefix.is_empty() {
            prefix = "表".to_string();
        }
        let cand = format!("{}{}", prefix, suffix);
        let cand_key = cand.to_lowercase();
        if used_lower.insert(cand_key) {
            return cand;
        }
    }

    let mut idx = used_lower.len() + 1;
    loop {
        let fallback = format!("Sheet_{}", idx);
        if used_lower.insert(fallback.to_lowercase()) {
            return fallback;
        }
        idx += 1;
    }
}

fn value_ref_to_export_string(val: ValueRef<'_>) -> String {
    match val {
        ValueRef::Null => String::new(),
        ValueRef::Blob(b) => format!("<二进制 {} 字节>", b.len()),
        other => value_ref_to_string(Some(other)).unwrap_or_default(),
    }
}

fn unique_export_file_stem(raw: &str, used_lower: &mut HashSet<String>) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| (c as u32) >= 0x20)
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    let mut base: String = if trimmed.is_empty() {
        "未分类".to_string()
    } else {
        trimmed.chars().take(64).collect()
    };
    if base.is_empty() {
        base = "未分类".to_string();
    }
    if used_lower.insert(base.to_lowercase()) {
        return base;
    }
    for n in 2..=99_999 {
        let cand = format!("{}_{}", base, n);
        if used_lower.insert(cand.to_lowercase()) {
            return cand;
        }
    }
    format!("分组_{}", used_lower.len() + 1)
}

/// 按指定维度列一键拆分导出：
/// - `SplitExportMode::MultiSheetWorkbook`：生成单一 `.xlsx` 工作簿，每个分组值独占一个带样式、冻结首行、防科学计数法护航的 Sheet；
/// - `SplitExportMode::PerGroupFiles`：在目标文件夹内为每个分组值生成一份独立文件（支持 XLSX / CSV / Parquet / JSON）。
#[allow(clippy::too_many_arguments)]
pub fn export_query_split_by_column(
    conn: &Connection,
    sql: &str,
    columns: &[SheetColumn],
    split_column: &str,
    mode: SplitExportMode,
    format: ExportFormat,
    target_path_or_dir: &Path,
    mask_secret_columns: bool,
    max_groups: usize,
) -> Result<(ExportReceipt, usize)> {
    let started = Instant::now();
    let statements = split_sql_statements(sql.trim().trim_end_matches(';'));
    let Some(last_raw) = statements.last() else {
        bail!("未识别到可拆分导出的查询语句");
    };
    let core_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
    if !is_select_like_sql(core_sql) {
        bail!("按列拆分导出仅支持只读查询结果");
    }

    let resolved_col = columns
        .iter()
        .find(|c| c.name == split_column)
        .or_else(|| {
            columns
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(split_column.trim()))
        })
        .map(|c| c.name.clone())
        .ok_or_else(|| anyhow::anyhow!("未在结果集中找到拆分列「{}」", split_column))?;

    let cap = max_groups.clamp(2, 500);
    let q_col = quote_ident(&resolved_col);

    // 临时物化源查询避免多分组重复重算复杂 JOIN/聚合
    let tmp_name = format!("__aurry_split_{}", uuid::Uuid::new_v4().simple());
    conn.execute_batch(&format!(
        "CREATE TEMP TABLE {} AS {};",
        quote_ident(&tmp_name),
        core_sql
    ))?;

    let exec_res = (|| -> Result<(ExportReceipt, usize)> {
        let mut groups: Vec<Option<String>> = Vec::new();
        {
            let distinct_sql = format!(
                "SELECT DISTINCT CAST({col} AS VARCHAR) AS __g FROM {tbl} ORDER BY __g NULLS LAST LIMIT {lim}",
                col = q_col,
                tbl = quote_ident(&tmp_name),
                lim = cap + 1
            );
            let mut stmt = conn.prepare(&distinct_sql)?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let v: Option<String> = r.get(0).ok().flatten();
                groups.push(v);
            }
        }
        if groups.is_empty() {
            bail!("当前结果集为空，无分组数据可拆分导出");
        }
        if groups.len() > cap {
            bail!(
                "拆分列「{}」唯一值超过上限 {} 组（疑似主键或高基数明细列），请改选部门/区域/类别/月份等低基数维度列",
                resolved_col,
                cap
            );
        }

        let group_count = groups.len();
        let mut total_rows = 0u64;
        let mut max_cols = columns.len();

        match mode {
            SplitExportMode::MultiSheetWorkbook => {
                if let Some(parent) = target_path_or_dir.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent)?;
                }
                let mut workbook = Workbook::new();
                let mut used_sheets = HashSet::new();
                for g_opt in &groups {
                    let (label, where_clause) = match g_opt {
                        Some(v) if !v.trim().is_empty() => (
                            v.trim().to_string(),
                            format!("CAST({} AS VARCHAR) = '{}'", q_col, v.replace('\'', "''")),
                        ),
                        Some(v) => (
                            "未分类".to_string(),
                            format!("CAST({} AS VARCHAR) = '{}'", q_col, v.replace('\'', "''")),
                        ),
                        None => ("未分类".to_string(), format!("{} IS NULL", q_col)),
                    };
                    let sheet_name = unique_excel_sheet_name(&label, &mut used_sheets);
                    let group_sql = format!(
                        "SELECT * FROM {} WHERE {}",
                        quote_ident(&tmp_name),
                        where_clause
                    );
                    let (rows_n, cols_n) = write_query_to_workbook_sheet(
                        conn,
                        &mut workbook,
                        &group_sql,
                        columns,
                        &sheet_name,
                        mask_secret_columns,
                    )?;
                    total_rows += rows_n;
                    max_cols = max_cols.max(cols_n);
                }
                workbook.save(target_path_or_dir).with_context(|| {
                    format!("保存按列拆分工作簿失败：{}", target_path_or_dir.display())
                })?;
                Ok((
                    ExportReceipt {
                        path: target_path_or_dir.to_path_buf(),
                        format: ExportFormat::Xlsx,
                        row_count: total_rows,
                        col_count: max_cols,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    },
                    group_count,
                ))
            }
            SplitExportMode::PerGroupFiles => {
                fs::create_dir_all(target_path_or_dir)?;
                let mut used_stems = HashSet::new();
                for g_opt in &groups {
                    let (label, where_clause) = match g_opt {
                        Some(v) if !v.trim().is_empty() => (
                            v.trim().to_string(),
                            format!("CAST({} AS VARCHAR) = '{}'", q_col, v.replace('\'', "''")),
                        ),
                        Some(v) => (
                            "未分类".to_string(),
                            format!("CAST({} AS VARCHAR) = '{}'", q_col, v.replace('\'', "''")),
                        ),
                        None => ("未分类".to_string(), format!("{} IS NULL", q_col)),
                    };
                    let stem = unique_export_file_stem(&label, &mut used_stems);
                    let file_path =
                        target_path_or_dir.join(format!("{}.{}", stem, format.extension()));
                    let group_sql = format!(
                        "SELECT * FROM {} WHERE {}",
                        quote_ident(&tmp_name),
                        where_clause
                    );
                    let opts = ExportOptions {
                        format,
                        csv_utf8_bom: true,
                        mask_secret_columns,
                        sheet_name: Some(stem),
                    };
                    let rec = export_query_with_options(conn, &group_sql, columns, &file_path, &opts)?;
                    total_rows += rec.row_count;
                    max_cols = max_cols.max(rec.col_count);
                }
                Ok((
                    ExportReceipt {
                        path: target_path_or_dir.to_path_buf(),
                        format,
                        row_count: total_rows,
                        col_count: max_cols,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    },
                    group_count,
                ))
            }
        }
    })();

    let _ = conn.execute_batch(&format!("DROP TABLE IF EXISTS temp.{};", quote_ident(&tmp_name)));
    exec_res
}

#[cfg(test)]
mod split_export_tests {
    use super::*;
    use calamine::{Reader, open_workbook_auto};

    #[test]
    fn split_by_column_exports_multisheet_and_per_group_files_with_masking() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE t (部门 VARCHAR, 姓名 VARCHAR, 金额 DOUBLE);
             INSERT INTO t VALUES
               ('研发部', '张绝密', 12000.0),
               ('研发部', '李清和', 15000.0),
               ('财务部', '王明远', 18000.0),
               (NULL, '赵安宁', 9000.0);",
        )?;
        let cols = vec![
            SheetColumn {
                name: "部门".into(),
                data_type: "VARCHAR".into(),
                is_numeric: false,
                sensitivity: SensitivityLevel::Public,
            },
            SheetColumn {
                name: "姓名".into(),
                data_type: "VARCHAR".into(),
                is_numeric: false,
                sensitivity: SensitivityLevel::Secret,
            },
            SheetColumn {
                name: "金额".into(),
                data_type: "DOUBLE".into(),
                is_numeric: true,
                sensitivity: SensitivityLevel::Public,
            },
        ];

        let root_dir = std::env::temp_dir().join(format!("aurry_split_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root_dir)?;
        let wb_path = root_dir.join("按部门拆分.xlsx");
        let (rec_wb, groups_wb) = export_query_split_by_column(
            &conn,
            "SELECT * FROM t",
            &cols,
            "部门",
            SplitExportMode::MultiSheetWorkbook,
            ExportFormat::Xlsx,
            &wb_path,
            true,
            50,
        )?;
        assert_eq!(groups_wb, 3);
        assert_eq!(rec_wb.row_count, 4);
        let wb = open_workbook_auto(&wb_path)?;
        let names = wb.sheet_names();
        assert_eq!(names.len(), 3);
        assert!(names.contains(&"研发部".to_string()));
        assert!(names.contains(&"财务部".to_string()));
        assert!(names.contains(&"未分类".to_string()));

        let split_dir = root_dir.join("split_csv");
        let (rec_dir, groups_dir) = export_query_split_by_column(
            &conn,
            "SELECT * FROM t",
            &cols,
            "部门",
            SplitExportMode::PerGroupFiles,
            ExportFormat::Csv,
            &split_dir,
            true,
            50,
        )?;
        assert_eq!(groups_dir, 3);
        assert_eq!(rec_dir.row_count, 4);
        let rd_csv = fs::read_to_string(split_dir.join("研发部.csv"))?;
        assert!(!rd_csv.contains("张绝密"), "脱敏外发不应包含原始涉密姓名：{rd_csv}");
        assert!(rd_csv.contains("研发部"));

        // 超出 max_groups 上限时应明确拦截提示
        let too_many = export_query_split_by_column(
            &conn,
            "SELECT * FROM t",
            &cols,
            "姓名",
            SplitExportMode::MultiSheetWorkbook,
            ExportFormat::Xlsx,
            &root_dir.join("blocked.xlsx"),
            false,
            2,
        );
        assert!(too_many.is_err());
        let _ = fs::remove_dir_all(&root_dir);
        Ok(())
    }
}
