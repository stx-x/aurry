use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use arc_swap::ArcSwap;
use aurry_proto::{
    ActiveColumnFilter, AssetClassificationItem, ColumnProfile, ColumnProfileKind, CompletionKind,
    DistributionBucket, ExportOptions, ExportReceipt, FolioTableCard, ImportConflictPolicy,
    MutationCellDiff, MutationDiffRow, MutationKind, MutationPreview, NumericProfileMetrics,
    SchemaCompletionItem, SchemaSection, SensitivityLevel, SheetColumn, SheetPage, SortState,
    StagedImportTable, TableRef, TemporalGranularity, TemporalProfileMetrics, TextLengthMetrics,
    WorkspaceKind,
};
use duckdb::types::ValueRef;
use duckdb::{Connection, InterruptHandle};
use parking_lot::Mutex;
use uuid::Uuid;

use crate::cn_format::{
    classify_column_sensitivity, classify_column_sensitivity_with_reason, compare_zh_pinyin, has_cjk,
    pinyin_full, pinyin_initials, soften_secret_preview,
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

/// 与主写连接共享同一底层 DuckDB（同时兼容 `:memory:` 与 `.duckdb` 文件）的双通道只读并发池：
/// - `ui_conn`：专供 GPUI 表格视口分页与异步精确行数校准，支持滚动切换时毫秒级物理中断
/// - `agent_conn`：专供后台 Agent / Python Workbench 只读 SQL 查询，绝不阻塞 UI 主线程与视口滚动
pub struct DuckReadConnections {
    ui_conn: Mutex<Connection>,
    ui_interrupt: Arc<InterruptHandle>,
    agent_conn: Mutex<Connection>,
    agent_interrupt: Arc<InterruptHandle>,
}

impl DuckReadConnections {
    pub fn from_primary(primary: &Connection) -> Result<Self> {
        let ui_conn = primary
            .try_clone()
            .context("派生 UI 并发只读 DuckDB 连接失败")?;
        let ui_interrupt = ui_conn.interrupt_handle();
        let agent_conn = primary
            .try_clone()
            .context("派生 Agent 并发只读 DuckDB 连接失败")?;
        let agent_interrupt = agent_conn.interrupt_handle();
        Ok(Self {
            ui_conn: Mutex::new(ui_conn),
            ui_interrupt,
            agent_conn: Mutex::new(agent_conn),
            agent_interrupt,
        })
    }

    pub fn empty_fallback() -> Result<Self> {
        let mem = Connection::open_in_memory()?;
        Self::from_primary(&mem)
    }

    pub fn interrupt_ui(&self) {
        self.ui_interrupt.interrupt();
    }

    pub fn interrupt_agent(&self) {
        self.agent_interrupt.interrupt();
    }

    pub fn sync_search_path(&self, joined_schemas: &str) {
        let sql = format!("SET search_path = '{}';", joined_schemas);
        if let Some(conn) = self.ui_conn.try_lock() {
            let _ = conn.execute_batch(&sql);
        }
        if let Some(conn) = self.agent_conn.try_lock() {
            let _ = conn.execute_batch(&sql);
        }
    }

    /// 千万行极速视口分页：
    /// - 纯物理表（`direct_table_sql = Some(...)`）优先走 DuckDB 原生 `rowid` O(1) 区间直读，跳至第 999 万行 < 15ms；
    /// - 若表存在 DELETE 空洞导致返回行数不足且未到表尾，自动透明回退至 `LIMIT / OFFSET` 确保 100% 精准。
    pub fn fetch_sheet_window_fast(
        &self,
        sql: &str,
        direct_table_sql: Option<&str>,
        col_len: usize,
        offset: u64,
        limit: u64,
        total_rows: u64,
    ) -> Result<Vec<Vec<Option<String>>>> {
        let limit = limit.max(1);
        let conn = self.ui_conn.lock();

        if let Some(tbl_q) = direct_table_sql {
            let end_rowid = offset.saturating_add(limit);
            let rowid_sql = format!(
                "SELECT * FROM {} WHERE rowid >= {} AND rowid < {}",
                tbl_q, offset, end_rowid
            );
            if let Ok(mut stmt) = conn.prepare(&rowid_sql)
                && let Ok(mut raw_rows) = stmt.query([])
            {
                let mut rows = Vec::with_capacity(limit.min(512) as usize);
                while let Ok(Some(r)) = raw_rows.next() {
                    let mut row_vals = Vec::with_capacity(col_len);
                    for i in 0..col_len {
                        row_vals.push(value_ref_to_string(r.get_ref(i).ok()));
                    }
                    rows.push(row_vals);
                }
                let expected = total_rows.saturating_sub(offset).min(limit) as usize;
                // 若物理表连续无空洞（或刚到表尾），直接命中 O(1) 快路！
                if rows.len() >= expected || offset == 0 && !rows.is_empty() {
                    return Ok(rows);
                }
            }
        }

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
            last_sql, limit, offset
        );
        let mut stmt = conn.prepare(&paged_sql)?;
        let mut raw_rows = stmt.query([])?;
        let mut rows = Vec::with_capacity(limit.min(512) as usize);
        while let Some(r) = raw_rows.next()? {
            let mut row_vals = Vec::with_capacity(col_len);
            for i in 0..col_len {
                row_vals.push(value_ref_to_string(r.get_ref(i).ok()));
            }
            rows.push(row_vals);
        }
        Ok(rows)
    }

    /// v4.5.1 超宽大表（200万行×200列）极速 2D 瓦片取窗：
    /// 仅投影当前屏幕可视列组 `projected_cols`（24 列而非全 200 列，跳过 88% 列段解压与堆分配！）；
    /// - 若存在 `view_rid_table`（筛选/排序视图的有序 `rowid` 索引表），直接定位目标页 64~128 个 `rowid` 并回表取可视列，彻底免去反复重排 200 万行！
    /// - 若为物理表直开（`direct_table_sql`），走 DuckDB 原生 `rowid` O(1) 区间直读 + 列裁剪；
    /// - 普通自定义 SQL 视图走列投影 `LIMIT / OFFSET`。
    #[allow(clippy::too_many_arguments)]
    pub fn fetch_sheet_tile_projected(
        &self,
        sql: &str,
        direct_table_sql: Option<&str>,
        view_rid_table: Option<&str>,
        projected_cols: &[String],
        offset: u64,
        limit: u64,
        total_rows: u64,
    ) -> Result<Vec<Vec<Option<String>>>> {
        let limit = limit.max(1);
        if projected_cols.is_empty() {
            return Ok(Vec::new());
        }
        let col_len = projected_cols.len();
        let proj_expr = projected_cols
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Vec<_>>()
            .join(", ");
        let conn = self.ui_conn.lock();

        // 通道 1：物理表经筛选/排序后的有序 rowid 索引表（O(1) 定位页内 rowid + 仅投影可视 24 列回表，毫秒级！）
        if let (Some(tbl_q), Some(rid_tbl)) = (direct_table_sql, view_rid_table) {
            let end_pos = offset.saturating_add(limit);
            let rid_sql = format!(
                "SELECT __src_rid FROM {} WHERE rowid >= {} AND rowid < {}",
                rid_tbl, offset, end_pos
            );
            if let Ok(mut rid_stmt) = conn.prepare(&rid_sql)
                && let Ok(rid_iter) = rid_stmt.query_map([], |r| r.get::<_, i64>(0))
            {
                let rids: Vec<i64> = rid_iter.flatten().collect();
                if rids.is_empty() {
                    return Ok(Vec::new());
                }
                let mut pos_map: HashMap<i64, Vec<usize>> = HashMap::with_capacity(rids.len());
                let mut min_rid = i64::MAX;
                let mut max_rid = i64::MIN;
                let mut in_list = String::with_capacity(rids.len() * 10);
                for (pos, &rid) in rids.iter().enumerate() {
                    if rid < min_rid {
                        min_rid = rid;
                    }
                    if rid > max_rid {
                        max_rid = rid;
                    }
                    if pos > 0 {
                        in_list.push(',');
                    }
                    in_list.push_str(&rid.to_string());
                    pos_map.entry(rid).or_default().push(pos);
                }
                let fetch_sql = format!(
                    "SELECT rowid, {} FROM {} WHERE rowid >= {} AND rowid <= {} AND rowid IN ({})",
                    proj_expr, tbl_q, min_rid, max_rid, in_list
                );
                if let Ok(mut stmt) = conn.prepare(&fetch_sql)
                    && let Ok(mut raw_rows) = stmt.query([])
                {
                    let mut ordered: Vec<Option<Vec<Option<String>>>> = vec![None; rids.len()];
                    while let Ok(Some(r)) = raw_rows.next() {
                        if let Ok(rid) = r.get::<_, i64>(0)
                            && let Some(slots) = pos_map.get(&rid)
                        {
                            let mut row_vals = Vec::with_capacity(col_len);
                            for i in 0..col_len {
                                row_vals.push(value_ref_to_string(r.get_ref(i + 1).ok()));
                            }
                            for &slot in slots {
                                ordered[slot] = Some(row_vals.clone());
                            }
                        }
                    }
                    let out: Vec<Vec<Option<String>>> = ordered.into_iter().flatten().collect();
                    if !out.is_empty() {
                        return Ok(out);
                    }
                }
            }
        }

        // 通道 2：纯物理表直开（无筛选/排序），rowid O(1) 区间直读 + 仅投影可视 24 列
        if let Some(tbl_q) = direct_table_sql
            && view_rid_table.is_none()
        {
            let end_rowid = offset.saturating_add(limit);
            let rowid_sql = format!(
                "SELECT {} FROM {} WHERE rowid >= {} AND rowid < {}",
                proj_expr, tbl_q, offset, end_rowid
            );
            if let Ok(mut stmt) = conn.prepare(&rowid_sql)
                && let Ok(mut raw_rows) = stmt.query([])
            {
                let mut rows = Vec::with_capacity(limit.min(512) as usize);
                while let Ok(Some(r)) = raw_rows.next() {
                    let mut row_vals = Vec::with_capacity(col_len);
                    for i in 0..col_len {
                        row_vals.push(value_ref_to_string(r.get_ref(i).ok()));
                    }
                    rows.push(row_vals);
                }
                let expected = total_rows.saturating_sub(offset).min(limit) as usize;
                if rows.len() >= expected || (offset == 0 && !rows.is_empty()) {
                    return Ok(rows);
                }
            }
        }

        // 通道 3：自定义查询或含 DELETE 空洞回退，仍然仅投影可视列
        let statements = split_sql_statements(sql.trim().trim_end_matches(';'));
        let Some(last_raw) = statements.last() else {
            return Ok(Vec::new());
        };
        let last_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
        if !is_select_like_sql(last_sql) {
            return Ok(Vec::new());
        }
        let paged_sql = format!(
            "SELECT {} FROM ({}) AS __aurry_w LIMIT {} OFFSET {}",
            proj_expr, last_sql, limit, offset
        );
        let mut stmt = conn.prepare(&paged_sql)?;
        let mut raw_rows = stmt.query([])?;
        let mut rows = Vec::with_capacity(limit.min(512) as usize);
        while let Some(r) = raw_rows.next()? {
            let mut row_vals = Vec::with_capacity(col_len);
            for i in 0..col_len {
                row_vals.push(value_ref_to_string(r.get_ref(i).ok()));
            }
            rows.push(row_vals);
        }
        Ok(rows)
    }

    /// 后台异步精确校准查询总行数，并对中大型 SQL 视图 / 复杂查询自动在 `__aurry_scratch.__aurry_view_mat` 中建立内存加速快照：
    /// - 若视图/查询规模 `256 < rows` 且总单元格数 `<= 6,000,000`（如 30 万行 × 20 列），一次物化至内存后全部翻页、排序、筛选均降为 O(1) 毫秒级；
    /// - 若视图超大规模（如 200 万行 × 200 列），跳过全量物化，保持 24 列裁剪投影直推下沉，避免爆内存。
    pub fn count_and_accelerate_view(
        &self,
        sql: &str,
        direct_table_sql: Option<&str>,
        col_count: usize,
    ) -> Result<(u64, Option<String>)> {
        let statements = split_sql_statements(sql.trim().trim_end_matches(';'));
        let Some(last_raw) = statements.last() else {
            return Ok((0, None));
        };
        let last_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
        if !is_select_like_sql(last_sql) {
            return Ok((0, None));
        }
        let conn = self.ui_conn.lock();
        let exact: u64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM ({}) AS __aurry_cnt", last_sql),
                [],
                |r| r.get::<_, i64>(0),
            )?
            .max(0) as u64;

        let mut accelerated: Option<String> = None;
        if direct_table_sql.is_none()
            && exact > 256
            && exact.saturating_mul(col_count.max(1) as u64) <= 6_000_000
        {
            let mat_tbl = "__aurry_scratch.__aurry_view_mat";
            if conn
                .execute_batch(&format!(
                    "CREATE OR REPLACE TABLE {} AS {};",
                    mat_tbl, last_sql
                ))
                .is_ok()
            {
                accelerated = Some(mat_tbl.to_string());
            }
        }
        Ok((exact, accelerated))
    }

    /// 后台异步精确校准查询总行数（运行于 `ui_conn`，完全不阻断主线程开表）
    pub fn count_query_rows_exact(&self, sql: &str) -> Result<u64> {
        let statements = split_sql_statements(sql.trim().trim_end_matches(';'));
        let Some(last_raw) = statements.last() else {
            return Ok(0);
        };
        let last_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
        if !is_select_like_sql(last_sql) {
            return Ok(0);
        }
        let conn = self.ui_conn.lock();
        let n: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM ({}) AS __aurry_cnt", last_sql),
            [],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as u64)
    }

    /// 供后台 Agent / Python Workbench 并发执行只读 SQL（使用独立 `agent_conn`，完全不拿 `Mutex<WorkbenchKernel>`！
    /// 并且对普通查询使用 `LIMIT N+1` 探针取代强制千万行 `SELECT COUNT(*)`，既极速又防大表卡死）
    pub fn query_readonly_on_agent(
        &self,
        sql: &str,
        max_rows: u64,
        col_highest_sens: &HashMap<String, SensitivityLevel>,
    ) -> Result<SheetPage> {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            bail!("SQL 不能为空");
        }
        let started = Instant::now();
        let statements = split_sql_statements(trimmed);
        let Some(last_raw) = statements.last() else {
            bail!("未识别到有效查询语句");
        };
        let last_sql = strip_leading_sql_comments(last_raw.trim().trim_end_matches(';'));
        if !is_select_like_sql(last_sql) {
            bail!("只读分析通道仅支持 SELECT / WITH / DESCRIBE / SUMMARIZE 查询");
        }

        let conn = self.agent_conn.lock();
        let mut desc_stmt = conn.prepare(&format!("DESCRIBE ({})", last_sql))?;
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

        let probe_limit = max_rows.clamp(1, 100_000);
        let paged_sql = format!(
            "SELECT * FROM ({}) AS __aurry_ag LIMIT {}",
            last_sql,
            probe_limit + 1
        );
        let mut stmt = conn.prepare(&paged_sql)?;
        let mut raw_rows = stmt.query([])?;
        let col_len = columns.len();
        let mut rows = Vec::new();
        let mut samples: Vec<Vec<String>> = vec![Vec::new(); col_len];
        let mut has_more = false;

        while let Some(r) = raw_rows.next()? {
            if rows.len() >= probe_limit as usize {
                has_more = true;
                break;
            }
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
            col.sensitivity = col_highest_sens
                .get(&col.name)
                .copied()
                .unwrap_or_else(|| classify_column_sensitivity(&col.name, &samples[i]));
        }

        let total_rows = rows.len() as u64;
        Ok(SheetPage {
            sql: sql.to_string(),
            summary_tag: Some("AI 并发只读分析".into()),
            columns,
            rows,
            total_rows,
            offset: 0,
            elapsed_ms: started.elapsed().as_millis() as u64,
            sort_states: Vec::new(),
            active_filters: Vec::new(),
            direct_table_sql: None,
            view_rid_table: None,
            row_count_estimated: has_more,
        })
    }
}

/// DuckDB 业务分析主核（严格隔离 `:memory:` 无痕工作台与用户 `.duckdb` 文件 + 双通道只读并发池）
pub struct DuckStore {
    conn: Connection,
    read_pool: Arc<ArcSwap<DuckReadConnections>>,
    kind: WorkspaceKind,
    primary_catalog: String,
    ephemeral_spill_dir: Option<PathBuf>,
    deleted_stack: Vec<DeletedRecord>,
    mutation_undo_stack: Vec<UndoMutationRecord>,
    shadow_seq: u64,
}

impl DuckStore {
    /// 为 DuckDB 实例配置线程预留（保留 2 核给 OS 与 GPUI 120 FPS 主线程，防止千万行大查询卡死系统）
    /// 并挂载跨连接共享的纯内存暂存库 `__aurry_scratch`（绝不污染用户 `.duckdb` 落盘文件）
    fn configure_duck_runtime(conn: &Connection) {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let duck_threads = cpus.saturating_sub(2).clamp(2, 8);
        let _ = conn.execute_batch(&format!(
            "SET threads = {};
             ATTACH IF NOT EXISTS ':memory:' AS __aurry_scratch;",
            duck_threads
        ));
    }

    /// 启动纯内存工作台（配备独立受控溢写沙盒目录，Drop 时物理清零）
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("初始化内存工作台失败")?;
        Self::configure_duck_runtime(&conn);
        let spill_dir = std::env::temp_dir().join(format!("aurry-v4-mem-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&spill_dir)?;
        let escaped = spill_dir.to_string_lossy().replace('\'', "''");
        let _ = conn.execute_batch(&format!("SET temp_directory = '{}';", escaped));

        let primary_catalog =
            Self::detect_primary_catalog(&conn).unwrap_or_else(|| "memory".into());
        let read_pool = Arc::new(ArcSwap::from_pointee(DuckReadConnections::from_primary(
            &conn,
        )?));
        Ok(Self {
            conn,
            read_pool,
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
        Self::configure_duck_runtime(&conn);
        let primary_catalog = Self::detect_primary_catalog(&conn).unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("main_db")
                .to_string()
        });
        let read_pool = Arc::new(ArcSwap::from_pointee(DuckReadConnections::from_primary(
            &conn,
        )?));

        let store = Self {
            conn,
            read_pool,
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

    pub fn read_pool(&self) -> Arc<ArcSwap<DuckReadConnections>> {
        Arc::clone(&self.read_pool)
    }

    pub fn refresh_read_pool(&self) {
        if let Ok(next) = DuckReadConnections::from_primary(&self.conn) {
            self.read_pool.store(Arc::new(next));
        }
    }

    /// O(1) 从 `duckdb_tables()` 元数据读取单张物理表的估算行数（千万行表耗时 < 0.2ms）
    pub fn estimated_table_rows(&self, table: &TableRef) -> Option<u64> {
        if table.is_view {
            return None;
        }
        self.conn
            .query_row(
                "SELECT estimated_size FROM duckdb_tables()
                 WHERE database_name = ?1 AND schema_name = ?2 AND table_name = ?3
                 LIMIT 1",
                [&table.catalog, &table.schema, &table.name],
                |r| r.get::<_, i64>(0),
            )
            .ok()
            .map(|n| n.max(0) as u64)
            .filter(|&n| n > 0)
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
        self.refresh_read_pool();
        Ok(chosen_alias)
    }

    pub fn detach_external(&mut self, alias: &str) -> Result<()> {
        if alias == self.primary_catalog {
            bail!("不能卸载当前主工作空间");
        }
        self.conn
            .execute_batch(&format!("DETACH {};", quote_ident(alias)))?;
        self.refresh_read_pool();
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
             WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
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

    /// 一次系统表查询拉取当前库全部可见表的列清单（消除百表 N+1 DESCRIBE 瓶颈）
    fn batch_columns_by_table(&self) -> HashMap<(String, String, String), Vec<(String, String)>> {
        let mut map: HashMap<(String, String, String), Vec<(String, String)>> = HashMap::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT database_name, schema_name, table_name, column_name, data_type
             FROM duckdb_columns()
             WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
             ORDER BY database_name, schema_name, table_name, column_index",
        ) && let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        }) {
            for (db, sc, tbl, col, dtype) in rows.flatten() {
                if is_internal_shadow_name(&tbl) {
                    continue;
                }
                map.entry((db, sc, tbl)).or_default().push((col, dtype));
            }
        }
        map
    }

    /// 极速判断当前库是否仅含唯一一张可见表（用于打开单表库时自动直达，避免触发百表全量扫描）
    pub fn single_visible_table_if_only_one(&self) -> Option<TableRef> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT database_name, schema_name, table_name, FALSE AS is_view
                 FROM duckdb_tables()
                 WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
                   AND schema_name NOT IN ('information_schema', 'pg_catalog')
                 UNION ALL
                 SELECT database_name, schema_name, view_name AS table_name, TRUE AS is_view
                 FROM duckdb_views()
                 WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
                   AND schema_name NOT IN ('information_schema', 'pg_catalog')
                   AND NOT internal",
            )
            .ok()?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })
            .ok()?;
        let mut found: Option<TableRef> = None;
        for (catalog, schema, name, is_view) in rows.flatten() {
            if is_internal_shadow_name(&name) {
                continue;
            }
            if found.is_some() {
                return None;
            }
            let is_external = catalog != self.primary_catalog;
            found = Some(TableRef {
                catalog,
                schema,
                name,
                is_view,
                is_external,
            });
        }
        found
    }

    /// 单趟批量加载 Schema 分区、画卷表卡片与 SQL 智能补全词条（百表冷加载从秒级压至数十毫秒）
    pub fn load_catalog_bundle(
        &self,
        provenance_lookup: impl Fn(&str, &str) -> Option<String>,
        sensitivity_override: impl Fn(&str, &str, &str) -> Option<SensitivityLevel>,
    ) -> Result<(
        Vec<SchemaSection>,
        Vec<FolioTableCard>,
        Vec<SchemaCompletionItem>,
    )> {
        let mut tbl_stmt = self.conn.prepare(
            "SELECT database_name, schema_name, table_name, column_count, estimated_size, FALSE AS is_view
             FROM duckdb_tables()
             WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
             UNION ALL
             SELECT database_name, schema_name, view_name AS table_name, column_count, 0 AS estimated_size, TRUE AS is_view
             FROM duckdb_views()
             WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
               AND NOT internal
             ORDER BY 1, 2, 3",
        )?;

        let raw_items: Vec<(String, String, String, usize, u64, bool)> = tbl_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3).unwrap_or(0).max(0) as usize,
                    r.get::<_, i64>(4).unwrap_or(0).max(0) as u64,
                    r.get::<_, bool>(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut schema_counts: HashMap<(String, String), usize> = HashMap::new();
        for (catalog, schema, name, _, _, _) in &raw_items {
            if !is_internal_shadow_name(name) {
                *schema_counts
                    .entry((catalog.clone(), schema.clone()))
                    .or_default() += 1;
            }
        }

        let mut sc_stmt = self.conn.prepare(
            "SELECT database_name, schema_name
             FROM duckdb_schemas()
             WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
             ORDER BY (database_name = ?1) DESC, (schema_name = 'main') DESC, schema_name ASC",
        )?;
        let sc_rows = sc_stmt.query_map([&self.primary_catalog], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut schemas = Vec::new();
        for pair in sc_rows {
            let (catalog, schema) = pair?;
            let is_external = catalog != self.primary_catalog;
            let count = schema_counts
                .get(&(catalog.clone(), schema.clone()))
                .copied()
                .unwrap_or(0);
            if is_external && schema != "main" && count == 0 {
                continue;
            }
            schemas.push(SchemaSection {
                catalog,
                name: schema,
                is_external,
                table_count: count,
            });
        }

        let cols_map = self.batch_columns_by_table();

        let mut cards = Vec::with_capacity(raw_items.len());
        let mut completions = Vec::with_capacity(raw_items.len() * 6);
        for sc in &schemas {
            if sc.name != "main" {
                completions.push(SchemaCompletionItem {
                    kind: CompletionKind::Schema,
                    display_name: sc.name.clone(),
                    insert_sql: quote_ident(&sc.name),
                    context_hint: format!("分区 · {} 张表", sc.table_count),
                    pinyin_initials: pinyin_initials(&sc.name),
                    pinyin_full: pinyin_full(&sc.name),
                });
            }
        }

        for (catalog, schema, name, fallback_col_count, est_rows, is_view) in raw_items {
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

            let raw_cols = cols_map
                .get(&(catalog, schema.clone(), name.clone()))
                .cloned();
            let cols: Vec<SheetColumn> = if let Some(rc) = raw_cols {
                rc.into_iter()
                    .map(|(cname, data_type)| {
                        let is_numeric = is_numeric_duck_type(&data_type);
                        let sensitivity = sensitivity_override(&schema, &name, &cname)
                            .unwrap_or_else(|| classify_column_sensitivity(&cname, &[]));
                        SheetColumn {
                            name: cname,
                            data_type,
                            is_numeric,
                            sensitivity,
                        }
                    })
                    .collect()
            } else {
                self.describe_columns(&table_ref, |col_name| {
                    sensitivity_override(&schema, &name, col_name)
                })
                .unwrap_or_default()
            };

            completions.push(SchemaCompletionItem {
                kind: CompletionKind::Table,
                display_name: name.clone(),
                insert_sql: table_ref.qualified_sql(),
                context_hint: if schema == "main" {
                    if is_view { "视图".into() } else { "数据表".into() }
                } else {
                    format!("{} 分区", schema)
                },
                pinyin_initials: pinyin_initials(&name),
                pinyin_full: pinyin_full(&name),
            });
            for col in &cols {
                completions.push(SchemaCompletionItem {
                    kind: CompletionKind::Column,
                    display_name: col.name.clone(),
                    insert_sql: quote_ident(&col.name),
                    context_hint: format!("{} · {}", name, col.short_type_badge()),
                    pinyin_initials: pinyin_initials(&col.name),
                    pinyin_full: pinyin_full(&col.name),
                });
            }

            let card = self.build_folio_card_with_cols(
                table_ref,
                cols,
                fallback_col_count,
                est_rows,
                provenance_lookup(&schema, &name),
                |col_name| sensitivity_override(&schema, &name, col_name),
            )?;
            cards.push(card);
        }

        Ok((schemas, cards, completions))
    }

    /// 涉密治理中心「库表密级雷达」：扫描全库字段密级、命中规则原因与柔化样本（涉密与敏感优先排序）
    pub fn scan_asset_classification(
        &self,
        sens_override: impl Fn(&str, &str, &str) -> Option<SensitivityLevel>,
    ) -> Result<Vec<AssetClassificationItem>> {
        let mut tbl_stmt = self.conn.prepare(
            "SELECT database_name, schema_name, table_name, FALSE AS is_view
             FROM duckdb_tables()
             WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
             UNION ALL
             SELECT database_name, schema_name, view_name AS table_name, TRUE AS is_view
             FROM duckdb_views()
             WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
               AND schema_name NOT IN ('information_schema', 'pg_catalog')
               AND NOT internal
             ORDER BY 1, 2, 3",
        )?;
        let raw_tbls: Vec<(String, String, String, bool)> = tbl_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let cols_map = self.batch_columns_by_table();
        let mut items = Vec::new();

        for (catalog, schema, name, is_view) in raw_tbls {
            if is_internal_shadow_name(&name) {
                continue;
            }
            let is_external = catalog != self.primary_catalog;
            let tref = TableRef {
                catalog: catalog.clone(),
                schema: schema.clone(),
                name: name.clone(),
                is_view,
                is_external,
            };
            let Some(cols) = cols_map.get(&(catalog, schema.clone(), name.clone())) else {
                continue;
            };
            let sample_cols = cols.len().min(12);
            let mut col_samples: Vec<Vec<String>> = vec![Vec::new(); sample_cols];
            if sample_cols > 0 {
                let proj = cols
                    .iter()
                    .take(sample_cols)
                    .map(|(cn, _)| quote_ident(cn))
                    .collect::<Vec<_>>()
                    .join(", ");
                if let Ok(mut st) = self
                    .conn
                    .prepare(&format!("SELECT {} FROM {} LIMIT 3", proj, tref.qualified_sql()))
                    && let Ok(mut rows) = st.query([])
                {
                    while let Ok(Some(row)) = rows.next() {
                        for (ci, bucket) in col_samples.iter_mut().enumerate().take(sample_cols) {
                            if let Some(s) = value_ref_to_string(row.get_ref(ci).ok()) {
                                bucket.push(s);
                            }
                        }
                    }
                }
            }

            for (ci, (col_name, data_type)) in cols.iter().enumerate() {
                let samples = col_samples.get(ci).map(Vec::as_slice).unwrap_or(&[]);
                let manual = sens_override(&schema, &name, col_name);
                let (sensitivity, reason_cn, is_user_override) = match manual {
                    Some(lvl) => (lvl, "人工手动标定".to_string(), true),
                    None => {
                        let (lvl, why) = classify_column_sensitivity_with_reason(col_name, samples);
                        (lvl, why.to_string(), false)
                    }
                };
                let sample_preview = samples
                    .first()
                    .map(|raw| {
                        if sensitivity == SensitivityLevel::Secret {
                            soften_secret_preview(raw)
                        } else {
                            raw.chars().take(18).collect()
                        }
                    })
                    .unwrap_or_else(|| "—".to_string());

                items.push(AssetClassificationItem {
                    table_ref: tref.clone(),
                    column_name: col_name.clone(),
                    data_type: data_type.clone(),
                    sensitivity,
                    reason_cn,
                    is_user_override,
                    sample_preview,
                });
            }
        }

        // 涉密最前 -> 敏感其次 -> 公开最后，方便一眼定位重点防护列
        items.sort_by_key(|it| match it.sensitivity {
            SensitivityLevel::Secret => 0u8,
            SensitivityLevel::Sensitive => 1u8,
            SensitivityLevel::Public => 2u8,
        });
        Ok(items)
    }

    /// 获取「全屏册页画卷」全部表卡片（含真实前 3 行 × 6 列微缩剪影与涉密柔化）
    pub fn list_folio_cards(
        &self,
        provenance_lookup: impl Fn(&str, &str) -> Option<String>,
        sensitivity_override: impl Fn(&str, &str, &str) -> Option<SensitivityLevel>,
    ) -> Result<Vec<FolioTableCard>> {
        let (_, cards, _) = self.load_catalog_bundle(provenance_lookup, sensitivity_override)?;
        Ok(cards)
    }

    fn build_folio_card_with_cols(
        &self,
        table_ref: TableRef,
        cols: Vec<SheetColumn>,
        fallback_col_count: usize,
        est_rows: u64,
        provenance: Option<String>,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<FolioTableCard> {
        let qualified = table_ref.qualified_sql();

        // v4.5.2 千万行与视图目录秒开：
        // - 物理表直接复用 duckdb_tables().estimated_size；
        // - SQL View 严禁在目录扫描期执行同步 COUNT(*)（否则 200 万行视图每次刷目录都卡死），改由 LIMIT 3 微缩探测与点开后异步校准。
        let mut row_count: u64 = if table_ref.is_view {
            0
        } else if est_rows > 0 {
            est_rows
        } else {
            self.conn
                .query_row(&format!("SELECT COUNT(*) FROM {}", qualified), [], |r| {
                    r.get::<_, i64>(0)
                })
                .map(|v| v.max(0) as u64)
                .unwrap_or(est_rows)
        };

        let column_count = if cols.is_empty() {
            fallback_col_count
        } else {
            cols.len()
        };

        let mut numeric_col_count = 0usize;
        let mut temporal_col_count = 0usize;
        let mut text_col_count = 0usize;
        for c in &cols {
            if c.is_numeric {
                numeric_col_count += 1;
            } else if c.is_temporal() {
                temporal_col_count += 1;
            } else {
                text_col_count += 1;
            }
        }

        let preview_cols: Vec<&SheetColumn> = cols.iter().take(6).collect();
        let preview_headers: Vec<String> = preview_cols.iter().map(|c| c.name.clone()).collect();
        let preview_types: Vec<String> = preview_cols
            .iter()
            .map(|c| c.short_type_badge().to_string())
            .collect();
        let preview_numeric: Vec<bool> = preview_cols.iter().map(|c| c.is_numeric).collect();

        // 仅投影前 8 列取前 3 行，彻底避免百列超宽表/视图全列扫描
        let sample_col_count = cols.len().min(8);
        let mut preview_rows = Vec::new();
        let mut col_samples: Vec<Vec<String>> = vec![Vec::new(); sample_col_count];

        if sample_col_count > 0 && (row_count > 0 || table_ref.is_view) {
            let proj_expr = cols
                .iter()
                .take(sample_col_count)
                .map(|c| quote_ident(&c.name))
                .collect::<Vec<_>>()
                .join(", ");
            if let Ok(mut stmt) = self
                .conn
                .prepare(&format!("SELECT {} FROM {} LIMIT 3", proj_expr, qualified))
                && let Ok(mut rows) = stmt.query([])
            {
                let mut r_idx = 0usize;
                while let Ok(Some(row)) = rows.next() {
                    for (c_i, sample_bucket) in
                        col_samples.iter_mut().enumerate().take(sample_col_count)
                    {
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
                if table_ref.is_view && r_idx < 3 {
                    row_count = r_idx as u64;
                }
            }
        }

        let mut has_secret_columns = false;
        let mut preview_secret = vec![false; preview_cols.len()];
        for (idx, col) in cols.iter().enumerate() {
            let samples: &[String] = col_samples.get(idx).map(Vec::as_slice).unwrap_or(&[]);
            let level = sens_override(&col.name)
                .unwrap_or_else(|| classify_column_sensitivity(&col.name, samples));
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
            numeric_col_count,
            temporal_col_count,
            text_col_count,
            has_secret_columns,
            preview_headers,
            preview_types,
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

    /// 列出所有 Schema、表名与列名补全词条（含拼音首字母与全拼索引，使用单次系统表查询）
    pub fn list_completion_items(&self) -> Result<Vec<SchemaCompletionItem>> {
        let (_, _, completions) = self.load_catalog_bundle(|_, _| None, |_, _, _| None)?;
        Ok(completions)
    }

    /// v4.5.2 SQL View 极速点开通道（跳过同步 `COUNT(*)` + 宽视图首屏 32 列裁剪 + `LIMIT N+1` 探针）：
    /// 小视图（≤256 行）一步即得精确行数；大视图零阻塞毫秒直出首窗，随后交由后台异步校准并按规模自动物化至 `__aurry_scratch`。
    pub fn query_view_page_fast(
        &self,
        table: &TableRef,
        limit: u64,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<SheetPage> {
        let started = Instant::now();
        let qual = table.qualified_sql();
        let full_sql = format!("SELECT * FROM {}", qual);
        let page_limit = limit.max(1);

        let mut desc_stmt = self.conn.prepare(&format!("DESCRIBE ({})", full_sql))?;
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

        let col_len = columns.len();
        let proj_len = col_len.min(32);
        let proj_expr = if proj_len < col_len {
            columns
                .iter()
                .take(proj_len)
                .map(|c| quote_ident(&c.name))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            "*".to_string()
        };

        let probe_sql = format!(
            "SELECT {} FROM {} LIMIT {}",
            proj_expr,
            qual,
            page_limit.saturating_add(1)
        );
        let mut stmt = self.conn.prepare(&probe_sql)?;
        let mut raw_rows = stmt.query([])?;
        let mut rows = Vec::with_capacity(page_limit.min(512) as usize);
        let mut samples: Vec<Vec<String>> = vec![Vec::new(); col_len];
        let mut has_more = false;

        while let Some(r) = raw_rows.next()? {
            if rows.len() as u64 >= page_limit {
                has_more = true;
                break;
            }
            let mut row_vals = Vec::with_capacity(col_len);
            for (i, sample_bucket) in samples.iter_mut().enumerate().take(proj_len) {
                let val = value_ref_to_string(r.get_ref(i).ok());
                if sample_bucket.len() < 12
                    && let Some(ref s) = val
                {
                    sample_bucket.push(s.clone());
                }
                row_vals.push(val);
            }
            if row_vals.len() < col_len {
                row_vals.resize(col_len, None);
            }
            rows.push(row_vals);
        }

        for (i, col) in columns.iter_mut().enumerate() {
            col.sensitivity = sens_override(&col.name)
                .unwrap_or_else(|| classify_column_sensitivity(&col.name, &samples[i]));
        }

        let total_rows = rows.len() as u64;
        Ok(SheetPage {
            sql: full_sql,
            direct_table_sql: None,
            view_rid_table: None,
            summary_tag: None,
            columns,
            rows,
            total_rows,
            row_count_estimated: has_more,
            offset: 0,
            elapsed_ms: started.elapsed().as_millis() as u64,
            sort_states: Vec::new(),
            active_filters: Vec::new(),
        })
    }

    /// 执行全屏数据账册查询（支持多语句脚本 + 滑动窗口分页 + 敏感度覆写）
    pub fn query_sheet_page(
        &self,
        sql: &str,
        summary_tag: Option<String>,
        offset: u64,
        limit: u64,
        sort_states: Vec<SortState>,
        active_filters: Vec<ActiveColumnFilter>,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<SheetPage> {
        self.query_sheet_page_fast(
            sql,
            summary_tag,
            offset,
            limit,
            sort_states,
            active_filters,
            None,
            None,
            sens_override,
        )
    }

    /// v4.5 千万行秒开版本：支持物理表 O(1) 估算行数直出（跳过同步 COUNT(*)），并在支持时携带 `direct_table_sql` 开启 `rowid` 快速分页
    #[allow(clippy::too_many_arguments)]
    pub fn query_sheet_page_fast(
        &self,
        sql: &str,
        summary_tag: Option<String>,
        offset: u64,
        limit: u64,
        sort_states: Vec<SortState>,
        active_filters: Vec<ActiveColumnFilter>,
        direct_table_sql: Option<String>,
        fast_estimated_rows: Option<u64>,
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
                direct_table_sql: None,
                view_rid_table: None,
                summary_tag: Some("语句已执行生效".to_string()),
                columns: vec![SheetColumn {
                    name: "执行状态".to_string(),
                    data_type: "VARCHAR".to_string(),
                    is_numeric: false,
                    sensitivity: SensitivityLevel::Public,
                }],
                rows: vec![vec![Some("已完成数据操作".to_string())]],
                total_rows: 1,
                row_count_estimated: false,
                offset: 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                sort_states: Vec::new(),
                active_filters: Vec::new(),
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

        let page_limit = limit.max(1);
        let paged_sql = if let Some(ref tbl_sql) = direct_table_sql {
            if offset == 0 {
                format!("SELECT * FROM {} LIMIT {}", tbl_sql, page_limit)
            } else {
                format!(
                    "SELECT * FROM {} WHERE rowid >= {} AND rowid < {} LIMIT {}",
                    tbl_sql,
                    offset,
                    offset.saturating_add(page_limit),
                    page_limit
                )
            }
        } else {
            format!(
                "SELECT * FROM ({}) AS __aurry_p LIMIT {} OFFSET {}",
                last_sql, page_limit, offset
            )
        };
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

        // 若首屏未满一页，行数已精确可知；否则若调用方提供了快速估算行数则先 O(1) 返回估算值，避免千万行同步 COUNT(*)
        let (total_rows, row_count_estimated) = if offset == 0 && (rows.len() as u64) < page_limit {
            (rows.len() as u64, false)
        } else if let Some(est) = fast_estimated_rows.filter(|&n| n > 0) {
            (est.max(offset.saturating_add(rows.len() as u64)), true)
        } else {
            let exact = self
                .conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM ({}) AS __aurry_q", last_sql),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n.max(0) as u64)
                .unwrap_or(rows.len() as u64);
            (exact, false)
        };

        for (i, col) in columns.iter_mut().enumerate() {
            col.sensitivity = sens_override(&col.name)
                .unwrap_or_else(|| classify_column_sensitivity(&col.name, &samples[i]));
        }

        Ok(SheetPage {
            sql: sql.to_string(),
            direct_table_sql,
            view_rid_table: None,
            summary_tag,
            columns,
            rows,
            total_rows,
            row_count_estimated,
            offset,
            elapsed_ms: started.elapsed().as_millis() as u64,
            sort_states,
            active_filters,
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

    /// 将多列漏斗筛选条件与单列/多重列排序（支持多列混合 ICU4X 汉语拼音序）在 `base_sql` 上正交组合查询
    pub fn query_with_filters_and_sort(
        &self,
        base_sql: &str,
        raw_filters: &[(String, String)],
        sort_reqs: &[(String, bool)],
        limit: u64,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<SheetPage> {
        self.query_with_filters_and_sort_fast(
            base_sql,
            None,
            raw_filters,
            sort_reqs,
            limit,
            sens_override,
        )
    }

    /// v4.5.1 超宽大表（200万行×200列）列式 rowid 索引排序/筛选：
    /// 当目标为物理表（`physical_table_sql = Some(...)`）时，仅读取 `rowid` 与排序/筛选涉及的 1~2 列
    /// 物化有序 `rowid` 索引至共享内存库 `__aurry_scratch.__aurry_view_rids`，彻底免去排序期扫描 200 列与滚屏期反复重排！
    pub fn query_with_filters_and_sort_fast(
        &self,
        base_sql: &str,
        physical_table_sql: Option<&str>,
        raw_filters: &[(String, String)],
        sort_reqs: &[(String, bool)],
        limit: u64,
        sens_override: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<SheetPage> {
        let started = Instant::now();
        let statements = split_sql_statements(base_sql.trim().trim_end_matches(';'));
        let last_raw = statements
            .last()
            .map(|s| s.as_str())
            .unwrap_or(base_sql)
            .trim()
            .trim_end_matches(';');
        let clean_base = strip_leading_sql_comments(last_raw);
        if !is_select_like_sql(clean_base) {
            bail!("当前基础语句不支持列筛选或排序");
        }

        let mut desc_stmt = self.conn.prepare(&format!("DESCRIBE ({})", clean_base))?;
        let cols: Vec<(String, String)> = desc_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut predicates = Vec::new();
        let mut compiled_filters = Vec::new();
        for (col_name, expr) in raw_filters {
            let trimmed = expr.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((_, dtype)) = cols.iter().find(|(n, _)| n == col_name) else {
                continue;
            };
            let (pred_sql, filter_meta) =
                compile_column_filter_predicate(col_name, dtype, trimmed)?;
            predicates.push(pred_sql);
            compiled_filters.push(filter_meta);
        }

        // 若无任何筛选与排序且是物理表，直接恢复物理表秒开模式
        if predicates.is_empty() && sort_reqs.is_empty() && physical_table_sql.is_some() {
            let tbl_q = physical_table_sql.unwrap();
            let est_rows = self
                .conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {}", tbl_q),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .ok()
                .map(|n| n.max(0) as u64);
            return self.query_sheet_page_fast(
                clean_base,
                None,
                0,
                limit,
                Vec::new(),
                Vec::new(),
                Some(tbl_q.to_string()),
                est_rows,
                sens_override,
            );
        }

        let filtered_sql = if predicates.is_empty() {
            clean_base.to_string()
        } else {
            format!(
                "SELECT * FROM ({}) AS __flt WHERE {}",
                clean_base,
                predicates.join(" AND ")
            )
        };

        let mut sort_states = Vec::new();
        let mut join_clauses = Vec::new();
        let mut order_terms = Vec::new();
        let mut sort_col_names: Vec<String> = Vec::new();

        for (idx, (column_name, descending)) in sort_reqs.iter().enumerate() {
            let Some((_, target_dtype)) = cols.iter().find(|(n, _)| n == column_name) else {
                continue;
            };

            let q_col = quote_ident(column_name);
            let dir_kw = if *descending { "DESC" } else { "ASC" };
            let pinyin_tbl = format!("__aurry_scratch.__aurry_pinyin_order_{}", idx);

            let use_pinyin = is_text_duck_type(target_dtype) && {
                let dist_sql = format!(
                    "SELECT DISTINCT CAST({} AS VARCHAR) FROM ({}) AS __d WHERE {} IS NOT NULL LIMIT 50000",
                    q_col, filtered_sql, q_col
                );
                let mut stmt = self.conn.prepare(&dist_sql)?;
                let mut dist_vals: Vec<String> = stmt
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let contains_zh = dist_vals.iter().take(64).any(|s| has_cjk(s));
                if contains_zh {
                    dist_vals.sort_by(|a, b| compare_zh_pinyin(a, b));
                    self.conn.execute_batch(&format!(
                        "DROP TABLE IF EXISTS {0};
                         CREATE TABLE {0} (val VARCHAR, ord BIGINT);",
                        pinyin_tbl
                    ))?;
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
                            "INSERT INTO {} VALUES {};",
                            pinyin_tbl, values_sql
                        ))?;
                    }
                    true
                } else {
                    false
                }
            };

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
            filtered_sql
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

        // 极速列式 rowid 索引通道：仅读 rowid + 排序列（不碰其余 198 列！）物化至共享内存库 __aurry_scratch
        if let Some(tbl_q) = physical_table_sql {
            let rid_tbl = "__aurry_scratch.__aurry_view_rids";
            let mut inner_proj = vec!["rowid AS __src_rid".to_string()];
            for cname in &sort_col_names {
                inner_proj.push(quote_ident(cname));
            }
            let where_clause = if predicates.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", predicates.join(" AND "))
            };
            let order_clause = if order_terms.is_empty() {
                String::new()
            } else {
                format!(" ORDER BY {}", order_terms.join(", "))
            };
            let build_rid_sql = format!(
                "CREATE OR REPLACE TABLE {rid_tbl} AS
                 SELECT __q.__src_rid
                 FROM (SELECT {proj} FROM {tbl_q}{where_clause}) AS __q
                 {joins}{order_clause};",
                rid_tbl = rid_tbl,
                proj = inner_proj.join(", "),
                tbl_q = tbl_q,
                where_clause = where_clause,
                joins = join_clauses.join(" "),
                order_clause = order_clause,
            );
            if self.conn.execute_batch(&build_rid_sql).is_ok() {
                let total_rows: u64 = self
                    .conn
                    .query_row(&format!("SELECT COUNT(*) FROM {}", rid_tbl), [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map(|n| n.max(0) as u64)
                    .unwrap_or(0);

                let page_limit = limit.max(1);
                let col_names: Vec<String> = cols.iter().map(|(n, _)| n.clone()).collect();
                // 万行以上超宽表首屏仅先投影前 32 列秒出首帧，小表则一次拉全列保证测试与预览完整
                let initial_proj_count = if total_rows >= 10_000 && col_names.len() > 32 {
                    32
                } else {
                    col_names.len()
                };
                let initial_proj = &col_names[..initial_proj_count];
                let rows_partial = self
                    .read_pool
                    .load()
                    .fetch_sheet_tile_projected(
                        &final_sql,
                        Some(tbl_q),
                        Some(rid_tbl),
                        initial_proj,
                        0,
                        page_limit,
                        total_rows,
                    )
                    .unwrap_or_default();

                // 若宽表超过 32 列，首屏 `page.rows` 用 None 填充右侧未投影列（UI 2D 瓦片只用 [0..24] 首块，滑到右侧瞬间按列组投影拉取）
                let full_col_len = cols.len();
                let mut samples: Vec<Vec<String>> = vec![Vec::new(); full_col_len];
                let mut rows = Vec::with_capacity(rows_partial.len());
                for mut r in rows_partial {
                    for (ci, bucket) in samples.iter_mut().enumerate().take(r.len()) {
                        if bucket.len() < 12
                            && let Some(Some(s)) = r.get(ci)
                        {
                            bucket.push(s.clone());
                        }
                    }
                    if r.len() < full_col_len {
                        r.resize(full_col_len, None);
                    }
                    rows.push(r);
                }

                let columns: Vec<SheetColumn> = cols
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, data_type))| SheetColumn {
                        is_numeric: is_numeric_duck_type(&data_type),
                        sensitivity: sens_override(&name)
                            .unwrap_or_else(|| classify_column_sensitivity(&name, &samples[i])),
                        name,
                        data_type,
                    })
                    .collect();

                return Ok(SheetPage {
                    sql: final_sql,
                    direct_table_sql: Some(tbl_q.to_string()),
                    view_rid_table: Some(rid_tbl.to_string()),
                    summary_tag: None,
                    columns,
                    rows,
                    total_rows,
                    row_count_estimated: false,
                    offset: 0,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    sort_states,
                    active_filters: compiled_filters,
                });
            }
        }

        self.query_sheet_page(
            &final_sql,
            None,
            0,
            limit,
            sort_states,
            compiled_filters,
            sens_override,
        )
    }

    /// 双击表头计算的列全景统计指标与自适应分布直方图/时间粒度图/高频图数据
    pub fn profile_column(
        &self,
        active_sql: &str,
        col: &SheetColumn,
        temporal_granularity: TemporalGranularity,
    ) -> Result<ColumnProfile> {
        let started = Instant::now();
        let statements = split_sql_statements(active_sql.trim().trim_end_matches(';'));
        let last_raw = statements
            .last()
            .map(|s| s.as_str())
            .unwrap_or(active_sql)
            .trim()
            .trim_end_matches(';');
        let clean_sql = strip_leading_sql_comments(last_raw);
        if !is_select_like_sql(clean_sql) {
            bail!("当前查询不支持列统计画像");
        }

        let qc = quote_ident(&col.name);
        let (total_rows, non_null_count, distinct_count): (u64, u64, u64) = self.conn.query_row(
            &format!(
                "SELECT COUNT(*), COUNT({qc}), COUNT(DISTINCT {qc}) FROM ({clean_sql}) AS __base"
            ),
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0).unwrap_or(0).max(0) as u64,
                    r.get::<_, i64>(1).unwrap_or(0).max(0) as u64,
                    r.get::<_, i64>(2).unwrap_or(0).max(0) as u64,
                ))
            },
        )?;
        let null_count = total_rows.saturating_sub(non_null_count);

        let mut numeric = None;
        let mut temporal = None;
        let mut text_len = None;
        let mut buckets = Vec::new();

        let kind = if col.is_numeric {
            if non_null_count > 0 {
                let stats_sql = format!(
                    "SELECT
                        COALESCE(MIN(v), 0.0),
                        COALESCE(QUANTILE_CONT(v, 0.25), 0.0),
                        COALESCE(MEDIAN(v), 0.0),
                        COALESCE(AVG(v), 0.0),
                        COALESCE(QUANTILE_CONT(v, 0.75), 0.0),
                        COALESCE(MAX(v), 0.0),
                        COALESCE(STDDEV_SAMP(v), 0.0),
                        COALESCE(SUM(v), 0.0)
                     FROM (
                        SELECT TRY_CAST({qc} AS DOUBLE) AS v
                        FROM ({clean_sql}) AS __n
                        WHERE TRY_CAST({qc} AS DOUBLE) IS NOT NULL
                     )"
                );
                let (min_v, p25, median, mean, p75, max_v, std_dev, sum_v): (
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                ) = self.conn.query_row(&stats_sql, [], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                })?;

                numeric = Some(NumericProfileMetrics {
                    min: min_v,
                    p25,
                    median,
                    mean,
                    p75,
                    max: max_v,
                    std_dev,
                    sum: sum_v,
                });

                if (max_v - min_v).abs() < 1e-12 {
                    buckets.push(DistributionBucket {
                        label: format_compact_metric(min_v),
                        detail: format!("= {}", format_compact_metric(min_v)),
                        count: non_null_count,
                        share: 1.0,
                        filter_expr: Some(format!("={}", format_compact_metric(min_v))),
                    });
                } else {
                    let bin_total = 12usize;
                    let step = (max_v - min_v) / (bin_total as f64);
                    let hist_sql = format!(
                        "SELECT
                            LEAST(GREATEST(CAST(FLOOR((v - ({min_v})) / ({step})) AS BIGINT), 0), 11) AS b,
                            COUNT(*) AS cnt
                         FROM (
                            SELECT TRY_CAST({qc} AS DOUBLE) AS v
                            FROM ({clean_sql}) AS __h
                            WHERE TRY_CAST({qc} AS DOUBLE) IS NOT NULL
                         )
                         GROUP BY b
                         ORDER BY b ASC"
                    );
                    let mut counts = [0u64; 12];
                    let mut stmt = self.conn.prepare(&hist_sql)?;
                    let rows = stmt.query_map([], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                    })?;
                    for pair in rows {
                        let (b, c) = pair?;
                        if (0..12).contains(&b) {
                            counts[b as usize] = c.max(0) as u64;
                        }
                    }
                    for (i, &cnt) in counts.iter().enumerate() {
                        let lo = min_v + (i as f64) * step;
                        let hi = if i + 1 == bin_total {
                            max_v
                        } else {
                            min_v + ((i + 1) as f64) * step
                        };
                        buckets.push(DistributionBucket {
                            label: format_compact_metric(lo),
                            detail: format!(
                                "{} .. {}",
                                format_compact_metric(lo),
                                format_compact_metric(hi)
                            ),
                            count: cnt,
                            share: (cnt as f64) / (non_null_count.max(1) as f64),
                            filter_expr: Some(format!("{:.2}..{:.2}", lo, hi)),
                        });
                    }
                }
            }
            ColumnProfileKind::Numeric
        } else if col.is_temporal() {
            if non_null_count > 0 {
                let is_pure_date = col.data_type.to_ascii_uppercase() == "DATE";
                let (min_val, max_val, span_secs): (String, String, f64) = self
                    .conn
                    .query_row(
                        &format!(
                            "SELECT
                                COALESCE(CAST(MIN({qc}) AS VARCHAR), '—'),
                                COALESCE(CAST(MAX({qc}) AS VARCHAR), '—'),
                                COALESCE(
                                    EPOCH(MAX(TRY_CAST({qc} AS TIMESTAMP)))
                                    - EPOCH(MIN(TRY_CAST({qc} AS TIMESTAMP))),
                                    0.0
                                )
                             FROM ({clean_sql}) AS __t WHERE {qc} IS NOT NULL"
                        ),
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, f64>(2).unwrap_or(0.0))),
                    )
                    .unwrap_or_else(|_| ("—".into(), "—".into(), 0.0));

                let span_secs = span_secs.max(0.0);
                let span_days = span_secs / 86_400.0;
                let active_granularity = match temporal_granularity {
                    TemporalGranularity::Auto => {
                        if span_days > 1095.0 {
                            TemporalGranularity::Year
                        } else if span_days > 540.0 {
                            TemporalGranularity::Quarter
                        } else if span_days > 120.0 {
                            TemporalGranularity::Month
                        } else if span_days > 35.0 {
                            TemporalGranularity::Week
                        } else if span_days > 2.5 || is_pure_date {
                            TemporalGranularity::Day
                        } else {
                            TemporalGranularity::Hour
                        }
                    }
                    other => other,
                };

                let (trunc_unit, lbl_sql, detail_sql, end_expr_sql) = match active_granularity {
                    TemporalGranularity::Year => (
                        "year",
                        "STRFTIME(b, '%Y年')".to_string(),
                        "STRFTIME(b, '%Y年')".to_string(),
                        if is_pure_date {
                            "STRFTIME(b, '%Y-01-01') || '..' || STRFTIME(b, '%Y-12-31')"
                        } else {
                            "STRFTIME(b, '%Y-01-01') || '..' || STRFTIME(b, '%Y-12-31 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Quarter => (
                        "quarter",
                        "SUBSTR(STRFTIME(b, '%Y'), 3, 2) || ' Q' || CAST(EXTRACT(QUARTER FROM b) AS VARCHAR)".to_string(),
                        "STRFTIME(b, '%Y年') || ' 第' || CAST(EXTRACT(QUARTER FROM b) AS VARCHAR) || '季度'".to_string(),
                        if is_pure_date {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 3 MONTH - INTERVAL 1 DAY, '%Y-%m-%d')"
                        } else {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 3 MONTH - INTERVAL 1 DAY, '%Y-%m-%d 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Month => (
                        "month",
                        "STRFTIME(b, '%y-%m')".to_string(),
                        "STRFTIME(b, '%Y年%m月')".to_string(),
                        if is_pure_date {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 1 MONTH - INTERVAL 1 DAY, '%Y-%m-%d')"
                        } else {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 1 MONTH - INTERVAL 1 DAY, '%Y-%m-%d 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Week => (
                        "week",
                        "STRFTIME(b, '%m-%d')".to_string(),
                        "STRFTIME(b, '%Y-%m-%d') || ' ~ ' || STRFTIME(b + INTERVAL 6 DAY, '%m-%d')".to_string(),
                        if is_pure_date {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 6 DAY, '%Y-%m-%d')"
                        } else {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b + INTERVAL 6 DAY, '%Y-%m-%d 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Day | TemporalGranularity::Auto => (
                        "day",
                        "STRFTIME(b, '%m-%d')".to_string(),
                        "STRFTIME(b, '%Y-%m-%d')".to_string(),
                        if is_pure_date {
                            "'=' || STRFTIME(b, '%Y-%m-%d')"
                        } else {
                            "STRFTIME(b, '%Y-%m-%d') || '..' || STRFTIME(b, '%Y-%m-%d 23:59:59')"
                        },
                    ),
                    TemporalGranularity::Hour => (
                        "hour",
                        "STRFTIME(b, '%H时')".to_string(),
                        "STRFTIME(b, '%Y-%m-%d %H:00')".to_string(),
                        "STRFTIME(b, '%Y-%m-%d %H:00:00') || '..' || STRFTIME(b, '%Y-%m-%d %H:59:59')",
                    ),
                };

                let period_count: u64 = self
                    .conn
                    .query_row(
                        &format!(
                            "SELECT COUNT(DISTINCT DATE_TRUNC('{trunc_unit}', TRY_CAST({qc} AS TIMESTAMP)))
                             FROM ({clean_sql}) AS __tp
                             WHERE TRY_CAST({qc} AS TIMESTAMP) IS NOT NULL"
                        ),
                        [],
                        |r| Ok(r.get::<_, i64>(0).unwrap_or(0).max(0) as u64),
                    )
                    .unwrap_or(0);

                let ts_sql = format!(
                    "WITH grouped AS (
                        SELECT DATE_TRUNC('{trunc_unit}', TRY_CAST({qc} AS TIMESTAMP)) AS b,
                               COUNT(*) AS cnt
                        FROM ({clean_sql}) AS __tb
                        WHERE TRY_CAST({qc} AS TIMESTAMP) IS NOT NULL
                        GROUP BY b
                        ORDER BY b ASC
                        LIMIT 48
                     )
                     SELECT {lbl_sql}, {detail_sql}, cnt, {end_expr_sql}
                     FROM grouped
                     ORDER BY b ASC"
                );
                let mut peak_label = String::new();
                let mut peak_count = 0u64;
                if let Ok(mut stmt) = self.conn.prepare(&ts_sql)
                    && let Ok(rows) = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })
                {
                    for item in rows.flatten() {
                        let (short_lbl, detail_lbl, cnt_i, flt_expr) = item;
                        let cnt = cnt_i.max(0) as u64;
                        if cnt > peak_count {
                            peak_count = cnt;
                            peak_label = detail_lbl.clone();
                        }
                        buckets.push(DistributionBucket {
                            label: short_lbl,
                            detail: detail_lbl,
                            count: cnt,
                            share: (cnt as f64) / (non_null_count.max(1) as f64),
                            filter_expr: Some(flt_expr),
                        });
                    }
                }

                // 周一(1) ~ 周日(7) 周内分布节律
                let mut weekday_counts = [0u64; 7];
                let dow_sql = format!(
                    "SELECT CAST(EXTRACT(ISODOW FROM TRY_CAST({qc} AS TIMESTAMP)) AS INTEGER) AS d,
                            COUNT(*) AS cnt
                     FROM ({clean_sql}) AS __dow
                     WHERE TRY_CAST({qc} AS TIMESTAMP) IS NOT NULL
                     GROUP BY d"
                );
                if let Ok(mut stmt) = self.conn.prepare(&dow_sql)
                    && let Ok(rows) = stmt.query_map([], |r| {
                        Ok((r.get::<_, i32>(0)?, r.get::<_, i64>(1)?))
                    })
                {
                    for item in rows.flatten() {
                        let (d, c) = item;
                        if (1..=7).contains(&d) {
                            weekday_counts[(d - 1) as usize] = c.max(0) as u64;
                        }
                    }
                }

                temporal = Some(TemporalProfileMetrics {
                    min_val,
                    max_val,
                    requested_granularity: temporal_granularity,
                    active_granularity,
                    span_human: format_temporal_span_cn(span_secs),
                    period_count,
                    peak_label,
                    peak_count,
                    weekday_counts,
                });
            }
            ColumnProfileKind::Temporal
        } else {
            if non_null_count > 0 {
                let (min_c, max_c, avg_c): (i64, i64, f64) = self.conn.query_row(
                    &format!(
                        "SELECT
                            COALESCE(MIN(LENGTH(s)), 0),
                            COALESCE(MAX(LENGTH(s)), 0),
                            COALESCE(AVG(LENGTH(s)), 0.0)
                         FROM (
                            SELECT CAST({qc} AS VARCHAR) AS s
                            FROM ({clean_sql}) AS __l
                            WHERE {qc} IS NOT NULL
                         )"
                    ),
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
                text_len = Some(TextLengthMetrics {
                    min_chars: min_c.max(0) as usize,
                    max_chars: max_c.max(0) as usize,
                    avg_chars: avg_c,
                });

                let top_sql = format!(
                    "SELECT CAST({qc} AS VARCHAR) AS val, COUNT(*) AS cnt
                     FROM ({clean_sql}) AS __cat
                     WHERE {qc} IS NOT NULL
                     GROUP BY val
                     ORDER BY cnt DESC, val ASC
                     LIMIT 10"
                );
                let mut stmt = self.conn.prepare(&top_sql)?;
                let rows = stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })?;
                for item in rows {
                    let (raw_val, cnt_i) = item?;
                    let cnt = cnt_i.max(0) as u64;
                    let filter_expr = if col.sensitivity == SensitivityLevel::Secret {
                        None
                    } else {
                        Some(format!("={}", raw_val))
                    };
                    let display_val = if col.sensitivity == SensitivityLevel::Secret {
                        soften_secret_preview(&raw_val)
                    } else {
                        raw_val
                    };
                    let short_lbl: String = display_val.chars().take(8).collect();
                    buckets.push(DistributionBucket {
                        label: short_lbl,
                        detail: display_val,
                        count: cnt,
                        share: (cnt as f64) / (total_rows.max(1) as f64),
                        filter_expr,
                    });
                }
            }
            ColumnProfileKind::Categorical
        };

        Ok(ColumnProfile {
            column_name: col.name.clone(),
            data_type: col.data_type.clone(),
            kind,
            sensitivity: col.sensitivity,
            total_rows,
            non_null_count,
            null_count,
            distinct_count,
            numeric,
            temporal,
            text_len,
            buckets,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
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

    /// 将 `__aurry_stage` 影子草稿表原子转正至正式分区（覆盖同名表前自动留存撤回快照；清空影子分区无空壳残留）
    pub fn promote_shadow_table(
        &mut self,
        table: &TableRef,
        target_schema: &str,
        overwrite: bool,
    ) -> Result<TableRef> {
        if table.is_external || table.is_view {
            bail!("仅支持将主库影子草稿物理表转正");
        }
        if table.schema != "__aurry_stage" {
            bail!("仅支持转正 `__aurry_stage` 影子分区中的草稿表");
        }
        let target = if target_schema.trim().is_empty() {
            "main"
        } else {
            target_schema.trim()
        };
        if target == "__aurry_stage" {
            bail!("目标正式分区不能为影子分区");
        }
        if target != "main" {
            self.create_schema(target)?;
        }

        let policy = if overwrite {
            ImportConflictPolicy::Replace
        } else {
            ImportConflictPolicy::AutoRename
        };
        let final_name = self.resolve_target_table_name(target, &table.name, policy);
        let target_ref = TableRef {
            catalog: self.primary_catalog.clone(),
            schema: target.to_string(),
            name: final_name.clone(),
            is_view: false,
            is_external: false,
        };
        let dst = target_ref.qualified_sql();

        if overwrite && self.table_exists(target, &final_name) {
            self.shadow_seq += 1;
            let backup_name = format!("{}{}_{}", UNDO_PREFIX, self.shadow_seq, final_name);
            let backup_qualified = format!("{}.{}", quote_ident(target), quote_ident(&backup_name));
            self.conn.execute_batch(&format!(
                "BEGIN TRANSACTION;
                 CREATE TABLE {} AS SELECT * FROM {};
                 DROP TABLE {};
                 CREATE TABLE {} AS SELECT * FROM {};
                 DROP TABLE {};
                 COMMIT;",
                backup_qualified,
                dst,
                dst,
                dst,
                table.qualified_sql(),
                table.qualified_sql()
            ))?;
            self.mutation_undo_stack.push(UndoMutationRecord {
                target: target_ref.clone(),
                backup_name,
            });
        } else {
            self.conn.execute_batch(&format!(
                "BEGIN TRANSACTION;
                 CREATE TABLE {} AS SELECT * FROM {};
                 DROP TABLE {};
                 COMMIT;",
                dst,
                table.qualified_sql(),
                table.qualified_sql()
            ))?;
        }

        // 若影子分区已无剩余表，自动回收空分区保持目录洁净
        if self
            .count_visible_tables(&self.primary_catalog, "__aurry_stage")
            .unwrap_or(0)
            == 0
        {
            let _ = self
                .conn
                .execute_batch("DROP SCHEMA IF EXISTS \"__aurry_stage\" CASCADE;");
            let _ = self.sync_search_path();
        }
        Ok(target_ref)
    }

    /// 一键清空 `__aurry_stage` 影子草稿分区（零残留）
    pub fn discard_shadow_schema(&mut self) -> Result<usize> {
        let count = self
            .count_visible_tables(&self.primary_catalog, "__aurry_stage")
            .unwrap_or(0);
        let _ = self
            .conn
            .execute_batch("DROP SCHEMA IF EXISTS \"__aurry_stage\" CASCADE;");
        let _ = self.sync_search_path();
        Ok(count)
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

    /// M3：将已解析的二维表写入 `temp` 临时预演表（零正式库污染）
    pub fn stage_parsed_sheet(
        &self,
        sheet: &crate::io_import::ParsedRawSheet,
        header_row_idx: usize,
        existing_temp_name: Option<&str>,
        existing_id: Option<&str>,
        existing_target_name: Option<&str>,
        existing_schema: Option<&str>,
        selected: bool,
    ) -> Result<StagedImportTable> {
        crate::io_import::stage_parsed_sheet_into_duck(
            &self.conn,
            sheet,
            header_row_idx,
            existing_temp_name,
            existing_id,
            existing_target_name,
            existing_schema,
            selected,
        )
    }

    /// M3：将 Parquet / JSON 文件通过 DuckDB 静态内嵌引擎载入 `temp` 临时预演表
    pub fn stage_direct_file(
        &self,
        direct: &crate::io_import::DirectDuckFile,
    ) -> Result<StagedImportTable> {
        crate::io_import::stage_direct_file_into_duck(&self.conn, direct)
    }

    /// 清理单张导入暂存表（放弃导入时零残留）
    pub fn drop_temp_table(&self, temp_name: &str) {
        let _ = self
            .conn
            .execute_batch(&format!("DROP TABLE IF EXISTS temp.{};", quote_ident(temp_name)));
    }

    /// 判定当前主库某 Schema 下是否已存在同名表
    pub fn table_exists(&self, schema: &str, name: &str) -> bool {
        let sc = schema.replace('\'', "''");
        let nm = name.replace('\'', "''");
        self.conn
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM duckdb_tables()
                     WHERE database_name = current_database()
                       AND schema_name = '{}' AND table_name = '{}'",
                    sc, nm
                ),
                [],
                |r| Ok(r.get::<_, i64>(0).unwrap_or(0) > 0),
            )
            .unwrap_or(false)
    }

    fn resolve_target_table_name(
        &self,
        schema: &str,
        desired: &str,
        policy: ImportConflictPolicy,
    ) -> String {
        let clean = crate::io_import::sanitize_table_name(desired);
        if policy != ImportConflictPolicy::AutoRename || !self.table_exists(schema, &clean) {
            return clean;
        }
        for idx in 2..=999 {
            let cand = format!("{}_{}", clean, idx);
            if !self.table_exists(schema, &cand) {
                return cand;
            }
        }
        format!("{}_{}", clean, Uuid::new_v4().simple())
    }

    /// M3：将单张 `temp` 暂存表正式物化为目标 Schema 下的持久/内存表
    pub fn materialize_staged_table(
        &mut self,
        temp_name: &str,
        target_schema: &str,
        target_name: &str,
        policy: ImportConflictPolicy,
    ) -> Result<TableRef> {
        let schema = if target_schema.trim().is_empty() {
            "main"
        } else {
            target_schema.trim()
        };
        if schema != "main" {
            self.create_schema(schema)?;
        }
        let final_name = self.resolve_target_table_name(schema, target_name, policy);
        let q_target = format!("{}.{}", quote_ident(schema), quote_ident(&final_name));
        let q_temp = format!("temp.{}", quote_ident(temp_name));

        match policy {
            ImportConflictPolicy::Replace => {
                self.conn.execute_batch(&format!(
                    "CREATE OR REPLACE TABLE {} AS SELECT * FROM {};",
                    q_target, q_temp
                ))?;
            }
            ImportConflictPolicy::Append if self.table_exists(schema, &final_name) => {
                self.conn.execute_batch(&format!(
                    "INSERT INTO {} BY NAME SELECT * FROM {};",
                    q_target, q_temp
                ))?;
            }
            _ => {
                self.conn.execute_batch(&format!(
                    "CREATE TABLE {} AS SELECT * FROM {};",
                    q_target, q_temp
                ))?;
            }
        }

        let catalog = self.primary_catalog().to_string();
        Ok(TableRef {
            catalog,
            schema: schema.to_string(),
            name: final_name,
            is_view: false,
            is_external: false,
        })
    }

    /// M3：将多张已勾选的暂存表通过 `UNION ALL BY NAME` 纵向合并为一张统一表
    pub fn materialize_merged_staged_tables(
        &mut self,
        sources: &[(String, String)],
        target_schema: &str,
        target_name: &str,
        add_source_col: bool,
        policy: ImportConflictPolicy,
    ) -> Result<TableRef> {
        if sources.is_empty() {
            bail!("未选择可合并的暂存表");
        }
        let schema = if target_schema.trim().is_empty() {
            "main"
        } else {
            target_schema.trim()
        };
        if schema != "main" {
            self.create_schema(schema)?;
        }
        let final_name = self.resolve_target_table_name(schema, target_name, policy);
        let q_target = format!("{}.{}", quote_ident(schema), quote_ident(&final_name));

        let parts: Vec<String> = sources
            .iter()
            .map(|(temp_tbl, src_lbl)| {
                if add_source_col {
                    format!(
                        "SELECT *, '{}' AS \"来源表\" FROM temp.{}",
                        src_lbl.replace('\'', "''"),
                        quote_ident(temp_tbl)
                    )
                } else {
                    format!("SELECT * FROM temp.{}", quote_ident(temp_tbl))
                }
            })
            .collect();
        let union_sql = parts.join("\nUNION ALL BY NAME\n");

        match policy {
            ImportConflictPolicy::Replace => {
                self.conn.execute_batch(&format!(
                    "CREATE OR REPLACE TABLE {} AS {};",
                    q_target, union_sql
                ))?;
            }
            ImportConflictPolicy::Append if self.table_exists(schema, &final_name) => {
                self.conn.execute_batch(&format!(
                    "INSERT INTO {} BY NAME {};",
                    q_target, union_sql
                ))?;
            }
            _ => {
                self.conn.execute_batch(&format!(
                    "CREATE TABLE {} AS {};",
                    q_target, union_sql
                ))?;
            }
        }

        let catalog = self.primary_catalog().to_string();
        Ok(TableRef {
            catalog,
            schema: schema.to_string(),
            name: final_name,
            is_view: false,
            is_external: false,
        })
    }

    /// M3：多格式防损导出查询结果（XLSX / CSV / Parquet / JSON，自动防科学计数法 + 中文列宽 + 可选涉密脱敏）
    pub fn export_query_with_options(
        &self,
        sql: &str,
        target_path: &Path,
        options: &ExportOptions,
        sens_lookup: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<ExportReceipt> {
        let preview =
            self.query_sheet_page(sql, None, 0, 20, Vec::new(), Vec::new(), sens_lookup)?;
        crate::io_export::export_query_with_options(
            &self.conn,
            sql,
            &preview.columns,
            target_path,
            options,
        )
    }

    /// M3：将多张表批量导出为同一份多 Sheet Excel 工作簿
    pub fn export_tables_to_xlsx_workbook(
        &self,
        tables: &[TableRef],
        target_path: &Path,
        mask_secret_columns: bool,
        sens_lookup: impl Fn(&TableRef, &str) -> Option<SensitivityLevel>,
    ) -> Result<ExportReceipt> {
        let cols_map = self.batch_columns_by_table();
        let mut pairs = Vec::with_capacity(tables.len());
        for tbl in tables {
            let cols = if let Some(raw_cols) =
                cols_map.get(&(tbl.catalog.clone(), tbl.schema.clone(), tbl.name.clone()))
            {
                raw_cols
                    .iter()
                    .map(|(cname, dtype)| {
                        let is_numeric = is_numeric_duck_type(dtype);
                        let sensitivity = sens_lookup(tbl, cname)
                            .unwrap_or_else(|| classify_column_sensitivity(cname, &[]));
                        SheetColumn {
                            name: cname.clone(),
                            data_type: dtype.clone(),
                            is_numeric,
                            sensitivity,
                        }
                    })
                    .collect()
            } else {
                self.describe_columns(tbl, |c| sens_lookup(tbl, c))?
            };
            pairs.push((tbl.clone(), cols));
        }
        crate::io_export::export_tables_to_xlsx_workbook(
            &self.conn,
            &pairs,
            target_path,
            mask_secret_columns,
        )
    }

    /// M4：将多条自定义 SELECT 查询导出为同一份多 Sheet Excel 工作簿
    pub fn export_queries_to_xlsx_workbook(
        &self,
        sheets: &[(String, String)],
        target_path: &Path,
        mask_secret_columns: bool,
        sens_lookup: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<ExportReceipt> {
        if sheets.is_empty() {
            bail!("工作簿至少需要包含一个 Sheet 查询");
        }
        let mut prepared = Vec::with_capacity(sheets.len());
        for (sheet_name, sql) in sheets {
            let preview =
                self.query_sheet_page(sql, None, 0, 20, Vec::new(), Vec::new(), &sens_lookup)?;
            prepared.push((sheet_name.clone(), sql.clone(), preview.columns));
        }
        crate::io_export::export_queries_to_xlsx_workbook(
            &self.conn,
            &prepared,
            target_path,
            mask_secret_columns,
        )
    }

    /// M4：百万行级纯 DuckDB `CREATE TABLE ... AS <SELECT>` 零拷贝物化（自动防覆盖冲突与建区）
    pub fn materialize_select_as_table(
        &mut self,
        target_schema: &str,
        target_name: &str,
        select_sql: &str,
        policy: ImportConflictPolicy,
    ) -> Result<(TableRef, u64)> {
        let statements = split_sql_statements(select_sql.trim().trim_end_matches(';'));
        if statements.len() != 1 {
            bail!("物化查询仅允许单条只读 SELECT / WITH 语句");
        }
        let core_sql = strip_leading_sql_comments(statements[0].trim().trim_end_matches(';'));
        if !is_select_like_sql(core_sql) {
            bail!("物化源语句必须为只读 SELECT / WITH 查询");
        }

        let schema = if target_schema.trim().is_empty() {
            "main"
        } else {
            target_schema.trim()
        };
        if schema != "main" {
            self.create_schema(schema)?;
        }
        let clean_name = crate::io_import::sanitize_table_name(target_name);
        let final_name = self.resolve_target_table_name(schema, &clean_name, policy);
        let q_target = format!("{}.{}", quote_ident(schema), quote_ident(&final_name));

        match policy {
            ImportConflictPolicy::Replace => {
                self.conn.execute_batch(&format!(
                    "CREATE OR REPLACE TABLE {} AS {};",
                    q_target, core_sql
                ))?;
            }
            _ => {
                self.conn.execute_batch(&format!(
                    "CREATE TABLE {} AS {};",
                    q_target, core_sql
                ))?;
            }
        }

        let row_count = self
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {}", q_target), [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0)
            .max(0) as u64;

        let catalog = self.primary_catalog().to_string();
        Ok((
            TableRef {
                catalog,
                schema: schema.to_string(),
                name: final_name,
                is_view: false,
                is_external: false,
            },
            row_count,
        ))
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

    /// 优雅安全关机收尾：释放只读连接句柄 + 清理会话回收站与撤回快照 + 用户库强制 CHECKPOINT 合并 .wal + 内存库粉碎溢写目录
    pub fn graceful_shutdown(&mut self) {
        if let Ok(empty) = DuckReadConnections::empty_fallback() {
            self.read_pool.store(Arc::new(empty));
        }
        self.purge_shadow_tables();
        for i in 0..8 {
            let _ = self.conn.execute_batch(&format!(
                "DROP TABLE IF EXISTS __aurry_scratch.__aurry_pinyin_order_{};",
                i
            ));
        }
        let _ = self
            .conn
            .execute_batch("DROP TABLE IF EXISTS __aurry_scratch.__aurry_view_rids;
                            DROP TABLE IF EXISTS __aurry_scratch.__aurry_view_mat;");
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
             WHERE database_name NOT IN ('system', 'temp', '__aurry_scratch')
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
            self.read_pool.load().sync_search_path(&joined);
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

fn is_temporal_duck_type(dtype: &str) -> bool {
    let u = dtype.to_ascii_uppercase();
    u.contains("DATE") || u.contains("TIME") || u.contains("INTERVAL")
}

fn parse_numeric_literal(raw: &str) -> Option<f64> {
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

fn escape_sql_str(s: &str) -> String {
    s.replace('\'', "''")
}

/// 智能表头漏斗筛选微语法编译器（按数值 / 时间 / 文本列自动适配）
pub fn compile_column_filter_predicate(
    col_name: &str,
    dtype: &str,
    raw_expr: &str,
) -> Result<(String, ActiveColumnFilter)> {
    let expr = raw_expr.trim();
    if expr.is_empty() {
        bail!("筛选条件不能为空");
    }
    let q_col = quote_ident(col_name);
    let lower = expr.to_ascii_lowercase();
    let is_num = is_numeric_duck_type(dtype);
    let is_temp = is_temporal_duck_type(dtype);

    // 1. 空值 / 非空快捷语法
    if matches!(lower.as_str(), "null" | "=null" | "为空" | "空") {
        return Ok((
            format!("{} IS NULL", q_col),
            ActiveColumnFilter {
                column: col_name.to_string(),
                raw_expr: expr.to_string(),
                display_chip: format!("{} IS NULL", col_name),
            },
        ));
    }
    if matches!(lower.as_str(), "!null" | "!=null" | "非空" | "不为空") {
        return Ok((
            format!("{} IS NOT NULL", q_col),
            ActiveColumnFilter {
                column: col_name.to_string(),
                raw_expr: expr.to_string(),
                display_chip: format!("{} NOT NULL", col_name),
            },
        ));
    }

    // 2. 区间语法 `a..b`
    if let Some((lhs, rhs)) = expr.split_once("..") {
        let a = lhs.trim();
        let b = rhs.trim();
        if !a.is_empty() && !b.is_empty() {
            if is_num
                && let (Some(va), Some(vb)) = (parse_numeric_literal(a), parse_numeric_literal(b))
            {
                let (lo, hi) = if va <= vb { (va, vb) } else { (vb, va) };
                return Ok((
                    format!("TRY_CAST({} AS DOUBLE) BETWEEN {} AND {}", q_col, lo, hi),
                    ActiveColumnFilter {
                        column: col_name.to_string(),
                        raw_expr: expr.to_string(),
                        display_chip: format!("{} {}..{}", col_name, a, b),
                    },
                ));
            }
            return Ok((
                format!(
                    "CAST({} AS VARCHAR) BETWEEN '{}' AND '{}'",
                    q_col,
                    escape_sql_str(a),
                    escape_sql_str(b)
                ),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} {}..{}", col_name, a, b),
                },
            ));
        }
    }

    // 3. 比较运算符（>=, <=, !=, <>, >, <, =）
    let ops = [">=", "<=", "!=", "<>", ">", "<", "="];
    for op in ops {
        if let Some(rest) = expr.strip_prefix(op) {
            let rhs = rest.trim();
            if rhs.is_empty() {
                bail!("筛选条件「{}」缺少比较值", expr);
            }
            let norm_op = if op == "<>" { "!=" } else { op };
            if is_num {
                let Some(val) = parse_numeric_literal(rhs) else {
                    bail!("数值列「{}」无法解析数字：{}", col_name, rhs);
                };
                let pred = if norm_op == "!=" {
                    format!("({} IS NULL OR TRY_CAST({} AS DOUBLE) != {})", q_col, q_col, val)
                } else {
                    format!("TRY_CAST({} AS DOUBLE) {} {}", q_col, norm_op, val)
                };
                return Ok((
                    pred,
                    ActiveColumnFilter {
                        column: col_name.to_string(),
                        raw_expr: expr.to_string(),
                        display_chip: format!("{} {}{}", col_name, norm_op, rhs),
                    },
                ));
            } else if is_temp {
                let esc = escape_sql_str(rhs);
                let pred = if norm_op == "!=" {
                    format!("({} IS NULL OR CAST({} AS VARCHAR) != '{}')", q_col, q_col, esc)
                } else {
                    format!("CAST({} AS VARCHAR) {} '{}'", q_col, norm_op, esc)
                };
                return Ok((
                    pred,
                    ActiveColumnFilter {
                        column: col_name.to_string(),
                        raw_expr: expr.to_string(),
                        display_chip: format!("{} {}{}", col_name, norm_op, rhs),
                    },
                ));
            } else {
                let esc = escape_sql_str(rhs);
                let pred = if norm_op == "!=" {
                    format!("({} IS NULL OR CAST({} AS VARCHAR) != '{}')", q_col, q_col, esc)
                } else {
                    format!("CAST({} AS VARCHAR) {} '{}'", q_col, norm_op, esc)
                };
                return Ok((
                    pred,
                    ActiveColumnFilter {
                        column: col_name.to_string(),
                        raw_expr: expr.to_string(),
                        display_chip: format!("{} {}{}", col_name, norm_op, rhs),
                    },
                ));
            }
        }
    }

    // 4. 前缀 ^ / 后缀 $ / 排除 ! / 显式模糊 ~
    if let Some(rest) = expr.strip_prefix('^') {
        let kw = rest.trim();
        if !kw.is_empty() {
            return Ok((
                format!("CAST({} AS VARCHAR) ILIKE '{}%'", q_col, escape_sql_str(kw)),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} ^{}", col_name, kw),
                },
            ));
        }
    }
    if let Some(rest) = expr.strip_prefix('$') {
        let kw = rest.trim();
        if !kw.is_empty() {
            return Ok((
                format!("CAST({} AS VARCHAR) ILIKE '%{}'", q_col, escape_sql_str(kw)),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} ${}", col_name, kw),
                },
            ));
        }
    }
    if let Some(rest) = expr.strip_prefix('!') {
        let kw = rest.trim();
        if !kw.is_empty() {
            return Ok((
                format!(
                    "({} IS NULL OR CAST({} AS VARCHAR) NOT ILIKE '%{}%')",
                    q_col,
                    q_col,
                    escape_sql_str(kw)
                ),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} !{}", col_name, kw),
                },
            ));
        }
    }
    if let Some(rest) = expr.strip_prefix('~') {
        let kw = rest.trim();
        if !kw.is_empty() {
            return Ok((
                format!(
                    "CAST({} AS VARCHAR) ILIKE '%{}%'",
                    q_col,
                    escape_sql_str(kw)
                ),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} ~{}", col_name, kw),
                },
            ));
        }
    }

    // 5. 默认裸输入：数值列若为合法数字则精确匹配（同时可输入 ~123 做模糊）；文本/时间列为包含查询
    if is_num {
        if let Some(val) = parse_numeric_literal(expr) {
            return Ok((
                format!("TRY_CAST({} AS DOUBLE) = {}", q_col, val),
                ActiveColumnFilter {
                    column: col_name.to_string(),
                    raw_expr: expr.to_string(),
                    display_chip: format!("{} = {}", col_name, expr),
                },
            ));
        }
        return Ok((
            format!(
                "CAST({} AS VARCHAR) ILIKE '%{}%'",
                q_col,
                escape_sql_str(expr)
            ),
            ActiveColumnFilter {
                column: col_name.to_string(),
                raw_expr: expr.to_string(),
                display_chip: format!("{} ~{}", col_name, expr),
            },
        ));
    }

    Ok((
        format!(
            "CAST({} AS VARCHAR) ILIKE '%{}%'",
            q_col,
            escape_sql_str(expr)
        ),
        ActiveColumnFilter {
            column: col_name.to_string(),
            raw_expr: expr.to_string(),
            display_chip: format!("{} ~{}", col_name, expr),
        },
    ))
}

fn format_temporal_span_cn(secs: f64) -> String {
    if secs < 60.0 {
        return "同一时刻".to_string();
    }
    let days = (secs / 86_400.0).floor() as u64;
    if days >= 365 {
        let years = days / 365;
        let months = (days % 365) / 30;
        if months > 0 {
            format!("{} 年 {} 个月", years, months)
        } else {
            format!("{} 年", years)
        }
    } else if days >= 60 {
        let months = days / 30;
        let rem_days = days % 30;
        if rem_days > 0 {
            format!("{} 个月 {} 天", months, rem_days)
        } else {
            format!("{} 个月", months)
        }
    } else if days >= 1 {
        format!("{} 天", days)
    } else {
        let hours = (secs / 3600.0).floor() as u64;
        if hours >= 1 {
            format!("{} 小时", hours)
        } else {
            format!("{} 分钟", (secs / 60.0).round() as u64)
        }
    }
}

fn format_compact_metric(v: f64) -> String {
    let abs = v.abs();
    if abs >= 100_000_000.0 {
        format!("{:.2}亿", v / 100_000_000.0)
    } else if abs >= 10_000.0 {
        format!("{:.1}w", v / 10_000.0)
    } else if abs >= 1_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else if (v - v.round()).abs() < 1e-6 {
        format!("{:.0}", v)
    } else {
        format!("{:.2}", v)
    }
}

#[cfg(test)]
mod value_formatting_tests {
    use super::*;

    #[test]
    fn formats_all_duckdb_temporal_and_complex_types_human_readably() {
        let store = DuckStore::open_in_memory().expect("open in-memory duckdb");
        let page = store
            .query_sheet_page(
                "SELECT \
                    DATE '2026-12-03' AS d, \
                    TIMESTAMP '2026-12-03 15:47:35' AS ts_us, \
                    TIMESTAMP '2026-12-03 15:47:35.125' AS ts_ms, \
                    TIMESTAMP_S '2026-12-03 08:09:10' AS ts_s, \
                    TIME '09:05:06.5' AS t_val, \
                    INTERVAL '1 year 2 months 3 days 4 hours 5 minutes 6 seconds' AS iv, \
                    [1, 2, 3] AS arr, \
                    {'k': 'v', 'n': 42} AS obj",
                None,
                0,
                10,
                Vec::new(),
                Vec::new(),
                |_| None,
            )
            .expect("query temporal types");

        assert_eq!(page.rows.len(), 1);
        let row = &page.rows[0];
        assert_eq!(row[0].as_deref(), Some("2026-12-03"));
        assert_eq!(row[1].as_deref(), Some("2026-12-03 15:47:35"));
        assert_eq!(row[2].as_deref(), Some("2026-12-03 15:47:35.125"));
        assert_eq!(row[3].as_deref(), Some("2026-12-03 08:09:10"));
        assert_eq!(row[4].as_deref(), Some("09:05:06.5"));
        assert_eq!(row[5].as_deref(), Some("1 year 2 months 3 days 04:05:06"));
        assert_eq!(row[6].as_deref(), Some("[1, 2, 3]"));
        assert!(
            row[7]
                .as_deref()
                .is_some_and(|s| s.contains("k: v") && s.contains("n: 42")),
            "struct got {:?}",
            row[7]
        );
        // 绝不再出现 Rust Debug 原始枚举字符串
        for cell in row.iter().flatten() {
            assert!(
                !cell.contains("Timestamp(") && !cell.contains("Time64(") && !cell.contains("Interval {"),
                "发现未格式化原始类型: {}",
                cell
            );
        }
    }
}
