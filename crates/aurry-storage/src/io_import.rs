use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Cursor, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use aurry_proto::{
    ImportCleanOptions, ImportColumnPlan, ImportColumnTypeOverride, ImportStorageMode,
    LockedImportFile, SensitivityLevel, SheetColumn, StagedImportTable,
};
use calamine::{Data, Range, Reader, open_workbook_auto, open_workbook_auto_from_rs};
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
/// 超过该体积的本地 CSV/TSV 文件自动切换为 DuckDB 原生 C++ 流式 `read_csv`（零全文件堆加载，杜绝 8GB 机器 OOM）
pub const BIG_CSV_NATIVE_THRESHOLD_BYTES: u64 = 2 * 1024 * 1024;
/// 流式 Excel 预演与智能类型推断采样上限（仅采样前 600 行，其余行零中间拷贝直灌 DuckDB Appender）
const EXCEL_SAMPLE_ROW_LIMIT: usize = 600;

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

/// 直接由 DuckDB 原生编译引擎加载的列式/半结构化/大体积文本文件（Parquet / JSON / 大 CSV-TSV）
/// 预演期以 `CREATE TEMP VIEW` 零拷贝挂载，支持用户在「实体入库」与「零拷贝外链视图」之间一键切换
#[derive(Debug, Clone)]
pub struct DirectDuckFile {
    pub source_path: PathBuf,
    pub source_file_name: String,
    pub source_format: String,
    pub encoding_note: String,
    pub suggested_table_name: String,
    pub reader_sql: String,
    pub supports_zero_copy_link: bool,
    pub skipped_banner_rows: usize,
    pub smart_notes: Vec<String>,
    pub temp_transcoded_file: Option<PathBuf>,
}

/// 磁盘直读流式 Excel 描述符（无需在内存中保留百万行 `Vec<Vec<RawCell>>`，按需调整表头时单 Sheet 重读）
#[derive(Debug, Clone)]
pub struct StreamedExcelDescriptor {
    pub source_path: PathBuf,
    pub source_file_name: String,
    pub source_format: String,
    pub sheet_name: String,
    pub encoding_note: String,
    pub suggested_table_name: String,
    pub decrypted_password: Option<String>,
}

/// 磁盘待流式直灌的 Excel 文件入口（打开工作簿一次，逐 Sheet 零中间矩阵直灌 DuckDB Appender 后立即释放内存）
#[derive(Debug, Clone)]
pub struct PendingExcelFile {
    pub source_path: PathBuf,
    pub source_file_name: String,
    pub stem: String,
    pub ext: String,
}

pub enum DiscoveredImportSource {
    ParsedGrid(ParsedRawSheet),
    StreamedExcelFile(PendingExcelFile),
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

/// 判断扩展名是否为 M3 支持的纯 Rust 离线数据文件（含 WPS 表格 .et/.ett 及 .xlsm）
pub fn is_supported_tabular_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "xlsx"
            | "xlsm"
            | "xls"
            | "xlsb"
            | "ods"
            | "et"
            | "ett"
            | "csv"
            | "tsv"
            | "txt"
            | "parquet"
            | "json"
            | "jsonl"
            | "ndjson"
            | "zip"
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

/// 扫描并解析单个本地文件（自动试密、转码、解包 ZIP、大 CSV 原生流式、磁盘 Excel 流式直灌）
pub fn discover_file_sources(
    path: &Path,
    vault_passwords: &[EphemeralSecret],
    explicit_password: Option<&str>,
) -> Result<Vec<DiscoveredImportSource>> {
    discover_file_sources_with_temp_dir(path, vault_passwords, explicit_password, None)
}

/// 扫描并解析单个本地文件（可指定大 GBK CSV 流式转码缓存目录）
pub fn discover_file_sources_with_temp_dir(
    path: &Path,
    vault_passwords: &[EphemeralSecret],
    explicit_password: Option<&str>,
    temp_dir: Option<&Path>,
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
        "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" | "et" | "ett" => {
            // 先读取前 512 字节嗅探魔数：
            // - ZIP (PK) 或 OLE2 (D0 CF 11 E0) -> 走流式 Excel/WPS 直灌引擎（支持新版 OOXML .et / 兼容 BIFF8 .et / 加密 .et）
            // - 政企/OA/银行导出的伪装 HTML 表格或文本 .xls/.et -> 自动无感切入 HTML 表格或分隔文本解析器
            let mut head = [0u8; 512];
            let head_len = fs::File::open(path)
                .and_then(|mut f| f.read(&mut head))
                .unwrap_or(0);
            let probe = &head[..head_len];
            if head_len > 0 && !is_zip_header(probe) && !is_ole_compound_header(probe) {
                let bytes = fs::read(path)
                    .with_context(|| format!("读取表格文件失败：{}", path.display()))?;
                if looks_like_html_table(&bytes) {
                    let sheet = parse_html_table_bytes(
                        Some(path.to_path_buf()),
                        &file_name,
                        &stem,
                        &ext,
                        &bytes,
                    )?;
                    return Ok(vec![DiscoveredImportSource::ParsedGrid(sheet)]);
                }
                if let Ok(sheet) = parse_delimited_bytes(
                    Some(path.to_path_buf()),
                    &file_name,
                    &stem,
                    &ext,
                    &bytes,
                ) {
                    return Ok(vec![DiscoveredImportSource::ParsedGrid(sheet)]);
                }
            }
            Ok(vec![DiscoveredImportSource::StreamedExcelFile(
                PendingExcelFile {
                    source_path: path.to_path_buf(),
                    source_file_name: file_name,
                    stem,
                    ext,
                },
            )])
        }
        "csv" | "tsv" | "txt" => {
            let file_len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            if file_len >= BIG_CSV_NATIVE_THRESHOLD_BYTES {
                let direct = probe_native_csv_source(path, temp_dir)?;
                return Ok(vec![DiscoveredImportSource::DirectFile(direct)]);
            }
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
            let escaped = path.to_string_lossy().replace('\'', "''");
            let fmt = ext.to_ascii_uppercase();
            let reader_sql = if ext == "parquet" {
                format!("read_parquet('{}')", escaped)
            } else {
                format!("read_json_auto('{}')", escaped)
            };
            Ok(vec![DiscoveredImportSource::DirectFile(DirectDuckFile {
                source_path: path.to_path_buf(),
                source_file_name: file_name,
                source_format: fmt.clone(),
                encoding_note: format!("DuckDB 内嵌 {} 引擎（零拷贝）", fmt),
                suggested_table_name: sanitize_table_name(&stem),
                reader_sql,
                supports_zero_copy_link: true,
                skipped_banner_rows: 0,
                smart_notes: vec![format!("{} 零拷贝列式直读（支持外链视图）", fmt)],
                temp_transcoded_file: None,
            })])
        }
        "zip" => discover_zip_sources(path, &file_name, vault_passwords, explicit_password),
        _ => bail!("暂不支持的文件格式：.{}", ext),
    }
}

/// 仅探测磁盘 CSV/TSV 前 64KB 样本，构造 DuckDB 原生 C++ 多线程 `read_csv(...)` 零 OOM 直读方案：
/// - UTF-8 / UTF-8 BOM 文件直接零拷贝由 DuckDB 直读磁盘，支持「零拷贝外链视图」；
/// - GB18030 / GBK / UTF-16 文件采用 256KB 恒定内存流式分块转码至临时 UTF-8 文件再喂给 DuckDB；
/// - 自动探测分隔符、跳过政企报表顶部标题行，并对身份证号/工号/前导零编码列下推 `VARCHAR` 类型锁定！
pub fn probe_native_csv_source(path: &Path, temp_dir: Option<&Path>) -> Result<DirectDuckFile> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("导入表.csv")
        .to_string();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("导入表")
        .to_string();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("csv")
        .to_ascii_lowercase();
    let fmt = ext.to_ascii_uppercase();

    let mut f = File::open(path)
        .with_context(|| format!("打开文本表格失败：{}", path.display()))?;
    let mut sample_buf = vec![0u8; 64 * 1024];
    let n = f.read(&mut sample_buf)?;
    sample_buf.truncate(n);

    // 探测编码（安全处理 64KB 截断处的半个多字节 UTF-8 字符）
    let (sample_text, enc_note, needs_transcode_enc, skip_bom_bytes) =
        detect_sample_encoding(&sample_buf);

    let (effective_path, temp_transcoded_file, supports_zero_copy_link) =
        if let Some(enc) = needs_transcode_enc {
            let cache_root = temp_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(std::env::temp_dir);
            let _ = fs::create_dir_all(&cache_root);
            let tmp_utf8 = cache_root.join(format!("aurry_csv_utf8_{}.csv", Uuid::new_v4().simple()));
            stream_transcode_file_to_utf8(path, &tmp_utf8, enc, skip_bom_bytes)?;
            (tmp_utf8.clone(), Some(tmp_utf8), false)
        } else {
            (path.to_path_buf(), None, true)
        };

    // 用前 64KB 样本探测分隔符、表头行号与需要锁定为 VARCHAR 的长编号/证件列
    let delim = detect_delimiter(&sample_text, &fmt);
    let mut sample_reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delim)
        .from_reader(sample_text.as_bytes());
    let mut sample_rows: Vec<Vec<RawCell>> = Vec::with_capacity(64);
    for rec in sample_reader.records().take(80) {
        let Ok(r) = rec else {
            continue;
        };
        sample_rows.push(
            r.iter()
                .map(|fld| {
                    let t = fld.trim();
                    if t.is_empty() {
                        RawCell::Empty
                    } else {
                        RawCell::Text(t.to_string())
                    }
                })
                .collect(),
        );
    }

    let hdr_idx = detect_header_row(&sample_rows);
    let mut protected_cols: Vec<String> = Vec::new();
    if let Some(hdr_row) = sample_rows.get(hdr_idx) {
        let data_slice = if hdr_idx + 1 < sample_rows.len() {
            &sample_rows[hdr_idx + 1..]
        } else {
            &[]
        };
        let col_count = hdr_row.len().max(1);
        let col_names = build_clean_headers(hdr_row, col_count);
        let (_types, prot) = infer_column_types(&col_names, data_slice);
        protected_cols = prot;
    }

    let escaped_path = effective_path.to_string_lossy().replace('\'', "''");
    let delim_sql = match delim {
        b'\t' => "\\t".to_string(),
        b'\'' => "''".to_string(),
        other => (other as char).to_string(),
    };
    let mut opts = vec![
        format!("delim = '{}'", delim_sql),
        "header = true".to_string(),
        "auto_detect = true".to_string(),
        "null_padding = true".to_string(),
        "sample_size = 20480".to_string(),
    ];
    if hdr_idx > 0 {
        opts.push(format!("skip = {}", hdr_idx));
    }
    if !protected_cols.is_empty() {
        let pairs: Vec<String> = protected_cols
            .iter()
            .map(|c| format!("'{}': 'VARCHAR'", c.replace('\'', "''")))
            .collect();
        opts.push(format!("types = {{{}}}", pairs.join(", ")));
    }
    let reader_sql = format!("read_csv('{}', {})", escaped_path, opts.join(", "));

    let mut smart_notes = vec![format!(
        "DuckDB 原生 C++ 流式 read_csv（{}）",
        if supports_zero_copy_link {
            "支持零拷贝外链"
        } else {
            "已流式转码 UTF-8"
        }
    )];
    if hdr_idx > 0 {
        smart_notes.push(format!("已自动跳过前 {} 行标题/说明行", hdr_idx));
    }
    if !protected_cols.is_empty() {
        let preview = protected_cols
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        smart_notes.push(format!(
            "已锁定长编号/证件列「{}」为文本，杜绝科学计数法失真",
            preview
        ));
    }

    Ok(DirectDuckFile {
        source_path: path.to_path_buf(),
        source_file_name: file_name,
        source_format: fmt,
        encoding_note: format!("{} · DuckDB 原生流式", enc_note),
        suggested_table_name: sanitize_table_name(&stem),
        reader_sql,
        supports_zero_copy_link,
        skipped_banner_rows: hdr_idx,
        smart_notes,
        temp_transcoded_file,
    })
}

fn detect_sample_encoding(
    sample: &[u8],
) -> (String, String, Option<&'static encoding_rs::Encoding>, usize) {
    if sample.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let s = valid_utf8_prefix(&sample[3..]);
        return (s, "UTF-8 (含 BOM)".to_string(), None, 3);
    }
    if sample.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&sample[2..]);
        return (
            cow.into_owned(),
            "UTF-16LE 流式转码".to_string(),
            Some(encoding_rs::UTF_16LE),
            2,
        );
    }
    if sample.starts_with(&[0xFE, 0xFF]) {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&sample[2..]);
        return (
            cow.into_owned(),
            "UTF-16BE 流式转码".to_string(),
            Some(encoding_rs::UTF_16BE),
            2,
        );
    }
    // 校验 UTF-8：若仅因末尾 1~3 字节被 64KB 截断导致报错，仍视作纯 UTF-8
    match std::str::from_utf8(sample) {
        Ok(s) => return (s.to_string(), "UTF-8".to_string(), None, 0),
        Err(e) if e.error_len().is_none() => {
            let valid = &sample[..e.valid_up_to()];
            return (
                String::from_utf8_lossy(valid).into_owned(),
                "UTF-8".to_string(),
                None,
                0,
            );
        }
        Err(_) => {}
    }

    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(sample, false);
    let guessed = detector.guess(None, true);
    let final_enc = if guessed == encoding_rs::WINDOWS_1252 || guessed == encoding_rs::UTF_8 {
        encoding_rs::GB18030
    } else {
        guessed
    };
    let (cow, _, _) = final_enc.decode(sample);
    (
        cow.into_owned(),
        format!("{} 流式转码", final_enc.name()),
        Some(final_enc),
        0,
    )
}

fn valid_utf8_prefix(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(e) => String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned(),
    }
}

/// 恒定内存（512KB）分块将数 GB GB18030 / UTF-16 CSV 流式转码为 UTF-8 临时文件
fn stream_transcode_file_to_utf8(
    src_path: &Path,
    dst_path: &Path,
    encoding: &'static encoding_rs::Encoding,
    skip_bom_bytes: usize,
) -> Result<()> {
    let mut reader = BufReader::with_capacity(256 * 1024, File::open(src_path)?);
    if skip_bom_bytes > 0 {
        let mut bom = vec![0u8; skip_bom_bytes];
        let _ = reader.read_exact(&mut bom);
    }
    let mut writer = BufWriter::with_capacity(256 * 1024, File::create(dst_path)?);
    let mut decoder = encoding.new_decoder();
    let mut in_buf = vec![0u8; 256 * 1024];
    let mut out_buf = String::with_capacity(512 * 1024);

    loop {
        let read_n = reader.read(&mut in_buf)?;
        let last = read_n == 0;
        let mut slice = &in_buf[..read_n];
        loop {
            out_buf.clear();
            let (res, consumed, _) = decoder.decode_to_string(slice, &mut out_buf, last);
            if !out_buf.is_empty() {
                writer.write_all(out_buf.as_bytes())?;
            }
            slice = &slice[consumed..];
            match res {
                encoding_rs::CoderResult::InputEmpty => break,
                encoding_rs::CoderResult::OutputFull => continue,
            }
        }
        if last {
            break;
        }
    }
    writer.flush()?;
    Ok(())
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
            "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" | "et" | "ett" => {
                if !is_zip_header(&buf) && !is_ole_compound_header(&buf) && looks_like_html_table(&buf) {
                    if let Ok(sheet) = parse_html_table_bytes(
                        None,
                        &format!("{} / {}", zip_name, base_name),
                        &stem,
                        &ext,
                        &buf,
                    ) {
                        out.push(DiscoveredImportSource::ParsedGrid(sheet));
                    }
                } else if let Ok(mut items) = parse_excel_bytes(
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

fn is_zip_header(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && bytes[0] == 0x50
        && bytes[1] == 0x4B
        && matches!(bytes[2], 0x03 | 0x05 | 0x07)
        && matches!(bytes[3], 0x04 | 0x06 | 0x08)
}

fn is_ole_compound_header(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[0..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

/// 检查 OLE2/CFB 复合文档字节流中是否包含指定名称的 UTF-16LE 目录流（如 `EncryptionInfo` / `ETWorkbook` / `Workbook`）
fn ole_bytes_contain_utf16le_name(bytes: &[u8], ascii_name: &str) -> bool {
    if !is_ole_compound_header(bytes) || ascii_name.is_empty() {
        return false;
    }
    let mut needle = Vec::with_capacity(ascii_name.len() * 2 + 2);
    for b in ascii_name.bytes() {
        needle.push(b);
        needle.push(0);
    }
    needle.push(0);
    needle.push(0);
    bytes.windows(needle.len()).any(|w| w == needle.as_slice())
}

/// 区分「真正需要口令解密的加密工作簿」与「金山旧版私有二进制 .et」：避免把未加密旧版 .et 误报成密码锁定文件
fn diagnose_failed_ole_spreadsheet(ext: &str, file_name: &str, raw_bytes: &[u8], open_err: &str) -> Result<bool> {
    let err_lower = open_err.to_ascii_lowercase();
    let has_office_crypto = ole_bytes_contain_utf16le_name(raw_bytes, "EncryptionInfo")
        || ole_bytes_contain_utf16le_name(raw_bytes, "EncryptedPackage")
        || err_lower.contains("encrypt")
        || err_lower.contains("password");
    if has_office_crypto {
        return Ok(true);
    }
    if matches!(ext, "et" | "ett") && is_ole_compound_header(raw_bytes) {
        let has_std_workbook = ole_bytes_contain_utf16le_name(raw_bytes, "Workbook")
            || ole_bytes_contain_utf16le_name(raw_bytes, "Book");
        let has_wps_proprietary = ole_bytes_contain_utf16le_name(raw_bytes, "ETWorkbook")
            || ole_bytes_contain_utf16le_name(raw_bytes, "ETExtData");
        if has_wps_proprietary || !has_std_workbook {
            bail!(
                "「{}」为金山旧版私有二进制 .et 格式（不含标准 OOXML/BIFF8 工作簿流）。请用 WPS 表格打开后「另存为 .xlsx」再导入（新版 WPS OOXML/BIFF8 兼容 .et 与加密 .et 已支持直接离线导入）。",
                file_name
            );
        }
    }
    Ok(is_ole_compound_header(raw_bytes))
}

fn looks_like_html_table(bytes: &[u8]) -> bool {
    let sample_len = bytes.len().min(4096);
    let (decoded, _) = decode_chinese_friendly_bytes(&bytes[..sample_len]);
    let lower = decoded.to_ascii_lowercase();
    (lower.contains("<html") || lower.contains("<!doctype") || lower.contains("<table"))
        && lower.contains("<tr")
}

fn decode_html_entities(s: &str) -> String {
    let mut out = s
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'");
    // 解码常见十进制字符引用 &#12345;
    while let Some(pos) = out.find("&#") {
        let rest = &out[pos + 2..];
        let Some(semi) = rest.find(';') else {
            break;
        };
        let code_str = &rest[..semi];
        let parsed = if let Some(hex) = code_str.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
        } else {
            code_str.parse::<u32>().ok().and_then(char::from_u32)
        };
        if let Some(ch) = parsed {
            let mut replacement = String::new();
            replacement.push(ch);
            out.replace_range(pos..pos + 2 + semi + 1, &replacement);
        } else {
            break;
        }
    }
    out
}

fn strip_html_tags(fragment: &str) -> String {
    let mut text = String::with_capacity(fragment.len());
    let mut in_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 解析国内 OA / ERP / 财务系统常导出为 `.xls` / `.et` 后缀的 HTML `<table>` 伪装表格
fn parse_html_table_bytes(
    source_path: Option<PathBuf>,
    file_name: &str,
    stem: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<ParsedRawSheet> {
    static RE_TR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<tr\b[^>]*>(.*?)</tr>").unwrap());
    static RE_CELL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<t[hd]\b[^>]*>(.*?)</t[hd]>").unwrap());

    let (decoded, enc_note) = decode_chinese_friendly_bytes(bytes);
    let mut rows: Vec<Vec<RawCell>> = Vec::new();
    for tr in RE_TR.captures_iter(&decoded) {
        let body = tr.get(1).map(|m| m.as_str()).unwrap_or("");
        let mut cells = Vec::new();
        for cell in RE_CELL.captures_iter(body) {
            let clean = strip_html_tags(cell.get(1).map(|m| m.as_str()).unwrap_or(""));
            if clean.is_empty() {
                cells.push(RawCell::Empty);
            } else {
                cells.push(RawCell::Text(clean));
            }
        }
        if !cells.is_empty() && !cells.iter().all(RawCell::is_empty) {
            rows.push(cells);
        }
    }
    if rows.is_empty() {
        bail!("文件「{}」未解析出有效 HTML 表格行", file_name);
    }
    Ok(ParsedRawSheet {
        source_path,
        source_file_name: file_name.to_string(),
        source_format: format!("{} (HTML表)", ext.to_ascii_uppercase()),
        sheet_name: None,
        encoding_note: format!("HTML 伪装表格自动识别 · {}", enc_note),
        rows,
        suggested_table_name: sanitize_table_name(stem),
    })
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
    let mut encoding_note = if matches!(ext, "et" | "ett") {
        "WPS 表格 (.et) · 纯 Rust 直读".to_string()
    } else {
        format!("纯 Rust 解析 {}", ext.to_ascii_uppercase())
    };

    let workbook_res =
        open_workbook_auto_from_rs(Cursor::new(std::borrow::Cow::Borrowed(raw_bytes.as_slice())));
    let mut workbook = match workbook_res {
        Ok(wb) => wb,
        Err(open_err) => {
            let err_str = format!("{}", open_err);
            let looks_encrypted = diagnose_failed_ole_spreadsheet(ext, file_name, &raw_bytes, &err_str)?;

            if !looks_encrypted {
                return Err(anyhow!("解析表格「{}」失败：{}", file_name, open_err));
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
                    && let Ok(wb) =
                        open_workbook_auto_from_rs(Cursor::new(std::borrow::Cow::Owned(plain)))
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
        storage_mode: ImportStorageMode::PhysicalTable,
        supports_zero_copy_link: false,
        direct_reader_sql: None,
        row_count: loaded_rows,
        column_count: col_count,
        column_plans: default_import_column_plans(&columns),
        columns,
        preview_headers,
        preview_rows,
        has_secret_columns,
        smart_notes,
    })
}

/// 流式直灌单个磁盘 Excel 工作簿的全部工作表（零整文件 `Vec<u8>` 克隆、零全表 `Vec<Vec<RawCell>>` 内存膨胀）：
/// - 未加密文件直接通过 `calamine::open_workbook_auto(path)` 从磁盘流式打开；
/// - 仅采样前 600 行做表头行探测、政企防科学计数法文本锁定与涉密识别；
/// - 其余全部数据行直接从 `calamine::Range<Data>` 单遍零中间拷贝写入 DuckDB Native `Appender`，每写完一张 Sheet 立刻释放其 `Range` 内存！
pub fn stage_streamed_excel_file_into_duck(
    conn: &Connection,
    pending: &PendingExcelFile,
    vault_passwords: &[EphemeralSecret],
    explicit_password: Option<&str>,
) -> Result<(Vec<(StagedImportTable, StreamedExcelDescriptor)>, Option<LockedImportFile>)> {
    let mut encoding_note = if matches!(pending.ext.as_str(), "et" | "ett") {
        "WPS 表格 (.et) · 流式直灌".to_string()
    } else {
        format!("流式直灌 {}", pending.ext.to_ascii_uppercase())
    };
    let mut used_password: Option<String> = None;

    // 路径 1：直接文件句柄打开（0 全文件字节拷贝）
    let mut staged_pairs = Vec::new();
    match open_workbook_auto(&pending.source_path) {
        Ok(mut wb) => {
            let sheet_names = wb.sheet_names().to_vec();
            let multi_sheet = sheet_names.len() > 1;
            for sname in sheet_names {
                let Ok(range) = wb.worksheet_range(&sname) else {
                    continue;
                };
                if range.is_empty() {
                    continue;
                }
                let suggested = if multi_sheet {
                    sanitize_table_name(&format!("{}_{}", pending.stem, sname))
                } else {
                    sanitize_table_name(&pending.stem)
                };
                let desc = StreamedExcelDescriptor {
                    source_path: pending.source_path.clone(),
                    source_file_name: pending.source_file_name.clone(),
                    source_format: pending.ext.to_ascii_uppercase(),
                    sheet_name: sname,
                    encoding_note: encoding_note.clone(),
                    suggested_table_name: suggested,
                    decrypted_password: None,
                };
                if let Some(staged) = stream_calamine_range_into_duck(
                    conn,
                    &range,
                    &desc,
                    None,
                    None,
                    None,
                    None,
                    None,
                    true,
                )? {
                    staged_pairs.push((staged, desc));
                }
                // `range` 在此处立即 Drop，多 Sheet 工作簿峰值内存恒定在单 Sheet 级别
            }
            if staged_pairs.is_empty() {
                bail!("Excel 文件「{}」中未发现包含数据的工作表", pending.source_file_name);
            }
            return Ok((staged_pairs, None));
        }
        Err(open_err) => {
            // 路径 2：区分加密工作簿与旧版金山私有二进制 .et，避免误弹密码框
            let raw_bytes = fs::read(&pending.source_path)
                .with_context(|| format!("读取表格文件失败：{}", pending.source_path.display()))?;
            let err_str = format!("{}", open_err);
            let looks_encrypted = diagnose_failed_ole_spreadsheet(
                &pending.ext,
                &pending.source_file_name,
                &raw_bytes,
                &err_str,
            )?;
            if !looks_encrypted {
                return Err(anyhow!(
                    "解析表格「{}」失败：{}",
                    pending.source_file_name,
                    open_err
                ));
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
                        "密码本自动纯内存解密 · 流式直灌".to_string()
                    } else {
                        "已通过口令纯内存解密 · 流式直灌".to_string()
                    };
                    used_password = Some(pwd.to_string());
                    decrypted_wb = Some(wb);
                    break;
                }
            }

            let Some(mut wb) = decrypted_wb else {
                return Ok((
                    Vec::new(),
                    Some(LockedImportFile {
                        id: format!("locked_{}", Uuid::new_v4().simple()),
                        path: pending.source_path.clone(),
                        file_name: pending.source_file_name.clone(),
                        last_error: explicit_password.map(|_| "密码不正确，请重试".to_string()),
                    }),
                ));
            };

            let sheet_names = wb.sheet_names().to_vec();
            let multi_sheet = sheet_names.len() > 1;
            for sname in sheet_names {
                let Ok(range) = wb.worksheet_range(&sname) else {
                    continue;
                };
                if range.is_empty() {
                    continue;
                }
                let suggested = if multi_sheet {
                    sanitize_table_name(&format!("{}_{}", pending.stem, sname))
                } else {
                    sanitize_table_name(&pending.stem)
                };
                let desc = StreamedExcelDescriptor {
                    source_path: pending.source_path.clone(),
                    source_file_name: pending.source_file_name.clone(),
                    source_format: pending.ext.to_ascii_uppercase(),
                    sheet_name: sname,
                    encoding_note: encoding_note.clone(),
                    suggested_table_name: suggested,
                    decrypted_password: used_password.clone(),
                };
                if let Some(staged) = stream_calamine_range_into_duck(
                    conn,
                    &range,
                    &desc,
                    None,
                    None,
                    None,
                    None,
                    None,
                    true,
                )? {
                    staged_pairs.push((staged, desc));
                }
            }
            if staged_pairs.is_empty() {
                bail!("Excel 文件「{}」中未发现包含数据的工作表", pending.source_file_name);
            }
            Ok((staged_pairs, None))
        }
    }
}

/// 当用户在预演界面手工微调流式 Excel 的表头行号时，按需单 Sheet 重读并流式重灌 `temp` 临时表
#[allow(clippy::too_many_arguments)]
pub fn restage_streamed_excel_sheet_into_duck(
    conn: &Connection,
    desc: &StreamedExcelDescriptor,
    header_row_idx: usize,
    existing_temp_name: Option<&str>,
    existing_id: Option<&str>,
    existing_target_name: Option<&str>,
    existing_schema: Option<&str>,
    selected: bool,
) -> Result<StagedImportTable> {
    if let Some(ref pwd) = desc.decrypted_password {
        let raw_bytes = fs::read(&desc.source_path)?;
        let plain = office_crypto::decrypt_from_bytes(raw_bytes, pwd)
            .map_err(|e| anyhow!("重新解密 Excel 失败：{:?}", e))?;
        let mut wb = open_workbook_auto_from_rs(Cursor::new(plain))?;
        let range = wb
            .worksheet_range(&desc.sheet_name)
            .map_err(|e| anyhow!("读取工作表「{}」失败：{}", desc.sheet_name, e))?;
        stream_calamine_range_into_duck(
            conn,
            &range,
            desc,
            Some(header_row_idx),
            existing_temp_name,
            existing_id,
            existing_target_name,
            existing_schema,
            selected,
        )?
        .ok_or_else(|| anyhow!("工作表「{}」在指定表头行后无有效数据", desc.sheet_name))
    } else {
        let mut wb = open_workbook_auto(&desc.source_path)?;
        let range = wb
            .worksheet_range(&desc.sheet_name)
            .map_err(|e| anyhow!("读取工作表「{}」失败：{}", desc.sheet_name, e))?;
        stream_calamine_range_into_duck(
            conn,
            &range,
            desc,
            Some(header_row_idx),
            existing_temp_name,
            existing_id,
            existing_target_name,
            existing_schema,
            selected,
        )?
        .ok_or_else(|| anyhow!("工作表「{}」在指定表头行后无有效数据", desc.sheet_name))
    }
}

#[allow(clippy::too_many_arguments)]
fn stream_calamine_range_into_duck(
    conn: &Connection,
    range: &Range<Data>,
    desc: &StreamedExcelDescriptor,
    explicit_header_row: Option<usize>,
    existing_temp_name: Option<&str>,
    existing_id: Option<&str>,
    existing_target_name: Option<&str>,
    existing_schema: Option<&str>,
    selected: bool,
) -> Result<Option<StagedImportTable>> {
    let total_height = range.height();
    if total_height == 0 {
        return Ok(None);
    }

    // 仅采样前 EXCEL_SAMPLE_ROW_LIMIT 行做表头探测、类型推断与涉密分析（~100KB，绝不拷贝整表！）
    let sample_cap = total_height.min(EXCEL_SAMPLE_ROW_LIMIT);
    let mut sample_rows: Vec<Vec<RawCell>> = Vec::with_capacity(sample_cap);
    for row in range.rows().take(sample_cap) {
        sample_rows.push(row.iter().map(calamine_cell_to_raw).collect());
    }
    while sample_rows
        .last()
        .is_some_and(|r| r.iter().all(RawCell::is_empty))
    {
        sample_rows.pop();
    }
    if sample_rows.is_empty() {
        return Ok(None);
    }

    let safe_hdr_idx = match explicit_header_row {
        Some(idx) => idx.min(sample_rows.len().saturating_sub(1)),
        None => detect_header_row(&sample_rows),
    };
    let header_row = &sample_rows[safe_hdr_idx];
    let sample_data = if safe_hdr_idx + 1 < sample_rows.len() {
        &sample_rows[safe_hdr_idx + 1..]
    } else {
        &[]
    };
    let col_count = range
        .width()
        .max(header_row.len())
        .max(sample_data.iter().take(200).map(Vec::len).max().unwrap_or(0))
        .max(1);

    let col_names = build_clean_headers(header_row, col_count);
    let (col_types, protected_text_cols) = infer_column_types(&col_names, sample_data);

    let temp_name = existing_temp_name
        .map(str::to_string)
        .unwrap_or_else(|| format!("__aurry_imp_{}", Uuid::new_v4().simple()));

    let col_defs: Vec<String> = col_names
        .iter()
        .zip(col_types.iter())
        .map(|(n, ty)| format!("{} {}", quote_ident(n), ty.sql_type()))
        .collect();

    let _ = conn.execute_batch(&format!("DROP VIEW IF EXISTS temp.{};", quote_ident(&temp_name)));
    let _ = conn.execute_batch(&format!("DROP TABLE IF EXISTS temp.{};", quote_ident(&temp_name)));
    conn.execute_batch(&format!(
        "CREATE TEMP TABLE {} ({});",
        quote_ident(&temp_name),
        col_defs.join(", ")
    ))
    .with_context(|| format!("创建流式 Excel 临时导入表 {} 失败", temp_name))?;

    // 单遍零中间矩阵直灌 DuckDB Native Appender（复用单份 row_vals 缓冲区）
    let mut loaded_rows = 0u64;
    {
        let mut appender = conn
            .appender_to_catalog_and_db(&temp_name, "temp", "main")
            .with_context(|| format!("初始化 DuckDB Appender 失败：{}", temp_name))?;
        let mut row_vals: Vec<Value> = Vec::with_capacity(col_count);

        for raw_row in range.rows().skip(safe_hdr_idx + 1) {
            if raw_row.iter().all(calamine_cell_is_empty) {
                continue;
            }
            row_vals.clear();
            for c_idx in 0..col_count {
                let val = match raw_row.get(c_idx) {
                    Some(cell) => calamine_cell_to_duck_value(cell, col_types[c_idx]),
                    None => Value::Null,
                };
                row_vals.push(val);
            }
            appender
                .append_row(duckdb::appender_params_from_iter(row_vals.iter()))
                .with_context(|| format!("Excel 流式 Appender 写入第 {} 行失败", loaded_rows + 1))?;
            loaded_rows += 1;
        }
        appender.flush()?;
    }

    let mut columns = Vec::with_capacity(col_count);
    let mut has_secret_columns = false;
    for (c_idx, (cname, ctype)) in col_names.iter().zip(col_types.iter()).enumerate() {
        let samples: Vec<String> = sample_data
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
    let preview_rows: Vec<Vec<String>> = sample_data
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

    let mut smart_notes = vec!["流式单遍直灌 DuckDB（低内存极速模式）".to_string()];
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

    Ok(Some(StagedImportTable {
        id: existing_id
            .map(str::to_string)
            .unwrap_or_else(|| format!("imp_{}", Uuid::new_v4().simple())),
        source_path: Some(desc.source_path.clone()),
        source_file_name: desc.source_file_name.clone(),
        source_format: desc.source_format.clone(),
        sheet_name: Some(desc.sheet_name.clone()),
        encoding_note: desc.encoding_note.clone(),
        temp_table_name: temp_name,
        target_table_name: existing_target_name
            .map(str::to_string)
            .unwrap_or_else(|| desc.suggested_table_name.clone()),
        target_schema: existing_schema.unwrap_or("main").to_string(),
        selected,
        header_row_idx: safe_hdr_idx,
        skipped_banner_rows: safe_hdr_idx,
        supports_header_adjust: true,
        storage_mode: ImportStorageMode::PhysicalTable,
        supports_zero_copy_link: false,
        direct_reader_sql: None,
        row_count: loaded_rows,
        column_count: col_count,
        column_plans: default_import_column_plans(&columns),
        columns,
        preview_headers,
        preview_rows,
        has_secret_columns,
        smart_notes,
    }))
}

#[inline]
fn calamine_cell_is_empty(cell: &Data) -> bool {
    match cell {
        Data::Empty | Data::Error(_) => true,
        Data::String(s) => s.trim().is_empty(),
        _ => false,
    }
}

/// 零中间 `RawCell` 堆分配：直接将 `calamine::Data` 转换为目标 DuckDB `Value`
#[inline]
fn calamine_cell_to_duck_value(cell: &Data, target: InferredColType) -> Value {
    match cell {
        Data::Empty | Data::Error(_) => Value::Null,
        Data::Int(v) => match target {
            InferredColType::BigInt => Value::BigInt(*v),
            InferredColType::Double => Value::Double(*v as f64),
            InferredColType::Varchar => Value::Text(v.to_string()),
            _ => Value::Null,
        },
        Data::Float(v) => {
            if v.is_nan() || v.is_infinite() {
                return Value::Null;
            }
            match target {
                InferredColType::Double => Value::Double(*v),
                InferredColType::BigInt => Value::BigInt(v.round() as i64),
                InferredColType::Varchar => {
                    if (v - v.round()).abs() < 1e-9 && v.abs() < 9_007_199_254_740_992.0 {
                        Value::Text(format!("{:.0}", v))
                    } else {
                        Value::Text(format!("{}", v))
                    }
                }
                _ => Value::Null,
            }
        }
        Data::Bool(b) => match target {
            InferredColType::Boolean => Value::Boolean(*b),
            InferredColType::Varchar => Value::Text(if *b { "true" } else { "false" }.into()),
            _ => Value::Null,
        },
        Data::DateTime(edt) => {
            if let Some(dt) = edt.as_datetime() {
                match target {
                    InferredColType::Date => Value::Date32(naive_date_to_days(dt.date())),
                    InferredColType::Timestamp => {
                        Value::Timestamp(TimeUnit::Microsecond, dt.and_utc().timestamp_micros())
                    }
                    InferredColType::Varchar => {
                        if dt.time() == chrono::NaiveTime::from_hms_opt(0, 0, 0).unwrap() {
                            Value::Text(dt.date().format("%Y-%m-%d").to_string())
                        } else {
                            Value::Text(dt.format("%Y-%m-%d %H:%M:%S").to_string())
                        }
                    }
                    _ => Value::Null,
                }
            } else {
                let f = edt.as_f64();
                match target {
                    InferredColType::Double => Value::Double(f),
                    InferredColType::Varchar => Value::Text(format!("{}", f)),
                    _ => Value::Null,
                }
            }
        }
        Data::DateTimeIso(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Value::Null;
            }
            match target {
                InferredColType::Date => try_parse_date(t)
                    .map(|d| Value::Date32(naive_date_to_days(d)))
                    .unwrap_or(Value::Null),
                InferredColType::Timestamp => try_parse_timestamp(t)
                    .or_else(|| try_parse_date(t).and_then(|d| d.and_hms_opt(0, 0, 0)))
                    .map(|dt| Value::Timestamp(TimeUnit::Microsecond, dt.and_utc().timestamp_micros()))
                    .unwrap_or(Value::Null),
                InferredColType::Varchar => Value::Text(t.to_string()),
                _ => Value::Null,
            }
        }
        Data::DurationIso(s) => {
            let t = s.trim();
            if t.is_empty() {
                Value::Null
            } else if target == InferredColType::Varchar {
                Value::Text(t.to_string())
            } else {
                Value::Null
            }
        }
        Data::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Value::Null;
            }
            match target {
                InferredColType::Varchar => Value::Text(t.to_string()),
                InferredColType::Boolean => match t.to_ascii_lowercase().as_str() {
                    "true" => Value::Boolean(true),
                    "false" => Value::Boolean(false),
                    _ => Value::Null,
                },
                InferredColType::BigInt => t
                    .replace(',', "")
                    .parse::<i64>()
                    .map(Value::BigInt)
                    .unwrap_or(Value::Null),
                InferredColType::Double => t
                    .replace(',', "")
                    .parse::<f64>()
                    .map(Value::Double)
                    .unwrap_or(Value::Null),
                InferredColType::Date => try_parse_date(t)
                    .map(|d| Value::Date32(naive_date_to_days(d)))
                    .unwrap_or(Value::Null),
                InferredColType::Timestamp => try_parse_timestamp(t)
                    .or_else(|| try_parse_date(t).and_then(|d| d.and_hms_opt(0, 0, 0)))
                    .map(|dt| Value::Timestamp(TimeUnit::Microsecond, dt.and_utc().timestamp_micros()))
                    .unwrap_or(Value::Null),
            }
        }
    }
}

/// 将 Parquet / JSON / 大体积 CSV 文件以零拷贝 `CREATE TEMP VIEW` 极速挂入预演区（毫秒级、0 字节数据复制）
pub fn stage_direct_file_into_duck(
    conn: &Connection,
    direct: &DirectDuckFile,
) -> Result<StagedImportTable> {
    let temp_name = format!("__aurry_imp_{}", Uuid::new_v4().simple());
    let mut active_reader_sql = direct.reader_sql.clone();

    let create_view = |reader: &str| {
        let _ = conn.execute_batch(&format!("DROP TABLE IF EXISTS temp.{};", quote_ident(&temp_name)));
        let _ = conn.execute_batch(&format!("DROP VIEW IF EXISTS temp.{};", quote_ident(&temp_name)));
        conn.execute_batch(&format!(
            "CREATE TEMP VIEW {} AS SELECT * FROM {};",
            quote_ident(&temp_name),
            reader
        ))
    };

    if let Err(first_err) = create_view(&active_reader_sql) {
        // 若大 CSV 因罕见列名导致 types={...} 绑定失败，降级为宽松 auto_detect 重试
        if matches!(
            direct.source_format.as_str(),
            "CSV" | "TSV" | "TXT"
        ) {
            let eff_path = direct
                .temp_transcoded_file
                .as_ref()
                .unwrap_or(&direct.source_path);
            let escaped = eff_path.to_string_lossy().replace('\'', "''");
            let fallback = format!(
                "read_csv('{}', auto_detect = true, null_padding = true, ignore_errors = true)",
                escaped
            );
            create_view(&fallback).with_context(|| {
                format!(
                    "读取 {} 文件失败（{}）：{}",
                    direct.source_format, direct.source_file_name, first_err
                )
            })?;
            active_reader_sql = fallback;
        } else {
            return Err(first_err).with_context(|| {
                format!(
                    "读取 {} 文件失败：{}",
                    direct.source_format, direct.source_file_name
                )
            });
        }
    }

    // 零拷贝快速行数获取：Parquet 走 O(1) 页脚元数据，中小 CSV/JSON 精准计数，超大 CSV（>32MB）免全扫极速秒开
    let file_len = fs::metadata(&direct.source_path).map(|m| m.len()).unwrap_or(0);
    let mut smart_notes = direct.smart_notes.clone();
    let row_count: u64 = if direct.source_format.eq_ignore_ascii_case("PARQUET") {
        let escaped = direct.source_path.to_string_lossy().replace('\'', "''");
        conn.query_row(
            &format!(
                "SELECT COALESCE(SUM(num_rows), 0)::BIGINT FROM parquet_file_metadata('{}')",
                escaped
            ),
            [],
            |r| Ok(r.get::<_, i64>(0).unwrap_or(0).max(0) as u64),
        )
        .unwrap_or_else(|_| {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM temp.{}", quote_ident(&temp_name)),
                [],
                |r| Ok(r.get::<_, i64>(0).unwrap_or(0).max(0) as u64),
            )
            .unwrap_or(0)
        })
    } else if file_len <= 32 * 1024 * 1024 {
        conn.query_row(
            &format!("SELECT COUNT(*) FROM temp.{}", quote_ident(&temp_name)),
            [],
            |r| Ok(r.get::<_, i64>(0).unwrap_or(0).max(0) as u64),
        )
        .unwrap_or(0)
    } else {
        smart_notes.push("超大文件零拷贝极速预演（入库或查询时流式全量扫描）".to_string());
        0
    };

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

    if has_secret_columns {
        smart_notes.push("已自动识别并标记涉密字段".to_string());
    }

    Ok(StagedImportTable {
        id: format!("imp_{}", Uuid::new_v4().simple()),
        source_path: Some(direct.source_path.clone()),
        source_file_name: direct.source_file_name.clone(),
        source_format: direct.source_format.clone(),
        sheet_name: None,
        encoding_note: direct.encoding_note.clone(),
        temp_table_name: temp_name,
        target_table_name: direct.suggested_table_name.clone(),
        target_schema: "main".to_string(),
        selected: true,
        header_row_idx: direct.skipped_banner_rows,
        skipped_banner_rows: direct.skipped_banner_rows,
        supports_header_adjust: false,
        storage_mode: ImportStorageMode::PhysicalTable,
        supports_zero_copy_link: direct.supports_zero_copy_link,
        direct_reader_sql: Some(active_reader_sql),
        row_count,
        column_count: columns.len(),
        column_plans: default_import_column_plans(&columns),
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

/// 根据暂存表的探测列结构生成默认列级导入规划（默认全部纳入、沿用自动类型推断）
pub fn default_import_column_plans(columns: &[SheetColumn]) -> Vec<ImportColumnPlan> {
    columns
        .iter()
        .map(|c| ImportColumnPlan {
            source_name: c.name.clone(),
            target_name: c.name.clone(),
            include: true,
            type_override: ImportColumnTypeOverride::Auto,
            sensitivity_override: None,
        })
        .collect()
}

/// 为单张暂存表构造融合「列裁剪 / 改名 / 目标类型覆写 / 四项清洗开关」的原生向量化 DuckDB SELECT SQL
pub fn build_staged_import_select_sql(
    temp_table_name: &str,
    columns: &[SheetColumn],
    column_plans: &[ImportColumnPlan],
    clean: ImportCleanOptions,
    extra_source_literal: Option<&str>,
) -> Result<(String, Vec<(String, SensitivityLevel)>)> {
    let q_src_tbl = format!("temp.{}", quote_ident(temp_table_name));
    let mut projections: Vec<String> = Vec::new();
    let mut non_empty_checks: Vec<String> = Vec::new();
    let mut used_targets: HashSet<String> = HashSet::new();
    let mut sens_overrides: Vec<(String, SensitivityLevel)> = Vec::new();

    for col in columns {
        let plan = column_plans.iter().find(|p| p.source_name == col.name);
        if let Some(p) = plan
            && !p.include
        {
            continue;
        }
        let raw_target = plan
            .map(|p| p.target_name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(col.name.as_str());
        let mut target_name = raw_target.to_string();
        let mut dup = 2usize;
        while !used_targets.insert(target_name.to_ascii_lowercase()) {
            target_name = format!("{}_{}", raw_target, dup);
            dup += 1;
        }

        if let Some(ov) = plan.and_then(|p| p.sensitivity_override) {
            sens_overrides.push((target_name.clone(), ov));
        }

        let q_src = quote_ident(&col.name);
        let q_dst = quote_ident(&target_name);
        let is_text_col = !col.is_numeric && !col.is_temporal();
        let type_ov = plan.map(|p| p.type_override).unwrap_or(ImportColumnTypeOverride::Auto);

        // 先对文本列或待强转列做去空白 & 占位符归 NULL 清洗
        let mut base_expr = q_src.clone();
        if is_text_col || type_ov != ImportColumnTypeOverride::Auto {
            if clean.trim_whitespace {
                base_expr = format!("TRIM(REPLACE(CAST({} AS VARCHAR), CHR(12288), ' '))", base_expr);
            }
            if clean.normalize_null_literals {
                base_expr = format!(
                    "CASE WHEN UPPER(TRIM(CAST({e} AS VARCHAR))) IN ('', 'NULL', 'N/A', 'NA', 'NONE', '—', '-', '无', '暂无') THEN NULL ELSE {e} END",
                    e = base_expr
                );
            }
        }

        let final_expr = match type_ov {
            ImportColumnTypeOverride::Auto => base_expr,
            ImportColumnTypeOverride::Varchar => format!("CAST({} AS VARCHAR)", base_expr),
            ImportColumnTypeOverride::BigInt => format!(
                "TRY_CAST(REGEXP_REPLACE(TRIM(CAST({} AS VARCHAR)), '[,¥￥$\\s元]', '', 'g') AS BIGINT)",
                base_expr
            ),
            ImportColumnTypeOverride::Double => format!(
                "TRY_CAST(REGEXP_REPLACE(TRIM(CAST({} AS VARCHAR)), '[,¥￥$\\s元]', '', 'g') AS DOUBLE)",
                base_expr
            ),
            ImportColumnTypeOverride::Date => format!(
                "TRY_CAST(REPLACE(REPLACE(TRIM(CAST({} AS VARCHAR)), '/', '-'), '.', '-') AS DATE)",
                base_expr
            ),
        };

        projections.push(format!("{} AS {}", final_expr, q_dst));
        non_empty_checks.push(format!("({} IS NOT NULL AND TRIM(CAST({} AS VARCHAR)) <> '')", q_dst, q_dst));
    }

    if projections.is_empty() {
        bail!("请至少保留 1 个导入列后再确认入库");
    }
    if let Some(src_lbl) = extra_source_literal {
        projections.push(format!("'{}' AS \"来源表\"", src_lbl.replace('\'', "''")));
    }

    let inner = format!("SELECT {} FROM {}", projections.join(", "), q_src_tbl);
    let filtered = if clean.drop_empty_rows && !non_empty_checks.is_empty() {
        format!(
            "SELECT * FROM ({}) AS __imp_c WHERE {}",
            inner,
            non_empty_checks.join(" OR ")
        )
    } else {
        inner
    };
    let final_sql = if clean.deduplicate_rows {
        format!("SELECT DISTINCT * FROM ({}) AS __imp_d", filtered)
    } else {
        filtered
    };
    Ok((final_sql, sens_overrides))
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

    #[test]
    fn wps_et_ooxml_html_disguised_and_legacy_ole_diagnostics() {
        assert!(is_supported_tabular_path(Path::new("季度台账.et")));
        assert!(is_supported_tabular_path(Path::new("模板.ett")));
        assert!(is_supported_tabular_path(Path::new("宏表.xlsm")));

        // 1. 新版 WPS OOXML 容器 .et：用 rust_xlsxwriter 生成真实 OOXML 工作簿并命名为 .et，验证原生流式直读
        let tmp_dir = std::env::temp_dir().join(format!("aurry_et_test_{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let et_path = tmp_dir.join("政务补贴台账.et");
        {
            let mut wb = rust_xlsxwriter::Workbook::new();
            let ws = wb.add_worksheet();
            ws.set_name("补贴明细").unwrap();
            ws.write_string(0, 0, "姓名").unwrap();
            ws.write_string(0, 1, "实发金额").unwrap();
            ws.write_string(1, 0, "王建国").unwrap();
            ws.write_number(1, 1, 8600.5).unwrap();
            wb.save(&et_path).unwrap();
        }
        let sources = discover_file_sources(&et_path, &[], None).unwrap();
        assert_eq!(sources.len(), 1);
        let conn = duckdb::Connection::open_in_memory().unwrap();
        match &sources[0] {
            DiscoveredImportSource::StreamedExcelFile(pending) => {
                let (pairs, locked) =
                    stage_streamed_excel_file_into_duck(&conn, pending, &[], None).unwrap();
                assert!(locked.is_none());
                assert_eq!(pairs.len(), 1);
                assert_eq!(pairs[0].0.row_count, 1);
                assert_eq!(pairs[0].0.columns[0].name, "姓名");
                assert!(pairs[0].0.encoding_note.contains("WPS 表格 (.et)"));
            }
            _ => panic!("OOXML .et 应进入流式 Excel/WPS 解析路径"),
        }

        // 2. 国内 OA/ERP 常见伪装 HTML 表格 .et（GB18030 编码）自动识别导入
        let html_et = tmp_dir.join("财务导出.et");
        let html_str = "<html><body><table><tr><th>部门</th><th>报销金额</th></tr><tr><td>财务处</td><td>12500.00</td></tr></table></body></html>";
        let (gbk_html, _, _) = encoding_rs::GB18030.encode(html_str);
        fs::write(&html_et, &gbk_html).unwrap();
        let html_sources = discover_file_sources(&html_et, &[], None).unwrap();
        assert_eq!(html_sources.len(), 1);
        match &html_sources[0] {
            DiscoveredImportSource::ParsedGrid(sheet) => {
                assert_eq!(sheet.rows.len(), 2);
                assert_eq!(sheet.rows[1][0].as_display_string(), "财务处");
                assert_eq!(sheet.rows[1][1].as_display_string(), "12500.00");
            }
            _ => panic!("HTML 伪装 .et 应自动解析为 ParsedGrid"),
        }

        // 3. 金山旧版私有二进制 OLE2 .et（含 ETWorkbook 流且无 EncryptionInfo）应给出明确中文指引而非误判加密
        let mut fake_legacy_et = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        fake_legacy_et.extend_from_slice(&[0u8; 64]);
        for b in b"ETWorkbook" {
            fake_legacy_et.push(*b);
            fake_legacy_et.push(0);
        }
        fake_legacy_et.extend_from_slice(&[0u8; 16]);
        let diag = diagnose_failed_ole_spreadsheet("et", "旧版表格.et", &fake_legacy_et, "not a xls");
        let err_msg = format!("{}", diag.unwrap_err());
        assert!(
            err_msg.contains("金山旧版私有二进制 .et") && err_msg.contains("另存为 .xlsx"),
            "旧版私有 .et 诊断文案应清晰准确: {}",
            err_msg
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn import_studio_cleaning_pipeline_and_column_plans_work_end_to_end() -> Result<()> {
        let conn = duckdb::Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TEMP TABLE __stg_clean (
                \"部门\" VARCHAR,
                \"姓名\" VARCHAR,
                \"原始金额\" VARCHAR,
                \"日期\" VARCHAR,
                \"备注\" VARCHAR,
                \"杂音列\" VARCHAR
            );
            INSERT INTO __stg_clean VALUES
                ('\u{3000}研发部\u{3000}', '  张明  ', '¥12,345.50元', '2025/01/02', 'N/A', 'drop1'),
                ('\u{3000}研发部\u{3000}', '  张明  ', '¥12,345.50元', '2025/01/02', '暂无', 'drop2'),
                ('   ', '\u{3000}', '', '  ', '—', 'drop3'),
                ('财务部', '李清和', '$8,000', '2025.03.15', '正常发放', 'drop4');",
        )?;

        let cols = vec![
            SheetColumn { name: "部门".into(), data_type: "VARCHAR".into(), is_numeric: false, sensitivity: SensitivityLevel::Public },
            SheetColumn { name: "姓名".into(), data_type: "VARCHAR".into(), is_numeric: false, sensitivity: SensitivityLevel::Public },
            SheetColumn { name: "原始金额".into(), data_type: "VARCHAR".into(), is_numeric: false, sensitivity: SensitivityLevel::Public },
            SheetColumn { name: "日期".into(), data_type: "VARCHAR".into(), is_numeric: false, sensitivity: SensitivityLevel::Public },
            SheetColumn { name: "备注".into(), data_type: "VARCHAR".into(), is_numeric: false, sensitivity: SensitivityLevel::Public },
            SheetColumn { name: "杂音列".into(), data_type: "VARCHAR".into(), is_numeric: false, sensitivity: SensitivityLevel::Public },
        ];
        let mut plans = default_import_column_plans(&cols);
        plans[1].sensitivity_override = Some(SensitivityLevel::Secret);
        plans[2].target_name = "实发金额".into();
        plans[2].type_override = ImportColumnTypeOverride::Double;
        plans[3].type_override = ImportColumnTypeOverride::Date;
        plans[5].include = false;

        let clean = ImportCleanOptions {
            trim_whitespace: true,
            drop_empty_rows: true,
            normalize_null_literals: true,
            deduplicate_rows: true,
        };
        let (sql, sens_ov) = build_staged_import_select_sql("__stg_clean", &cols, &plans, clean, None)?;
        assert_eq!(sens_ov, vec![("姓名".to_string(), SensitivityLevel::Secret)]);

        conn.execute_batch(&format!("CREATE TABLE clean_out AS {};", sql))?;
        let row_cnt: i64 = conn.query_row("SELECT COUNT(*) FROM clean_out", [], |r| r.get(0))?;
        // 4 行中：1 行全空被剔除，1 行与第 1 行在清洗后完全相同被 DISTINCT 去重 → 精准剩 2 行
        assert_eq!(row_cnt, 2, "清洗后应精准剩余 2 行，sql={sql}");

        let (dept, name, amt, dt, note): (String, String, f64, String, Option<String>) = conn.query_row(
            "SELECT \"部门\", \"姓名\", \"实发金额\", CAST(\"日期\" AS VARCHAR), \"备注\" FROM clean_out WHERE \"部门\" = '研发部'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
        assert_eq!(dept, "研发部");
        assert_eq!(name, "张明");
        assert!((amt - 12345.5).abs() < 1e-6);
        assert_eq!(dt, "2025-01-02");
        assert!(note.is_none(), "N/A 与 暂无 应被规范化为真 SQL NULL");
        Ok(())
    }
}
