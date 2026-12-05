use std::collections::HashSet;

use anyhow::Result;
use aurry_core::KernelHandle;

use crate::structural_dna::{
    ColumnStructuralDna, TableStructuralDna, compute_table_structural_dna,
};

/// 绝密零知识仿真影子分区名（DuckDB 内核自动从用户目录隐藏，供云端模型无接触真值调试脚本）
pub const SYNTH_SHADOW_SCHEMA: &str = "__aurry_synth";

/// 默认合成影子表行数（足够验证 GROUP BY / JOIN / 脏数据清洗，且毫秒级生成）
pub const DEFAULT_SYNTH_ROW_COUNT: usize = 200;

const FAKE_SURNAMES: &[&str] = &[
    "赵", "钱", "孙", "李", "周", "吴", "郑", "王", "冯", "陈", "褚", "卫", "蒋", "沈", "韩", "杨",
    "朱", "秦", "尤", "许", "何", "吕", "施", "张", "孔", "曹", "严", "华", "金", "魏", "陶", "姜",
];

const FAKE_GIVEN_CHARS: &[&str] = &[
    "启", "明", "思", "远", "嘉", "禾", "景", "澄", "文", "博", "安", "宁", "知", "行", "清", "和",
    "泽", "宇", "晨", "熙", "云", "舒", "望", "舒", "致", "新", "景", "行", "乐", "康", "维", "新",
];

const FAKE_ORG_PREFIXES: &[&str] = &[
    "星河", "远景", "明德", "启航", "清源", "云川", "嘉木", "知行", "宏图", "新辰",
];

const FAKE_ORG_SUFFIXES: &[&str] = &[
    "科技有限公司", "数据服务部", "综合业务处", "研发中心", "财务科", "运营一组",
];

/// 纯确定性 SplitMix64 伪随机数生成器（仅用于从结构骨架生成假数据，不触碰任何真实样本）
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % upper
    }
}

fn expand_skeleton_runs(skeleton: &str) -> Vec<char> {
    let chars: Vec<char> = skeleton.chars().collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '…' {
            break;
        }
        if i + 2 < chars.len()
            && chars[i + 1] == '{'
            && let Some(close_rel) = chars[i + 2..].iter().position(|&c| c == '}')
        {
            let num_str: String = chars[i + 2..i + 2 + close_rel].iter().collect();
            if let Ok(cnt) = num_str.parse::<usize>() {
                for _ in 0..cnt.min(32) {
                    out.push(ch);
                }
                i = i + 2 + close_rel + 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

/// 根据零真值模式骨架生成一条高度仿真的假数据（保留精确的空白/连字符/货币符号/字符类结构，0 bit 真实内容）
pub fn synthesize_value_from_skeleton(
    skeleton: &str,
    col_name: &str,
    row_idx: usize,
    seed: u64,
) -> String {
    if skeleton == "<EMPTY>" {
        return String::new();
    }
    if skeleton == "<BLANK_SPACES>" {
        return "   ".to_string();
    }
    let mut rng = SplitMix64::new(
        seed ^ ((row_idx as u64).wrapping_mul(0x517C_C1B7_2722_0A95))
            ^ (col_name.len() as u64).wrapping_mul(31),
    );
    let expanded = expand_skeleton_runs(skeleton);
    let len = expanded.len();
    let mut out = String::with_capacity(len * 3);
    let mut cjk_seen = 0usize;

    for (idx, &tok) in expanded.iter().enumerate() {
        match tok {
            '_' if idx == 0 || idx + 1 == len => out.push(' '),
            'D' => {
                // 首数字避免 0（除非单字符）
                let d = if idx == 0 && len > 1 {
                    1 + rng.range(9)
                } else {
                    rng.range(10)
                };
                out.push((b'0' + d as u8) as char);
            }
            'Ｄ' => {
                let d = rng.range(10) as u32;
                if let Some(ch) = char::from_u32('０' as u32 + d) {
                    out.push(ch);
                }
            }
            'A' => {
                let c = (b'A' + rng.range(26) as u8) as char;
                out.push(c);
            }
            'a' => {
                let c = (b'a' + rng.range(26) as u8) as char;
                out.push(c);
            }
            '汉' => {
                let ch = if cjk_seen == 0 {
                    FAKE_SURNAMES[rng.range(FAKE_SURNAMES.len())]
                } else {
                    FAKE_GIVEN_CHARS[rng.range(FAKE_GIVEN_CHARS.len())]
                };
                out.push_str(ch);
                cjk_seen += 1;
            }
            '?' => out.push('*'),
            literal => out.push(literal),
        }
    }
    out
}

fn is_integer_duck_type(dt: &str) -> bool {
    let u = dt.to_ascii_uppercase();
    u.contains("INT") || u.contains("BIGINT") || u.contains("SMALLINT") || u.contains("TINYINT")
}

fn is_float_duck_type(dt: &str) -> bool {
    let u = dt.to_ascii_uppercase();
    u.contains("DOUBLE") || u.contains("FLOAT") || u.contains("DECIMAL") || u.contains("NUMERIC")
}

fn is_date_duck_type(dt: &str) -> bool {
    let u = dt.to_ascii_uppercase();
    u == "DATE" || u.starts_with("TIMESTAMP") || u.starts_with("DATETIME")
}

fn is_bool_duck_type(dt: &str) -> bool {
    dt.to_ascii_uppercase().contains("BOOL")
}

fn synthesize_column_cell(
    col: &ColumnStructuralDna,
    row_idx: usize,
    row_count: usize,
    col_seed: u64,
) -> Option<String> {
    let mut rng = SplitMix64::new(col_seed ^ (row_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));

    // 按真实空值率合成 NULL
    if col.null_rate_pct > 0.0 && rng.next_f64() * 100.0 < col.null_rate_pct {
        return None;
    }

    // 低基数列（如部门/分类/关联键）构造有限仿真池，保证 GROUP BY 与 JOIN 行为高度拟真
    let effective_slot = if col.approx_distinct_ratio_pct > 0.0 && col.approx_distinct_ratio_pct < 65.0
    {
        let pool = ((row_count as f64) * col.approx_distinct_ratio_pct / 100.0)
            .round()
            .clamp(3.0, (row_count.max(4) / 2) as f64) as usize;
        rng.range(pool)
    } else {
        row_idx
    };

    if is_bool_duck_type(&col.data_type) {
        return Some(if effective_slot.is_multiple_of(2) {
            "true".to_string()
        } else {
            "false".to_string()
        });
    }

    if is_date_duck_type(&col.data_type) {
        let day_offset = (effective_slot * 7 + rng.range(180)) % 360;
        let month = (day_offset / 30) + 1;
        let day = (day_offset % 28) + 1;
        let year = 2024 + (day_offset % 2);
        return if col.data_type.to_ascii_uppercase().contains("TIME") {
            Some(format!("{:04}-{:02}-{:02} 09:30:00", year, month, day))
        } else {
            Some(format!("{:04}-{:02}-{:02}", year, month, day))
        };
    }

    if is_integer_duck_type(&col.data_type) || is_float_duck_type(&col.data_type) {
        let mut nrng = SplitMix64::new(col_seed ^ (effective_slot as u64).wrapping_mul(1315423911));
        let u = nrng.next_f64();
        let val = if let Some(ref q) = col.safe_quantiles {
            if u < 0.5 {
                q.p10 + (u * 2.0) * (q.p50 - q.p10)
            } else {
                q.p50 + ((u - 0.5) * 2.0) * (q.p90 - q.p50).max(1.0)
            }
        } else {
            100.0 + u * 9900.0
        };
        return if is_integer_duck_type(&col.data_type) {
            Some(format!("{}", val.round() as i64))
        } else {
            Some(format!("{:.2}", val))
        };
    }

    // VARCHAR / 脏格式字符串：优先严格按模式骨架占比生成同形仿真假值
    if !col.pattern_skeletons.is_empty() {
        let total_weight: f64 = col
            .pattern_skeletons
            .iter()
            .map(|p| p.ratio_pct.max(1.0))
            .sum();
        let mut pick = rng.next_f64() * total_weight;
        let mut chosen_skel = col.pattern_skeletons[0].skeleton.as_str();
        for p in &col.pattern_skeletons {
            let w = p.ratio_pct.max(1.0);
            if pick <= w {
                chosen_skel = p.skeleton.as_str();
                break;
            }
            pick -= w;
        }
        return Some(synthesize_value_from_skeleton(
            chosen_skel,
            &col.name,
            effective_slot,
            col_seed,
        ));
    }

    // 兜底（当罕见形态全部被 k-匿名折叠时）：按列语义生成安全仿真占位
    let mut frng = SplitMix64::new(col_seed ^ (effective_slot as u64).wrapping_mul(2654435761));
    let cname = col.name.as_str();
    let fallback = if cname.contains("姓名") || cname.contains("人") || cname.to_ascii_lowercase().contains("name") {
        format!(
            "{}{}{}",
            FAKE_SURNAMES[frng.range(FAKE_SURNAMES.len())],
            FAKE_GIVEN_CHARS[frng.range(FAKE_GIVEN_CHARS.len())],
            FAKE_GIVEN_CHARS[frng.range(FAKE_GIVEN_CHARS.len())]
        )
    } else if cname.contains("部门") || cname.contains("单位") || cname.contains("公司") || cname.contains("机构") {
        format!(
            "{}{}",
            FAKE_ORG_PREFIXES[frng.range(FAKE_ORG_PREFIXES.len())],
            FAKE_ORG_SUFFIXES[frng.range(FAKE_ORG_SUFFIXES.len())]
        )
    } else if cname.contains("邮箱") || cname.to_ascii_lowercase().contains("mail") {
        format!("synth_user_{:03}@example.invalid", effective_slot + 1)
    } else {
        format!("SYNTH_{:04}", effective_slot + 1)
    };
    Some(fallback)
}

pub type SynthesizedTableData = (Vec<(String, String)>, Vec<Vec<Option<String>>>);

/// 纯粹从零真值 `TableStructuralDna` 合成一张高保真仿真假表（0 字节读取原始明文）
pub fn synthesize_rows_from_dna(
    dna: &TableStructuralDna,
    row_count: usize,
    seed: u64,
) -> SynthesizedTableData {
    let rows_n = row_count.clamp(10, 2_000);
    let col_specs: Vec<(String, String)> = dna
        .columns
        .iter()
        .map(|c| (c.name.clone(), c.data_type.clone()))
        .collect();
    let mut rows = Vec::with_capacity(rows_n);
    for r in 0..rows_n {
        let mut row = Vec::with_capacity(dna.columns.len());
        for (ci, col) in dna.columns.iter().enumerate() {
            let col_seed = seed.wrapping_add((ci as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            row.push(synthesize_column_cell(col, r, rows_n, col_seed));
        }
        rows.push(row);
    }
    (col_specs, rows)
}

/// 为当前库中的真实表在隐藏分区 `__aurry_synth` 中懒加载生成 200 行零真值合成仿真影子表，
/// 返回所有已就绪合成表的小写表名集合供 `rewrite_sql_tables_to_schema` 路由。
pub fn ensure_synthetic_shadow_tables(
    kernel: &KernelHandle,
    k_floor: usize,
    row_count: usize,
) -> Result<HashSet<String>> {
    let snap = kernel.latest_snapshot();
    let candidate_tables: Vec<(String, String)> = snap
        .folio_cards
        .iter()
        .filter(|c| {
            c.table_ref.schema != SYNTH_SHADOW_SCHEMA
                && c.table_ref.schema != crate::js_bridge::SHADOW_STAGE_SCHEMA
                && c.row_count > 0
        })
        .take(24)
        .map(|c| {
            (
                format!("{}.{}", c.table_ref.schema, c.table_ref.name),
                c.table_ref.name.clone(),
            )
        })
        .collect();

    let mut ready_names = HashSet::new();
    let seed = {
        let u = uuid::Uuid::new_v4().as_u128();
        ((u >> 64) as u64) ^ (u as u64)
    };

    for (qualified_key, plain_name) in candidate_tables {
        // 先检查是否已存在该影子表，避免每步重复重建
        let check_sql = format!(
            "SELECT 1 FROM \"{}\".{} LIMIT 1",
            SYNTH_SHADOW_SCHEMA,
            aurry_storage::quote_ident(&plain_name)
        );
        let already_exists = kernel
            .read_pool()
            .query_readonly_on_agent(&check_sql, 1, &std::collections::HashMap::new())
            .is_ok();
        if already_exists {
            ready_names.insert(plain_name.to_ascii_lowercase());
            continue;
        }

        let dna = match compute_table_structural_dna(kernel, &qualified_key, 2_000, k_floor) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let (col_specs, synth_rows) = synthesize_rows_from_dna(&dna, row_count, seed);
        let exact_name_owned = plain_name.clone();
        let mat_res = kernel.call_blocking(move |g| {
            g.materialize_hidden_synth_table(
                SYNTH_SHADOW_SCHEMA,
                &exact_name_owned,
                &col_specs,
                &synth_rows,
            )
        });
        if mat_res.and_then(|r| r).is_ok() {
            ready_names.insert(plain_name.to_ascii_lowercase());
        }
    }

    Ok(ready_names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structural_dna::{PatternSkeletonEntry, SafeNumericQuantiles};
    use aurry_proto::SensitivityLevel;

    #[test]
    fn synthesizer_preserves_dirty_skeletons_with_zero_real_values() {
        let dna = TableStructuralDna {
            table_name: "员工薪酬表".into(),
            qualified_sql: "\"main\".\"员工薪酬表\"".into(),
            total_rows: 1000,
            sampled_rows: 1000,
            k_floor: 5,
            columns: vec![
                ColumnStructuralDna {
                    name: "姓名".into(),
                    data_type: "VARCHAR".into(),
                    sensitivity: SensitivityLevel::Secret,
                    sample_rows: 1000,
                    non_null_rows: 1000,
                    null_rate_pct: 0.0,
                    empty_rate_pct: 0.0,
                    whitespace_padded_rate_pct: 0.0,
                    approx_distinct_ratio_pct: 99.0,
                    min_char_len: 2,
                    median_char_len: 3,
                    max_char_len: 3,
                    pattern_skeletons: vec![PatternSkeletonEntry {
                        skeleton: "汉汉汉".into(),
                        count: 900,
                        ratio_pct: 90.0,
                    }],
                    suppressed_low_freq_patterns: false,
                    dirty_flags: Vec::new(),
                    safe_quantiles: None,
                },
                ColumnStructuralDna {
                    name: "手机号".into(),
                    data_type: "VARCHAR".into(),
                    sensitivity: SensitivityLevel::Secret,
                    sample_rows: 1000,
                    non_null_rows: 1000,
                    null_rate_pct: 0.0,
                    empty_rate_pct: 0.0,
                    whitespace_padded_rate_pct: 100.0,
                    approx_distinct_ratio_pct: 100.0,
                    min_char_len: 15,
                    median_char_len: 15,
                    max_char_len: 15,
                    pattern_skeletons: vec![PatternSkeletonEntry {
                        skeleton: "_DDD-DDDD-DDDD_".into(),
                        count: 1000,
                        ratio_pct: 100.0,
                    }],
                    suppressed_low_freq_patterns: false,
                    dirty_flags: vec!["含首尾空白(100.0%)".into()],
                    safe_quantiles: None,
                },
                ColumnStructuralDna {
                    name: "实发工资".into(),
                    data_type: "DOUBLE".into(),
                    sensitivity: SensitivityLevel::Secret,
                    sample_rows: 1000,
                    non_null_rows: 1000,
                    null_rate_pct: 0.0,
                    empty_rate_pct: 0.0,
                    whitespace_padded_rate_pct: 0.0,
                    approx_distinct_ratio_pct: 85.0,
                    min_char_len: 5,
                    median_char_len: 7,
                    max_char_len: 8,
                    pattern_skeletons: Vec::new(),
                    suppressed_low_freq_patterns: true,
                    dirty_flags: Vec::new(),
                    safe_quantiles: Some(SafeNumericQuantiles {
                        p10: 12000.0,
                        p50: 25000.0,
                        p90: 48000.0,
                        negative_rate_pct: 0.0,
                        zero_rate_pct: 0.0,
                        magnitude_buckets: vec![("[1万, 10万)".into(), 1000)],
                    }),
                },
            ],
        };

        let (specs, rows) = synthesize_rows_from_dna(&dna, 200, 42);
        assert_eq!(specs.len(), 3);
        assert_eq!(rows.len(), 200);
        // 每一条合成手机号必须完美复现 `_DDD-DDDD-DDDD_` 脏格式骨架
        for r in &rows {
            let phone = r[1].as_deref().unwrap();
            assert!(phone.starts_with(' ') && phone.ends_with(' '), "应保留首尾空格: `{phone}`");
            assert_eq!(
                crate::structural_dna::extract_pattern_skeleton(phone),
                "_DDD-DDDD-DDDD_"
            );
            let salary: f64 = r[2].as_deref().unwrap().parse().unwrap();
            assert!((12000.0..=48000.0).contains(&salary), "合成工资应在 P10..P90 区间: {salary}");
        }
    }
}
