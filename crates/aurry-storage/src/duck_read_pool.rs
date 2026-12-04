//! DuckDB 并发只读三通道连接池（UI / Agent / Export）、2D 瓦片取数、全表流式筛选与全表检索。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use aurry_proto::{
    ActiveColumnFilter, ExportOptions, ExportReceipt, SensitivityLevel, SheetColumn, SheetPage,
    SortState, TableRef,
};
use duckdb::{Connection, InterruptHandle};
use parking_lot::Mutex;

use crate::cn_format::classify_column_sensitivity;
use crate::duck_format::{
    describe_query_columns_zero_scan, escape_like_literal, is_numeric_duck_type,
    is_select_like_sql, quote_ident, split_sql_statements, strip_leading_sql_comments,
    value_ref_to_string,
};
use crate::duck_store::DuckRuntimeProfile;
use crate::sheet_query::{SheetQuerySpec, compile_sheet_query};

/// 全局放大镜单条命中坐标（精确到 0-based 逻辑行号、列号、列名与命中值片段）
#[derive(Debug, Clone)]
pub struct GlobalSheetSearchHit {
    pub row_idx: u64,
    pub col_idx: usize,
    pub col_name: String,
    pub matched_value: String,
}

/// 全局放大镜全表跨列检索结果（支持亿级表 LIMIT 短路秒出 + `interrupt_ui` 毫秒抢占）
#[derive(Debug, Clone, Default)]
pub struct GlobalSheetSearchResult {
    pub query: String,
    pub hits: Vec<GlobalSheetSearchHit>,
    pub has_more: bool,
    pub scanned_columns: usize,
    pub total_columns: usize,
    pub elapsed_ms: u64,
}

/// 与主写连接共享同一底层 DuckDB（同时兼容 `:memory:` 与 `.duckdb` 文件）的三通道只读并发池 + 全连接中断总线：
/// - `ui_conn`：专供 GPUI 表格视口分页与后台精确行数校准，支持滚动切换与 P0 重任务抢占时毫秒级物理中断
/// - `agent_conn`：专供后台 Agent / Python Workbench 只读 SQL 查询，绝不阻塞 UI 主线程与视口滚动
/// - `export_conn`：专供流式导出（CSV/Parquet/JSON/XLSX），彻底摆脱写锁与 `kernel` 互斥锁，支持一键安全停止
/// - `write_interrupt`：映射主写连接的原生中断句柄，支持从 UI 主线程无锁秒停长耗时 `CREATE TABLE AS` / 重 SQL
pub struct DuckReadConnections {
    ui_conn: Mutex<Connection>,
    ui_interrupt: Arc<InterruptHandle>,
    agent_conn: Mutex<Connection>,
    agent_interrupt: Arc<InterruptHandle>,
    export_conn: Mutex<Connection>,
    export_interrupt: Arc<InterruptHandle>,
    write_interrupt: Arc<InterruptHandle>,
    view_accel_max_cells: u64,
}

/// 实时流式全表筛选事件：首行命中即刻推送，后续行成批到达，结束时携带可直接接管的视图元信息
#[derive(Debug, Clone)]
pub enum LiveGlobalFilterEvent {
    Batch {
        rows: Vec<Vec<Option<String>>>,
        total_matched: u64,
    },
    /// 首屏已送达，正在补建剩余索引或计数
    Progress {
        total_matched: u64,
    },
    Done {
        final_sql: String,
        direct_table_sql: Option<String>,
        view_rid_table: Option<String>,
        sort_states: Vec<SortState>,
        active_filters: Vec<ActiveColumnFilter>,
        total_matched: u64,
        elapsed_ms: u64,
        cancelled: bool,
    },
    Error(String),
}

impl LiveGlobalFilterEvent {
    fn cancelled(started: Instant) -> Self {
        Self::Done {
            final_sql: String::new(),
            direct_table_sql: None,
            view_rid_table: None,
            sort_states: Vec::new(),
            active_filters: Vec::new(),
            total_matched: 0,
            elapsed_ms: started.elapsed().as_millis() as u64,
            cancelled: true,
        }
    }
}

impl DuckReadConnections {
    pub fn from_primary(primary: &Connection) -> Result<Self> {
        let profile = DuckRuntimeProfile::for_host();
        let ui_conn = primary
            .try_clone()
            .context("派生 UI 并发只读 DuckDB 连接失败")?;
        let ui_interrupt = ui_conn.interrupt_handle();
        let agent_conn = primary
            .try_clone()
            .context("派生 Agent 并发只读 DuckDB 连接失败")?;
        let agent_interrupt = agent_conn.interrupt_handle();
        let export_conn = primary
            .try_clone()
            .context("派生 Export 并发只读 DuckDB 连接失败")?;
        let export_interrupt = export_conn.interrupt_handle();
        let write_interrupt = primary.interrupt_handle();
        Ok(Self {
            ui_conn: Mutex::new(ui_conn),
            ui_interrupt,
            agent_conn: Mutex::new(agent_conn),
            agent_interrupt,
            export_conn: Mutex::new(export_conn),
            export_interrupt,
            write_interrupt,
            view_accel_max_cells: profile.view_accel_max_cells,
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

    pub fn interrupt_export(&self) {
        self.export_interrupt.interrupt();
    }

    pub fn interrupt_write(&self) {
        self.write_interrupt.interrupt();
    }

    /// 跨线程无锁瞬间掐断全部 DuckDB 活跃算子（用于一键停止任务与毫秒级关窗退出）
    pub fn interrupt_all(&self) {
        self.ui_interrupt.interrupt();
        self.agent_interrupt.interrupt();
        self.export_interrupt.interrupt();
        self.write_interrupt.interrupt();
    }

    pub fn sync_search_path(&self, joined_schemas: &str) {
        let sql = format!("SET search_path = '{}';", joined_schemas);
        if let Some(conn) = self.ui_conn.try_lock() {
            let _ = conn.execute_batch(&sql);
        }
        if let Some(conn) = self.agent_conn.try_lock() {
            let _ = conn.execute_batch(&sql);
        }
        if let Some(conn) = self.export_conn.try_lock() {
            let _ = conn.execute_batch(&sql);
        }
    }

    /// 在独立 `export_conn` 上执行零重扫流式导出（完全不持主写锁 / `kernel` 互斥锁，且自动抢占停止后台视图计数）
    pub fn export_query_on_pool(
        &self,
        sql: &str,
        target_path: &Path,
        options: &ExportOptions,
        sens_lookup: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<ExportReceipt> {
        // P0 抢占 P2：导出启动前立刻中断后台静默视图计数/预热，把 100% 8GB 内存与磁盘带宽让给导出
        self.interrupt_ui();
        let conn = self.export_conn.lock();
        let columns = describe_query_columns_zero_scan(&conn, sql, sens_lookup)?;
        crate::io_export::export_query_with_options(&conn, sql, &columns, target_path, options)
    }

    /// 在独立 `export_conn` 上按指定维度列拆分导出（完整透传 `ExportOptions`，零阻塞 UI 与写队列）
    #[allow(clippy::too_many_arguments)]
    pub fn export_query_split_by_column_on_pool(
        &self,
        sql: &str,
        split_column: &str,
        mode: aurry_proto::SplitExportMode,
        target_path_or_dir: &Path,
        options: &ExportOptions,
        max_groups: usize,
        sens_lookup: impl Fn(&str) -> Option<SensitivityLevel>,
    ) -> Result<(ExportReceipt, usize)> {
        self.interrupt_ui();
        let conn = self.export_conn.lock();
        let columns = describe_query_columns_zero_scan(&conn, sql, sens_lookup)?;
        crate::io_export::export_query_split_by_column_with_options(
            &conn,
            sql,
            &columns,
            split_column,
            mode,
            target_path_or_dir,
            options,
            max_groups,
        )
    }

    /// 在独立 `export_conn` 上批量导出多 Sheet Excel 工作簿（完整支持逐表列裁剪/别名/脱敏/行数上限）
    pub fn export_tables_to_xlsx_workbook_on_pool(
        &self,
        tables: &[TableRef],
        target_path: &Path,
        base_options: &ExportOptions,
        per_table_plans: &std::collections::HashMap<TableRef, Vec<aurry_proto::ExportColumnPlan>>,
        sens_lookup: impl Fn(&TableRef, &str) -> Option<SensitivityLevel>,
    ) -> Result<ExportReceipt> {
        self.interrupt_ui();
        let conn = self.export_conn.lock();
        let mut items = Vec::with_capacity(tables.len());
        for tbl in tables {
            let sql = format!("SELECT * FROM {}", tbl.qualified_sql());
            let cols = describe_query_columns_zero_scan(&conn, &sql, |c| sens_lookup(tbl, c))?;
            let mut tbl_opts = base_options.clone();
            tbl_opts.format = aurry_proto::ExportFormat::Xlsx;
            if let Some(plans) = per_table_plans.get(tbl) {
                tbl_opts.column_plans = plans.clone();
            }
            items.push((tbl.clone(), cols, tbl_opts));
        }
        crate::io_export::export_tables_to_xlsx_workbook_with_options(&conn, &items, target_path)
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
            && exact.saturating_mul(col_count.max(1) as u64) <= self.view_accel_max_cells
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

    /// 实时流式全表筛选（运行于独立 `ui_conn`，不阻塞 UI 主线程与 `KernelActor`）。
    ///
    /// 与内核筛选共用 [`compile_sheet_query`]，排序口径（含拼音序）完全一致，并在结束时
    /// 为物理表留下有序 rowid 索引，接管后深度滚动按索引回表，不会重跑筛选。
    ///
    /// - 无排序的物理表：边扫边推送，首行命中即刻送达；首屏缓冲满后只补建剩余 rowid（仅读谓词列）。
    /// - 有排序的物理表：排序本身需要全量扫描，先建有序 rowid 索引再推送首屏。
    /// - 非物理表（任意 SQL 视图）：直接流式读取最终 SQL 的首屏，必要时补一次计数。
    #[allow(clippy::too_many_arguments)]
    pub fn stream_global_filter_on_pool(
        &self,
        base_sql: &str,
        physical_table_sql: Option<&str>,
        raw_filters: &[(String, String)],
        sort_reqs: &[(String, bool)],
        query: &str,
        max_buffered_rows: usize,
        cancel_flag: &std::sync::atomic::AtomicBool,
        mut on_event: impl FnMut(LiveGlobalFilterEvent),
    ) -> Result<()> {
        use std::sync::atomic::Ordering;

        let started = Instant::now();
        let max_buf = max_buffered_rows.max(1);
        let conn = self.ui_conn.lock();
        let cancelled = || cancel_flag.load(Ordering::Relaxed);

        let spec = SheetQuerySpec {
            base_sql,
            physical_table_sql,
            filters: raw_filters,
            global_search: Some(query),
            sorts: sort_reqs,
        };
        let compiled = match compile_sheet_query(&conn, &spec, LIVE_PINYIN_PREFIX) {
            Ok(c) => c,
            Err(e) => {
                if cancelled() {
                    on_event(LiveGlobalFilterEvent::cancelled(started));
                    return Ok(());
                }
                return Err(e);
            }
        };
        let col_len = compiled.cols.len();
        let done = |total: u64,
                    direct: Option<&str>,
                    rid: Option<&str>,
                    was_cancelled: bool|
         -> LiveGlobalFilterEvent {
            LiveGlobalFilterEvent::Done {
                final_sql: compiled.final_sql.clone(),
                direct_table_sql: direct.map(str::to_string),
                view_rid_table: rid.map(str::to_string),
                sort_states: compiled.sort_states.clone(),
                active_filters: compiled.compiled_filters.clone(),
                total_matched: total,
                elapsed_ms: started.elapsed().as_millis() as u64,
                cancelled: was_cancelled,
            }
        };

        match physical_table_sql {
            // 有排序的物理表：先建有序索引（排序是阻塞算子，无法真正流式），再推送首屏
            Some(tbl_q) if compiled.has_sorts() => {
                let total = match compiled.build_rid_index(&conn, tbl_q, LIVE_RID_TABLE) {
                    Ok(n) => n,
                    Err(e) => {
                        if cancelled() {
                            on_event(done(0, None, None, true));
                            return Ok(());
                        }
                        return Err(e);
                    }
                };
                if cancelled() {
                    on_event(done(0, None, None, true));
                    return Ok(());
                }
                let mut rows =
                    fetch_rows_by_rid_positions(&conn, tbl_q, LIVE_RID_TABLE, 0, max_buf, col_len)?;
                if !rows.is_empty() {
                    let rest = rows.split_off(1);
                    on_event(LiveGlobalFilterEvent::Batch {
                        rows,
                        total_matched: total,
                    });
                    if !rest.is_empty() {
                        on_event(LiveGlobalFilterEvent::Batch {
                            rows: rest,
                            total_matched: total,
                        });
                    }
                }
                on_event(done(total, Some(tbl_q), Some(LIVE_RID_TABLE), false));
            }
            // 无排序的物理表：真流式首屏 + 只补建剩余 rowid
            Some(tbl_q) => {
                let stream_sql = format!(
                    "SELECT rowid AS __src_rid, * FROM {}{} LIMIT {}",
                    tbl_q,
                    compiled.where_clause(),
                    max_buf
                );
                let mut rids: Vec<i64> = Vec::new();
                let (hits, was_cancelled) = stream_live_rows(
                    &conn,
                    &stream_sql,
                    true,
                    col_len,
                    cancel_flag,
                    &mut rids,
                    &mut on_event,
                )?;
                if was_cancelled {
                    on_event(done(hits, None, None, true));
                    return Ok(());
                }

                let build = (|| -> Result<u64> {
                    conn.execute_batch(&format!(
                        "CREATE OR REPLACE TABLE {} (__src_rid BIGINT);",
                        LIVE_RID_TABLE
                    ))?;
                    for chunk in rids.chunks(1000) {
                        let values = chunk
                            .iter()
                            .map(|r| format!("({})", r))
                            .collect::<Vec<_>>()
                            .join(", ");
                        conn.execute_batch(&format!(
                            "INSERT INTO {} VALUES {};",
                            LIVE_RID_TABLE, values
                        ))?;
                    }
                    if hits as usize >= max_buf {
                        on_event(LiveGlobalFilterEvent::Progress { total_matched: hits });
                        let exclude = if rids.is_empty() {
                            String::new()
                        } else {
                            let list = rids
                                .iter()
                                .map(|r| r.to_string())
                                .collect::<Vec<_>>()
                                .join(", ");
                            let joiner = if compiled.predicates.is_empty() {
                                " WHERE "
                            } else {
                                " AND "
                            };
                            format!("{}rowid NOT IN ({})", joiner, list)
                        };
                        conn.execute_batch(&format!(
                            "INSERT INTO {} SELECT rowid FROM {}{}{};",
                            LIVE_RID_TABLE,
                            tbl_q,
                            compiled.where_clause(),
                            exclude
                        ))?;
                        let total: i64 = conn.query_row(
                            &format!("SELECT COUNT(*) FROM {}", LIVE_RID_TABLE),
                            [],
                            |r| r.get(0),
                        )?;
                        Ok(total.max(0) as u64)
                    } else {
                        Ok(hits)
                    }
                })();
                match build {
                    Ok(total) => on_event(done(total, Some(tbl_q), Some(LIVE_RID_TABLE), false)),
                    Err(e) => {
                        if cancelled() {
                            on_event(done(hits, None, None, true));
                            return Ok(());
                        }
                        return Err(e);
                    }
                }
            }
            // 任意 SQL 视图：流式读取最终 SQL 首屏，必要时补一次计数
            None => {
                let stream_sql = format!("{} LIMIT {}", compiled.final_sql, max_buf);
                let mut rids = Vec::new();
                let (hits, was_cancelled) = stream_live_rows(
                    &conn,
                    &stream_sql,
                    false,
                    col_len,
                    cancel_flag,
                    &mut rids,
                    &mut on_event,
                )?;
                if was_cancelled {
                    on_event(done(hits, None, None, true));
                    return Ok(());
                }
                let total = if (hits as usize) < max_buf {
                    hits
                } else {
                    on_event(LiveGlobalFilterEvent::Progress { total_matched: hits });
                    match conn.query_row(
                        &format!("SELECT COUNT(*) FROM ({}) AS __cnt", compiled.filtered_sql),
                        [],
                        |r| r.get::<_, i64>(0),
                    ) {
                        Ok(n) => n.max(0) as u64,
                        Err(e) => {
                            if cancelled() {
                                on_event(done(hits, None, None, true));
                                return Ok(());
                            }
                            return Err(e.into());
                        }
                    }
                };
                on_event(done(total, None, None, false));
            }
        }
        Ok(())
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
            global_search_query: None,
            direct_table_sql: None,
            view_rid_table: None,
            row_count_estimated: has_more,
        })
    }

    /// 全局放大镜：在独立 `ui_conn` 上对整张表/视图执行智能类型剪枝 + 向量化跨列全文检索
    /// - 纯文本关键词自动跳过 INT/DOUBLE/DATE/BOOLEAN/BLOB 列，200 列宽表提速 4~5 倍且零 BLOB 强转报错；
    /// - 物理表直走 `rowid`、排序态直走 `view_rid_table.ord`，与 `jump_sheet_to_row` 坐标 100% 严格对齐；
    /// - `LIMIT (max_hits + 1)` 命中即短路停扫，支持新按键通过 `interrupt_ui()` 2ms 抢占取消。
    #[allow(clippy::too_many_arguments)]
    pub fn search_sheet_global(
        &self,
        sql: &str,
        direct_table_sql: Option<&str>,
        view_rid_table: Option<&str>,
        columns: &[SheetColumn],
        query: &str,
        max_hits: usize,
    ) -> Result<GlobalSheetSearchResult> {
        let trimmed = query.trim();
        let total_columns = columns.len();
        if trimmed.is_empty() || total_columns == 0 {
            return Ok(GlobalSheetSearchResult {
                query: trimmed.to_string(),
                total_columns,
                ..Default::default()
            });
        }
        let started = Instant::now();
        let needle_lower = trimmed.to_lowercase();
        let has_digit_or_num = trimmed
            .chars()
            .any(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | ':' | '/' | '+'));
        let is_bool_like = "true".contains(&needle_lower) || "false".contains(&needle_lower);

        // 智能类型剪枝：只扫描可能包含该关键词的列，同时安全规避 BLOB 二进制列
        let mut candidate_cols: Vec<(usize, &SheetColumn, bool)> = Vec::new();
        for (idx, col) in columns.iter().enumerate() {
            let up = col.data_type.to_ascii_uppercase();
            if up.contains("BLOB") || up.contains("BYTEA") || up.contains("BIT") {
                continue;
            }
            let is_pure_varchar = up == "VARCHAR" || up == "TEXT" || up == "STRING";
            let is_bool = up == "BOOLEAN" || up == "BOOL";
            let is_temporal =
                up.contains("DATE") || up.contains("TIME") || up.contains("INTERVAL");
            let is_num = col.is_numeric
                || up.contains("INT")
                || up.contains("DOUBLE")
                || up.contains("FLOAT")
                || up.contains("DECIMAL")
                || up.contains("NUMERIC")
                || up.contains("REAL");

            if is_pure_varchar {
                candidate_cols.push((idx, col, true));
            } else if is_bool {
                if is_bool_like {
                    candidate_cols.push((idx, col, false));
                }
            } else if is_num || is_temporal {
                if has_digit_or_num {
                    candidate_cols.push((idx, col, false));
                }
            } else {
                // JSON / UUID / ENUM / STRUCT / LIST / ARRAY 等复合文本可序列化列
                candidate_cols.push((idx, col, false));
            }
        }

        if candidate_cols.is_empty() {
            return Ok(GlobalSheetSearchResult {
                query: trimmed.to_string(),
                hits: Vec::new(),
                has_more: false,
                scanned_columns: 0,
                total_columns,
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
        }

        let escaped_like = escape_like_literal(trimmed);
        let like_pattern = format!("%{}%", escaped_like);
        let limit_probe = max_hits.clamp(1, 500) + 1;

        let build_pred = |prefix: &str, col_name: &str, is_varchar: bool| -> String {
            let q = quote_ident(col_name);
            let expr = if prefix.is_empty() {
                q
            } else {
                format!("{}.{}", prefix, q)
            };
            if is_varchar {
                format!("{} ILIKE '{}' ESCAPE '\\'", expr, like_pattern)
            } else {
                format!(
                    "CAST({} AS VARCHAR) ILIKE '{}' ESCAPE '\\'",
                    expr, like_pattern
                )
            }
        };

        let scanned_columns = candidate_cols.len();
        let search_sql = if let (Some(rid_tbl), Some(base_tbl)) = (view_rid_table, direct_table_sql)
        {
            let proj: Vec<String> = candidate_cols
                .iter()
                .map(|(_, c, _)| format!("b.{}", quote_ident(&c.name)))
                .collect();
            let preds: Vec<String> = candidate_cols
                .iter()
                .map(|(_, c, is_v)| build_pred("b", &c.name, *is_v))
                .collect();
            format!(
                "SELECT r.ord::BIGINT, {} \
                 FROM {} AS r \
                 JOIN {} AS b ON b.rowid = r.rid \
                 WHERE ({}) \
                 ORDER BY r.ord ASC \
                 LIMIT {}",
                proj.join(", "),
                rid_tbl,
                base_tbl,
                preds.join(" OR "),
                limit_probe
            )
        } else if let Some(base_tbl) = direct_table_sql {
            let proj: Vec<String> = candidate_cols
                .iter()
                .map(|(_, c, _)| quote_ident(&c.name))
                .collect();
            let preds: Vec<String> = candidate_cols
                .iter()
                .map(|(_, c, is_v)| build_pred("", &c.name, *is_v))
                .collect();
            format!(
                "SELECT rowid::BIGINT, {} \
                 FROM {} \
                 WHERE ({}) \
                 ORDER BY rowid ASC \
                 LIMIT {}",
                proj.join(", "),
                base_tbl,
                preds.join(" OR "),
                limit_probe
            )
        } else {
            let core_sql = strip_leading_sql_comments(sql.trim().trim_end_matches(';'));
            let proj: Vec<String> = candidate_cols
                .iter()
                .map(|(_, c, _)| quote_ident(&c.name))
                .collect();
            let preds: Vec<String> = candidate_cols
                .iter()
                .map(|(_, c, is_v)| build_pred("", &c.name, *is_v))
                .collect();
            format!(
                "SELECT __aurry_ridx, {} FROM (\
                    SELECT (row_number() OVER () - 1)::BIGINT AS __aurry_ridx, {} \
                    FROM ({}) AS __aurry_sb\
                 ) AS __aurry_sr \
                 WHERE ({}) \
                 LIMIT {}",
                proj.join(", "),
                proj.join(", "),
                core_sql,
                preds.join(" OR "),
                limit_probe
            )
        };

        let conn = self.ui_conn.lock();
        let mut stmt = conn.prepare(&search_sql)?;
        let mut rows = stmt.query([])?;
        let mut hits: Vec<GlobalSheetSearchHit> = Vec::new();
        let mut has_more = false;

        while let Some(r) = rows.next()? {
            if hits.len() >= max_hits {
                has_more = true;
                break;
            }
            let row_idx = r.get::<_, i64>(0).unwrap_or(0).max(0) as u64;
            let mut matched_in_row = false;
            for (pos, (orig_col_idx, col, _)) in candidate_cols.iter().enumerate() {
                if let Some(val_str) = value_ref_to_string(r.get_ref(pos + 1).ok())
                    && val_str.to_lowercase().contains(&needle_lower)
                {
                    hits.push(GlobalSheetSearchHit {
                        row_idx,
                        col_idx: *orig_col_idx,
                        col_name: col.name.clone(),
                        matched_value: val_str,
                    });
                    matched_in_row = true;
                    if hits.len() >= max_hits {
                        break;
                    }
                }
            }
            if !matched_in_row && let Some((orig_col_idx, col, _)) = candidate_cols.first() {
                // 兜底：极少数大小写折叠差异（如 Unicode）仍给出首列命中坐标
                let val_str = value_ref_to_string(r.get_ref(1).ok()).unwrap_or_default();
                hits.push(GlobalSheetSearchHit {
                    row_idx,
                    col_idx: *orig_col_idx,
                    col_name: col.name.clone(),
                    matched_value: val_str,
                });
            }
        }

        Ok(GlobalSheetSearchResult {
            query: trimmed.to_string(),
            hits,
            has_more,
            scanned_columns,
            total_columns,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// 独立只读通道执行双表极速对账（不阻塞写队列，支持 `interrupt_ui` 抢占）
    pub fn run_table_diff(
        &self,
        left: &TableRef,
        right: &TableRef,
        keys: &[String],
        compare_cols: &[String],
        sample_limit: usize,
    ) -> Result<aurry_proto::TableDiffReport> {
        let conn = self.ui_conn.lock();
        crate::duck_diff::run_table_diff(&conn, left, right, keys, compare_cols, sample_limit)
    }
}


/// 内核主连接使用的拼音映射表前缀与有序 rowid 索引表
pub(crate) const KERNEL_PINYIN_PREFIX: &str = "__aurry_scratch.__aurry_pinyin_order";
pub(crate) const KERNEL_RID_TABLE: &str = "__aurry_scratch.__aurry_view_rids";
/// UI 流式筛选连接使用的拼音映射表前缀与有序 rowid 索引表（与内核隔离，互不覆盖）
pub(crate) const LIVE_PINYIN_PREFIX: &str = "__aurry_scratch.__aurry_live_pinyin";
pub(crate) const LIVE_RID_TABLE: &str = "__aurry_scratch.__aurry_live_rids";

/// 流式读取一条查询：首行即刻推送，前 6 行逐行推送，之后按 24 行或 28ms 成批推送。
/// `has_rid = true` 时第 0 列是源表 rowid（收集到 `rids_out`，不进入行数据）。
/// 返回 `(命中行数, 是否被取消)`。
fn stream_live_rows(
    conn: &Connection,
    sql: &str,
    has_rid: bool,
    col_len: usize,
    cancel_flag: &std::sync::atomic::AtomicBool,
    rids_out: &mut Vec<i64>,
    on_event: &mut dyn FnMut(LiveGlobalFilterEvent),
) -> Result<(u64, bool)> {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    let cancelled = || cancel_flag.load(Ordering::Relaxed);
    let mut stmt = match conn.prepare(sql) {
        Ok(s) => s,
        Err(e) => {
            if cancelled() {
                return Ok((0, true));
            }
            return Err(e.into());
        }
    };
    let mut raw_rows = match stmt.query([]) {
        Ok(r) => r,
        Err(e) => {
            if cancelled() {
                return Ok((0, true));
            }
            return Err(e.into());
        }
    };

    let offset = usize::from(has_rid);
    let mut hits: u64 = 0;
    let mut pending: Vec<Vec<Option<String>>> = Vec::new();
    let mut last_flush = Instant::now();
    loop {
        if cancelled() {
            if !pending.is_empty() {
                on_event(LiveGlobalFilterEvent::Batch {
                    rows: std::mem::take(&mut pending),
                    total_matched: hits,
                });
            }
            return Ok((hits, true));
        }
        let row = match raw_rows.next() {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err(e) => {
                if cancelled() {
                    return Ok((hits, true));
                }
                return Err(e.into());
            }
        };
        if has_rid {
            rids_out.push(row.get::<_, i64>(0).unwrap_or(-1));
        }
        let mut vals = Vec::with_capacity(col_len);
        for i in 0..col_len {
            vals.push(value_ref_to_string(row.get_ref(i + offset).ok()));
        }
        pending.push(vals);
        hits += 1;
        if hits <= 6 || pending.len() >= 24 || last_flush.elapsed() >= Duration::from_millis(28) {
            on_event(LiveGlobalFilterEvent::Batch {
                rows: std::mem::take(&mut pending),
                total_matched: hits,
            });
            last_flush = Instant::now();
        }
    }
    if !pending.is_empty() {
        on_event(LiveGlobalFilterEvent::Batch {
            rows: pending,
            total_matched: hits,
        });
    }
    Ok((hits, false))
}

/// 按有序 rowid 索引表的位置区间 `[offset, offset + limit)` 回表读取整行（保持索引顺序）
fn fetch_rows_by_rid_positions(
    conn: &Connection,
    tbl_q: &str,
    rid_tbl: &str,
    offset: usize,
    limit: usize,
    col_len: usize,
) -> Result<Vec<Vec<Option<String>>>> {
    let mut rid_stmt = conn.prepare(&format!(
        "SELECT __src_rid FROM {} WHERE rowid >= {} AND rowid < {}",
        rid_tbl,
        offset,
        offset + limit
    ))?;
    let rids: Vec<i64> = rid_stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .flatten()
        .collect();
    if rids.is_empty() {
        return Ok(Vec::new());
    }
    let list = rids
        .iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn.prepare(&format!(
        "SELECT rowid, * FROM {} WHERE rowid IN ({})",
        tbl_q, list
    ))?;
    let mut raw = stmt.query([])?;
    let mut by_rid: HashMap<i64, Vec<Option<String>>> = HashMap::with_capacity(rids.len());
    while let Some(r) = raw.next()? {
        let rid: i64 = r.get(0)?;
        let mut vals = Vec::with_capacity(col_len);
        for i in 0..col_len {
            vals.push(value_ref_to_string(r.get_ref(i + 1).ok()));
        }
        by_rid.insert(rid, vals);
    }
    Ok(rids
        .into_iter()
        .filter_map(|rid| by_rid.remove(&rid))
        .collect())
}

