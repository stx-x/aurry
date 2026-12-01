use std::path::{Path, PathBuf};
use std::time::Instant;
use anyhow::{Context, Result, bail};
use aurry_proto::{
    FolioTableCard, SchemaSection, SensitivityLevel, SheetColumn, SheetPage, TableRef,
    WorkspaceKind,
};
use duckdb::Connection;
use duckdb::types::ValueRef;
use uuid::Uuid;

use crate::cn_format::{classify_column_sensitivity, soften_secret_preview};

const TRASH_PREFIX: &str = "__aurry_trash_";

#[derive(Debug, Clone)]
struct DeletedRecord {
    original_schema: String,
    original_name: String,
    trash_name: String,
}

/// DuckDB 业务分析主核（严格隔离 `:memory:` 无痕工作台与用户 `.duckdb` 文件）
pub struct DuckStore {
    conn: Connection,
    kind: WorkspaceKind,
    primary_catalog: String,
    ephemeral_spill_dir: Option<PathBuf>,
    deleted_stack: Vec<DeletedRecord>,
    trash_seq: u64,
}

impl DuckStore {
    /// 启动纯内存工作台（配备独立受控溢写沙盒目录，Drop 时物理清零）
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("初始化内存工作台失败")?;
        let spill_dir = std::env::temp_dir().join(format!("aurry-v4-mem-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&spill_dir)?;
        let escaped = spill_dir.to_string_lossy().replace('\'', "''");
        let _ = conn.execute_batch(&format!("SET temp_directory = '{}';", escaped));

        let primary_catalog = Self::detect_primary_catalog(&conn).unwrap_or_else(|| "memory".into());
        Ok(Self {
            conn,
            kind: WorkspaceKind::InMemory,
            primary_catalog,
            ephemeral_spill_dir: Some(spill_dir),
            deleted_stack: Vec::new(),
            trash_seq: 0,
        })
    }

    /// 打开或新建用户持久化 `.duckdb` 数据库文件
    pub fn open_user_file(path: &Path, create: bool) -> Result<Self> {
        if !create && !path.exists() {
            bail!("未找到数据库文件：{}", path.display());
        }
        if let Some(parent) = path.parent() && !parent.as_os_str().is_empty() {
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
            trash_seq: 0,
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
        self.purge_trash_tables();
        if target_path.exists() {
            std::fs::remove_file(target_path)?;
        }
        if let Some(parent) = target_path.parent() && !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
        let escaped = target_path.to_string_lossy().replace('\'', "''");
        let mem_cat = quote_ident(&self.primary_catalog);
        self.conn.execute_batch(&format!(
            "ATTACH '{}' AS __aurry_save_target;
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
        let chosen_alias = alias
            .map(str::to_string)
            .unwrap_or_else(|| {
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
        self.conn
            .execute_batch(&format!("CREATE SCHEMA IF NOT EXISTS {};", quote_ident(trimmed)))?;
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
            if name.starts_with(TRASH_PREFIX) {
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
    ) -> Result<FolioTableCard> {
        let qualified = table_ref.qualified_sql();

        // 1. 精确行数
        let row_count: u64 = self
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {}", qualified), [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|v| v.max(0) as u64)
            .unwrap_or(0);

        // 2. 列信息与前 3 行 × 3 列微缩剪影采样
        let cols = self.describe_columns(&table_ref).unwrap_or_default();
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

        if !cols.is_empty() {
            if let Ok(mut stmt) = self
                .conn
                .prepare(&format!("SELECT * FROM {} LIMIT 5", qualified))
                && let Ok(mut rows) = stmt.query([])
            {
                let mut r_idx = 0usize;
                while let Ok(Some(row)) = rows.next() {
                    for c_i in 0..cols.len() {
                        if let Some(s) = value_ref_to_string(row.get_ref(c_i).ok()) {
                            col_samples[c_i].push(s);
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
        }

        // 3. 涉密列识别与缩略图柔化掩码
        let mut has_secret_columns = false;
        let mut secret_mask_flags = vec![false; preview_cols.len()];
        for (idx, col) in cols.iter().enumerate() {
            let level = classify_column_sensitivity(&col.name, &col_samples[idx]);
            if level == SensitivityLevel::Secret {
                has_secret_columns = true;
                if idx < secret_mask_flags.len() {
                    secret_mask_flags[idx] = true;
                }
            }
        }
        for row in &mut preview_rows {
            for (c_i, cell) in row.iter_mut().enumerate() {
                if secret_mask_flags.get(c_i).copied().unwrap_or(false) && cell != "—" {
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
            preview_rows,
            provenance,
        })
    }

    pub fn describe_columns(&self, table_ref: &TableRef) -> Result<Vec<SheetColumn>> {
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
            let sensitivity = classify_column_sensitivity(&name, &[]);
            out.push(SheetColumn {
                name,
                data_type,
                is_numeric,
                sensitivity,
            });
        }
        Ok(out)
    }

    /// 执行全屏数据账册查询（支持多语句脚本 + 滑动窗口分页）
    pub fn query_sheet_page(
        &self,
        sql: &str,
        summary_tag: Option<String>,
        offset: u64,
        limit: u64,
    ) -> Result<SheetPage> {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            bail!("SQL 不能为空");
        }
        let started = Instant::now();

        // 若包含分号分隔的前置 DDL/DML 语句，先顺序执行前置语句
        let statements = split_sql_statements(trimmed);
        if statements.is_empty() {
            bail!("未识别到有效 SQL 语句");
        }
        for init_stmt in &statements[..statements.len() - 1] {
            self.conn.execute_batch(init_stmt)?;
        }
        let last_sql = statements.last().unwrap().trim().trim_end_matches(';');

        let upper = last_sql.to_ascii_uppercase();
        let is_select_like = upper.starts_with("SELECT")
            || upper.starts_with("WITH")
            || upper.starts_with("VALUES")
            || upper.starts_with("DESCRIBE")
            || upper.starts_with("SUMMARIZE")
            || upper.starts_with("SHOW")
            || upper.starts_with("PRAGMA");

        if !is_select_like {
            self.conn.execute_batch(last_sql)?;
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
            });
        }

        // 获取列结构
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
            for i in 0..col_len {
                let val = value_ref_to_string(r.get_ref(i).ok());
                if samples[i].len() < 12 && let Some(ref s) = val {
                    samples[i].push(s.clone());
                }
                row_vals.push(val);
            }
            rows.push(row_vals);
        }

        for (i, col) in columns.iter_mut().enumerate() {
            col.sensitivity = classify_column_sensitivity(&col.name, &samples[i]);
        }

        Ok(SheetPage {
            sql: sql.to_string(),
            summary_tag,
            columns,
            rows,
            total_rows,
            offset,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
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
    pub fn move_table_to_schema(&mut self, table: &TableRef, target_schema: &str) -> Result<TableRef> {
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
        self.trash_seq += 1;
        let trash_name = format!("{}{}_{}", TRASH_PREFIX, self.trash_seq, table.name);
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

    pub fn execute_raw(&self, sql: &str) -> Result<()> {
        self.conn.execute_batch(sql)?;
        Ok(())
    }

    /// 是否有非空用户表（用于决定内存工作台关闭时是否浮现信笺确认卡）
    pub fn has_visible_tables(&self) -> bool {
        self.list_schemas()
            .map(|s| s.iter().filter(|x| !x.is_external).map(|x| x.table_count).sum::<usize>() > 0)
            .unwrap_or(false)
    }

    /// 优雅安全关机收尾：清理会话回收站 + 用户库强制 CHECKPOINT 合并 .wal + 内存库粉碎溢写目录
    pub fn graceful_shutdown(&mut self) {
        self.purge_trash_tables();
        if !self.kind.is_in_memory() {
            let _ = self.conn.execute_batch("CHECKPOINT;");
        }
        if let Some(dir) = self.ephemeral_spill_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    fn purge_trash_tables(&mut self) {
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
               (SELECT COUNT(*) FROM duckdb_tables() WHERE database_name = ?1 AND schema_name = ?2 AND table_name NOT LIKE '__aurry_trash_%')
               +
               (SELECT COUNT(*) FROM duckdb_views() WHERE database_name = ?1 AND schema_name = ?2 AND NOT internal)",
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
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
            }
            cur.clear();
            continue;
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}
