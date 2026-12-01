use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use aurry_proto::{
    CompletionKind, FolioTableCard, MutationCellDiff, MutationDiffRow, MutationKind,
    MutationPreview, SchemaCompletionItem, SchemaSection, SensitivityLevel, SheetColumn,
    SheetPage, SortState, TableRef, WorkspaceKind,
};
use duckdb::Connection;
use duckdb::types::ValueRef;
use uuid::Uuid;

use crate::cn_format::{
    classify_column_sensitivity, compare_zh_pinyin, has_cjk, pinyin_full, pinyin_initials,
    soften_secret_preview,
};

const TRASH_PREFIX: &str = "__aurry_trash_";
const UNDO_PREFIX: &str = "__aurry_undo_";

#[derive(Debug, Clone)]
struct DeletedRecord {
    original_schema: String,
    original_name: String,
    trash_name: String,
}

#[derive(Debug, Clone)]
struct UndoMutationRecord {
    target: TableRef,
    backup_name: String,
}

fn is_internal_shadow_name(name: &str) -> bool {
    name.starts_with(TRASH_PREFIX) || name.starts_with(UNDO_PREFIX)
}

/// DuckDB 业务分析主核（严格隔离 `:memory:` 无痕工作台与用户 `.duckdb` 文件）
pub struct DuckStore {
    conn: Connection,
    kind: WorkspaceKind,
    primary_catalog: String,
    ephemeral_spill_dir: Option<PathBuf>,
    deleted_stack: Vec<DeletedRecord>,
    mutation_undo_stack: Vec<UndoMutationRecord>,
    shadow_seq: u64,
}

impl DuckStore {
    /// 启动纯内存工作台（配备独立受控溢写沙盒目录，Drop 时物理清零）
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("初始化内存工作台失败")?;
        let spill_dir = std::env::temp_dir().join(format!("aurry-v4-mem-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&spill_dir)?;
        let escaped = spill_dir.to_string_lossy().replace('\'', "''");
        let _ = conn.execute_batch(&format!("SET temp_directory = '{}';", escaped));

        let primary_catalog =
            Self::detect_primary_catalog(&conn).unwrap_or_else(|| "memory".into());
        Ok(Self {
            conn,
            kind: WorkspaceKind::InMemory,
            primary_catalog,
            ephemeral_spill_dir: Some(spill_dir),
            deleted_stack: Vec::new(),
            mutation_undo_stack: Vec::new(),
            shadow_seq: 0,
        })
    }

    /// 打开或新建用户持久化 `.duckdb` 数据库文件
    pub fn open_user_file(path: &Path, create: bool) -> Result<Self> {
        if !create && !path.exists() {
            bail!("未找到数据库文件：{}", path.display());
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("无法打开用户数据库：{}", path.display()))?;
        let primary_catalog = Self::detect_primary_catalog(&conn).unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("main_db")
                .to_string()
        });

        let store = Self {
            conn,
            kind: WorkspaceKind::UserFile(path.to_path_buf()),
            primary_catalog,
            ephemeral_spill_dir: None,
            deleted_stack: Vec::new(),
            mutation_undo_stack: Vec::new(),
            shadow_seq: 0,
        };
        store.sync_search_path()?;
        Ok(store)
    }

    pub fn kind(&self) -> &WorkspaceKind {
        &self.kind
    }

    pub fn primary_catalog(&self) -> &str {
        &self.primary_catalog
    }

    pub fn db_key(&self) -> String {
        self.kind
            .path_str()
            .unwrap_or_else(|| ":memory:".to_string())
    }

    pub fn can_restore_deleted(&self) -> bool {
        !self.deleted_stack.is_empty()
    }

    pub fn can_undo_mutation(&self) -> bool {
        !self.mutation_undo_stack.is_empty()
    }

    pub fn file_size_bytes(&self) -> Option<u64> {
        match &self.kind {
            WorkspaceKind::InMemory => None,
            WorkspaceKind::UserFile(p) => std::fs::metadata(p).ok().map(|m| m.len()),
        }
    }

    /// 将当前内存工作台中的所有分区与表零损落盘转存为正式用户库
    pub fn export_memory_to_file(&mut self, target_path: &Path) -> Result<()> {
        if !self.kind.is_in_memory() {
            bail!("当前已是正式用户库");
        }
        self.purge_shadow_tables();
        if target_path.exists() {
            std::fs::remove_file(target_path)?;
        }
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let escaped = target_path.to_string_lossy().replace('\'', "''");
        let mem_cat = quote_ident(&self.primary_catalog);
        self.conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS temp.__aurry_pinyin_order;
             ATTACH '{}' AS __aurry_save_target;
             COPY FROM DATABASE {} TO __aurry_save_target;
             CHECKPOINT __aurry_save_target;
             DETACH __aurry_save_target;",
            escaped, mem_cat
        ))?;
        Ok(())
    }

    /// 挂载只读外部参考库（`.duckdb` 或 `.sqlite`）
    pub fn attach_external_readonly(&mut self, path: &Path, alias: Option<&str>) -> Result<String> {
        if !path.exists() {
            bail!("参考库文件不存在：{}", path.display());
        }
        let chosen_alias = alias.map(str::to_string).unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("ref_db")
                .to_string()
        });
        let escaped = path.to_string_lossy().replace('\'', "''");
        self.conn.execute_batch(&format!(
            "ATTACH '{}' AS {} (READ_ONLY);",
            escaped,
            quote_ident(&chosen_alias)
        ))?;
        Ok(chosen_alias)
    }

    pub fn detach_external(&mut self, alias: &str) -> Result<()> {
        if alias == self.primary_catalog {
            bail!("不能卸载当前主工作空间");
        }
        self.conn
            .execute_batch(&format!("DETACH {};", quote_ident(alias)))?;
        Ok(())
    }

    /// 创建真实 Schema 分区并同步 `search_path`
    pub fn create_schema(&mut self, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            bail!("分区名不能为空");
        }
        self.conn.execute_batch(&format!(
            "CREATE SCHEMA IF NOT EXISTS {};",
            quote_ident(trimmed)
        ))?;
        self.sync_search_path()?;
        Ok(())
    }

    /// 列出所有可见 Schema 分区（及已挂载外部参考库）
    pub fn list_schemas(&self) -> Result<Vec<SchemaSection>> {
        let mut stmt = self.conn.prepare(
            "SELECT database_name, schema_name
             FROM duckdb_schemas()
             WHERE database_name NOT IN ('system', 'temp')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
             ORDER BY (database_name = ?1) DESC, (schema_name = 'main') DESC, schema_name ASC",
        )?;
        let rows = stmt.query_map([&self.primary_catalog], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;

        let mut sections = Vec::new();
        for pair in rows {
            let (catalog, schema) = pair?;
            let is_external = catalog != self.primary_catalog;
            let count = self.count_visible_tables(&catalog, &schema).unwrap_or(0);
            if is_external && schema != "main" && count == 0 {
                continue;
            }
            sections.push(SchemaSection {
                catalog,
                name: schema,
                is_external,
                table_count: count,
            });
        }
        Ok(sections)
    }

    /// 获取「全屏册页画卷」全部表卡片（含真实前 3 行 × 3 列微缩剪影与涉密柔化）
    pub fn list_folio_cards(
        &self,
        provenance_lookup: impl Fn(&str, &str) -> Option<String>,
        sensitivity_override: impl Fn(&str, &str, &str) -> Option<SensitivityLevel>,
    ) -> Result<Vec<FolioTableCard>> {
        let mut stmt = self.conn.prepare(
            "SELECT database_name, schema_name, table_name, column_count, estimated_size, FALSE AS is_view
             FROM duckdb_tables()
             WHERE database_name NOT IN ('system', 'temp')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
             UNION ALL
             SELECT database_name, schema_name, view_name AS table_name, column_count, 0 AS estimated_size, TRUE AS is_view
             FROM duckdb_views()
             WHERE database_name NOT IN ('system', 'temp')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
               AND NOT internal
             ORDER BY 1, 2, 3",
        )?;

        let raw_items: Vec<(String, String, String, usize, bool)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3).unwrap_or(0) as usize,
                    r.get::<_, bool>(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut cards = Vec::new();
        for (catalog, schema, name, col_count, is_view) in raw_items {
            if is_internal_shadow_name(&name) {
                continue;
            }
            let is_external = catalog != self.primary_catalog;
            let table_ref = TableRef {
                catalog: catalog.clone(),
                schema: schema.clone(),
                name: name.clone(),
                is_view,
                is_external,
            };
            let card = self.build_folio_card(
                table_ref,
                col_count,
                provenance_lookup(&schema, &name),
                |col_name| sensitivity_override(&schema, &name, col_name),
            )?;
            cards.push(card);
        }
        Ok(cards)
    }

    fn build_folio_card(
        &self,
        table_ref: TableRef,
        fallback_col_count: usize,
        provenance: Option<String>,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<FolioTableCard> {
        let qualified = table_ref.qualified_sql();

        let row_count: u64 = self
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {}", qualified), [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|v| v.max(0) as u64)
            .unwrap_or(0);

        let cols = self
            .describe_columns(&table_ref, &sens_override)
            .unwrap_or_default();
        let column_count = if cols.is_empty() {
            fallback_col_count
        } else {
            cols.len()
        };

        let preview_cols: Vec<&SheetColumn> = cols.iter().take(3).collect();
        let preview_headers: Vec<String> = preview_cols.iter().map(|c| c.name.clone()).collect();
        let preview_numeric: Vec<bool> = preview_cols.iter().map(|c| c.is_numeric).collect();

        let mut preview_rows = Vec::new();
        let mut col_samples: Vec<Vec<String>> = vec![Vec::new(); cols.len()];

        if !cols.is_empty()
            && let Ok(mut stmt) = self
                .conn
                .prepare(&format!("SELECT * FROM {} LIMIT 5", qualified))
            && let Ok(mut rows) = stmt.query([])
        {
            let mut r_idx = 0usize;
            while let Ok(Some(row)) = rows.next() {
                for (c_i, sample_bucket) in col_samples.iter_mut().enumerate().take(cols.len()) {
                    if let Some(s) = value_ref_to_string(row.get_ref(c_i).ok()) {
                        sample_bucket.push(s);
                    }
                }
                if r_idx < 3 {
                    let mut mini_row = Vec::with_capacity(preview_cols.len());
                    for c_i in 0..preview_cols.len() {
                        let val = value_ref_to_string(row.get_ref(c_i).ok())
                            .unwrap_or_else(|| "—".to_string());
                        mini_row.push(val);
                    }
                    preview_rows.push(mini_row);
                }
                r_idx += 1;
            }
        }

        let mut has_secret_columns = false;
        let mut preview_secret = vec![false; preview_cols.len()];
        for (idx, col) in cols.iter().enumerate() {
            let level = sens_override(&col.name)
                .unwrap_or_else(|| classify_column_sensitivity(&col.name, &col_samples[idx]));
            if level == SensitivityLevel::Secret {
                has_secret_columns = true;
                if idx < preview_secret.len() {
                    preview_secret[idx] = true;
                }
            }
        }
        for row in &mut preview_rows {
            for (c_i, cell) in row.iter_mut().enumerate() {
                if preview_secret.get(c_i).copied().unwrap_or(false) && cell != "—" {
                    *cell = soften_secret_preview(cell);
                }
            }
        }

        Ok(FolioTableCard {
            table_ref,
            row_count,
            column_count,
            has_secret_columns,
            preview_headers,
            preview_numeric,
            preview_secret,
            preview_rows,
            provenance,
        })
    }

    pub fn describe_columns(
        &self,
        table_ref: &TableRef,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<Vec<SheetColumn>> {
        let mut stmt = self.conn.prepare(&format!(
            "DESCRIBE SELECT * FROM {}",
            table_ref.qualified_sql()
        ))?;
        let rows = stmt.query_map([], |r| {
            let name: String = r.get(0)?;
            let dtype: String = r.get(1)?;
            Ok((name, dtype))
        })?;
        let mut out = Vec::new();
        for item in rows {
            let (name, data_type) = item?;
            let is_numeric = is_numeric_duck_type(&data_type);
            let sensitivity =
                sens_override(&name).unwrap_or_else(|| classify_column_sensitivity(&name, &[]));
            out.push(SheetColumn {
                name,
                data_type,
                is_numeric,
                sensitivity,
            });
        }
        Ok(out)
    }

    /// 列出所有 Schema、表名与列名补全词条（含拼音首字母与全拼索引）
    pub fn list_completion_items(&self) -> Result<Vec<SchemaCompletionItem>> {
        let mut items = Vec::new();

        for sc in self.list_schemas()? {
            if sc.name != "main" {
                items.push(SchemaCompletionItem {
                    kind: CompletionKind::Schema,
                    display_name: sc.name.clone(),
                    insert_sql: quote_ident(&sc.name),
                    context_hint: format!("分区 · {} 张表", sc.table_count),
                    pinyin_initials: pinyin_initials(&sc.name),
                    pinyin_full: pinyin_full(&sc.name),
                });
            }
        }

        let mut stmt = self.conn.prepare(
            "SELECT database_name, schema_name, table_name, FALSE AS is_view
             FROM duckdb_tables()
             WHERE database_name NOT IN ('system', 'temp')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
             UNION ALL
             SELECT database_name, schema_name, view_name AS table_name, TRUE AS is_view
             FROM duckdb_views()
             WHERE database_name NOT IN ('system', 'temp')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
               AND NOT internal
             ORDER BY 1, 2, 3",
        )?;
        let tbls: Vec<(String, String, String, bool)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        for (catalog, schema, name, is_view) in tbls {
            if is_internal_shadow_name(&name) {
                continue;
            }
            let is_external = catalog != self.primary_catalog;
            let tref = TableRef {
                catalog,
                schema: schema.clone(),
                name: name.clone(),
                is_view,
                is_external,
            };
            items.push(SchemaCompletionItem {
                kind: CompletionKind::Table,
                display_name: name.clone(),
                insert_sql: tref.qualified_sql(),
                context_hint: if schema == "main" {
                    if is_view { "视图".into() } else { "数据表".into() }
                } else {
                    format!("{} 分区", schema)
                },
                pinyin_initials: pinyin_initials(&name),
                pinyin_full: pinyin_full(&name),
            });

            if let Ok(cols) = self.describe_columns(&tref, |_| None) {
                for col in cols {
                    items.push(SchemaCompletionItem {
                        kind: CompletionKind::Column,
                        display_name: col.name.clone(),
                        insert_sql: quote_ident(&col.name),
                        context_hint: format!("{} · {}", name, col.short_type_badge()),
                        pinyin_initials: pinyin_initials(&col.name),
                        pinyin_full: pinyin_full(&col.name),
                    });
                }
            }
        }

        Ok(items)
    }

    /// 执行全屏数据账册查询（支持多语句脚本 + 滑动窗口分页 + 敏感度覆写）
    pub fn query_sheet_page(
        &self,
        sql: &str,
        summary_tag: Option<String>,
        offset: u64,
        limit: u64,
        sort_state: Option<SortState>,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<SheetPage> {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            bail!("SQL 不能为空");
        }
        let started = Instant::now();

        let statements = split_sql_statements(trimmed);
        if statements.is_empty() {
            bail!("未识别到有效 SQL 语句");
        }
        for init_stmt in &statements[..statements.len() - 1] {
            let core = strip_leading_sql_comments(init_stmt);
            if !core.is_empty() {
                self.conn.execute_batch(init_stmt)?;
            }
        }
        let last_raw = statements.last().unwrap().trim().trim_end_matches(';');
        let last_sql = strip_leading_sql_comments(last_raw);
        if last_sql.is_empty() {
            bail!("未识别到有效查询语句");
        }

        if !is_select_like_sql(last_sql) {
            self.conn.execute_batch(last_sql)?;
            let _ = self.sync_search_path();
            return Ok(SheetPage {
                sql: sql.to_string(),
                summary_tag: Some("语句已执行生效".to_string()),
                columns: vec![SheetColumn {
                    name: "执行状态".to_string(),
                    data_type: "VARCHAR".to_string(),
                    is_numeric: false,
                    sensitivity: SensitivityLevel::Public,
                }],
                rows: vec![vec![Some("已完成数据操作".to_string())]],
                total_rows: 1,
                offset: 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                sort_state: None,
            });
        }

        let mut desc_stmt = self.conn.prepare(&format!("DESCRIBE ({})", last_sql))?;
        let mut columns: Vec<SheetColumn> = desc_stmt
            .query_map([], |r| {
                let name: String = r.get(0)?;
                let data_type: String = r.get(1)?;
                Ok(SheetColumn {
                    is_numeric: is_numeric_duck_type(&data_type),
                    sensitivity: classify_column_sensitivity(&name, &[]),
                    name,
                    data_type,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let total_rows: u64 = self
            .conn
            .query_row(
                &format!("SELECT COUNT(*) FROM ({}) AS __aurry_q", last_sql),
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n.max(0) as u64)
            .unwrap_or(0);

        let paged_sql = format!(
            "SELECT * FROM ({}) AS __aurry_p LIMIT {} OFFSET {}",
            last_sql,
            limit.max(1),
            offset
        );
        let mut stmt = self.conn.prepare(&paged_sql)?;
        let mut raw_rows = stmt.query([])?;
        let col_len = columns.len();
        let mut rows = Vec::new();
        let mut samples: Vec<Vec<String>> = vec![Vec::new(); col_len];

        while let Some(r) = raw_rows.next()? {
            let mut row_vals = Vec::with_capacity(col_len);
            for (i, sample_bucket) in samples.iter_mut().enumerate().take(col_len) {
                let val = value_ref_to_string(r.get_ref(i).ok());
                if sample_bucket.len() < 12
                    && let Some(ref s) = val
                {
                    sample_bucket.push(s.clone());
                }
                row_vals.push(val);
            }
            rows.push(row_vals);
        }

        for (i, col) in columns.iter_mut().enumerate() {
            col.sensitivity = sens_override(&col.name)
                .unwrap_or_else(|| classify_column_sensitivity(&col.name, &samples[i]));
        }

        Ok(SheetPage {
            sql: sql.to_string(),
            summary_tag,
            columns,
            rows,
            total_rows,
            offset,
            elapsed_ms: started.elapsed().as_millis() as u64,
            sort_state,
        })
    }

    /// 百万行虚拟滚动快速取窗（跳过 DESCRIBE 与 COUNT，亚毫秒级滑动拉取）
    pub fn fetch_sheet_window(
        &self,
        sql: &str,
        col_len: usize,
        offset: u64,
        limit: u64,
    ) -> Result<Vec<Vec<Option<String>>>> {
        let statements = split_sql_statements(sql.trim().trim_end_matches(';'));
        let Some(last_raw) = statements.last() else {
            return Ok(Vec::new());
        };
        let last_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
        if !is_select_like_sql(last_sql) {
            return Ok(Vec::new());
        }
        let paged_sql = format!(
            "SELECT * FROM ({}) AS __aurry_w LIMIT {} OFFSET {}",
            last_sql,
            limit.max(1),
            offset
        );
        let mut stmt = self.conn.prepare(&paged_sql)?;
        let mut raw_rows = stmt.query([])?;
        let mut rows = Vec::new();
        while let Some(r) = raw_rows.next()? {
            let mut row_vals = Vec::with_capacity(col_len);
            for i in 0..col_len {
                row_vals.push(value_ref_to_string(r.get_ref(i).ok()));
            }
            rows.push(row_vals);
        }
        Ok(rows)
    }

    /// 对当前查询或底表按指定列排序（中文文本列自动启用 ICU4X 汉语拼音字典序）
    pub fn query_sorted_by_column(
        &self,
        base_sql: &str,
        column_name: &str,
        descending: bool,
        limit: u64,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<SheetPage> {
        let statements = split_sql_statements(base_sql.trim().trim_end_matches(';'));
        let last_raw = statements
            .last()
            .map(|s| s.as_str())
            .unwrap_or(base_sql)
            .trim()
            .trim_end_matches(';');
        let clean_sql = strip_leading_sql_comments(last_raw);

        let mut desc_stmt = self.conn.prepare(&format!("DESCRIBE ({})", clean_sql))?;
        let cols: Vec<(String, String)> = desc_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let target_dtype = cols
            .iter()
            .find(|(n, _)| n == column_name)
            .map(|(_, t)| t.clone())
            .unwrap_or_else(|| "VARCHAR".into());

        let q_col = quote_ident(column_name);
        let dir_kw = if descending { "DESC" } else { "ASC" };
        let dir_cn = if descending { "从高到低" } else { "从低到高" };

        let use_pinyin = is_text_duck_type(&target_dtype) && {
            let dist_sql = format!(
                "SELECT DISTINCT CAST({} AS VARCHAR) FROM ({}) AS __d WHERE {} IS NOT NULL LIMIT 50000",
                q_col, clean_sql, q_col
            );
            let mut stmt = self.conn.prepare(&dist_sql)?;
            let mut dist_vals: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let contains_zh = dist_vals.iter().take(64).any(|s| has_cjk(s));
            if contains_zh {
                dist_vals.sort_by(|a, b| compare_zh_pinyin(a, b));
                self.conn.execute_batch(
                    "DROP TABLE IF EXISTS temp.__aurry_pinyin_order;
                     CREATE TEMP TABLE __aurry_pinyin_order (val VARCHAR, ord BIGINT);",
                )?;
                for chunk in dist_vals.chunks(400).enumerate() {
                    let base_idx = chunk.0 * 400;
                    let values_sql = chunk
                        .1
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            format!(
                                "('{}', {})",
                                v.replace('\'', "''"),
                                (base_idx + i) as i64
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.conn.execute_batch(&format!(
                        "INSERT INTO temp.__aurry_pinyin_order VALUES {};",
                        values_sql
                    ))?;
                }
                true
            } else {
                false
            }
        };

        let (sorted_sql, tag) = if use_pinyin {
            let dir_py_cn = if descending { "拼音 Z→A" } else { "拼音 A→Z" };
            let sql = format!(
                "-- 按「{}」汉语拼音排序\nSELECT __q.* FROM ({}) AS __q LEFT JOIN temp.__aurry_pinyin_order AS __pm ON CAST(__q.{} AS VARCHAR) = __pm.val ORDER BY __pm.ord {} NULLS LAST",
                column_name, clean_sql, q_col, dir_kw
            );
            (sql, format!("按「{}」{}", column_name, dir_py_cn))
        } else {
            let sql = format!(
                "SELECT * FROM ({}) AS __q ORDER BY {} {} NULLS LAST",
                clean_sql, q_col, dir_kw
            );
            (sql, format!("按「{}」{}", column_name, dir_cn))
        };

        self.query_sheet_page(
            &sorted_sql,
            Some(tag),
            0,
            limit,
            Some(SortState {
                column: column_name.to_string(),
                descending,
                pinyin_collation: use_pinyin,
            }),
            sens_override,
        )
    }

    /// 若输入为针对单张物理表的 `UPDATE` 或 `DELETE`，在影子临时表上执行零副作用预演并返回逐格差异
    pub fn try_preview_mutation(
        &self,
        sql: &str,
        sens_override: impl Fn(&TableRef, &str) -> Option<SensitivityLevel>,
    ) -> Result<Option<MutationPreview>> {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        let statements = split_sql_statements(trimmed);
        if statements.len() != 1 {
            return Ok(None);
        }
        let core_sql = strip_leading_sql_comments(&statements[0]);
        let Some((kind, span_start, span_end, raw_target, has_alias)) =
            parse_single_table_mutation(core_sql)
        else {
            return Ok(None);
        };

        let Some(target_table) = self.resolve_physical_table(&raw_target)? else {
            return Ok(None);
        };
        if target_table.is_external || target_table.is_view {
            bail!("只读参考库或视图不支持直接修改数据");
        }

        let started = Instant::now();
        let cols = self.describe_columns(&target_table, |c| sens_override(&target_table, c))?;
        if cols.is_empty() {
            return Ok(None);
        }

        let qualified = target_table.qualified_sql();
        self.conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS temp.__aurry_pre;
             DROP TABLE IF EXISTS temp.__aurry_stage;
             CREATE TEMP TABLE __aurry_pre AS SELECT row_number() OVER () AS __aurry_rn, * FROM {};
             CREATE TEMP TABLE __aurry_stage AS SELECT * FROM temp.__aurry_pre;",
            qualified
        ))?;

        let stage_replacement = if has_alias {
            "temp.__aurry_stage".to_string()
        } else {
            format!("temp.__aurry_stage AS {}", quote_ident(&target_table.name))
        };
        let staged_sql = format!(
            "{}{}{}",
            &core_sql[..span_start],
            stage_replacement,
            &core_sql[span_end..]
        );

        let exec_res = self.conn.execute_batch(&staged_sql);
        if let Err(e) = exec_res {
            let _ = self.conn.execute_batch(
                "DROP TABLE IF EXISTS temp.__aurry_pre; DROP TABLE IF EXISTS temp.__aurry_stage;",
            );
            return Err(e.into());
        }

        let distinct_pred = cols
            .iter()
            .map(|c| {
                let qc = quote_ident(&c.name);
                format!("b.{} IS DISTINCT FROM a.{}", qc, qc)
            })
            .collect::<Vec<_>>()
            .join(" OR ");

        let deleted_rows: u64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM temp.__aurry_pre b
                 LEFT JOIN temp.__aurry_stage a ON b.__aurry_rn = a.__aurry_rn
                 WHERE a.__aurry_rn IS NULL",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v.max(0) as u64)
            .unwrap_or(0);

        let updated_rows: u64 = self
            .conn
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM temp.__aurry_pre b
                     JOIN temp.__aurry_stage a ON b.__aurry_rn = a.__aurry_rn
                     WHERE {}",
                    distinct_pred
                ),
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v.max(0) as u64)
            .unwrap_or(0);

        let select_pairs = cols
            .iter()
            .map(|c| {
                let qc = quote_ident(&c.name);
                format!("b.{}, a.{}", qc, qc)
            })
            .collect::<Vec<_>>()
            .join(", ");

        let diff_query = format!(
            "SELECT b.__aurry_rn, (a.__aurry_rn IS NULL) AS __is_del, {}
             FROM temp.__aurry_pre b
             LEFT JOIN temp.__aurry_stage a ON b.__aurry_rn = a.__aurry_rn
             WHERE a.__aurry_rn IS NULL OR ({})
             ORDER BY b.__aurry_rn ASC
             LIMIT 200",
            select_pairs, distinct_pred
        );

        let mut diff_rows = Vec::new();
        {
            let mut stmt = self.conn.prepare(&diff_query)?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let ordinal = r.get::<_, i64>(0).unwrap_or(1).max(1) as u64;
                let is_deleted = r.get::<_, bool>(1).unwrap_or(false);
                let mut cells = Vec::with_capacity(cols.len());
                for c_i in 0..cols.len() {
                    let old_val = value_ref_to_string(r.get_ref(2 + c_i * 2).ok());
                    let new_val = if is_deleted {
                        None
                    } else {
                        value_ref_to_string(r.get_ref(2 + c_i * 2 + 1).ok())
                    };
                    let changed = !is_deleted && old_val != new_val;
                    cells.push(MutationCellDiff {
                        old_val,
                        new_val,
                        changed,
                    });
                }
                diff_rows.push(MutationDiffRow {
                    ordinal,
                    is_deleted,
                    cells,
                });
            }
        }

        let _ = self.conn.execute_batch(
            "DROP TABLE IF EXISTS temp.__aurry_pre; DROP TABLE IF EXISTS temp.__aurry_stage;",
        );

        Ok(Some(MutationPreview {
            kind,
            sql: core_sql.to_string(),
            target_table,
            affected_rows: deleted_rows + updated_rows,
            updated_rows,
            deleted_rows,
            columns: cols,
            diff_rows,
            elapsed_ms: started.elapsed().as_millis() as u64,
        }))
    }

    /// 正式提交预演的数据修改，并在同分区自动留存会话级一键撤回快照
    pub fn commit_mutation(&mut self, preview: &MutationPreview) -> Result<()> {
        self.shadow_seq += 1;
        let backup_name = format!(
            "{}{}_{}",
            UNDO_PREFIX, self.shadow_seq, preview.target_table.name
        );
        let backup_qualified = format!(
            "{}.{}",
            quote_ident(&preview.target_table.schema),
            quote_ident(&backup_name)
        );
        self.conn.execute_batch(&format!(
            "BEGIN TRANSACTION;
             CREATE TABLE {} AS SELECT * FROM {};
             {};
             COMMIT;",
            backup_qualified,
            preview.target_table.qualified_sql(),
            preview.sql
        ))?;
        self.mutation_undo_stack.push(UndoMutationRecord {
            target: preview.target_table.clone(),
            backup_name,
        });
        Ok(())
    }

    /// 将预演的数据修改另存为一张全新的物理表，原表保持分毫无损
    pub fn materialize_mutation_as_table(
        &mut self,
        preview: &MutationPreview,
        new_name: &str,
    ) -> Result<TableRef> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            bail!("新表名不能为空");
        }
        let Some((_kind, span_start, span_end, _raw, has_alias)) =
            parse_single_table_mutation(&preview.sql)
        else {
            bail!("无法改写目标表名");
        };

        let new_ref = TableRef {
            catalog: self.primary_catalog.clone(),
            schema: preview.target_table.schema.clone(),
            name: trimmed.to_string(),
            is_view: false,
            is_external: false,
        };
        let dst_qualified = new_ref.qualified_sql();
        let replacement = if has_alias {
            dst_qualified.clone()
        } else {
            format!(
                "{} AS {}",
                dst_qualified,
                quote_ident(&preview.target_table.name)
            )
        };
        let rewritten_sql = format!(
            "{}{}{}",
            &preview.sql[..span_start],
            replacement,
            &preview.sql[span_end..]
        );

        self.conn.execute_batch(&format!(
            "BEGIN TRANSACTION;
             DROP TABLE IF EXISTS {};
             CREATE TABLE {} AS SELECT * FROM {};
             {};
             COMMIT;",
            dst_qualified,
            dst_qualified,
            preview.target_table.qualified_sql(),
            rewritten_sql
        ))?;
        Ok(new_ref)
    }

    /// 一键撤回最近一次提交的 UPDATE / DELETE 修改
    pub fn undo_last_mutation(&mut self) -> Result<Option<TableRef>> {
        let Some(rec) = self.mutation_undo_stack.pop() else {
            return Ok(None);
        };
        let backup_qualified = format!(
            "{}.{}",
            quote_ident(&rec.target.schema),
            quote_ident(&rec.backup_name)
        );
        self.conn.execute_batch(&format!(
            "BEGIN TRANSACTION;
             DROP TABLE IF EXISTS {};
             ALTER TABLE {} RENAME TO {};
             COMMIT;",
            rec.target.qualified_sql(),
            backup_qualified,
            quote_ident(&rec.target.name)
        ))?;
        Ok(Some(rec.target))
    }

    pub fn rename_table(&mut self, table: &TableRef, new_name: &str) -> Result<TableRef> {
        if table.is_external {
            bail!("只读外部参考库不支持修改表名");
        }
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            bail!("新表名不能为空");
        }
        let kind_kw = if table.is_view { "VIEW" } else { "TABLE" };
        self.conn.execute_batch(&format!(
            "ALTER {} {} RENAME TO {};",
            kind_kw,
            table.qualified_sql(),
            quote_ident(trimmed)
        ))?;
        let mut next = table.clone();
        next.name = trimmed.to_string();
        Ok(next)
    }

    /// 跨真实 Schema 事务搬移表
    pub fn move_table_to_schema(
        &mut self,
        table: &TableRef,
        target_schema: &str,
    ) -> Result<TableRef> {
        if table.is_external || table.is_view {
            bail!("仅支持移动主库中的物理表");
        }
        let target = target_schema.trim();
        if target.is_empty() || target == table.schema {
            return Ok(table.clone());
        }
        self.create_schema(target)?;
        let dst = format!("{}.{}", quote_ident(target), quote_ident(&table.name));
        self.conn.execute_batch(&format!(
            "BEGIN TRANSACTION;
             CREATE TABLE {} AS SELECT * FROM {};
             DROP TABLE {};
             COMMIT;",
            dst,
            table.qualified_sql(),
            table.qualified_sql()
        ))?;
        let mut next = table.clone();
        next.schema = target.to_string();
        Ok(next)
    }

    /// 会话级隐形防误删（转入隐藏影子表，关机前可随时一句话原地复活）
    pub fn soft_delete_table(&mut self, table: &TableRef) -> Result<()> {
        if table.is_external {
            bail!("外部只读库不支持删除表");
        }
        if table.is_view {
            self.conn
                .execute_batch(&format!("DROP VIEW IF EXISTS {};", table.qualified_sql()))?;
            return Ok(());
        }
        self.shadow_seq += 1;
        let trash_name = format!("{}{}_{}", TRASH_PREFIX, self.shadow_seq, table.name);
        self.conn.execute_batch(&format!(
            "ALTER TABLE {} RENAME TO {};",
            table.qualified_sql(),
            quote_ident(&trash_name)
        ))?;
        self.deleted_stack.push(DeletedRecord {
            original_schema: table.schema.clone(),
            original_name: table.name.clone(),
            trash_name,
        });
        Ok(())
    }

    /// 恢复最近一次误删的表
    pub fn restore_last_deleted_table(&mut self) -> Result<Option<TableRef>> {
        let Some(rec) = self.deleted_stack.pop() else {
            return Ok(None);
        };
        let src = format!(
            "{}.{}",
            quote_ident(&rec.original_schema),
            quote_ident(&rec.trash_name)
        );
        self.conn.execute_batch(&format!(
            "ALTER TABLE {} RENAME TO {};",
            src,
            quote_ident(&rec.original_name)
        ))?;
        Ok(Some(TableRef {
            catalog: self.primary_catalog.clone(),
            schema: rec.original_schema,
            name: rec.original_name,
            is_view: false,
            is_external: false,
        }))
    }

    /// 在当前工作台一键铺设多分区真实感中文审计示例数据（1,280 行民生补贴 + 86 行采购台账 + 核查视图）
    pub fn seed_sample_audit_workspace(&mut self) -> Result<Vec<(String, String, String)>> {
        self.create_schema("原始底册")?;
        self.create_schema("核查底稿")?;

        self.conn.execute_batch(
            r#"
            DROP VIEW IF EXISTS 核查底稿.高额发放待核线索;
            DROP TABLE IF EXISTS 原始底册.民生补贴发放明细;
            DROP TABLE IF EXISTS 原始底册.政务采购合同台账;

            CREATE TABLE 原始底册.民生补贴发放明细 AS
            SELECT
                (100000 + i)::BIGINT AS 流水号,
                (['西湖区', '上城区', '拱墅区', '滨江区', '余杭区', '萧山区'])[1 + (i % 6)] AS 所属街道,
                (['阿依古丽', '白雪', '陈建华', '邓晓雯', '冯国强', '郭静', '何志远', '李梅', '林晓东', '刘芳', '孙浩然', '王建国', '吴敏', '徐海涛', '张伟', '赵敏', '郑凯', '周涛'])[1 + (i % 18)] AS 姓名,
                '33010' || ((1 + (i % 8))::VARCHAR) || '19' || lpad((52 + (i % 45))::VARCHAR, 2, '0') || lpad((1 + (i % 12))::VARCHAR, 2, '0') || lpad((1 + (i % 28))::VARCHAR, 2, '0') || lpad(((i * 37) % 999)::VARCHAR, 3, '0') || (CASE WHEN i % 11 = 0 THEN 'X' ELSE ((i % 9)::VARCHAR) END) AS 身份证号,
                (['高龄津贴', '低保生活补助', '重度护理补贴', '公益性岗位补贴', '稳岗返还补助'])[1 + (i % 5)] AS 补贴类别,
                round(1800.0 + ((i * 173) % 14500) + (CASE WHEN i % 29 = 0 THEN 8600.0 ELSE 0.0 END), 2) AS 实发金额,
                (DATE '2026-01-05' + INTERVAL (i % 85) DAY)::DATE AS 发放日期,
                (CASE WHEN i % 29 = 0 THEN '待复核' WHEN i % 7 = 0 THEN '已抽检' ELSE '已入账' END) AS 核验状态
            FROM range(1, 12801) t(i);

            CREATE TABLE 原始底册.政务采购合同台账 AS
            SELECT
                'HT-2026-' || lpad(k::VARCHAR, 4, '0') AS 合同编号,
                (['数智政务底座升级', '基层社区安防改造', '医疗影像云归档', '智慧水务传感网', '财政绩效评估服务', '应急指挥调度终端'])[1 + (k % 6)] || '（第' || ((k % 4) + 1)::VARCHAR || '标段）' AS 项目名称,
                (['浙江远航信息技术有限公司', '杭州云枢数科股份有限公司', '江南智联系统集成有限公司', '之江宏图软件技术有限公司', '钱塘信安科技有限公司'])[1 + (k % 5)] AS 供应商名称,
                '9133010' || ((1 + (k % 8))::VARCHAR) || 'MA27' || lpad(((k * 97) % 99999)::VARCHAR, 5, '0') || 'K' AS 信用代码,
                (['陈建华', '林晓东', '苏婉清', '周涛', '吴敏'])[1 + (k % 5)] AS 经办人,
                round(125000.0 + ((k * 43700) % 1850000), 2) AS 合同金额,
                round((125000.0 + ((k * 43700) % 1850000)) * (0.4 + ((k % 6) * 0.1)), 2) AS 已付金额,
                (DATE '2026-01-10' + INTERVAL (k % 75) DAY)::DATE AS 签订日期
            FROM range(1, 87) t(k);

            CREATE VIEW 核查底稿.高额发放待核线索 AS
            SELECT
                流水号,
                所属街道,
                姓名,
                身份证号,
                补贴类别,
                实发金额,
                发放日期,
                核验状态
            FROM 原始底册.民生补贴发放明细
            WHERE 实发金额 >= 15000.0 OR 核验状态 = '待复核'
            ORDER BY 实发金额 DESC;
            "#,
        )?;
        self.sync_search_path()?;

        Ok(vec![
            (
                "原始底册".into(),
                "民生补贴发放明细".into(),
                "来自《2026Q1市民生资金发放总台账.xlsx》".into(),
            ),
            (
                "原始底册".into(),
                "政务采购合同台账".into(),
                "来自《政务采购备案导出_2026.csv》".into(),
            ),
            (
                "核查底稿".into(),
                "高额发放待核线索".into(),
                "自动筛查规则视图".into(),
            ),
        ])
    }

    pub fn execute_raw(&self, sql: &str) -> Result<()> {
        self.conn.execute_batch(sql)?;
        Ok(())
    }

    /// 将任意查询结果通过 DuckDB 原生向量化引擎导出为 CSV / Parquet / JSON
    pub fn export_query_to_file(&self, sql: &str, target_path: &Path) -> Result<()> {
        let statements = split_sql_statements(sql.trim().trim_end_matches(';'));
        let Some(last_raw) = statements.last() else {
            bail!("未识别到可导出的查询语句");
        };
        let core_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
        if !is_select_like_sql(core_sql) {
            bail!("仅支持导出查询视图结果");
        }
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let escaped = target_path.to_string_lossy().replace('\'', "''");
        let ext = target_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("csv")
            .to_ascii_lowercase();

        let copy_opts = match ext.as_str() {
            "parquet" => "(FORMAT PARQUET)",
            "json" => "(FORMAT JSON, ARRAY true)",
            _ => "(FORMAT CSV, HEADER true)",
        };

        // 若是 SUMMARIZE 等非标准子查询语句，先物化到临时表再导出
        let upper = core_sql.trim_start().to_ascii_uppercase();
        if upper.starts_with("SELECT") || upper.starts_with("WITH") || upper.starts_with("VALUES") {
            self.conn.execute_batch(&format!(
                "COPY ({}) TO '{}' {};",
                core_sql, escaped, copy_opts
            ))?;
        } else {
            self.conn.execute_batch(&format!(
                "DROP TABLE IF EXISTS temp.__aurry_export_tmp;
                 CREATE TEMP TABLE __aurry_export_tmp AS {};
                 COPY temp.__aurry_export_tmp TO '{}' {};
                 DROP TABLE IF EXISTS temp.__aurry_export_tmp;",
                core_sql, escaped, copy_opts
            ))?;
        }
        Ok(())
    }

    /// 是否有非空用户表（用于决定内存工作台关闭时是否浮现信笺确认卡）
    pub fn has_visible_tables(&self) -> bool {
        self.list_schemas()
            .map(|s| {
                s.iter()
                    .filter(|x| !x.is_external)
                    .map(|x| x.table_count)
                    .sum::<usize>()
                    > 0
            })
            .unwrap_or(false)
    }

    /// 优雅安全关机收尾：清理会话回收站与撤回快照 + 用户库强制 CHECKPOINT 合并 .wal + 内存库粉碎溢写目录
    pub fn graceful_shutdown(&mut self) {
        self.purge_shadow_tables();
        let _ = self
            .conn
            .execute_batch("DROP TABLE IF EXISTS temp.__aurry_pinyin_order;");
        if !self.kind.is_in_memory() {
            let _ = self.conn.execute_batch("CHECKPOINT;");
        }
        if let Some(dir) = self.ephemeral_spill_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    fn purge_shadow_tables(&mut self) {
        while let Some(rec) = self.deleted_stack.pop() {
            let qualified = format!(
                "{}.{}",
                quote_ident(&rec.original_schema),
                quote_ident(&rec.trash_name)
            );
            let _ = self
                .conn
                .execute_batch(&format!("DROP TABLE IF EXISTS {};", qualified));
        }
        while let Some(undo) = self.mutation_undo_stack.pop() {
            let qualified = format!(
                "{}.{}",
                quote_ident(&undo.target.schema),
                quote_ident(&undo.backup_name)
            );
            let _ = self
                .conn
                .execute_batch(&format!("DROP TABLE IF EXISTS {};", qualified));
        }
    }

    fn resolve_physical_table(&self, raw_ident: &str) -> Result<Option<TableRef>> {
        let parts: Vec<String> = raw_ident
            .split('.')
            .map(|p| p.trim().trim_matches('"').replace("\"\"", "\""))
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return Ok(None);
        }

        let mut stmt = self.conn.prepare(
            "SELECT database_name, schema_name, table_name
             FROM duckdb_tables()
             WHERE database_name NOT IN ('system', 'temp')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')",
        )?;
        let all: Vec<(String, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        for (cat, sc, tbl) in all {
            if is_internal_shadow_name(&tbl) {
                continue;
            }
            let matched = match parts.len() {
                1 => tbl == parts[0],
                2 => sc == parts[0] && tbl == parts[1],
                3 => cat == parts[0] && sc == parts[1] && tbl == parts[2],
                _ => false,
            };
            if matched {
                return Ok(Some(TableRef {
                    is_external: cat != self.primary_catalog,
                    catalog: cat,
                    schema: sc,
                    name: tbl,
                    is_view: false,
                }));
            }
        }
        Ok(None)
    }

    fn sync_search_path(&self) -> Result<()> {
        let mut stmt = self.conn.prepare(
            "SELECT schema_name FROM duckdb_schemas()
             WHERE database_name = ?1
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
             ORDER BY (schema_name = 'main') DESC, schema_name ASC",
        )?;
        let schemas: Vec<String> = stmt
            .query_map([&self.primary_catalog], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if !schemas.is_empty() {
            let joined = schemas
                .iter()
                .map(|s| s.replace('\'', "''"))
                .collect::<Vec<_>>()
                .join(",");
            let _ = self
                .conn
                .execute_batch(&format!("SET search_path = '{}';", joined));
        }
        Ok(())
    }

    fn count_visible_tables(&self, catalog: &str, schema: &str) -> Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT
               (SELECT COUNT(*) FROM duckdb_tables()
                WHERE database_name = ?1 AND schema_name = ?2
                  AND table_name NOT LIKE '__aurry_trash_%'
                  AND table_name NOT LIKE '__aurry_undo_%')
               +
               (SELECT COUNT(*) FROM duckdb_views()
                WHERE database_name = ?1 AND schema_name = ?2 AND NOT internal)",
            [catalog, schema],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as usize)
    }

    fn detect_primary_catalog(conn: &Connection) -> Option<String> {
        conn.query_row("SELECT current_database()", [], |r| r.get::<_, String>(0))
            .ok()
    }
}

impl Drop for DuckStore {
    fn drop(&mut self) {
        self.graceful_shutdown();
    }
}

pub fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn is_numeric_duck_type(dtype: &str) -> bool {
    let u = dtype.to_ascii_uppercase();
    u.contains("INT")
        || u.contains("DOUBLE")
        || u.contains("FLOAT")
        || u.contains("DECIMAL")
        || u.contains("NUMERIC")
        || u.contains("REAL")
}

fn is_text_duck_type(dtype: &str) -> bool {
    let u = dtype.to_ascii_uppercase();
    u.contains("CHAR") || u.contains("TEXT") || u.contains("STRING")
}

fn is_select_like_sql(sql: &str) -> bool {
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

fn strip_leading_sql_comments(mut s: &str) -> &str {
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
fn parse_single_table_mutation(sql: &str) -> Option<(MutationKind, usize, usize, String, bool)> {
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
    let has_alias = match kind {
        MutationKind::Update => !rest_upper.starts_with("SET ") && !rest_upper.starts_with("SET\n") && !rest_upper.starts_with("SET\t"),
        MutationKind::Delete => {
            !rest_upper.is_empty()
                && !rest_upper.starts_with("WHERE ")
                && !rest_upper.starts_with("WHERE\n")
                && !rest_upper.starts_with("USING ")
                && !rest_upper.starts_with("RETURNING ")
        }
    };

    Some((kind, target_start, target_end, raw_target, has_alias))
}

fn value_ref_to_string(v: Option<ValueRef<'_>>) -> Option<String> {
    let v = v?;
    match v {
        ValueRef::Null => None,
        ValueRef::Boolean(b) => Some(if b { "true".into() } else { "false".into() }),
        ValueRef::TinyInt(n) => Some(n.to_string()),
        ValueRef::SmallInt(n) => Some(n.to_string()),
        ValueRef::Int(n) => Some(n.to_string()),
        ValueRef::BigInt(n) => Some(n.to_string()),
        ValueRef::HugeInt(n) => Some(n.to_string()),
        ValueRef::UTinyInt(n) => Some(n.to_string()),
        ValueRef::USmallInt(n) => Some(n.to_string()),
        ValueRef::UInt(n) => Some(n.to_string()),
        ValueRef::UBigInt(n) => Some(n.to_string()),
        ValueRef::Float(f) => Some(format!("{}", f)),
        ValueRef::Double(f) => Some(format!("{}", f)),
        ValueRef::Decimal(d) => Some(d.to_string()),
        ValueRef::Date32(days) => {
            let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)?;
            let dt = epoch.checked_add_signed(chrono::Duration::days(days as i64))?;
            Some(dt.format("%Y-%m-%d").to_string())
        }
        ValueRef::Text(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => Some(format!("<BLOB {} B>", bytes.len())),
        other => Some(format!("{:?}", other)),
    }
}

fn split_sql_statements(sql: &str) -> Vec<String> {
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
