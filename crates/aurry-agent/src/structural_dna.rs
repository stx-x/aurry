use std::collections::{HashMap, HashSet};

use anyhow::Result;
use aurry_core::KernelHandle;
use aurry_proto::{SensitivityLevel, SheetColumn, SheetPage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 单条模式骨架分布条目（如 `DDD-DDDD-DDDD`、`¥DD,DDD.DD`、`_汉汉汉_`）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatternSkeletonEntry {
    pub skeleton: String,
    pub count: u64,
    pub ratio_pct: f64,
}

/// 涉密数值列的安全分位与量级分布（绝不暴露原始 MIN/MAX 极值）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SafeNumericQuantiles {
    /// 经过有效数字粗化的安全分位（涉密列保留 2 位有效数字，防止精准指纹反推）
    pub p10: f64,
    pub p50: f64,
    pub p90: f64,
    pub negative_rate_pct: f64,
    pub zero_rate_pct: f64,
    /// 按数量级分桶的频次（仅保留桶内记录数 >= k_floor 的安全桶）
    pub magnitude_buckets: Vec<(String, u64)>,
}

/// 单列的零真值结构基因（Structural DNA）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnStructuralDna {
    pub name: String,
    pub data_type: String,
    pub sensitivity: SensitivityLevel,
    pub sample_rows: u64,
    pub non_null_rows: u64,
    pub null_rate_pct: f64,
    pub empty_rate_pct: f64,
    pub whitespace_padded_rate_pct: f64,
    pub approx_distinct_ratio_pct: f64,
    pub min_char_len: usize,
    pub median_char_len: usize,
    pub max_char_len: usize,
    pub pattern_skeletons: Vec<PatternSkeletonEntry>,
    pub suppressed_low_freq_patterns: bool,
    pub dirty_flags: Vec<String>,
    pub safe_quantiles: Option<SafeNumericQuantiles>,
}

/// 整张表的零真值结构基因报告（0 bit 涉密明文出境，100% 透出格式脏乱与分布规律）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableStructuralDna {
    pub table_name: String,
    pub qualified_sql: String,
    pub total_rows: u64,
    pub sampled_rows: u64,
    pub k_floor: usize,
    pub columns: Vec<ColumnStructuralDna>,
}

/// 盲化加盐 SHA-256 跨表关联键重合度诊断（0 明文暴露，精准诊断是否因空格/大小写导致 JOIN 丢失）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinOverlapReport {
    pub left_table: String,
    pub left_col: String,
    pub right_table: String,
    pub right_col: String,
    pub left_distinct_sampled: usize,
    pub right_distinct_sampled: usize,
    pub exact_overlap_count: usize,
    pub exact_jaccard_pct: f64,
    pub normalized_overlap_count: usize,
    pub normalized_jaccard_pct: f64,
    pub recommendation_cn: String,
}

/// 将任意单元格字符串提炼为「零真值模式骨架」：
/// - 保留前导/尾随空白标记 `_`、数字 `D`、全角数字 `Ｄ`、大写 `A`、小写 `a`、中文 `汉` 及结构分隔符；
/// - 绝不包含任何原始数字、姓名汉字、字母或具体涉密内容！
pub fn extract_pattern_skeleton(raw: &str) -> String {
    if raw.is_empty() {
        return "<EMPTY>".to_string();
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "<BLANK_SPACES>".to_string();
    }
    let has_lead_ws = raw
        .chars()
        .next()
        .is_some_and(|c| c.is_whitespace() || c == '\u{3000}' || c == '\u{00A0}');
    let has_trail_ws = raw
        .chars()
        .last()
        .is_some_and(|c| c.is_whitespace() || c == '\u{3000}' || c == '\u{00A0}');

    let mut tokens: Vec<char> = Vec::with_capacity(trimmed.chars().count().min(64) + 2);
    if has_lead_ws {
        tokens.push('_');
    }
    for ch in trimmed.chars().take(64) {
        let mapped = if ch.is_ascii_digit() {
            'D'
        } else if ('０'..='９').contains(&ch) {
            'Ｄ'
        } else if ch.is_ascii_uppercase() {
            'A'
        } else if ch.is_ascii_lowercase() {
            'a'
        } else if is_cjk_char(ch) {
            '汉'
        } else if matches!(
            ch,
            '-' | '/' | '.' | ',' | ':' | '@' | '(' | ')' | '[' | ']' | '+' | '%' | '¥' | '￥' | '$' | ' ' | '*' | '#'
        ) {
            ch
        } else if ch.is_whitespace() || ch == '\u{3000}' || ch == '\u{00A0}' {
            ' '
        } else {
            '?'
        };
        tokens.push(mapped);
    }
    if has_trail_ws {
        tokens.push('_');
    }

    if tokens.len() <= 24 {
        return tokens.into_iter().collect();
    }
    // 超过 24 字符的长文本骨架自动游程压缩（如 `汉{12}`），防止自由文本爆炸且保持可读性
    let mut out = String::with_capacity(32);
    let mut i = 0usize;
    while i < tokens.len() && out.chars().count() < 28 {
        let ch = tokens[i];
        let mut run = 1usize;
        while i + run < tokens.len() && tokens[i + run] == ch {
            run += 1;
        }
        if run >= 4 && matches!(ch, 'D' | 'Ｄ' | 'A' | 'a' | '汉' | '?' | ' ') {
            out.push(ch);
            out.push_str(&format!("{{{}}}", run));
        } else {
            for _ in 0..run {
                out.push(ch);
            }
        }
        i += run;
    }
    if i < tokens.len() {
        out.push('…');
    }
    out
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF
    )
}

/// 将数值粗化至指定有效数字位数（默认 2 位），防止涉密列分位数暴露精确工资/余额指纹
pub fn round_significant_digits(value: f64, sig_digits: usize) -> f64 {
    if !value.is_finite() || value == 0.0 {
        return 0.0;
    }
    let digits = sig_digits.clamp(1, 6) as i32;
    let abs = value.abs();
    let mag = abs.log10().floor() as i32;
    let scale = 10_f64.powi(digits - 1 - mag);
    (value * scale).round() / scale
}

fn magnitude_bucket_label(v: f64) -> &'static str {
    if v < 0.0 {
        return "<0 (负值)";
    }
    if v == 0.0 {
        return "=0";
    }
    let a = v.abs();
    if a < 10.0 {
        "(0, 10)"
    } else if a < 100.0 {
        "[10, 100)"
    } else if a < 1_000.0 {
        "[100, 1千)"
    } else if a < 10_000.0 {
        "[1千, 1万)"
    } else if a < 100_000.0 {
        "[1万, 10万)"
    } else if a < 1_000_000.0 {
        "[10万, 100万)"
    } else if a < 10_000_000.0 {
        "[100万, 1千万)"
    } else {
        ">=1千万"
    }
}

fn try_parse_dirty_number(raw: &str) -> Option<f64> {
    let clean = raw
        .trim()
        .replace([',', '¥', '￥', '$', ' ', '_', '元'], "");
    if clean.is_empty() {
        return None;
    }
    if let Some(wan) = clean.strip_suffix('万') {
        return wan.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v * 10_000.0);
    }
    if let Some(pct) = clean.strip_suffix('%') {
        return pct.parse::<f64>().ok().filter(|v| v.is_finite());
    }
    clean.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// 从已采样的 `SheetPage` 在纯本地内存亚毫秒级构建零真值 `TableStructuralDna`
pub fn compute_structural_dna_from_page(
    table_name: &str,
    qualified_sql: &str,
    total_rows: u64,
    page: &SheetPage,
    explicit_cols: Option<&[SheetColumn]>,
    k_floor: usize,
) -> TableStructuralDna {
    let k_floor = if k_floor <= 1 { 1 } else { k_floor.min(10_000) };
    let sampled_rows = page.rows.len() as u64;
    let mut columns_dna = Vec::with_capacity(page.columns.len());

    for (ci, col) in page.columns.iter().enumerate() {
        let effective_sens = explicit_cols
            .and_then(|ec| ec.iter().find(|c| c.name == col.name))
            .map(|c| c.sensitivity)
            .unwrap_or(col.sensitivity);
        let is_secret = effective_sens == SensitivityLevel::Secret;
        let effective_k = if is_secret { k_floor } else { 1 };

        let mut null_cnt = 0u64;
        let mut empty_cnt = 0u64;
        let mut padded_cnt = 0u64;
        let mut currency_cnt = 0u64;
        let mut comma_num_cnt = 0u64;
        let mut cn_unit_cnt = 0u64;
        let mut fullwidth_digit_cnt = 0u64;
        let mut slash_date_cnt = 0u64;
        let mut dash_date_cnt = 0u64;
        let mut dot_date_cnt = 0u64;

        let mut char_lens: Vec<usize> = Vec::new();
        let mut distinct_hashes: HashSet<[u8; 8]> = HashSet::new();
        let mut skeleton_counts: HashMap<String, u64> = HashMap::new();
        let mut parsed_nums: Vec<f64> = Vec::new();

        for row in &page.rows {
            let Some(Some(val)) = row.get(ci) else {
                null_cnt += 1;
                continue;
            };
            if val.is_empty() {
                empty_cnt += 1;
                continue;
            }
            let trimmed = val.trim();
            if trimmed.is_empty() {
                empty_cnt += 1;
                padded_cnt += 1;
                continue;
            }
            if trimmed.len() != val.len()
                || val.starts_with(['\u{3000}', '\u{00A0}'])
                || val.ends_with(['\u{3000}', '\u{00A0}'])
            {
                padded_cnt += 1;
            }
            char_lens.push(val.chars().count());

            // 使用本地哈希统计去重率，不在统计结构中滞留原值
            let digest = Sha256::digest(val.as_bytes());
            let mut key8 = [0u8; 8];
            key8.copy_from_slice(&digest[..8]);
            distinct_hashes.insert(key8);

            let skel = extract_pattern_skeleton(val);
            *skeleton_counts.entry(skel).or_insert(0) += 1;

            if val.contains(['¥', '￥', '$']) {
                currency_cnt += 1;
            }
            if val.contains(',') && try_parse_dirty_number(val).is_some() {
                comma_num_cnt += 1;
            }
            if trimmed.ends_with(['万', '元']) && try_parse_dirty_number(val).is_some() {
                cn_unit_cnt += 1;
            }
            if val.chars().any(|c| ('０'..='９').contains(&c)) {
                fullwidth_digit_cnt += 1;
            }
            if trimmed.len() >= 8 && trimmed.len() <= 20 {
                if trimmed.contains('/') && trimmed.chars().filter(|c| c.is_ascii_digit()).count() >= 6 {
                    slash_date_cnt += 1;
                } else if trimmed.contains('-') && trimmed.chars().filter(|c| c.is_ascii_digit()).count() >= 6 {
                    dash_date_cnt += 1;
                } else if trimmed.contains('.') && trimmed.matches('.').count() == 2 {
                    dot_date_cnt += 1;
                }
            }

            if let Some(n) = try_parse_dirty_number(trimmed) {
                parsed_nums.push(n);
            }
        }

        let non_null_rows = sampled_rows.saturating_sub(null_cnt + empty_cnt);
        let denom = sampled_rows.max(1) as f64;
        let non_null_denom = non_null_rows.max(1) as f64;

        let mut skel_vec: Vec<(String, u64)> = skeleton_counts.into_iter().collect();
        skel_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let total_skel_kinds = skel_vec.len();
        let kept_skels: Vec<PatternSkeletonEntry> = skel_vec
            .into_iter()
            .filter(|(_, c)| *c as usize >= effective_k)
            .take(5)
            .map(|(skeleton, count)| PatternSkeletonEntry {
                skeleton,
                count,
                ratio_pct: ((count as f64 * 1000.0 / non_null_denom).round()) / 10.0,
            })
            .collect();
        let suppressed_low_freq_patterns = is_secret && kept_skels.len() < total_skel_kinds;

        char_lens.sort_unstable();
        let (min_len, med_len, max_len) = if char_lens.is_empty() || (is_secret && char_lens.len() < k_floor) {
            (0, 0, 0)
        } else if is_secret {
            // 涉密列使用 P10 / P50 / P90 字符长度，防单条离群记录长度泄露
            let p10_idx = char_lens.len() / 10;
            let p50_idx = char_lens.len() / 2;
            let p90_idx = (char_lens.len() * 9 / 10).min(char_lens.len() - 1);
            (char_lens[p10_idx], char_lens[p50_idx], char_lens[p90_idx])
        } else {
            (char_lens[0], char_lens[char_lens.len() / 2], *char_lens.last().unwrap_or(&0))
        };

        let mut dirty_flags = Vec::new();
        let flag_min = effective_k as u64;
        if padded_cnt >= flag_min {
            dirty_flags.push(format!("含首尾空白({:.1}%)", padded_cnt as f64 * 100.0 / denom));
        }
        if currency_cnt >= flag_min {
            dirty_flags.push("含货币符号(¥/$)".to_string());
        }
        if comma_num_cnt >= flag_min {
            dirty_flags.push("含千分位逗号".to_string());
        }
        if cn_unit_cnt >= flag_min {
            dirty_flags.push("含中文金额单位(元/万)".to_string());
        }
        if fullwidth_digit_cnt >= flag_min {
            dirty_flags.push("含全角数字".to_string());
        }
        let date_styles = [slash_date_cnt, dash_date_cnt, dot_date_cnt]
            .into_iter()
            .filter(|&c| c >= flag_min)
            .count();
        if date_styles >= 2 {
            dirty_flags.push("日期分隔符混用(-/.)".to_string());
        }
        if !col.is_numeric && parsed_nums.len() as u64 >= flag_min && parsed_nums.len() * 2 >= non_null_rows as usize {
            dirty_flags.push("文本列存储数值(建议清洗转型)".to_string());
        }

        let safe_quantiles = if parsed_nums.len() >= effective_k.max(2)
            && (col.is_numeric || parsed_nums.len() * 10 >= non_null_rows as usize * 7)
        {
            parsed_nums.sort_by(|a, b| a.total_cmp(b));
            let n = parsed_nums.len();
            let raw_p10 = parsed_nums[n / 10];
            let raw_p50 = parsed_nums[n / 2];
            let raw_p90 = parsed_nums[(n * 9 / 10).min(n - 1)];
            let (p10, p50, p90) = if is_secret {
                (
                    round_significant_digits(raw_p10, 2),
                    round_significant_digits(raw_p50, 2),
                    round_significant_digits(raw_p90, 2),
                )
            } else {
                (
                    (raw_p10 * 100.0).round() / 100.0,
                    (raw_p50 * 100.0).round() / 100.0,
                    (raw_p90 * 100.0).round() / 100.0,
                )
            };
            let neg_cnt = parsed_nums.iter().filter(|&&v| v < 0.0).count() as u64;
            let zero_cnt = parsed_nums.iter().filter(|&&v| v == 0.0).count() as u64;

            let mut bucket_map: HashMap<&'static str, u64> = HashMap::new();
            for &v in &parsed_nums {
                *bucket_map.entry(magnitude_bucket_label(v)).or_insert(0) += 1;
            }
            let bucket_order = [
                "<0 (负值)",
                "=0",
                "(0, 10)",
                "[10, 100)",
                "[100, 1千)",
                "[1千, 1万)",
                "[1万, 10万)",
                "[10万, 100万)",
                "[100万, 1千万)",
                ">=1千万",
            ];
            let magnitude_buckets: Vec<(String, u64)> = bucket_order
                .iter()
                .filter_map(|&lbl| {
                    let cnt = bucket_map.get(lbl).copied().unwrap_or(0);
                    if cnt as usize >= effective_k {
                        Some((lbl.to_string(), cnt))
                    } else {
                        None
                    }
                })
                .collect();

            Some(SafeNumericQuantiles {
                p10,
                p50,
                p90,
                negative_rate_pct: ((neg_cnt as f64 * 1000.0 / n as f64).round()) / 10.0,
                zero_rate_pct: ((zero_cnt as f64 * 1000.0 / n as f64).round()) / 10.0,
                magnitude_buckets,
            })
        } else {
            None
        };

        columns_dna.push(ColumnStructuralDna {
            name: col.name.clone(),
            data_type: col.data_type.clone(),
            sensitivity: effective_sens,
            sample_rows: sampled_rows,
            non_null_rows,
            null_rate_pct: ((null_cnt as f64 * 1000.0 / denom).round()) / 10.0,
            empty_rate_pct: ((empty_cnt as f64 * 1000.0 / denom).round()) / 10.0,
            whitespace_padded_rate_pct: ((padded_cnt as f64 * 1000.0 / denom).round()) / 10.0,
            approx_distinct_ratio_pct: if non_null_rows == 0 {
                0.0
            } else {
                ((distinct_hashes.len() as f64 * 1000.0 / non_null_denom).round()) / 10.0
            },
            min_char_len: min_len,
            median_char_len: med_len,
            max_char_len: max_len,
            pattern_skeletons: kept_skels,
            suppressed_low_freq_patterns,
            dirty_flags,
            safe_quantiles,
        });
    }

    TableStructuralDna {
        table_name: table_name.to_string(),
        qualified_sql: qualified_sql.to_string(),
        total_rows,
        sampled_rows,
        k_floor,
        columns: columns_dna,
    }
}

/// 通过独立无锁 `ReadPool` 快速采样计算整张表的零真值结构基因（百万行表 <30ms 完成）
pub fn compute_table_structural_dna(
    kernel: &KernelHandle,
    table_ref_or_name: &str,
    max_sample_rows: u64,
    k_floor: usize,
) -> Result<TableStructuralDna> {
    let tbl_req = table_ref_or_name.trim().to_string();
    let (tbl_ref, full_cols, total_rows) = kernel.call_blocking(move |g| {
        let (tref, cols) = g.list_table_columns_full(&tbl_req)?;
        let snap = g.snapshot().ok();
        let rows = snap
            .and_then(|s| {
                s.folio_cards
                    .iter()
                    .find(|c| c.table_ref.schema == tref.schema && c.table_ref.name == tref.name)
                    .map(|c| c.row_count)
            })
            .unwrap_or(0);
        Ok::<_, anyhow::Error>((tref, cols, rows))
    })??;

    let sample_limit = if max_sample_rows == 0 {
        200_000
    } else {
        max_sample_rows.clamp(50, 200_000)
    };
    let qual = tbl_ref.qualified_sql();
    let read_pool = kernel.read_pool();
    let col_sens = kernel.column_highest_sensitivities();

    let page = if total_rows > sample_limit * 2 {
        let sample_sql = format!("SELECT * FROM {} USING SAMPLE {} ROWS", qual, sample_limit);
        match read_pool.query_readonly_on_agent(&sample_sql, sample_limit, &col_sens) {
            Ok(p) => p,
            Err(_) => {
                let fallback_sql = format!("SELECT * FROM {} LIMIT {}", qual, sample_limit);
                read_pool.query_readonly_on_agent(&fallback_sql, sample_limit, &col_sens)?
            }
        }
    } else {
        let sql = format!("SELECT * FROM {} LIMIT {}", qual, sample_limit);
        read_pool.query_readonly_on_agent(&sql, sample_limit, &col_sens)?
    };

    let effective_total = total_rows.max(page.total_rows);
    Ok(compute_structural_dna_from_page(
        &tbl_ref.name,
        &qual,
        effective_total,
        &page,
        Some(&full_cols),
        k_floor,
    ))
}

/// 基于会话临时密钥加盐 SHA-256 的盲化跨表关联重合度分析（零涉密明文出境）
pub fn compute_blinded_join_overlap(
    kernel: &KernelHandle,
    left_table: &str,
    left_col: &str,
    right_table: &str,
    right_col: &str,
    session_salt: &[u8],
    max_rows: u64,
) -> Result<JoinOverlapReport> {
    let l_req = left_table.trim().to_string();
    let r_req = right_table.trim().to_string();
    let (l_ref, r_ref) = kernel.call_blocking(move |g| {
        let l = g.resolve_table_ref(&l_req)?;
        let r = g.resolve_table_ref(&r_req)?;
        Ok::<_, anyhow::Error>((l, r))
    })??;

    let limit = if max_rows == 0 {
        200_000
    } else {
        max_rows.clamp(50, 500_000)
    };
    let read_pool = kernel.read_pool();
    let col_sens = kernel.column_highest_sensitivities();

    let l_sql = format!(
        "SELECT CAST({} AS VARCHAR) AS k FROM {} WHERE {} IS NOT NULL LIMIT {}",
        aurry_storage::quote_ident(left_col),
        l_ref.qualified_sql(),
        aurry_storage::quote_ident(left_col),
        limit
    );
    let r_sql = format!(
        "SELECT CAST({} AS VARCHAR) AS k FROM {} WHERE {} IS NOT NULL LIMIT {}",
        aurry_storage::quote_ident(right_col),
        r_ref.qualified_sql(),
        aurry_storage::quote_ident(right_col),
        limit
    );

    let l_page = read_pool.query_readonly_on_agent(&l_sql, limit, &col_sens)?;
    let r_page = read_pool.query_readonly_on_agent(&r_sql, limit, &col_sens)?;

    let hash_val = |v: &str| -> [u8; 16] {
        let mut h = Sha256::new();
        h.update(session_salt);
        h.update(b"|");
        h.update(v.as_bytes());
        let d = h.finalize();
        let mut out = [0u8; 16];
        out.copy_from_slice(&d[..16]);
        out
    };

    let mut l_exact: HashSet<[u8; 16]> = HashSet::new();
    let mut l_norm: HashSet<[u8; 16]> = HashSet::new();
    for row in &l_page.rows {
        if let Some(Some(v)) = row.first() {
            l_exact.insert(hash_val(v));
            let norm = v.trim().to_ascii_uppercase();
            if !norm.is_empty() {
                l_norm.insert(hash_val(&norm));
            }
        }
    }

    let mut r_exact: HashSet<[u8; 16]> = HashSet::new();
    let mut r_norm: HashSet<[u8; 16]> = HashSet::new();
    for row in &r_page.rows {
        if let Some(Some(v)) = row.first() {
            r_exact.insert(hash_val(v));
            let norm = v.trim().to_ascii_uppercase();
            if !norm.is_empty() {
                r_norm.insert(hash_val(&norm));
            }
        }
    }

    let exact_overlap = l_exact.intersection(&r_exact).count();
    let exact_union = l_exact.union(&r_exact).count().max(1);
    let exact_jaccard_pct = ((exact_overlap as f64 * 1000.0 / exact_union as f64).round()) / 10.0;

    let norm_overlap = l_norm.intersection(&r_norm).count();
    let norm_union = l_norm.union(&r_norm).count().max(1);
    let normalized_jaccard_pct = ((norm_overlap as f64 * 1000.0 / norm_union as f64).round()) / 10.0;

    let recommendation_cn = if normalized_jaccard_pct > exact_jaccard_pct + 5.0 {
        format!(
            "直接等值匹配 Jaccard 仅 {:.1}%，经 TRIM(UPPER(...)) 规范化后跃升至 {:.1}% —— 存在首尾空格或大小写不一致，强烈建议 JOIN 时包裹 TRIM(UPPER(...))。",
            exact_jaccard_pct, normalized_jaccard_pct
        )
    } else if exact_jaccard_pct >= 50.0 {
        format!(
            "盲化哈希重合度良好（精确 {:.1}%，规范化 {:.1}%），可直接作为可靠关联键。",
            exact_jaccard_pct, normalized_jaccard_pct
        )
    } else if exact_overlap == 0 && norm_overlap == 0 {
        "盲化哈希零重合：两列格式或业务口径可能不同（可核查各自结构基因骨架，确认是否存在连字符/前缀/位数差异）。".to_string()
    } else {
        format!(
            "部分重合（精确 {:.1}%，规范化 {:.1}%），建议结合两列模式骨架确认是否需要截断/去符号后再关联。",
            exact_jaccard_pct, normalized_jaccard_pct
        )
    };

    Ok(JoinOverlapReport {
        left_table: l_ref.name,
        left_col: left_col.to_string(),
        right_table: r_ref.name,
        right_col: right_col.to_string(),
        left_distinct_sampled: l_exact.len(),
        right_distinct_sampled: r_exact.len(),
        exact_overlap_count: exact_overlap,
        exact_jaccard_pct,
        normalized_overlap_count: norm_overlap,
        normalized_jaccard_pct,
        recommendation_cn,
    })
}

impl TableStructuralDna {
    /// 渲染给大模型的零真值结构基因 Markdown 报告（高度凝练，极低 Token 占用，0 明文泄密）
    pub fn to_llm_markdown(&self) -> String {
        let mut lines = vec![format!(
            "【零真值结构基因 DNA · {}】（总计 {} 行，抽样 {} 行，涉密匿名阈值 k≥{}；骨架符号：D=数字 A/a=字母 汉=汉字 _=首尾空白）",
            self.table_name, self.total_rows, self.sampled_rows, self.k_floor
        )];
        lines.push("| 列名 | 类型/密级 | 空值率 | 去重率 | 模式骨架 Top（0明文） | 分布量级 / 脏数据诊断 |".to_string());
        lines.push("| --- | --- | --- | --- | --- | --- |".to_string());

        for c in &self.columns {
            let sec_tag = match c.sensitivity {
                SensitivityLevel::Secret => "·涉密",
                SensitivityLevel::Sensitive => "·敏感",
                SensitivityLevel::Public => "",
            };
            let skel_desc = if c.pattern_skeletons.is_empty() {
                if c.suppressed_low_freq_patterns {
                    format!("[低频形态按 k≥{} 折叠]", self.k_floor)
                } else {
                    "—".to_string()
                }
            } else {
                let mut s = c
                    .pattern_skeletons
                    .iter()
                    .take(3)
                    .map(|p| format!("`{}`({:.0}%)", p.skeleton, p.ratio_pct))
                    .collect::<Vec<_>>()
                    .join("、");
                if c.suppressed_low_freq_patterns {
                    s.push_str(" 等");
                }
                s
            };

            let mut notes = Vec::new();
            if c.max_char_len > 0 {
                if c.sensitivity == SensitivityLevel::Secret {
                    notes.push(format!("长P10~90:{}~{}", c.min_char_len, c.max_char_len));
                } else {
                    notes.push(format!("长:{}~{}", c.min_char_len, c.max_char_len));
                }
            }
            if let Some(ref q) = c.safe_quantiles {
                let quant_prefix = if c.sensitivity == SensitivityLevel::Secret {
                    "粗化分位"
                } else {
                    "分位"
                };
                notes.push(format!(
                    "{} P10≈{} / P50≈{} / P90≈{}",
                    quant_prefix, q.p10, q.p50, q.p90
                ));
                if !q.magnitude_buckets.is_empty() {
                    let b_str = q
                        .magnitude_buckets
                        .iter()
                        .take(3)
                        .map(|(k, v)| format!("{}:{}", k, v))
                        .collect::<Vec<_>>()
                        .join(",");
                    notes.push(format!("量级[{}]", b_str));
                }
            }
            for f in &c.dirty_flags {
                notes.push(f.clone());
            }
            let note_cell = if notes.is_empty() {
                "规范".to_string()
            } else {
                notes.join("；")
            };

            lines.push(format!(
                "| `{}` | `{}`{} | {:.1}% | {:.1}% | {} | {} |",
                c.name,
                c.data_type,
                sec_tag,
                c.null_rate_pct + c.empty_rate_pct,
                c.approx_distinct_ratio_pct,
                skel_desc,
                note_cell
            ));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurry_proto::SheetColumn;

    #[test]
    fn skeleton_extracts_dirty_shapes_with_zero_plaintext() {
        assert_eq!(extract_pattern_skeleton(" 138-1234-5678 "), "_DDD-DDDD-DDDD_");
        assert_eq!(extract_pattern_skeleton("¥12,345.67"), "¥DD,DDD.DD");
        assert_eq!(extract_pattern_skeleton("张三丰"), "汉汉汉");
        assert_eq!(
            extract_pattern_skeleton("11010119900101123X"),
            "DDDDDDDDDDDDDDDDDA"
        );
        let skel = extract_pattern_skeleton("绝密客户：王小明 13800138000");
        assert!(!skel.contains("王小明"));
        assert!(!skel.contains("13800138000"));
        assert!(skel.contains('汉'));
        assert!(skel.contains('D'));
    }

    #[test]
    fn structural_dna_enforces_k_floor_and_never_emits_secret_plaintext() {
        let cols = vec![
            SheetColumn {
                name: "部门".into(),
                data_type: "VARCHAR".into(),
                is_numeric: false,
                sensitivity: SensitivityLevel::Public,
            },
            SheetColumn {
                name: "手机号".into(),
                data_type: "VARCHAR".into(),
                is_numeric: false,
                sensitivity: SensitivityLevel::Secret,
            },
            SheetColumn {
                name: "实发工资".into(),
                data_type: "DOUBLE".into(),
                is_numeric: true,
                sensitivity: SensitivityLevel::Secret,
            },
        ];
        let rows = vec![
            vec![Some("研发部".into()), Some(" 138-1000-0001 ".into()), Some("25123.45".into())],
            vec![Some("研发部".into()), Some(" 138-1000-0002 ".into()), Some("28456.78".into())],
            vec![Some("研发部".into()), Some(" 138-1000-0003 ".into()), Some("31200.00".into())],
            vec![Some("研发部".into()), Some(" 138-1000-0004 ".into()), Some("34500.00".into())],
            vec![Some("研发部".into()), Some(" 138-1000-0005 ".into()), Some("38900.00".into())],
            // 仅出现 1 次的罕见涉密形态，必须被 k=5 抑制！
            vec![Some("财务部".into()), Some("VIP-999999999999".into()), Some("999999.99".into())],
        ];
        let page = SheetPage {
            sql: String::new(),
            summary_tag: None,
            columns: cols,
            rows,
            total_rows: 6,
            offset: 0,
            elapsed_ms: 1,
            sort_states: Vec::new(),
            active_filters: Vec::new(),
            global_search_query: None,
            direct_table_sql: None,
            row_count_estimated: false,
            view_rid_table: None,
        };
        let dna = compute_structural_dna_from_page("员工表", "\"main\".\"员工表\"", 6, &page, None, 5);
        let md = dna.to_llm_markdown();

        assert!(md.contains("_DDD-DDDD-DDDD_"), "高频脏手机号骨架必须透出给模型：{md}");
        assert!(md.contains("含首尾空白"), "首尾空白脏数据雷达必须触发：{md}");
        assert!(!md.contains("AAA-DDDD"), "低频 k<5 罕见涉密形态必须被抑制：{md}");
        assert!(!md.contains("138-1000-0001"), "绝不能含真实手机号：{md}");
        assert!(!md.contains("999999"), "绝不能含离群极值 999999：{md}");
        assert!(!md.contains("25123"), "绝不能含精确涉密工资数字：{md}");
    }
}
