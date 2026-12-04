//! DuckDB 双表极速对账与差异核查引擎（单遍 FULL OUTER JOIN + 防重复键笛卡尔爆炸 + 一键物化差异 SQL）

use std::time::Instant;

use anyhow::{Context, Result, bail};
use aurry_proto::{TableDiffCell, TableDiffReport, TableDiffRow, TableDiffStatus, TableRef};
use duckdb::Connection;

use crate::duck_format::{quote_ident, value_ref_to_string};

fn build_diff_cte_and_pred(
    left: &TableRef,
    right: &TableRef,
    keys: &[String],
    compare_cols: &[String],
) -> Result<(String, String)> {
    if keys.is_empty() {
        bail!("双表对账必须至少选择 1 个关联主键列");
    }
    let l_sql = left.qualified_sql();
    let r_sql = right.qualified_sql();

    let part_cols: Vec<String> = keys
        .iter()
        .map(|k| format!("CAST({} AS VARCHAR)", quote_ident(k)))
        .collect();
    let part_expr = part_cols.join(", ");

    let mut join_terms: Vec<String> = keys
        .iter()
        .map(|k| {
            let qk = quote_ident(k);
            format!(
                "CAST(__l.{qk} AS VARCHAR) IS NOT DISTINCT FROM CAST(__r.{qk} AS VARCHAR)"
            )
        })
        .collect();
    // 同主键重复行按组内序号 1-to-1 配对，彻底杜绝重复键导致的 N×M 笛卡尔积爆炸
    join_terms.push("__l.__aurry_dup_rn = __r.__aurry_dup_rn".to_string());
    let join_on = join_terms.join(" AND ");

    let diff_pred = if compare_cols.is_empty() {
        "FALSE".to_string()
    } else {
        compare_cols
            .iter()
            .map(|c| {
                let qc = quote_ident(c);
                format!(
                    "CAST(__l.{qc} AS VARCHAR) IS DISTINCT FROM CAST(__r.{qc} AS VARCHAR)"
                )
            })
            .collect::<Vec<_>>()
            .join(" OR ")
    };

    let cte = format!(
        "WITH __l AS (\n\
           SELECT *, ROW_NUMBER() OVER (PARTITION BY {part_expr}) AS __aurry_dup_rn\n\
           FROM {l_sql}\n\
         ),\n\
         __r AS (\n\
           SELECT *, ROW_NUMBER() OVER (PARTITION BY {part_expr}) AS __aurry_dup_rn\n\
           FROM {r_sql}\n\
         ),\n\
         __j AS (\n\
           SELECT\n\
             CASE\n\
               WHEN __l.__aurry_dup_rn IS NULL THEN 'added'\n\
               WHEN __r.__aurry_dup_rn IS NULL THEN 'removed'\n\
               WHEN ({diff_pred}) THEN 'modified'\n\
               ELSE 'unchanged'\n\
             END AS __diff_kind,\n\
             {key_selects}{cmp_selects}\n\
           FROM __l\n\
           FULL OUTER JOIN __r ON {join_on}\n\
         )",
        key_selects = keys
            .iter()
            .enumerate()
            .map(|(i, k)| {
                let qk = quote_ident(k);
                format!(
                    "COALESCE(CAST(__l.{qk} AS VARCHAR), CAST(__r.{qk} AS VARCHAR)) AS __k_{i}"
                )
            })
            .collect::<Vec<_>>()
            .join(",\n             "),
        cmp_selects = if compare_cols.is_empty() {
            String::new()
        } else {
            format!(
                ",\n             {}",
                compare_cols
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        let qc = quote_ident(c);
                        format!(
                            "CAST(__l.{qc} AS VARCHAR) AS __lo_{i}, CAST(__r.{qc} AS VARCHAR) AS __rn_{i}"
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",\n             ")
            )
        },
    );

    Ok((cte, diff_pred))
}

/// 构造可直接用于「存为差异表」或「流式导出差异 Excel」的标准可读 SELECT SQL
pub fn build_table_diff_materialize_sql(
    left: &TableRef,
    right: &TableRef,
    keys: &[String],
    compare_cols: &[String],
) -> Result<String> {
    let (cte, _) = build_diff_cte_and_pred(left, right, keys, compare_cols)?;
    let mut select_cols = vec![
        "CASE __diff_kind WHEN 'modified' THEN '修改' WHEN 'added' THEN '新增' ELSE '删除' END AS \"差异类型\""
            .to_string(),
    ];
    for (i, k) in keys.iter().enumerate() {
        select_cols.push(format!("__k_{i} AS {}", quote_ident(k)));
    }
    for (i, c) in compare_cols.iter().enumerate() {
        select_cols.push(format!(
            "__lo_{i} AS {}",
            quote_ident(&format!("{c}(基准)"))
        ));
        select_cols.push(format!(
            "__rn_{i} AS {}",
            quote_ident(&format!("{c}(对照)"))
        ));
    }

    Ok(format!(
        "{cte}\n\
         SELECT\n  {cols}\n\
         FROM __j\n\
         WHERE __diff_kind != 'unchanged'\n\
         ORDER BY CASE __diff_kind WHEN 'modified' THEN 0 WHEN 'added' THEN 1 ELSE 2 END",
        cols = select_cols.join(",\n  ")
    ))
}

/// 在只读 DuckDB 连接上执行双表对账，单次扫描聚合四类汇总计数并提取前 `sample_limit` 条差异明细
pub fn run_table_diff(
    conn: &Connection,
    left: &TableRef,
    right: &TableRef,
    keys: &[String],
    compare_cols: &[String],
    sample_limit: usize,
) -> Result<TableDiffReport> {
    let started = Instant::now();
    let cap = sample_limit.clamp(1, 500);
    let (cte, _) = build_diff_cte_and_pred(left, right, keys, compare_cols)?;

    // 1. 精确汇总计数（单遍 FULL OUTER JOIN 聚合四桶）
    let count_sql = format!(
        "{cte}\n\
         SELECT\n\
           COALESCE(SUM(CASE WHEN __diff_kind = 'added' THEN 1 ELSE 0 END), 0),\n\
           COALESCE(SUM(CASE WHEN __diff_kind = 'removed' THEN 1 ELSE 0 END), 0),\n\
           COALESCE(SUM(CASE WHEN __diff_kind = 'modified' THEN 1 ELSE 0 END), 0),\n\
           COALESCE(SUM(CASE WHEN __diff_kind = 'unchanged' THEN 1 ELSE 0 END), 0)\n\
         FROM __j"
    );
    let (added_count, removed_count, modified_count, unchanged_count): (u64, u64, u64, u64) = conn
        .query_row(&count_sql, [], |r| {
            Ok((
                r.get::<_, i64>(0)?.max(0) as u64,
                r.get::<_, i64>(1)?.max(0) as u64,
                r.get::<_, i64>(2)?.max(0) as u64,
                r.get::<_, i64>(3)?.max(0) as u64,
            ))
        })
        .context("双表对账汇总统计失败")?;

    let left_total_rows = removed_count + modified_count + unchanged_count;
    let right_total_rows = added_count + modified_count + unchanged_count;

    // 2. 拉取前 `cap` 条差异明细（优先修改，其次新增，再删除）
    let mut sample_cols = vec!["__diff_kind".to_string()];
    for i in 0..keys.len() {
        sample_cols.push(format!("__k_{i}"));
    }
    for i in 0..compare_cols.len() {
        sample_cols.push(format!("__lo_{i}"));
        sample_cols.push(format!("__rn_{i}"));
    }
    let sample_sql = format!(
        "{cte}\n\
         SELECT {}\n\
         FROM __j\n\
         WHERE __diff_kind != 'unchanged'\n\
         ORDER BY CASE __diff_kind WHEN 'modified' THEN 0 WHEN 'added' THEN 1 ELSE 2 END\n\
         LIMIT {cap}",
        sample_cols.join(", ")
    );

    let mut stmt = conn.prepare(&sample_sql).context("预编译双表差异明细失败")?;
    let mut rows = stmt.query([]).context("执行双表差异明细失败")?;
    let mut sample_rows = Vec::new();
    let k_len = keys.len();
    let c_len = compare_cols.len();

    while let Some(row) = rows.next()? {
        let kind_s = value_ref_to_string(row.get_ref(0).ok()).unwrap_or_default();
        let status = match kind_s.as_str() {
            "added" => TableDiffStatus::Added,
            "removed" => TableDiffStatus::Removed,
            _ => TableDiffStatus::Modified,
        };
        let mut key_values = Vec::with_capacity(k_len);
        for i in 0..k_len {
            key_values.push(value_ref_to_string(row.get_ref(1 + i).ok()));
        }
        let mut cells = Vec::with_capacity(c_len);
        let base_idx = 1 + k_len;
        for i in 0..c_len {
            let old_val = value_ref_to_string(row.get_ref(base_idx + i * 2).ok());
            let new_val = value_ref_to_string(row.get_ref(base_idx + i * 2 + 1).ok());
            let changed = match status {
                TableDiffStatus::Modified => old_val != new_val,
                TableDiffStatus::Added | TableDiffStatus::Removed => true,
            };
            cells.push(TableDiffCell {
                old_val,
                new_val,
                changed,
            });
        }
        sample_rows.push(TableDiffRow {
            status,
            key_values,
            cells,
        });
    }

    let materialize_sql = build_table_diff_materialize_sql(left, right, keys, compare_cols)?;

    Ok(TableDiffReport {
        left_table: left.clone(),
        right_table: right.clone(),
        key_columns: keys.to_vec(),
        compare_columns: compare_cols.to_vec(),
        left_total_rows,
        right_total_rows,
        added_count,
        removed_count,
        modified_count,
        unchanged_count,
        sample_rows,
        sample_limit: cap,
        materialize_sql,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_diff_handles_added_removed_modified_and_duplicate_keys_without_explosion() -> Result<()>
    {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE jan (emp_id VARCHAR, dept VARCHAR, salary DOUBLE);
             INSERT INTO jan VALUES
               ('E01', '研发部', 20000),
               ('E02', '财务部', 15000),
               ('E03', '市场部', 12000),
               ('E03', '市场部', 12000);
             CREATE TABLE feb (emp_id VARCHAR, dept VARCHAR, salary DOUBLE);
             INSERT INTO feb VALUES
               ('E01', '研发部', 20000),
               ('E02', '财务部', 16500),
               ('E03', '市场部', 12000),
               ('E04', '产品部', 18000);",
        )?;

        let left = TableRef {
            catalog: "memory".into(),
            schema: "main".into(),
            name: "jan".into(),
            is_view: false,
            is_external: false,
        };
        let right = TableRef {
            catalog: "memory".into(),
            schema: "main".into(),
            name: "feb".into(),
            is_view: false,
            is_external: false,
        };

        let report = run_table_diff(
            &conn,
            &left,
            &right,
            &["emp_id".into()],
            &["dept".into(), "salary".into()],
            100,
        )?;
        assert_eq!(report.left_total_rows, 4);
        assert_eq!(report.right_total_rows, 4);
        assert_eq!(report.unchanged_count, 2, "E01 与 1 条 E03 完全一致");
        assert_eq!(report.modified_count, 1, "E02 薪资由 15000 变为 16500");
        assert_eq!(report.removed_count, 1, "重复的第 2 条 E03 在 2 月已移除");
        assert_eq!(report.added_count, 1, "E04 为 2 月新增");
        assert_eq!(report.sample_rows.len(), 3);
        assert_eq!(report.sample_rows[0].status, TableDiffStatus::Modified);
        assert!(!report.sample_rows[0].cells[0].changed, "dept 未变");
        assert!(report.sample_rows[0].cells[1].changed, "salary 发生变更");

        // 验证生成的一键物化差异 SQL 可直接在 DuckDB 中无错建表
        let mat_ddl = format!(
            "CREATE TABLE diff_out AS ({})",
            report.materialize_sql
        );
        conn.execute_batch(&mat_ddl)?;
        let diff_cnt: i64 =
            conn.query_row("SELECT COUNT(*) FROM diff_out", [], |r| r.get(0))?;
        assert_eq!(diff_cnt, 3);
        Ok(())
    }
}
