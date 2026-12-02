use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use aurry_proto::{LockedImportFile, SensitivityLevel, SheetColumn, StagedImportTable};
use calamine::{Data, Reader, open_workbook_auto_from_rs};
use chrono::{NaiveDate, NaiveDateTime};
use duckdb::Connection;
use duckdb::types::{TimeUnit, Value};
use regex::Regex;
use std::sync::LazyLock;
use uuid::Uuid;

use crate::EphemeralSecret;
use crate::cn_format::{classify_column_sensitivity, soften_secret_preview};
use crate::duck_store::quote_ident;

const MAX_ZIP_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FOLDER_DEPTH: usize = 2;

static RE_CODE_LIKE_COL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(身份证|证件号|卡号|银行卡|账号|手机号?|电话|联系方式|邮编|邮政编码|编码|编号|代码|信用代码|税号|发票号|单号|订单号|工号|学号|流水号|批次号|code|phone|mobile|id_card|card_no|zip|sku|barcode)").unwrap()
});

#[derive(Debug, Clone)]
pub enum RawCell {
    Empty,
    Int(i64),
    Float(f64),
    Bool(bool),
    Date(NaiveDate),
    Timestamp(NaiveDateTime),
    Text(String),
}

impl RawCell {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Text(s) => s.trim().is_empty(),
            _ => false,
        }
    }

    pub fn as_display_string(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Int(v) => v.to_string(),
            Self::Float(v) => {
                if (v - v.round()).abs() < 1e-9 && v.abs() < 9_007_199_254_740_992.0 {
                    format!("{:.0}", v)
                } else {
                    format!("{}", v)
                }
            }
            Self::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            Self::Date(d) => d.format("%Y-%m-%d").to_string(),
            Self::Timestamp(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
            Self::Text(s) => s.trim().to_string(),
        }
    }

    fn is_text_like(&self) -> bool {
        match self {
            Self::Text(s) => {
                let t = s.trim();
                !t.is_empty() && t.replace(',', "").parse::<f64>().is_err()
            }
            _ => false,
        }
    }
}

/// 已解析的二维原表缓存（存于内存暂存区，支持用户在预演态零延迟微调表头行号）
#[derive(Debug, Clone)]
pub struct ParsedRawSheet {
    pub source_path: Option<PathBuf>,
    pub source_file_name: String,
    pub source_format: String,
    pub sheet_name: Option<String>,
    pub encoding_note: String,
    pub rows: Vec<Vec<RawCell>>,
    pub suggested_table_name: String,
}

/// 直接由 DuckDB 原生编译引擎加载的列式/半结构化文件（Parquet / JSON）
#[derive(Debug, Clone)]
pub struct DirectDuckFile {
    pub source_path: PathBuf,
    pub source_file_name: String,
    pub source_format: String,
    pub suggested_table_name: String,
}

pub enum DiscoveredImportSource {
    ParsedGrid(ParsedRawSheet),
    DirectFile(DirectDuckFile),
    Locked(LockedImportFile),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InferredColType {
    BigInt,
    Double,
    Boolean,
    Date,
    Timestamp,
    Varchar,
}

impl InferredColType {
    fn sql_type(self) -> &'static str {
        match self {
            Self::BigInt => "BIGINT",
            Self::Double => "DOUBLE",
            Self::Boolean => "BOOLEAN",
            Self::Date => "DATE",
            Self::Timestamp => "TIMESTAMP",
            Self::Varchar => "VARCHAR",
        }
    }

    fn is_numeric(self) -> bool {
        matches!(self, Self::BigInt | Self::Double)
    }
}

/// 判断扩展名是否为 M3 支持的纯 Rust 离线数据文件
pub fn is_supported_tabular_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "xlsx" | "xls" | "xlsb" | "ods" | "csv" | "tsv" | "txt" | "parquet" | "json" | "jsonl" | "ndjson" | "zip"
    )
}

/// 展开用户拖入或选择的路径集合（支持文件与目录递归扫描）
pub fn expand_import_paths(inputs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in inputs {
        collect_paths_recursive(p, 0, &mut out);
    }
    out
}

fn collect_paths_recursive(path: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_FOLDER_DEPTH {
        return;
    }
    if path.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            children.sort();
            for child in children {
                let name = child
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if name.starts_with('.') || name.starts_with("~$") || name == "__MACOSX" {
                    continue;
                }
                collect_paths_recursive(&child, depth + 1, out);
            }
        }
    } else if path.is_file() && is_supported_tabular_path(path) {
        out.push(path.to_path_buf());
    }
}

/// 扫描并解析单个本地文件（自动试密、转码、解包 ZIP，零外部依赖）
pub fn discover_file_sources(
    path: &Path,
    vault_passwords: &[EphemeralSecret],
    explicit_password: Option<&str>,
) -> Result<Vec<DiscoveredImportSource>> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("未命名文件")
        .to_string();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("导入表")
        .to_string();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "xlsx" | "xls" | "xlsb" | "ods" => {
            let bytes = fs::read(path)
                .with_context(|| format!("读取表格文件失败：{}", path.display()))?;
            parse_excel_bytes(
                Some(path.to_path_buf()),
                &file_name,
                &stem,
                &ext,
                bytes,
                vault_passwords,
                explicit_password,
            )
        }
        "csv" | "tsv" | "txt" => {
            let bytes = fs::read(path)
                .with_context(|| format!("读取文本表格失败：{}", path.display()))?;
            let sheet = parse_delimited_bytes(
                Some(path.to_path_buf()),
                &file_name,
                &stem,
                &ext,
                &bytes,
            )?;
            Ok(vec![DiscoveredImportSource::ParsedGrid(sheet)])
        }
        "parquet" | "json" | "jsonl" | "ndjson" => {
            Ok(vec![DiscoveredImportSource::DirectFile(DirectDuckFile {
                source_path: path.to_path_buf(),
                source_file_name: file_name,
                source_format: ext.to_ascii_uppercase(),
                suggested_table_name: sanitize_table_name(&stem),
            })])
        }
        "zip" => discover_zip_sources(path, &file_name, vault_passwords, explicit_password),
        _ => bail!("暂不支持的文件格式：.{}", ext),
    }
}

/// 剪贴板文本（Excel / WPS / 网页复制的 TSV/CSV）直解析
pub fn parse_clipboard_grid(text: &str, suggested_name: Option<&str>) -> Result<ParsedRawSheet> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        bail!("剪贴板内容为空，无法解析表格数据");
    }
    let name = suggested_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("剪贴板粘贴表");
    parse_delimited_text(
        None,
        "剪贴板数据".to_string(),
        sanitize_table_name(name),
        "剪贴板".to_string(),
        "UTF-8 剪贴板直贴".to_string(),
        trimmed,
    )
}

fn discover_zip_sources(
    zip_path: &Path,
    zip_name: &str,
    vault_passwords: &[EphemeralSecret],
    explicit_password: Option<&str>,
) -> Result<Vec<DiscoveredImportSource>> {
    let file = fs::File::open(zip_path)
        .with_context(|| format!("打开压缩包失败：{}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .with_context(|| format!("解析 ZIP 压缩包失败：{}", zip_name))?;

    let mut out = Vec::new();
    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(_) => continue,
        };
        if entry.is_dir() || entry.size() == 0 || entry.size() > MAX_ZIP_ENTRY_BYTES {
            continue;
        }
        // Windows 中文 ZIP 文件名防乱码解码（非 UTF-8 自动走 GB18030）
        let raw_name = entry.name_raw();
        let entry_name = match std::str::from_utf8(raw_name) {
            Ok(s) => s.to_string(),
            Err(_) => {
                let (decoded, _, _) = encoding_rs::GB18030.decode(raw_name);
                decoded.into_owned()
            }
        };
        if entry_name.contains("__MACOSX") {
            continue;
        }
        let base_name = entry_name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&entry_name)
            .to_string();
        if base_name.starts_with('.') || base_name.starts_with("~$") {
            continue;
        }
        let entry_path = Path::new(&base_name);
        let ext = entry_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let stem = entry_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("解压表")
            .to_string();

        let mut buf = Vec::with_capacity(entry.size().min(4 * 1024 * 1024) as usize);
        if entry.read_to_end(&mut buf).is_err() {
            continue;
        }

        match ext.as_str() {
            "xlsx" | "xls" | "xlsb" | "ods" => {
                if let Ok(mut items) = parse_excel_bytes(
                    None,
                    &format!("{} / {}", zip_name, base_name),
                    &stem,
                    &ext,
                    buf,
                    vault_passwords,
                    explicit_password,
                ) {
                    out.append(&mut items);
                }
            }
            "csv" | "tsv" | "txt" => {
                if let Ok(sheet) = parse_delimited_bytes(
                    None,
                    &format!("{} / {}", zip_name, base_name),
                    &stem,
                    &ext,
                    &buf,
                ) {
                    out.push(DiscoveredImportSource::ParsedGrid(sheet));
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        bail!("压缩包「{}」内未发现可导入的 Excel 或 CSV 表格文件", zip_name);
    }
    Ok(out)
}

fn is_ole_compound_header(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[0..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

fn parse_excel_bytes(
    source_path: Option<PathBuf>,
    file_name: &str,
    stem: &str,
    ext: &str,
    raw_bytes: Vec<u8>,
    vault_passwords: &[EphemeralSecret],
    explicit_password: Option<&str>,
) -> Result<Vec<DiscoveredImportSource>> {
    let mut encoding_note = format!("纯 Rust 解析 {}", ext.to_ascii_uppercase());

    let workbook_res = open_workbook_auto_from_rs(Cursor::new(raw_bytes.clone()));
    let mut workbook = match workbook_res {
        Ok(wb) => wb,
        Err(open_err) => {
            // 若直接打开失败，尝试纯内存解密（加密 .xlsx / .xls 均为 OLE 复合文档头）
            let looks_encrypted = is_ole_compound_header(&raw_bytes)
                || format!("{}", open_err).to_ascii_lowercase().contains("encrypt")
                || format!("{}", open_err).to_ascii_lowercase().contains("password");

            if !looks_encrypted {
                return Err(anyhow!("解析 Excel「{}」失败：{}", file_name, open_err));
            }

            let mut candidate_pwds: Vec<(&str, bool)> = Vec::new();
            if let Some(p) = explicit_password
                && !p.is_empty()
            {
                candidate_pwds.push((p, false));
            }
            for s in vault_passwords {
                candidate_pwds.push((s.expose(), true));
            }

            let mut decrypted_wb = None;
            for (pwd, from_vault) in candidate_pwds {
                if let Ok(plain) = office_crypto::decrypt_from_bytes(raw_bytes.clone(), pwd)
                    && let Ok(wb) = open_workbook_auto_from_rs(Cursor::new(plain))
                {
                    encoding_note = if from_vault {
                        "密码本自动纯内存解密".to_string()
                    } else {
                        "已通过口令纯内存解密".to_string()
                    };
                    decrypted_wb = Some(wb);
                    break;
                }
            }

            match decrypted_wb {
                Some(wb) => wb,
                None => {
                    if let Some(p) = source_path {
                        return Ok(vec![DiscoveredImportSource::Locked(LockedImportFile {
                            id: format!("locked_{}", Uuid::new_v4().simple()),
                            path: p,
                            file_name: file_name.to_string(),
                            last_error: explicit_password
                                .map(|_| "密码不正确，请重试".to_string()),
                        })]);
                    }
                    bail!("加密文件「{}」未能匹配密码本口令", file_name);
                }
            }
        }
    };

    let sheet_names = workbook.sheet_names().to_vec();
    let multi_sheet = sheet_names.len() > 1;
    let mut out = Vec::new();

    for sname in sheet_names {
        let Ok(range) = workbook.worksheet_range(&sname) else {
            continue;
        };
        if range.is_empty() {
            continue;
        }
        let mut rows: Vec<Vec<RawCell>> = Vec::with_capacity(range.height());
        for row in range.rows() {
            let parsed_row: Vec<RawCell> = row.iter().map(calamine_cell_to_raw).collect();
            // 保留前部空行以便准确计算表头行号，末尾全空行稍后自然裁切
            rows.push(parsed_row);
        }
        while rows.last().is_some_and(|r| r.iter().all(RawCell::is_empty)) {
            rows.pop();
        }
        if rows.is_empty() {
            continue;
        }

        let suggested = if multi_sheet {
            sanitize_table_name(&format!("{}_{}", stem, sname))
        } else {
            sanitize_table_name(stem)
        };

        out.push(DiscoveredImportSource::ParsedGrid(ParsedRawSheet {
            source_path: source_path.clone(),
            source_file_name: file_name.to_string(),
            source_format: ext.to_ascii_uppercase(),
            sheet_name: Some(sname),
            encoding_note: encoding_note.clone(),
            rows,
            suggested_table_name: suggested,
        }));
    }

    if out.is_empty() {
        bail!("Excel 文件「{}」中未发现包含数据的工作表", file_name);
    }
    Ok(out)
}

fn calamine_cell_to_raw(cell: &Data) -> RawCell {
    match cell {
        Data::Empty | Data::Error(_) => RawCell::Empty,
        Data::Int(v) => RawCell::Int(*v),
        Data::Float(v) => {
            if v.is_nan() || v.is_infinite() {
                RawCell::Empty
            } else {
                RawCell::Float(*v)
            }
        }
        Data::Bool(b) => RawCell::Bool(*b),
        Data::DateTime(edt) => {
            if let Some(dt) = edt.as_datetime() {
                if dt.time() == chrono::NaiveTime::from_hms_opt(0, 0, 0).unwrap() {
                    RawCell::Date(dt.date())
                } else {
                    RawCell::Timestamp(dt)
                }
            } else {
                RawCell::Float(edt.as_f64())
            }
        }
        Data::DateTimeIso(s) => {
            let t = s.trim();
            if let Some(d) = try_parse_date(t) {
                RawCell::Date(d)
            } else if let Some(dt) = try_parse_timestamp(t) {
                RawCell::Timestamp(dt)
            } else {
                RawCell::Text(t.to_string())
            }
        }
        Data::DurationIso(s) => RawCell::Text(s.trim().to_string()),
        Data::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                RawCell::Empty
            } else {
                RawCell::Text(trimmed.to_string())
            }
        }
    }
}

fn parse_delimited_bytes(
    source_path: Option<PathBuf>,
    file_name: &str,
    stem: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<ParsedRawSheet> {
    let (decoded, enc_label) = decode_chinese_friendly_bytes(bytes);
    parse_delimited_text(
        source_path,
        file_name.to_string(),
        sanitize_table_name(stem),
        ext.to_ascii_uppercase(),
        enc_label,
        &decoded,
    )
}

/// 工业级中文编码自适应解码（UTF-8 BOM / UTF-16 BOM / GB18030 / GBK / UTF-8）
pub fn decode_chinese_friendly_bytes(bytes: &[u8]) -> (String, String) {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let s = String::from_utf8_lossy(&bytes[3..]).into_owned();
        return (s, "UTF-8 (含 BOM)".to_string());
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return (cow.into_owned(), "UTF-16LE 自动转码".to_string());
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return (cow.into_owned(), "UTF-16BE 自动转码".to_string());
    }
    if let Ok(valid_utf8) = std::str::from_utf8(bytes) {
        return (valid_utf8.to_string(), "UTF-8".to_string());
    }

    let mut detector = chardetng::EncodingDetector::new();
    let sample_len = bytes.len().min(64 * 1024);
    detector.feed(&bytes[..sample_len], sample_len == bytes.len());
    let enc = detector.guess(None, true);
    let final_enc = if enc == encoding_rs::WINDOWS_1252 || enc == encoding_rs::UTF_8 {
        // 国内非 UTF-8 文件极大概率为 GB18030/GBK，回退到 GB18030 避免西欧乱码
        encoding_rs::GB18030
    } else {
        enc
    };
    let (cow, _, _) = final_enc.decode(bytes);
    (
        cow.into_owned(),
        format!("{} 自动转码", final_enc.name()),
    )
}

fn detect_delimiter(sample: &str, format_hint: &str) -> u8 {
    if format_hint.eq_ignore_ascii_case("tsv") {
        return b'\t';
    }
    let lines: Vec<&str> = sample
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(15)
        .collect();
    if lines.is_empty() {
        return b',';
    }

    let candidates = [b',', b'\t', b';', b'|'];
    let mut best_delim = b',';
    let mut best_score: i64 = -1;

    for &d in &candidates {
        let ch = d as char;
        let counts: Vec<usize> = lines
            .iter()
            .map(|l| l.chars().filter(|&c| c == ch).count())
            .collect();
        let non_zero = counts.iter().filter(|&&c| c > 0).count();
        if non_zero == 0 {
            continue;
        }
        let max_c = *counts.iter().max().unwrap_or(&0);
        let min_c = *counts.iter().filter(|&&c| c > 0).min().unwrap_or(&0);
        let consistency = if max_c == min_c { 20 } else { 0 };
        let tab_bonus = if d == b'\t' { 8 } else { 0 };
        let score = (non_zero as i64) * 10 + (max_c.min(30) as i64) * 2 + consistency + tab_bonus;
        if score > best_score {
            best_score = score;
            best_delim = d;
        }
    }
    best_delim
}

fn parse_delimited_text(
    source_path: Option<PathBuf>,
    source_file_name: String,
    suggested_table_name: String,
    source_format: String,
    encoding_note: String,
    text: &str,
) -> Result<ParsedRawSheet> {
    let delim = detect_delimiter(text, &source_format);
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delim)
        .from_reader(text.as_bytes());

    let mut rows: Vec<Vec<RawCell>> = Vec::new();
    for rec in reader.records() {
        let rec = match rec {
            Ok(r) => r,
            Err(_) => continue,
        };
        let row: Vec<RawCell> = rec
            .iter()
            .map(|field| {
                let t = field.trim();
                if t.is_empty() {
                    RawCell::Empty
                } else {
                    RawCell::Text(t.to_string())
                }
            })
            .collect();
        rows.push(row);
    }

    while rows.last().is_some_and(|r| r.iter().all(RawCell::is_empty)) {
        rows.pop();
    }
    if rows.is_empty() {
        bail!("文件「{}」未解析出有效数据行", source_file_name);
    }

    Ok(ParsedRawSheet {
        source_path,
        source_file_name,
        source_format,
        sheet_name: None,
        encoding_note,
        rows,
        suggested_table_name,
    })
}

/// 智能表头行探测：自动跳过政企报表顶部合并标题、单位/日期说明行与空行
pub fn detect_header_row(rows: &[Vec<RawCell>]) -> usize {
    if rows.len() <= 1 {
        return 0;
    }
    let scan_limit = rows.len().min(15);
    let typical_width = rows
        .iter()
        .take(scan_limit.max(20).min(rows.len()))
        .map(|r| r.iter().filter(|c| !c.is_empty()).count())
        .max()
        .unwrap_or(1);

    let mut best_row = 0usize;
    let mut best_score = f64::NEG_INFINITY;

    for r_idx in 0..scan_limit {
        let row = &rows[r_idx];
        let non_empty: Vec<&RawCell> = row.iter().filter(|c| !c.is_empty()).collect();
        if non_empty.is_empty() {
            continue;
        }
        // 典型单格大标题说明行（如“2026年一季度补贴明细表”）直接降权
        if typical_width >= 3 && non_empty.len() <= 1 {
            continue;
        }

        let fill_ratio = (non_empty.len() as f64) / (typical_width.max(1) as f64);
        let text_ratio =
            non_empty.iter().filter(|c| c.is_text_like()).count() as f64 / (non_empty.len() as f64);

        let uniq: HashSet<String> = non_empty.iter().map(|c| c.as_display_string()).collect();
        let uniq_ratio = (uniq.len() as f64) / (non_empty.len() as f64);

        let avg_len = non_empty
            .iter()
            .map(|c| c.as_display_string().chars().count())
            .sum::<usize>() as f64
            / (non_empty.len() as f64);
        let len_penalty = if avg_len > 28.0 { -25.0 } else { 0.0 };

        let next_bonus = rows
            .get(r_idx + 1)
            .map(|next| {
                let next_ne = next.iter().filter(|c| !c.is_empty()).count();
                let next_has_val = next.iter().any(|c| {
                    matches!(
                        c,
                        RawCell::Int(_) | RawCell::Float(_) | RawCell::Date(_) | RawCell::Timestamp(_)
                    ) || matches!(c, RawCell::Text(s) if s.trim().replace(',', "").parse::<f64>().is_ok() || try_parse_date(s.trim()).is_some())
                });
                let mut b = 0.0;
                if next_ne >= non_empty.len().saturating_sub(1) {
                    b += 14.0;
                }
                if next_has_val {
                    b += 12.0;
                }
                b
            })
            .unwrap_or(0.0);

        // 优先偏靠前的合法表头行
        let pos_penalty = (r_idx as f64) * 0.7;
        let score =
            fill_ratio * 42.0 + text_ratio * 32.0 + uniq_ratio * 18.0 + next_bonus + len_penalty
                - pos_penalty;

        if score > best_score {
            best_score = score;
            best_row = r_idx;
        }
    }

    best_row
}

/// 将已解析的二维原表通过 DuckDB Native `Appender` 高速加载入 `temp` 临时预演表
pub fn stage_parsed_sheet_into_duck(
    conn: &Connection,
    sheet: &ParsedRawSheet,
    header_row_idx: usize,
    existing_temp_name: Option<&str>,
    existing_id: Option<&str>,
    existing_target_name: Option<&str>,
    existing_schema: Option<&str>,
    selected: bool,
) -> Result<StagedImportTable> {
    let safe_hdr_idx = header_row_idx.min(sheet.rows.len().saturating_sub(1));
    let header_row = &sheet.rows[safe_hdr_idx];
    let data_rows = if safe_hdr_idx + 1 < sheet.rows.len() {
        &sheet.rows[safe_hdr_idx + 1..]
    } else {
        &[]
    };

    let col_count = header_row
        .len()
        .max(data_rows.iter().take(200).map(Vec::len).max().unwrap_or(0))
        .max(1);

    let col_names = build_clean_headers(header_row, col_count);
    let (col_types, protected_text_cols) = infer_column_types(&col_names, data_rows);

    let temp_name = existing_temp_name
        .map(str::to_string)
        .unwrap_or_else(|| format!("__aurry_imp_{}", Uuid::new_v4().simple()));

    let col_defs: Vec<String> = col_names
        .iter()
        .zip(col_types.iter())
        .map(|(n, ty)| format!("{} {}", quote_ident(n), ty.sql_type()))
        .collect();

    conn.execute_batch(&format!(
        "DROP TABLE IF EXISTS temp.{}; CREATE TEMP TABLE {} ({});",
        quote_ident(&temp_name),
        quote_ident(&temp_name),
        col_defs.join(", ")
    ))
    .with_context(|| format!("创建临时导入表 {} 失败", temp_name))?;

    // 使用 DuckDB Native Appender C-API 列式高速灌入（零 SQL 拼装）
    let mut loaded_rows = 0u64;
    {
        let mut appender = conn
            .appender_to_catalog_and_db(&temp_name, "temp", "main")
            .with_context(|| format!("初始化 DuckDB Appender 失败：{}", temp_name))?;

        let mut row_vals: Vec<Value> = Vec::with_capacity(col_count);
        for raw_row in data_rows {
            if raw_row.iter().all(RawCell::is_empty) {
                continue;
            }
            row_vals.clear();
            for c_idx in 0..col_count {
                let cell = raw_row.get(c_idx).unwrap_or(&RawCell::Empty);
                row_vals.push(convert_raw_cell_to_duck_value(cell, col_types[c_idx]));
            }
            appender
                .append_row(duckdb::appender_params_from_iter(row_vals.iter()))
                .with_context(|| format!("Appender 写入第 {} 行失败", loaded_rows + 1))?;
            loaded_rows += 1;
        }
        appender.flush()?;
    }

    // 采样前 20 行用于自动涉密判定与微缩真表剪影
    let mut columns = Vec::with_capacity(col_count);
    let mut has_secret_columns = false;
    for (c_idx, (cname, ctype)) in col_names.iter().zip(col_types.iter()).enumerate() {
        let samples: Vec<String> = data_rows
            .iter()
            .filter(|r| !r.iter().all(RawCell::is_empty))
            .take(16)
            .filter_map(|r| r.get(c_idx))
            .filter(|c| !c.is_empty())
            .map(RawCell::as_display_string)
            .collect();
        let sens = classify_column_sensitivity(cname, &samples);
        if sens == SensitivityLevel::Secret {
            has_secret_columns = true;
        }
        columns.push(SheetColumn {
            name: cname.clone(),
            data_type: ctype.sql_type().to_string(),
            is_numeric: ctype.is_numeric(),
            sensitivity: sens,
        });
    }

    let preview_col_limit = col_count.min(6);
    let preview_headers: Vec<String> = col_names.iter().take(preview_col_limit).cloned().collect();
    let preview_rows: Vec<Vec<String>> = data_rows
        .iter()
        .filter(|r| !r.iter().all(RawCell::is_empty))
        .take(3)
        .map(|r| {
            (0..preview_col_limit)
                .map(|ci| {
                    let raw = r
                        .get(ci)
                        .map(RawCell::as_display_string)
                        .unwrap_or_default();
                    if raw.is_empty() {
                        "—".to_string()
                    } else if columns[ci].sensitivity == SensitivityLevel::Secret {
                        soften_secret_preview(&raw)
                    } else {
                        raw
                    }
                })
                .collect()
        })
        .collect();

    let mut smart_notes = Vec::new();
    if safe_hdr_idx > 0 {
        smart_notes.push(format!("已自动跳过前 {} 行标题/说明行", safe_hdr_idx));
    }
    if !protected_text_cols.is_empty() {
        let preview_cols = protected_text_cols
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        smart_notes.push(format!(
            "已锁定长编号/证件列「{}」为文本，杜绝科学计数法失真",
            preview_cols
        ));
    }
    if has_secret_columns {
        smart_notes.push("已自动识别并标记涉密字段".to_string());
    }

    Ok(StagedImportTable {
        id: existing_id
            .map(str::to_string)
            .unwrap_or_else(|| format!("imp_{}", Uuid::new_v4().simple())),
        source_path: sheet.source_path.clone(),
        source_file_name: sheet.source_file_name.clone(),
        source_format: sheet.source_format.clone(),
        sheet_name: sheet.sheet_name.clone(),
        encoding_note: sheet.encoding_note.clone(),
        temp_table_name: temp_name,
        target_table_name: existing_target_name
            .map(str::to_string)
            .unwrap_or_else(|| sheet.suggested_table_name.clone()),
        target_schema: existing_schema.unwrap_or("main").to_string(),
        selected,
        header_row_idx: safe_hdr_idx,
        skipped_banner_rows: safe_hdr_idx,
        supports_header_adjust: true,
        row_count: loaded_rows,
        column_count: col_count,
        columns,
        preview_headers,
        preview_rows,
        has_secret_columns,
        smart_notes,
    })
}

/// 将 Parquet / JSON 文件通过 DuckDB 静态内嵌引擎零拷贝载入 `temp` 临时预演表
pub fn stage_direct_file_into_duck(
    conn: &Connection,
    direct: &DirectDuckFile,
) -> Result<StagedImportTable> {
    let temp_name = format!("__aurry_imp_{}", Uuid::new_v4().simple());
    let escaped_path = direct.source_path.to_string_lossy().replace('\'', "''");
    let reader_expr = if direct.source_format.eq_ignore_ascii_case("PARQUET") {
        format!("read_parquet('{}')", escaped_path)
    } else {
        format!("read_json_auto('{}')", escaped_path)
    };

    conn.execute_batch(&format!(
        "DROP TABLE IF EXISTS temp.{}; CREATE TEMP TABLE {} AS SELECT * FROM {};",
        quote_ident(&temp_name),
        quote_ident(&temp_name),
        reader_expr
    ))
    .with_context(|| format!("读取 {} 文件失败：{}", direct.source_format, direct.source_file_name))?;

    let row_count: u64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM temp.{}", quote_ident(&temp_name)),
        [],
        |r| Ok(r.get::<_, i64>(0).unwrap_or(0).max(0) as u64),
    )?;

    let mut desc_stmt = conn.prepare(&format!("DESCRIBE temp.{}", quote_ident(&temp_name)))?;
    let desc_rows = desc_stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut raw_cols = Vec::new();
    for item in desc_rows {
        raw_cols.push(item?);
    }

    let preview_col_limit = raw_cols.len().min(6);
    let mut sample_matrix: Vec<Vec<String>> = Vec::new();
    if preview_col_limit > 0 {
        let select_cols: Vec<String> = raw_cols
            .iter()
            .take(preview_col_limit)
            .map(|(n, _)| format!("COALESCE(CAST({} AS VARCHAR), '')", quote_ident(n)))
            .collect();
        let mut s_stmt = conn.prepare(&format!(
            "SELECT {} FROM temp.{} LIMIT 12",
            select_cols.join(", "),
            quote_ident(&temp_name)
        ))?;
        let s_rows = s_stmt.query_map([], |r| {
            let mut vals = Vec::with_capacity(preview_col_limit);
            for i in 0..preview_col_limit {
                vals.push(r.get::<_, String>(i).unwrap_or_default());
            }
            Ok(vals)
        })?;
        for r in s_rows.flatten() {
            sample_matrix.push(r);
        }
    }

    let mut columns = Vec::with_capacity(raw_cols.len());
    let mut has_secret_columns = false;
    for (idx, (cname, dtype)) in raw_cols.iter().enumerate() {
        let samples: Vec<String> = sample_matrix
            .iter()
            .filter_map(|r| r.get(idx))
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        let sens = classify_column_sensitivity(cname, &samples);
        if sens == SensitivityLevel::Secret {
            has_secret_columns = true;
        }
        let u = dtype.to_ascii_uppercase();
        let is_num = u.contains("INT")
            || u.contains("DOUBLE")
            || u.contains("FLOAT")
            || u.contains("DECIMAL")
            || u.contains("NUMERIC")
            || u.contains("REAL");
        columns.push(SheetColumn {
            name: cname.clone(),
            data_type: dtype.clone(),
            is_numeric: is_num,
            sensitivity: sens,
        });
    }

    let preview_headers: Vec<String> = raw_cols
        .iter()
        .take(preview_col_limit)
        .map(|(n, _)| n.clone())
        .collect();
    let preview_rows: Vec<Vec<String>> = sample_matrix
        .iter()
        .take(3)
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(ci, val)| {
                    if val.is_empty() {
                        "—".to_string()
                    } else if columns[ci].sensitivity == SensitivityLevel::Secret {
                        soften_secret_preview(val)
                    } else {
                        val.clone()
                    }
                })
                .collect()
        })
        .collect();

    let mut smart_notes = vec![format!("{} 原生高速列式直读", direct.source_format)];
    if has_secret_columns {
        smart_notes.push("已自动识别并标记涉密字段".to_string());
    }

    Ok(StagedImportTable {
        id: format!("imp_{}", Uuid::new_v4().simple()),
        source_path: Some(direct.source_path.clone()),
        source_file_name: direct.source_file_name.clone(),
        source_format: direct.source_format.clone(),
        sheet_name: None,
        encoding_note: format!("DuckDB 内嵌 {} 引擎", direct.source_format),
        temp_table_name: temp_name,
        target_table_name: direct.suggested_table_name.clone(),
        target_schema: "main".to_string(),
        selected: true,
        header_row_idx: 0,
        skipped_banner_rows: 0,
        supports_header_adjust: false,
        row_count,
        column_count: columns.len(),
        columns,
        preview_headers,
        preview_rows,
        has_secret_columns,
        smart_notes,
    })
}

fn build_clean_headers(header_row: &[RawCell], col_count: usize) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(col_count);

    for idx in 0..col_count {
        let raw = header_row
            .get(idx)
            .map(RawCell::as_display_string)
            .unwrap_or_default()
            .replace(['\r', '\n', '\t'], " ");
        let trimmed = raw.trim();
        let base = if trimmed.is_empty() {
            format!("列_{}", idx + 1)
        } else {
            trimmed.to_string()
        };
        let entry = seen.entry(base.clone()).or_insert(0);
        *entry += 1;
        if *entry == 1 {
            out.push(base);
        } else {
            out.push(format!("{}_{}", base, *entry));
        }
    }
    out
}

fn infer_column_types(
    col_names: &[String],
    data_rows: &[Vec<RawCell>],
) -> (Vec<InferredColType>, Vec<String>) {
    let mut types = Vec::with_capacity(col_names.len());
    let mut protected_cols = Vec::new();

    for (c_idx, cname) in col_names.iter().enumerate() {
        let force_text_by_name = RE_CODE_LIKE_COL.is_match(cname);
        let mut saw_non_empty = false;
        let mut protect_long_code = false;

        let mut all_int = true;
        let mut all_float = true;
        let mut all_bool = true;
        let mut all_date = true;
        let mut all_ts = true;

        for row in data_rows.iter().take(600) {
            let cell = row.get(c_idx).unwrap_or(&RawCell::Empty);
            if cell.is_empty() {
                continue;
            }
            saw_non_empty = true;
            match cell {
                RawCell::Empty => {}
                RawCell::Int(v) => {
                    all_bool = false;
                    all_date = false;
                    all_ts = false;
                    if v.abs() >= 100_000_000_000 {
                        // >= 12 位长整数（手机号/银行卡/长单号）强制按文本保护
                        protect_long_code = true;
                    }
                }
                RawCell::Float(v) => {
                    all_bool = false;
                    all_date = false;
                    all_ts = false;
                    if (v - v.round()).abs() > 1e-9 || v.abs() > (i64::MAX as f64) {
                        all_int = false;
                    }
                    if v.abs() >= 1e11 && (v - v.round()).abs() < 1e-9 {
                        protect_long_code = true;
                    }
                }
                RawCell::Bool(_) => {
                    all_int = false;
                    all_float = false;
                    all_date = false;
                    all_ts = false;
                }
                RawCell::Date(_) => {
                    all_int = false;
                    all_float = false;
                    all_bool = false;
                }
                RawCell::Timestamp(_) => {
                    all_int = false;
                    all_float = false;
                    all_bool = false;
                    all_date = false;
                }
                RawCell::Text(raw) => {
                    let s = raw.trim();
                    if should_protect_string_code(s) {
                        protect_long_code = true;
                    }
                    let clean_num = s.replace(',', "");
                    if clean_num.parse::<i64>().is_err() {
                        all_int = false;
                    }
                    if clean_num.parse::<f64>().is_err() {
                        all_float = false;
                    }
                    let low = s.to_ascii_lowercase();
                    if low != "true" && low != "false" {
                        all_bool = false;
                    }
                    if try_parse_date(s).is_none() {
                        all_date = false;
                    }
                    if try_parse_timestamp(s).is_none() && try_parse_date(s).is_none() {
                        all_ts = false;
                    }
                }
            }
        }

        if !saw_non_empty {
            types.push(InferredColType::Varchar);
            continue;
        }
        if force_text_by_name || protect_long_code {
            if protect_long_code || (force_text_by_name && (all_int || all_float)) {
                protected_cols.push(cname.clone());
            }
            types.push(InferredColType::Varchar);
        } else if all_bool {
            types.push(InferredColType::Boolean);
        } else if all_date {
            types.push(InferredColType::Date);
        } else if all_ts {
            types.push(InferredColType::Timestamp);
        } else if all_int {
            types.push(InferredColType::BigInt);
        } else if all_float {
            types.push(InferredColType::Double);
        } else {
            types.push(InferredColType::Varchar);
        }
    }

    (types, protected_cols)
}

/// 政企防科学计数法/防丢前导零识别：前导 0 编码、11 位以上纯数字串及身份证号统一锁定为文本
fn should_protect_string_code(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let bytes = s.as_bytes();
    if bytes.iter().all(u8::is_ascii_digit) {
        if bytes.len() >= 11 {
            return true;
        }
        if bytes.len() >= 2 && bytes[0] == b'0' {
            return true;
        }
    }
    crate::cn_format::is_cn_id_card(s)
}

fn convert_raw_cell_to_duck_value(cell: &RawCell, target: InferredColType) -> Value {
    if cell.is_empty() {
        return Value::Null;
    }
    match target {
        InferredColType::Varchar => Value::Text(cell.as_display_string()),
        InferredColType::Boolean => match cell {
            RawCell::Bool(b) => Value::Boolean(*b),
            RawCell::Text(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" => Value::Boolean(true),
                "false" => Value::Boolean(false),
                _ => Value::Null,
            },
            _ => Value::Null,
        },
        InferredColType::BigInt => match cell {
            RawCell::Int(v) => Value::BigInt(*v),
            RawCell::Float(v) => Value::BigInt(v.round() as i64),
            RawCell::Text(s) => s
                .trim()
                .replace(',', "")
                .parse::<i64>()
                .map(Value::BigInt)
                .unwrap_or(Value::Null),
            _ => Value::Null,
        },
        InferredColType::Double => match cell {
            RawCell::Int(v) => Value::Double(*v as f64),
            RawCell::Float(v) => Value::Double(*v),
            RawCell::Text(s) => s
                .trim()
                .replace(',', "")
                .parse::<f64>()
                .map(Value::Double)
                .unwrap_or(Value::Null),
            _ => Value::Null,
        },
        InferredColType::Date => match cell {
            RawCell::Date(d) => Value::Date32(naive_date_to_days(*d)),
            RawCell::Timestamp(dt) => Value::Date32(naive_date_to_days(dt.date())),
            RawCell::Text(s) => try_parse_date(s.trim())
                .map(|d| Value::Date32(naive_date_to_days(d)))
                .unwrap_or(Value::Null),
            _ => Value::Null,
        },
        InferredColType::Timestamp => match cell {
            RawCell::Timestamp(dt) => {
                Value::Timestamp(TimeUnit::Microsecond, dt.and_utc().timestamp_micros())
            }
            RawCell::Date(d) => {
                let dt = d.and_hms_opt(0, 0, 0).unwrap();
                Value::Timestamp(TimeUnit::Microsecond, dt.and_utc().timestamp_micros())
            }
            RawCell::Text(s) => try_parse_timestamp(s.trim())
                .or_else(|| try_parse_date(s.trim()).and_then(|d| d.and_hms_opt(0, 0, 0)))
                .map(|dt| Value::Timestamp(TimeUnit::Microsecond, dt.and_utc().timestamp_micros()))
                .unwrap_or(Value::Null),
            _ => Value::Null,
        },
    }
}

fn naive_date_to_days(date: NaiveDate) -> i32 {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    (date - epoch).num_days() as i32
}

fn try_parse_date(s: &str) -> Option<NaiveDate> {
    let normalized = s.trim();
    if normalized.len() < 8 || normalized.len() > 14 {
        return None;
    }
    for fmt in ["%Y-%m-%d", "%Y/%m/%d", "%Y.%m.%d", "%Y年%m月%d日"] {
        if let Ok(d) = NaiveDate::parse_from_str(normalized, fmt) {
            return Some(d);
        }
    }
    None
}

fn try_parse_timestamp(s: &str) -> Option<NaiveDateTime> {
    let normalized = s.trim();
    if normalized.len() < 14 || normalized.len() > 32 {
        return None;
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(normalized, fmt) {
            return Some(dt);
        }
    }
    None
}

/// 清洗并规整中文/英文导入目标表名（去除非法路径符号，保留优雅中文可读性）
pub fn sanitize_table_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\n' | '\r' | '\t' | '.' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim_matches('_').trim();
    if trimmed.is_empty() {
        "导入数据表".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gb18030_csv_smart_header_and_id_shield() {
        let utf8_csv = "2026年一季度民政补贴发放汇总表\n制表单位：西湖区民政局\n姓名,身份证号,工号,发放金额,发放日期\n王建国,33010619880512341X,001245,8600.50,2026-03-15\n李明华,330106199208214521,001246,12500.00,2026-03-16\n";
        let (gbk_bytes, _, _) = encoding_rs::GB18030.encode(utf8_csv);
        let (decoded, enc_note) = decode_chinese_friendly_bytes(&gbk_bytes);
        assert!(decoded.contains("王建国"));
        assert!(enc_note.contains("GB18030") || enc_note.contains("GBK"));

        let sheet = parse_delimited_bytes(None, "补贴.csv", "补贴", "csv", &gbk_bytes).unwrap();
        let hdr = detect_header_row(&sheet.rows);
        assert_eq!(hdr, 2, "应自动跳过前 2 行标题与制表说明行");

        let conn = duckdb::Connection::open_in_memory().unwrap();
        let staged =
            stage_parsed_sheet_into_duck(&conn, &sheet, hdr, None, None, None, None, true).unwrap();
        assert_eq!(staged.row_count, 2);
        assert_eq!(staged.column_count, 5);
        assert_eq!(staged.columns[1].name, "身份证号");
        assert_eq!(staged.columns[1].data_type, "VARCHAR");
        assert_eq!(staged.columns[2].name, "工号");
        assert_eq!(staged.columns[2].data_type, "VARCHAR");
        assert_eq!(staged.columns[3].data_type, "DOUBLE");
        assert_eq!(staged.columns[4].data_type, "DATE");
        assert!(staged.has_secret_columns);
    }
}
