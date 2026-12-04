//! SheetQuery IR：表格视图唯一查询编译器。
//!
//! 所有表格路径（排序、列筛选、全表筛选、流式筛选）都经由 [`compile_sheet_query`] 生成 SQL，
//! 从结构上保证以下口径在各路径之间完全一致：
//! - 列筛选与全表筛选谓词；
//! - 排序规则（含中文拼音序映射表）；
//! - 物理表有序 rowid 索引的构建方式。

use anyhow::{Result, bail};
use aurry_proto::{ActiveColumnFilter, SortState};
use duckdb::Connection;

use crate::cn_format::{compare_zh_pinyin, has_cjk};
use crate::duck_filters::{build_global_filter_predicate, compile_column_filter_predicate};
use crate::duck_format::{
    is_select_like_sql, is_text_duck_type, quote_ident, split_sql_statements,
    strip_leading_sql_comments,
};

/// 拼音排序映射表最多收录的去重值个数（超出部分按 NULLS LAST 排在末尾）
const PINYIN_DISTINCT_LIMIT: usize = 50_000;

/// 表格查询意图（与执行方式无关的纯描述）
#[derive(Debug, Clone, Copy)]
pub struct SheetQuerySpec<'a> {
    /// 视图的原始基表 SQL（未叠加筛选与排序）
    pub base_sql: &'a str,
    /// 当基表是物理表（或已物化的加速表）时，其带引号的限定名
    pub physical_table_sql: Option<&'a str>,
    pub filters: &'a [(String, String)],
    pub global_search: Option<&'a str>,
    pub sorts: &'a [(String, bool)],
}

/// 编译产物：可直接执行的 SQL 与界面所需的元信息
#[derive(Debug, Clone)]
pub struct CompiledSheetQuery {
    pub clean_base: String,
    pub cols: Vec<(String, String)>,
    pub predicates: Vec<String>,
    pub compiled_filters: Vec<ActiveColumnFilter>,
    pub global_search: Option<String>,
    pub sort_states: Vec<SortState>,
    pub join_clauses: Vec<String>,
    pub order_terms: Vec<String>,
    pub sort_col_names: Vec<String>,
    /// 仅叠加谓词、不含排序的 SQL
    pub filtered_sql: String,
    /// 叠加谓词与排序的最终 SQL（列顺序与基表一致）
    pub final_sql: String,
}

impl CompiledSheetQuery {
    pub fn has_sorts(&self) -> bool {
        !self.order_terms.is_empty()
    }

    pub fn where_clause(&self) -> String {
        if self.predicates.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", self.predicates.join(" AND "))
        }
    }

    pub fn order_clause(&self) -> String {
        if self.order_terms.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", self.order_terms.join(", "))
        }
    }

    /// 物化有序 rowid 索引表：只读取 rowid、排序列与谓词涉及列，不碰其余宽表列。
    /// 返回索引表行数（即筛选后的精确总行数）。
    pub fn build_rid_index(&self, conn: &Connection, tbl_q: &str, rid_tbl: &str) -> Result<u64> {
        let mut inner_proj = vec!["rowid AS __src_rid".to_string()];
        for cname in &self.sort_col_names {
            inner_proj.push(quote_ident(cname));
        }
        let sql = format!(
            "CREATE OR REPLACE TABLE {rid_tbl} AS
             SELECT __q.__src_rid
             FROM (SELECT {proj} FROM {tbl_q}{where_clause}) AS __q
             {joins}{order_clause};",
            proj = inner_proj.join(", "),
            where_clause = self.where_clause(),
            joins = self.join_clauses.join(" "),
            order_clause = self.order_clause(),
        );
        conn.execute_batch(&sql)?;
        let total: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM {}", rid_tbl), [], |r| r.get(0))?;
        Ok(total.max(0) as u64)
    }
}

/// 取多语句 SQL 的最后一条 SELECT，去掉首部注释
pub fn clean_select_base(base_sql: &str) -> Result<String> {
    let statements = split_sql_statements(base_sql.trim().trim_end_matches(';'));
    let last_raw = statements
        .last()
        .map(|s| s.as_str())
        .unwrap_or(base_sql)
        .trim()
        .trim_end_matches(';');
    let clean = strip_leading_sql_comments(last_raw);
    if !is_select_like_sql(clean) {
        bail!("当前基础语句不支持列筛选或排序");
    }
    Ok(clean.to_string())
}

/// 编译表格查询。
///
/// `pinyin_table_prefix` 用于隔离不同连接上并发构建的拼音映射表
/// （例如内核主连接与 UI 流式连接各用一套前缀，互不覆盖）。
///
/// 拼音映射表的取值域：有全表搜索时取基表（避免为了排序把昂贵的跨列 ILIKE 再扫一遍），
/// 否则取筛选后的结果。
pub fn compile_sheet_query(
    conn: &Connection,
    spec: &SheetQuerySpec<'_>,
    pinyin_table_prefix: &str,
) -> Result<CompiledSheetQuery> {
    let clean_base = clean_select_base(spec.base_sql)?;

    let mut desc_stmt = conn.prepare(&format!("DESCRIBE ({})", clean_base))?;
    let cols: Vec<(String, String)> = desc_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut predicates = Vec::new();
    let mut compiled_filters = Vec::new();
    for (col_name, expr) in spec.filters {
        let trimmed = expr.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((_, dtype)) = cols.iter().find(|(n, _)| n == col_name) else {
            continue;
        };
        let (pred_sql, filter_meta) = compile_column_filter_predicate(col_name, dtype, trimmed)?;
        predicates.push(pred_sql);
        compiled_filters.push(filter_meta);
    }

    let global_search = spec
        .global_search
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref gq) = global_search {
        predicates.push(build_global_filter_predicate(&cols, gq));
    }

    let filtered_sql = if predicates.is_empty() {
        clean_base.clone()
    } else {
        format!(
            "SELECT * FROM ({}) AS __flt WHERE {}",
            clean_base,
            predicates.join(" AND ")
        )
    };
    let pinyin_domain_sql = if global_search.is_some() {
        clean_base.as_str()
    } else {
        filtered_sql.as_str()
    };

    let mut sort_states = Vec::new();
    let mut join_clauses = Vec::new();
    let mut order_terms = Vec::new();
    let mut sort_col_names: Vec<String> = Vec::new();

    for (idx, (column_name, descending)) in spec.sorts.iter().enumerate() {
        let Some((_, target_dtype)) = cols.iter().find(|(n, _)| n == column_name) else {
            continue;
        };
        let q_col = quote_ident(column_name);
        let dir_kw = if *descending { "DESC" } else { "ASC" };
        let pinyin_tbl = format!("{}_{}", pinyin_table_prefix, idx);

        let use_pinyin = is_text_duck_type(target_dtype)
            && build_pinyin_order_table(conn, &q_col, pinyin_domain_sql, &pinyin_tbl)?;

        if use_pinyin {
            let alias = format!("__pm_{}", idx);
            join_clauses.push(format!(
                "LEFT JOIN {} AS {} ON CAST(__q.{} AS VARCHAR) = {}.val",
                pinyin_tbl, alias, q_col, alias
            ));
            order_terms.push(format!("{}.ord {} NULLS LAST", alias, dir_kw));
        } else {
            order_terms.push(format!("__q.{} {} NULLS LAST", q_col, dir_kw));
        }
        if !sort_col_names.contains(column_name) {
            sort_col_names.push(column_name.clone());
        }
        sort_states.push(SortState {
            column: column_name.clone(),
            descending: *descending,
            pinyin_collation: use_pinyin,
        });
    }

    let final_sql = if order_terms.is_empty() {
        filtered_sql.clone()
    } else if join_clauses.is_empty() {
        format!(
            "SELECT * FROM ({}) AS __q ORDER BY {}",
            filtered_sql,
            order_terms.join(", ")
        )
    } else {
        format!(
            "SELECT __q.* FROM ({}) AS __q {} ORDER BY {}",
            filtered_sql,
            join_clauses.join(" "),
            order_terms.join(", ")
        )
    };

    Ok(CompiledSheetQuery {
        clean_base,
        cols,
        predicates,
        compiled_filters,
        global_search,
        sort_states,
        join_clauses,
        order_terms,
        sort_col_names,
        filtered_sql,
        final_sql,
    })
}

/// 若该列取值含中文，则建立 `(val, ord)` 拼音序映射表并返回 true
fn build_pinyin_order_table(
    conn: &Connection,
    q_col: &str,
    domain_sql: &str,
    pinyin_tbl: &str,
) -> Result<bool> {
    let dist_sql = format!(
        "SELECT DISTINCT CAST({q} AS VARCHAR) FROM ({d}) AS __d WHERE {q} IS NOT NULL LIMIT {lim}",
        q = q_col,
        d = domain_sql,
        lim = PINYIN_DISTINCT_LIMIT
    );
    let mut stmt = conn.prepare(&dist_sql)?;
    let mut dist_vals: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if !dist_vals.iter().take(64).any(|s| has_cjk(s)) {
        return Ok(false);
    }
    dist_vals.sort_by(|a, b| compare_zh_pinyin(a, b));
    conn.execute_batch(&format!(
        "DROP TABLE IF EXISTS {0};
         CREATE TABLE {0} (val VARCHAR, ord BIGINT);",
        pinyin_tbl
    ))?;
    for (chunk_idx, chunk) in dist_vals.chunks(400).enumerate() {
        let base_idx = chunk_idx * 400;
        let values_sql = chunk
            .iter()
            .enumerate()
            .map(|(i, v)| format!("('{}', {})", v.replace('\'', "''"), (base_idx + i) as i64))
            .collect::<Vec<_>>()
            .join(", ");
        conn.execute_batch(&format!("INSERT INTO {} VALUES {};", pinyin_tbl, values_sql))?;
    }
    Ok(true)
}
