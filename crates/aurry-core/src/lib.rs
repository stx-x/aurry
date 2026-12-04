use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use arc_swap::ArcSwap;
use parking_lot::Mutex;

pub mod actor;
pub use actor::{KernelEvent, KernelHandle};
use aurry_proto::{
    AgentTelemetryEntry, AgentTelemetryKind, AirlockAuditRecord, AppSettings,
    AssetClassificationItem, AttachedDatabaseInfo, AuditReportFormat, AuditReportReceipt,
    ColumnProfile, ExportReceipt, FolioTableCard, ImportCleanOptions, ImportColumnTypeOverride,
    ImportConflictPolicy, ImportSession, ImportStorageMode, MutationKind, MutationPreview,
    PersistedAgentSessionRecord, ProceduralSkill, RecentUserDb, SchemaCompletionItem,
    SchemaSection, SecurityPosture, SensitivityLevel, SheetPage, SpatialStage, TableRef,
    TemporalGranularity, VaultPasswordItem, WorkbenchAction, WorkspaceKind, WorkspaceMemoryItem,
};
use aurry_storage::{
    DiscoveredImportSource, DuckReadConnections, DuckStore, EphemeralSecret, MetaStore,
    ParsedRawSheet, RawCell, StreamedExcelDescriptor, build_staged_import_select_sql,
    default_import_column_plans, detect_header_row, discover_file_sources_with_temp_dir,
    expand_import_paths, is_supported_tabular_path, parse_clipboard_grid, quote_ident,
    sanitize_table_name,
};

pub const DEFAULT_SHEET_WINDOW: u64 = 256;

/// 工作台实时态势快照（同时投影给 GPUI 界面渲染与后续 AI Agent 感知引擎）
#[derive(Debug, Clone)]
pub struct WorkbenchSnapshot {
    pub workspace_kind: WorkspaceKind,
    pub file_size_bytes: Option<u64>,
    pub stage: SpatialStage,
    pub settings: AppSettings,
    pub schemas: Vec<SchemaSection>,
    pub folio_cards: Vec<FolioTableCard>,
    /// 最近打开的表（按打开时间倒序，仅包含当前库中仍存在的表）
    pub recent_tables: Vec<TableRef>,
    pub recent_user_dbs: Vec<RecentUserDb>,
    /// Phase 3：当前工作区已挂载的协同外部数据库（`.duckdb` / `.sqlite`，含只读/读写状态与表数）
    pub attached_databases: Vec<AttachedDatabaseInfo>,
    pub focused_table: Option<TableRef>,
    pub sheet_page: Option<SheetPage>,
    /// 当前视图剥离筛选/排序前的原始基表 SQL（供前端流式全表筛选反复切换关键词零叠套）
    pub active_base_sql: Option<String>,
    /// 当前基表可走 rowid 索引通道时的物理表限定名（与内核筛选同一判定）
    pub active_physical_table_sql: Option<String>,
    pub pending_mutation: Option<MutationPreview>,
    /// M3：当前活跃的零向导导入预演会话（一级待导画卷 ⇄ 二级单表深看）
    pub import_session: Option<ImportSession>,
    /// M3：当处于二级「单表全屏深看」时的实时虚拟表窗口数据
    pub import_inspect_page: Option<SheetPage>,
    /// M3：本机常用解密密码本（脱敏清单，绝不向界面暴露明文）
    pub vault_passwords: Vec<VaultPasswordItem>,
    /// M3：最近一次导出回执
    pub last_export_receipt: Option<ExportReceipt>,
    /// M4：当前活跃大模型供应商的掩码 API Key（界面仅显示掩码，永不暴露明文）
    pub llm_api_key_masked: Option<String>,
    /// M4：搭档业务记忆本（全局 + 当前库专属口径）
    pub workspace_memories: Vec<WorkspaceMemoryItem>,
    /// M4：个人口令结晶（`/slash` 工作流）
    pub procedural_skills: Vec<ProceduralSkill>,
    /// M4：最近出境报文透视记录（第四道铁闸）
    pub airlock_audit_logs: Vec<AirlockAuditRecord>,
    /// M4：出境审计 SHA-256 哈希链完整性校验状态
    pub airlock_chain_intact: bool,
    /// M4 v2：当前 API 密钥底层托管后端标签（macOS 原生钥匙串 / 本机隔离密钥库）
    pub keychain_backend: String,
    pub completions: Vec<SchemaCompletionItem>,
    pub resume_fallback_notice: Option<(PathBuf, String)>,
    pub can_restore_deleted: bool,
    pub can_undo_mutation: bool,
}

/// 目录元信息内存缓存（按需失效，使百表环境切换视图/点表/筛排达到亚毫秒响应）
#[derive(Debug, Default)]
struct CatalogCache {
    dirty: bool,
    schemas: Vec<SchemaSection>,
    folio_cards: Vec<FolioTableCard>,
    completions: Vec<SchemaCompletionItem>,
}

/// SQLite 元数据与系统钥匙串快照缓存（按域按需失效）：
/// 排序、筛选、切页等高频操作不再反复执行设置/记忆/口令/近期表查询或触碰系统钥匙串；
/// 涉密出境审计哈希链 (`airlock_audit_logs`) 刻意不缓存，确保外部篡改磁盘 SQLite 时可实时告警。
#[derive(Debug)]
struct MetaSnapshotCache {
    cached_db_key: String,
    settings_dirty: bool,
    recents_dirty: bool,
    vault_dirty: bool,
    memories_dirty: bool,
    skills_dirty: bool,
    settings: AppSettings,
    llm_api_key_masked: Option<String>,
    raw_recent_tables: Vec<TableRef>,
    recent_user_dbs: Vec<RecentUserDb>,
    vault_passwords: Vec<VaultPasswordItem>,
    workspace_memories: Vec<WorkspaceMemoryItem>,
    procedural_skills: Vec<ProceduralSkill>,
    reload_count: u64,
}

impl MetaSnapshotCache {
    fn new_dirty() -> Self {
        Self {
            cached_db_key: String::new(),
            settings_dirty: true,
            recents_dirty: true,
            vault_dirty: true,
            memories_dirty: true,
            skills_dirty: true,
            settings: AppSettings::default(),
            llm_api_key_masked: None,
            raw_recent_tables: Vec::new(),
            recent_user_dbs: Vec::new(),
            vault_passwords: Vec::new(),
            workspace_memories: Vec::new(),
            procedural_skills: Vec::new(),
            reload_count: 0,
        }
    }

    fn mark_all_dirty(&mut self) {
        self.settings_dirty = true;
        self.recents_dirty = true;
        self.vault_dirty = true;
        self.memories_dirty = true;
        self.skills_dirty = true;
    }
}

/// Aurry v4 核心微内核（人机同权 Action 总线 + Agent 内部遥测黑匣子）
pub struct WorkbenchKernel {
    duck: DuckStore,
    meta: MetaStore,
    stage: SpatialStage,
    focused_table: Option<TableRef>,
    /// 当前单表或基础查询 SQL（供多列漏斗筛选与排序正交叠加，不产生嵌套膨胀）
    active_base_sql: Option<String>,
    /// 活跃列头漏斗筛选条件列表 `(column_name, raw_expr)`
    active_filters: Vec<(String, String)>,
    /// 全局放大镜跨全表任意列筛选关键词（与列头漏斗筛选、多重排序正交叠加）
    global_search_filter: Option<String>,
    /// 活跃排序列表 `(column_name, descending)`，支持单列排序与 Shift+点击多重排序
    active_sorts: Vec<(String, bool)>,
    sheet_page: Option<SheetPage>,
    pending_mutation: Option<MutationPreview>,
    import_session: Option<ImportSession>,
    import_raw_sheets: HashMap<String, ParsedRawSheet>,
    import_streamed_excel: HashMap<String, StreamedExcelDescriptor>,
    import_temp_files: Vec<PathBuf>,
    import_inspect_page: Option<SheetPage>,
    pre_import_stage: SpatialStage,
    last_export_receipt: Option<ExportReceipt>,
    resume_fallback_notice: Option<(PathBuf, String)>,
    catalog_cache: Mutex<CatalogCache>,
    meta_cache: Mutex<MetaSnapshotCache>,
    /// v4.5 涉密词表缓存（随目录与敏感度标定失效，彻底消除 Agent 每轮重扫 12 张大表的阻塞）
    secret_entities_cache: Mutex<Option<Vec<(String, String)>>>,
    /// v4.5 人类近期操作环形缓冲区（最近 8 条，注入 `<workspace_state>` 让 AI 与用户共享视野）
    recent_human_actions: Mutex<VecDeque<String>>,
    /// 模型配置 / API 密钥变更版本号（供 KernelHandle 零开销按需刷新活跃密钥镜像，避免频繁触碰系统钥匙串）
    llm_secret_gen: std::sync::atomic::AtomicU64,
}

impl WorkbenchKernel {
    /// 按生产默认目录启动（仅内务 `meta.sqlite` 存本地，绝不生成默认业务 `.duckdb`）
    pub fn bootstrap_default(launch_file: Option<PathBuf>) -> Result<Self> {
        let meta_path = dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("com.aurry.v4")
            .join("meta.sqlite");
        Self::bootstrap_with_meta(Some(&meta_path), launch_file)
    }

    pub fn bootstrap_with_meta(
        meta_path: Option<&Path>,
        launch_file: Option<PathBuf>,
    ) -> Result<Self> {
        let meta = MetaStore::open(meta_path)?;
        let _settings = meta.load_settings()?;

        // 1. 优先响应系统双击文件打开（支持 .duckdb 用户库，以及 .xlsx/.xls/.csv/.parquet/.json/.zip 直接进空白内存预演）
        if let Some(ref p) = launch_file {
            if p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("duckdb") || ext.eq_ignore_ascii_case("db")
                })
                && let Ok(duck) = DuckStore::open_user_file(p, false)
            {
                meta.record_session_target(Some(p), None)?;
                let mut kernel = Self::new_with_stores(duck, meta, None);
                kernel.restore_persisted_attached_databases();
                kernel.auto_focus_initial_table(None);
                return Ok(kernel);
            }
            if is_supported_tabular_path(p) {
                let duck = DuckStore::open_in_memory()?;
                let mut kernel = Self::new_with_stores(duck, meta, None);
                let _ = kernel.dispatch(
                    WorkbenchAction::StageImportFiles {
                        paths: vec![p.clone()],
                    },
                    "系统",
                );
                return Ok(kernel);
            }
        }

        // 2. 默认总是从干净的「开始屏幕」启动（不自动重开上次关闭的大库/表；最近库列表留在开始屏一键点开）
        let duck = DuckStore::open_in_memory()?;
        Ok(Self::new_with_stores(duck, meta, None))
    }

    fn new_with_stores(
        duck: DuckStore,
        meta: MetaStore,
        resume_fallback_notice: Option<(PathBuf, String)>,
    ) -> Self {
        Self {
            duck,
            meta,
            stage: SpatialStage::Folio,
            focused_table: None,
            active_base_sql: None,
            active_filters: Vec::new(),
            global_search_filter: None,
            active_sorts: Vec::new(),
            sheet_page: None,
            pending_mutation: None,
            import_session: None,
            import_raw_sheets: HashMap::new(),
            import_streamed_excel: HashMap::new(),
            import_temp_files: Vec::new(),
            import_inspect_page: None,
            pre_import_stage: SpatialStage::Folio,
            last_export_receipt: None,
            resume_fallback_notice,
            catalog_cache: Mutex::new(CatalogCache {
                dirty: true,
                schemas: Vec::new(),
                folio_cards: Vec::new(),
                completions: Vec::new(),
            }),
            meta_cache: Mutex::new(MetaSnapshotCache::new_dirty()),
            secret_entities_cache: Mutex::new(None),
            recent_human_actions: Mutex::new(VecDeque::with_capacity(8)),
            llm_secret_gen: std::sync::atomic::AtomicU64::new(1),
        }
    }

    fn invalidate_catalog_cache(&self) {
        self.catalog_cache.lock().dirty = true;
        *self.secret_entities_cache.lock() = None;
    }

    fn invalidate_meta_all(&self) {
        self.meta_cache.lock().mark_all_dirty();
    }

    fn invalidate_meta_settings(&self) {
        self.meta_cache.lock().settings_dirty = true;
    }

    /// 零拷贝检查偏好设置是否发生变更；仅在 `settings_dirty` 时重载 SQLite 偏好并返回最新副本供 Actor 镜像同步
    pub fn take_dirty_settings(&self) -> Option<AppSettings> {
        let mut mc = self.meta_cache.lock();
        if !mc.settings_dirty {
            return None;
        }
        if let Ok(s) = self.meta.load_settings() {
            mc.settings = s.clone();
            mc.settings_dirty = false;
            Some(s)
        } else {
            None
        }
    }

    fn invalidate_meta_recents(&self) {
        self.meta_cache.lock().recents_dirty = true;
    }

    fn invalidate_meta_vault(&self) {
        self.meta_cache.lock().vault_dirty = true;
    }

    fn invalidate_meta_memories(&self) {
        self.meta_cache.lock().memories_dirty = true;
    }

    fn invalidate_meta_skills(&self) {
        self.meta_cache.lock().skills_dirty = true;
    }

    /// 供测试观测：当前内核累计触发了多少次 SQLite / 钥匙串元数据缓存重载
    pub fn meta_cache_reload_count(&self) -> u64 {
        self.meta_cache.lock().reload_count
    }

    /// 获取无锁 DuckDB 只读三通道并发池（UI / Agent / Export）与全连接中断总线
    pub fn read_pool(&self) -> Arc<ArcSwap<DuckReadConnections>> {
        self.duck.read_pool()
    }

    /// 抢占式打断 UI 滚动读通道正在执行的旧分页/行数查询
    pub fn interrupt_ui_reads(&self) {
        self.duck.read_pool().load().interrupt_ui();
    }

    /// 抢占式打断 Agent 读通道正在执行的查询
    pub fn interrupt_agent_reads(&self) {
        self.duck.read_pool().load().interrupt_agent();
    }

    /// 抢占式打断独立导出通道
    pub fn interrupt_export(&self) {
        self.duck.read_pool().load().interrupt_export();
    }

    /// 抢占式打断主写通道（长耗时 `CREATE TABLE AS` / 重 SQL）
    pub fn interrupt_write(&self) {
        self.duck.read_pool().load().interrupt_write();
    }

    /// 一键物理中断全部 4 条 DuckDB 连接
    pub fn interrupt_all(&self) {
        self.duck.read_pool().load().interrupt_all();
    }

    /// 读取当前库全部手工密级覆盖表（供 `KernelHandle` 原子缓存与无锁导出使用）
    pub fn all_column_sensitivity_overrides(
        &self,
    ) -> HashMap<(String, String, String), SensitivityLevel> {
        let db_key = self.duck.db_key();
        self.meta.list_all_column_sensitivities(&db_key)
    }

    /// 记入独立通道导出的结果回执与遥测（零阻塞）
    pub fn record_export_receipt(&mut self, receipt: ExportReceipt, actor: &str) {
        let rows = receipt.row_count;
        let ms = receipt.elapsed_ms;
        let path_str = receipt.path.to_string_lossy().to_string();
        let label = format!("导出 {} 文件", receipt.format.label_cn());
        self.last_export_receipt = Some(receipt);
        self.log_telemetry(
            AgentTelemetryKind::WorkspaceLifecycle,
            actor,
            &label,
            Some(&path_str),
            None,
            Some(rows),
            Some(ms),
        );
    }

    /// 后台异步精确 `COUNT(*)` 及视图内存加速完成后静默回填（仅在 SQL 仍匹配当前页时生效）
    pub fn update_sheet_exact_row_count(
        &mut self,
        expected_sql: &str,
        exact_rows: u64,
        accelerated_table: Option<String>,
    ) -> bool {
        if let Some(ref mut page) = self.sheet_page
            && page.sql == expected_sql
        {
            page.total_rows = exact_rows;
            page.row_count_estimated = false;
            if let Some(mat) = accelerated_table
                && page.direct_table_sql.is_none()
            {
                page.direct_table_sql = Some(mat);
            }
            return true;
        }
        false
    }

    /// 记录人类近期操作轨迹（环形缓冲最多保留 8 条，供 AI 共享视野）
    pub fn record_human_action(&self, desc: impl Into<String>) {
        let mut q = self.recent_human_actions.lock();
        if q.len() >= 8 {
            q.pop_front();
        }
        q.push_back(desc.into());
    }

    /// 读取人类近期操作轨迹（按时间先后）
    pub fn recent_human_actions(&self) -> Vec<String> {
        self.recent_human_actions.lock().iter().cloned().collect()
    }

    /// 采集当前库全部列的最高敏感度映射（供 Agent 无锁查询复用）
    pub fn all_column_highest_sensitivities(&self) -> HashMap<String, SensitivityLevel> {
        let db_key = self.duck.db_key();
        let sens_map = self.meta.list_all_column_sensitivities(&db_key);
        let mut col_highest_sens: HashMap<String, SensitivityLevel> = HashMap::new();
        for ((_, _, col_name), level) in sens_map {
            col_highest_sens
                .entry(col_name)
                .and_modify(|cur| {
                    if matches!(level, SensitivityLevel::Secret)
                        || (matches!(level, SensitivityLevel::Sensitive)
                            && matches!(cur, SensitivityLevel::Public))
                    {
                        *cur = level;
                    }
                })
                .or_insert(level);
        }
        col_highest_sens
    }

    fn load_or_refresh_catalog(
        &self,
    ) -> Result<(
        Vec<SchemaSection>,
        Vec<FolioTableCard>,
        Vec<SchemaCompletionItem>,
    )> {
        {
            let guard = self.catalog_cache.lock();
            if !guard.dirty {
                return Ok((
                    guard.schemas.clone(),
                    guard.folio_cards.clone(),
                    guard.completions.clone(),
                ));
            }
        }

        let db_key = self.duck.db_key();
        let prov_map = self.meta.list_all_provenance(&db_key);
        let sens_map = self.meta.list_all_column_sensitivities(&db_key);
        let pinned_set = self.meta.list_pinned_tables(&db_key);
        let notes_map = self.meta.list_all_table_user_notes(&db_key);
        let (schemas, mut folio_cards, completions) = self.duck.load_catalog_bundle(
            |sc, tbl| prov_map.get(&(sc.to_string(), tbl.to_string())).cloned(),
            |sc, tbl, col| {
                sens_map
                    .get(&(sc.to_string(), tbl.to_string(), col.to_string()))
                    .copied()
            },
        )?;
        for card in &mut folio_cards {
            let key = (
                card.table_ref.catalog.clone(),
                card.table_ref.schema.clone(),
                card.table_ref.name.clone(),
            );
            card.is_pinned = pinned_set.contains(&key);
            card.user_note = notes_map.get(&key).cloned();
        }

        {
            let mut guard = self.catalog_cache.lock();
            guard.schemas = schemas.clone();
            guard.folio_cards = folio_cards.clone();
            guard.completions = completions.clone();
            guard.dirty = false;
        }
        Ok((schemas, folio_cards, completions))
    }

    fn log_telemetry(
        &self,
        kind: AgentTelemetryKind,
        actor: &str,
        summary: &str,
        sql_or_payload: Option<&str>,
        error_detail: Option<&str>,
        row_count: Option<u64>,
        elapsed_ms: Option<u64>,
    ) {
        let wk = self.duck.db_key();
        let active_tbl = self
            .focused_table
            .as_ref()
            .map(|t| format!("{}.{}", t.schema, t.name));
        let _ = self.meta.record_agent_telemetry(
            kind,
            actor,
            &wk,
            active_tbl.as_deref(),
            summary,
            sql_or_payload,
            error_detail,
            row_count,
            elapsed_ms,
        );
    }

    /// 记录用户或 Agent 触发的 SQL 报错现场，专供后续大模型上下文回溯自愈
    pub fn record_sql_error(&self, actor: &str, sql: &str, err_msg: &str) {
        self.log_telemetry(
            AgentTelemetryKind::SqlError,
            actor,
            "SQL 执行异常",
            Some(sql),
            Some(err_msg),
            None,
            None,
        );
    }

    /// 供后续 M4 大模型 / Agent 调用的内部遥测上下文读取接口（不对人类 UI 展示）
    pub fn query_agent_telemetry(
        &self,
        current_workspace_only: bool,
        kind_filter: Option<AgentTelemetryKind>,
        limit: usize,
    ) -> Result<Vec<AgentTelemetryEntry>> {
        let wk = if current_workspace_only {
            Some(self.duck.db_key())
        } else {
            None
        };
        self.meta
            .query_agent_telemetry(wk.as_deref(), kind_filter, limit)
    }

    /// 统一指令入口
    pub fn dispatch(&mut self, action: WorkbenchAction, actor: &str) -> Result<()> {
        let human_trace = if actor != "Agent" && actor != "系统" {
            describe_human_action(&action)
        } else {
            None
        };
        let res = self.dispatch_inner(action, actor);
        if res.is_ok()
            && let Some(desc) = human_trace
        {
            self.record_human_action(desc);
        }
        res
    }

    fn dispatch_inner(&mut self, action: WorkbenchAction, actor: &str) -> Result<()> {
        match action {
            WorkbenchAction::OpenMemoryWorkspace => {
                self.clear_import_session_state();
                self.duck.graceful_shutdown();
                let _ = self.meta.clear_memory_ephemeral_marks();
                self.duck = DuckStore::open_in_memory()?;
                self.invalidate_catalog_cache();
                self.invalidate_meta_all();
                self.focused_table = None;
                self.active_base_sql = None;
                self.active_filters.clear();
                self.global_search_filter = None;
                self.active_sorts.clear();
                self.sheet_page = None;
                self.pending_mutation = None;
                self.stage = SpatialStage::Folio;
                self.resume_fallback_notice = None;
                self.meta.record_session_target(None, None)?;
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    "切换至全新内存工作空间",
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::OpenUserDatabase { path, create } => {
                self.clear_import_session_state();
                self.duck.graceful_shutdown();
                self.duck = DuckStore::open_user_file(&path, create)?;
                self.restore_persisted_attached_databases();
                self.invalidate_catalog_cache();
                self.invalidate_meta_all();
                self.focused_table = None;
                self.active_base_sql = None;
                self.active_filters.clear();
                self.global_search_filter = None;
                self.active_sorts.clear();
                self.sheet_page = None;
                self.pending_mutation = None;
                self.stage = SpatialStage::Folio;
                self.resume_fallback_notice = None;
                self.meta.record_session_target(Some(&path), None)?;
                let verb = if create { "新建用户库" } else { "打开用户库" };
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("{} {}", verb, self.duck.kind().display_title()),
                    Some(&path.to_string_lossy()),
                    None,
                    None,
                    None,
                );
                self.auto_focus_initial_table(None);
            }
            WorkbenchAction::SaveMemoryToUserDatabase { path } => {
                let prev_attached = self.duck.list_attached_databases();
                self.duck.export_memory_to_file(&path)?;
                self.duck.graceful_shutdown();
                self.duck = DuckStore::open_user_file(&path, false)?;
                let new_key = self.duck.db_key();
                let new_cat = self.duck.primary_catalog().to_string();
                let new_label = self.duck.kind().display_title();
                let _ = self.meta.migrate_memory_marks_to_db(&new_key, &new_cat);
                let _ = self.meta.migrate_attached_databases("__memory__", &new_key);
                let _ = self
                    .meta
                    .migrate_agent_conversations("__memory__", &new_key, &new_label);
                self.invalidate_meta_all();
                for att in prev_attached {
                    if let Ok(info) =
                        self.duck
                            .attach_external(&att.path, Some(&att.alias), att.read_only)
                    {
                        let _ = self.meta.upsert_attached_database(
                            &new_key,
                            &info.alias,
                            &info.path,
                            info.read_only,
                        );
                    }
                }
                self.invalidate_catalog_cache();
                if let Some(ref mut ft) = self.focused_table
                    && !ft.is_external
                {
                    ft.catalog = new_cat;
                }
                self.resume_fallback_notice = None;
                self.meta
                    .record_session_target(Some(&path), self.focused_table.as_ref())?;
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("内存库落盘至 {}", self.duck.kind().display_title()),
                    Some(&path.to_string_lossy()),
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::AttachExternalDatabase {
                path,
                alias,
                read_only,
            } => {
                let info = self
                    .duck
                    .attach_external(&path, alias.as_deref(), read_only)?;
                let db_key = self.duck.db_key();
                let _ = self.meta.upsert_attached_database(
                    &db_key,
                    &info.alias,
                    &info.path,
                    info.read_only,
                );
                self.invalidate_catalog_cache();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!(
                        "挂载{}协同库 {}",
                        if info.read_only { "只读" } else { "读写" },
                        info.alias
                    ),
                    Some(&path.to_string_lossy()),
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::ToggleAttachedDatabaseMode { alias } => {
                let info = self.duck.toggle_attached_database_mode(&alias)?;
                let db_key = self.duck.db_key();
                let _ = self.meta.upsert_attached_database(
                    &db_key,
                    &info.alias,
                    &info.path,
                    info.read_only,
                );
                self.invalidate_catalog_cache();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!(
                        "切换协同库 {} 为{}模式",
                        info.alias,
                        if info.read_only { "只读" } else { "读写" }
                    ),
                    Some(&info.path.to_string_lossy()),
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::DetachExternalDatabase { alias } => {
                self.duck.detach_external(&alias)?;
                let db_key = self.duck.db_key();
                let _ = self.meta.remove_attached_database(&db_key, &alias);
                self.invalidate_catalog_cache();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("卸载外部协同库 {}", alias),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::CreateSchema { name } => {
                self.duck.create_schema(&name)?;
                self.invalidate_catalog_cache();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("新建分区 {}", name.trim()),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::FocusTable { table } => {
                let sql = format!("SELECT * FROM {}", table.qualified_sql());
                let db_key = self.duck.db_key();
                let sc_name = table.schema.clone();
                let tbl_name = table.name.clone();
                let page = if table.is_view {
                    self.duck
                        .query_view_page_fast(&table, DEFAULT_SHEET_WINDOW, |col| {
                            self.meta
                                .get_column_sensitivity(&db_key, &sc_name, &tbl_name, col)
                        })?
                } else {
                    let direct_table_sql = Some(table.qualified_sql());
                    let est_rows = self.duck.estimated_table_rows(&table);
                    self.duck.query_sheet_page_fast(
                        &sql,
                        None,
                        0,
                        DEFAULT_SHEET_WINDOW,
                        Vec::new(),
                        Vec::new(),
                        direct_table_sql,
                        est_rows,
                        |col| {
                            self.meta
                                .get_column_sensitivity(&db_key, &sc_name, &tbl_name, col)
                        },
                    )?
                };
                let rows = page.total_rows;
                let ms = page.elapsed_ms;
                self.focused_table = Some(table.clone());
                self.active_base_sql = Some(sql.clone());
                self.active_filters.clear();
                self.global_search_filter = None;
                self.active_sorts.clear();
                self.sheet_page = Some(page);
                self.pending_mutation = None;
                self.stage = SpatialStage::Sheet;
                let _ = self.meta.record_recent_table(&db_key, &table);
                if let WorkspaceKind::UserFile(ref p) = *self.duck.kind() {
                    let _ = self.meta.record_session_target(Some(p), Some(&table));
                }
                self.invalidate_meta_recents();
                self.log_telemetry(
                    AgentTelemetryKind::TableFocus,
                    actor,
                    &format!("打开表 {}.{}", table.schema, table.name),
                    Some(&sql),
                    None,
                    Some(rows),
                    Some(ms),
                );
            }
            WorkbenchAction::RenameTable { table, new_name } => {
                let updated = self.duck.rename_table(&table, &new_name)?;
                let db_key = self.duck.db_key();
                let _ = self.meta.rename_table_metadata(
                    &db_key,
                    &table.catalog,
                    &table.schema,
                    &table.name,
                    &updated.name,
                );
                self.invalidate_catalog_cache();
                self.invalidate_meta_recents();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("重命名表 {} -> {}", table.name, updated.name),
                    None,
                    None,
                    None,
                    None,
                );
                if self.focused_table.as_ref() == Some(&table) {
                    self.dispatch(WorkbenchAction::FocusTable { table: updated }, actor)?;
                }
            }
            WorkbenchAction::MoveTableToSchema {
                table,
                target_schema,
            } => {
                let moved = self.duck.move_table_to_schema(&table, &target_schema)?;
                let db_key = self.duck.db_key();
                let _ = self.meta.move_table_metadata(
                    &db_key,
                    &table.catalog,
                    &table.schema,
                    &moved.schema,
                    &table.name,
                );
                self.invalidate_catalog_cache();
                self.invalidate_meta_recents();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("迁移表 {} -> {}", moved.name, moved.schema),
                    None,
                    None,
                    None,
                    None,
                );
                if self.focused_table.as_ref() == Some(&table) {
                    self.focused_table = Some(moved);
                }
            }
            WorkbenchAction::TogglePinTable { table } => {
                let db_key = self.duck.db_key();
                let _ = self.meta.toggle_pin_table(&db_key, &table)?;
                self.invalidate_catalog_cache();
            }
            WorkbenchAction::SetTableNote { table, note } => {
                let db_key = self.duck.db_key();
                self.meta.set_table_user_note(&db_key, &table, &note)?;
                self.invalidate_catalog_cache();
            }
            WorkbenchAction::SoftDeleteTable { table } => {
                self.duck.soft_delete_table(&table)?;
                self.invalidate_catalog_cache();
                let db_key = self.duck.db_key();
                let _ = self.meta.remove_recent_table(&db_key, &table);
                self.invalidate_meta_recents();
                if self.focused_table.as_ref() == Some(&table) {
                    self.focused_table = None;
                    self.active_base_sql = None;
                    self.active_filters.clear();
                    self.global_search_filter = None;
                    self.active_sorts.clear();
                    self.sheet_page = None;
                    self.pending_mutation = None;
                    self.stage = SpatialStage::Folio;
                }
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("软移除表 {}", table.name),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::RestoreLastDeletedTable => {
                if let Some(restored) = self.duck.restore_last_deleted_table()? {
                    self.invalidate_catalog_cache();
                    self.log_telemetry(
                        AgentTelemetryKind::WorkspaceLifecycle,
                        actor,
                        &format!("恢复软移除表 {}", restored.name),
                        None,
                        None,
                        None,
                        None,
                    );
                    self.dispatch(WorkbenchAction::FocusTable { table: restored }, actor)?;
                }
            }
            WorkbenchAction::PromoteShadowTable {
                table,
                target_schema,
                overwrite,
            } => {
                let promoted = self
                    .duck
                    .promote_shadow_table(&table, &target_schema, overwrite)?;
                let db_key = self.duck.db_key();
                let _ = self.meta.set_provenance(
                    &db_key,
                    &promoted.schema,
                    &promoted.name,
                    &format!("由影子草稿转正（原 {}.{}）", table.schema, table.name),
                );
                self.invalidate_catalog_cache();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!(
                        "影子草稿表「{}」转正至 {}.{}",
                        table.name, promoted.schema, promoted.name
                    ),
                    None,
                    None,
                    None,
                    None,
                );
                if self.stage == SpatialStage::Sheet {
                    self.dispatch(WorkbenchAction::FocusTable { table: promoted }, actor)?;
                }
            }
            WorkbenchAction::DiscardShadowSchema => {
                let dropped = self.duck.discard_shadow_schema()?;
                if self
                    .focused_table
                    .as_ref()
                    .is_some_and(|t| t.schema == "__aurry_stage")
                {
                    self.focused_table = None;
                    self.active_base_sql = None;
                    self.active_filters.clear();
                    self.global_search_filter = None;
                    self.active_sorts.clear();
                    self.sheet_page = None;
                    self.stage = SpatialStage::Folio;
                }
                self.invalidate_catalog_cache();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("清空影子草稿分区（{} 张草稿表）", dropped),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::ExecuteSheetSql { sql, summary_tag } => {
                let db_key = self.duck.db_key();
                // 铁闸护航：针对物理表的单条 UPDATE / DELETE 自动拦截至原地差异预演
                let preview_res = self.duck.try_preview_mutation(&sql, |tref, col| {
                    self.meta
                        .get_column_sensitivity(&db_key, &tref.schema, &tref.name, col)
                });
                match preview_res {
                    Err(e) => {
                        self.record_sql_error(actor, &sql, &format!("{}", e));
                        return Err(e);
                    }
                    Ok(Some(preview)) => {
                        let target = preview.target_table.clone();
                        if self.focused_table.as_ref() != Some(&target) {
                            let base_sql = format!("SELECT * FROM {}", target.qualified_sql());
                            if let Ok(base_page) = self.duck.query_sheet_page(
                                &base_sql,
                                None,
                                0,
                                DEFAULT_SHEET_WINDOW,
                                Vec::new(),
                                Vec::new(),
                                |col| {
                                    self.meta.get_column_sensitivity(
                                        &db_key,
                                        &target.schema,
                                        &target.name,
                                        col,
                                    )
                                },
                            ) {
                                self.focused_table = Some(target.clone());
                                self.active_base_sql = Some(base_sql);
                                self.active_filters.clear();
                                self.global_search_filter = None;
                                self.active_sorts.clear();
                                self.sheet_page = Some(base_page);
                            }
                        }
                        let kind_cn = match preview.kind {
                            MutationKind::Update => "UPDATE 预演",
                            MutationKind::Delete => "DELETE 预演",
                        };
                        self.log_telemetry(
                            AgentTelemetryKind::MutationAirlock,
                            actor,
                            &format!("拦截 {} {} ({} 行)", target.name, kind_cn, preview.affected_rows),
                            Some(&preview.sql),
                            None,
                            Some(preview.affected_rows),
                            Some(preview.elapsed_ms),
                        );
                        self.pending_mutation = Some(preview);
                        self.stage = SpatialStage::Sheet;
                        return Ok(());
                    }
                    Ok(None) => {}
                }

                let focused_ctx = self.focused_table.clone();
                let all_overrides = self.all_column_sensitivity_overrides();
                let sql_lower = sql.to_ascii_lowercase();
                // 识别 SQL 中显式引用的表，确保未打开该表（或当前聚焦他表）时人工标密绝不丢失
                let mut matched_tables: Vec<(String, String)> = Vec::new();
                for (sc, tb, _) in all_overrides.keys() {
                    let tb_lower = tb.to_ascii_lowercase();
                    if !tb_lower.is_empty()
                        && sql_lower.contains(&tb_lower)
                        && !matched_tables.iter().any(|(s, t)| s == sc && t == tb)
                    {
                        matched_tables.push((sc.clone(), tb.clone()));
                    }
                }
                let mut col_highest_sens: HashMap<String, SensitivityLevel> = HashMap::new();
                for ((_, _, col_name), &level) in &all_overrides {
                    col_highest_sens
                        .entry(col_name.clone())
                        .and_modify(|cur| {
                            if matches!(level, SensitivityLevel::Secret)
                                || (matches!(level, SensitivityLevel::Sensitive)
                                    && matches!(cur, SensitivityLevel::Public))
                            {
                                *cur = level;
                            }
                        })
                        .or_insert(level);
                }
                let page = match self.duck.query_sheet_page(
                    &sql,
                    summary_tag.clone(),
                    0,
                    DEFAULT_SHEET_WINDOW,
                    Vec::new(),
                    Vec::new(),
                    |col| {
                        if !matched_tables.is_empty() {
                            let mut best: Option<SensitivityLevel> = None;
                            for (sc, tb) in &matched_tables {
                                if let Some(&lvl) =
                                    all_overrides.get(&(sc.clone(), tb.clone(), col.to_string()))
                                {
                                    best = Some(match best {
                                        Some(SensitivityLevel::Secret) => SensitivityLevel::Secret,
                                        Some(SensitivityLevel::Sensitive)
                                            if lvl == SensitivityLevel::Public =>
                                        {
                                            SensitivityLevel::Sensitive
                                        }
                                        _ => lvl,
                                    });
                                }
                            }
                            if best.is_some() {
                                return best;
                            }
                        }
                        if let Some(ref t) = focused_ctx
                            && let Some(&lvl) = all_overrides
                                .get(&(t.schema.clone(), t.name.clone(), col.to_string()))
                        {
                            return Some(lvl);
                        }
                        col_highest_sens.get(col).copied()
                    },
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        self.record_sql_error(actor, &sql, &format!("{}", e));
                        return Err(e);
                    }
                };
                if sql_may_mutate_catalog(&sql) {
                    self.invalidate_catalog_cache();
                }
                let rows = page.total_rows;
                let ms = page.elapsed_ms;
                self.active_base_sql = Some(sql.clone());
                self.active_filters.clear();
                self.global_search_filter = None;
                self.active_sorts.clear();
                self.sheet_page = Some(page);
                self.pending_mutation = None;
                self.stage = SpatialStage::Sheet;
                self.log_telemetry(
                    if actor == "Agent" {
                        AgentTelemetryKind::AgentInteraction
                    } else {
                        AgentTelemetryKind::SqlExecution
                    },
                    actor,
                    summary_tag.as_deref().unwrap_or("执行 SQL"),
                    Some(&sql),
                    None,
                    Some(rows),
                    Some(ms),
                );
            }
            WorkbenchAction::LoadSheetWindow { offset, limit } => {
                let Some(ref mut page) = self.sheet_page else {
                    return Ok(());
                };
                if page.offset == offset
                    && page.rows.len() as u64 == limit.min(page.total_rows.saturating_sub(offset))
                {
                    return Ok(());
                }
                let col_len = page.columns.len();
                let rows = self
                    .duck
                    .fetch_sheet_window(&page.sql, col_len, offset, limit)?;
                page.offset = offset;
                page.rows = rows;
            }
            WorkbenchAction::SortByColumn { column, descending } => {
                self.active_sorts = vec![(column.clone(), descending)];
                self.rerun_filtered_sorted_view(actor, &format!("排序 {}", column))?;
            }
            WorkbenchAction::ToggleColumnSort { column, multi } => {
                let default_desc = self
                    .sheet_page
                    .as_ref()
                    .and_then(|p| p.columns.iter().find(|c| c.name == column))
                    .is_some_and(|c| c.is_numeric);

                if multi {
                    // 按住 Shift 点击：多重排序（未在列表中则追加；已在列表中则 初始方向 -> 反向 -> 移除该列）
                    if let Some(pos) = self.active_sorts.iter().position(|(c, _)| c == &column) {
                        let cur_desc = self.active_sorts[pos].1;
                        if cur_desc == default_desc {
                            self.active_sorts[pos].1 = !cur_desc;
                        } else {
                            self.active_sorts.remove(pos);
                        }
                    } else {
                        self.active_sorts.push((column.clone(), default_desc));
                    }
                } else {
                    // 普通点击：单列排序（点其他列立即切换；点当前唯一排序列则 初始方向 -> 反向 -> 取消排序）
                    if self.active_sorts.len() == 1 && self.active_sorts[0].0 == column {
                        let cur_desc = self.active_sorts[0].1;
                        if cur_desc == default_desc {
                            self.active_sorts[0].1 = !cur_desc;
                        } else {
                            self.active_sorts.clear();
                        }
                    } else {
                        self.active_sorts = vec![(column.clone(), default_desc)];
                    }
                }
                self.rerun_filtered_sorted_view(actor, &format!("排序 {}", column))?;
            }
            WorkbenchAction::SetColumnFilter { column, expression } => {
                let prev_filters = self.active_filters.clone();
                let cleaned = expression
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);

                self.active_filters.retain(|(c, _)| c != &column);
                if let Some(expr) = cleaned.clone() {
                    self.active_filters.push((column.clone(), expr));
                }

                let desc = match cleaned {
                    Some(ref e) => format!("筛选 {} [{}]", column, e),
                    None => format!("清除列筛选 {}", column),
                };
                if let Err(err) = self.rerun_filtered_sorted_view(actor, &desc) {
                    self.active_filters = prev_filters;
                    return Err(err);
                }
            }
            WorkbenchAction::SetGlobalTableFilter { query } => {
                let prev = self.global_search_filter.clone();
                let cleaned = query
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if prev == cleaned {
                    return Ok(());
                }
                self.global_search_filter = cleaned.clone();
                let desc = match cleaned {
                    Some(ref q) => format!("全表过滤 [{}]", q),
                    None => "清除全表过滤".to_string(),
                };
                if let Err(err) = self.rerun_filtered_sorted_view(actor, &desc) {
                    self.global_search_filter = prev;
                    return Err(err);
                }
            }
            WorkbenchAction::AdoptGlobalTableFilterResult { query, page } => {
                let cleaned = query.trim().to_string();
                if cleaned.is_empty() {
                    return Ok(());
                }
                let total_rows = page.total_rows;
                let elapsed_ms = page.elapsed_ms;
                let final_sql = page.sql.clone();
                self.global_search_filter = Some(cleaned.clone());
                self.sheet_page = Some(page);
                self.pending_mutation = None;
                self.log_telemetry(
                    AgentTelemetryKind::FilterOrSort,
                    actor,
                    &format!("全表流式筛选 [{}]", cleaned),
                    Some(&final_sql),
                    None,
                    Some(total_rows),
                    Some(elapsed_ms),
                );
            }
            WorkbenchAction::ClearColumnFilters => {
                if !self.active_filters.is_empty() || self.global_search_filter.is_some() {
                    self.active_filters.clear();
                    self.global_search_filter = None;
                    self.rerun_filtered_sorted_view(actor, "清空全部筛选")?;
                }
            }
            WorkbenchAction::SetColumnSensitivity {
                table,
                column,
                level,
            } => {
                let db_key = self.duck.db_key();
                self.meta.set_column_sensitivity(
                    &db_key,
                    &table.schema,
                    &table.name,
                    &column,
                    level,
                )?;
                self.invalidate_catalog_cache();
                if let Some(ref mut page) = self.sheet_page
                    && let Some(col_meta) = page.columns.iter_mut().find(|c| c.name == column)
                {
                    col_meta.sensitivity = level;
                }
                self.log_telemetry(
                    AgentTelemetryKind::SecurityPosture,
                    actor,
                    &format!("标记字段 {}.{} 密级={}", table.name, column, level.label_cn()),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::CommitPendingMutation => {
                let Some(preview) = self.pending_mutation.take() else {
                    bail!("当前没有待确认的数据变更预演");
                };
                self.duck.commit_mutation(&preview)?;
                self.invalidate_catalog_cache();
                let target = preview.target_table.clone();
                self.log_telemetry(
                    AgentTelemetryKind::MutationAirlock,
                    actor,
                    &format!("提交 {} 变更 ({} 行)", target.name, preview.affected_rows),
                    Some(&preview.sql),
                    None,
                    Some(preview.affected_rows),
                    None,
                );
                self.dispatch(WorkbenchAction::FocusTable { table: target }, actor)?;
            }
            WorkbenchAction::MaterializePendingMutationAsTable { new_name } => {
                let Some(preview) = self.pending_mutation.take() else {
                    bail!("当前没有待另存的数据变更预演");
                };
                let created = self
                    .duck
                    .materialize_mutation_as_table(&preview, &new_name)?;
                self.invalidate_catalog_cache();
                let note = format!("衍生自 {}", preview.target_table.name);
                let _ = self.set_table_provenance(&created.schema, &created.name, &note);
                self.log_telemetry(
                    AgentTelemetryKind::MutationAirlock,
                    actor,
                    &format!("预演另存为新表 {}", created.name),
                    Some(&preview.sql),
                    None,
                    None,
                    None,
                );
                self.dispatch(WorkbenchAction::FocusTable { table: created }, actor)?;
            }
            WorkbenchAction::CancelPendingMutation => {
                self.pending_mutation = None;
            }
            WorkbenchAction::UndoLastMutation => {
                if let Some(restored_tbl) = self.duck.undo_last_mutation()? {
                    self.invalidate_catalog_cache();
                    self.log_telemetry(
                        AgentTelemetryKind::MutationAirlock,
                        actor,
                        &format!("撤回表 {} 最近一次变更", restored_tbl.name),
                        None,
                        None,
                        None,
                        None,
                    );
                    self.dispatch(
                        WorkbenchAction::FocusTable {
                            table: restored_tbl,
                        },
                        actor,
                    )?;
                }
            }
            WorkbenchAction::ResetSheetToBaseTable => {
                self.pending_mutation = None;
                self.active_filters.clear();
                self.global_search_filter = None;
                self.active_sorts.clear();
                if let Some(tbl) = self.focused_table.clone() {
                    self.dispatch(WorkbenchAction::FocusTable { table: tbl }, actor)?;
                }
            }
            WorkbenchAction::StageImportFiles { paths } => {
                let expanded = expand_import_paths(&paths);
                if expanded.is_empty() {
                    bail!("未找到可导入的数据文件（支持 Excel / WPS .et / CSV / TSV / Parquet / JSON / ZIP）");
                }
                let vault_secrets = self
                    .meta
                    .list_vault_password_secrets()
                    .unwrap_or_default();

                if self.import_session.is_none() {
                    self.pre_import_stage = match self.stage {
                        SpatialStage::Sheet if self.sheet_page.is_some() => SpatialStage::Sheet,
                        _ => SpatialStage::Folio,
                    };
                }
                let mut session = self.import_session.take().unwrap_or_default();
                let mut staged_now = 0usize;
                let mut first_err: Option<String> = None;

                let spill_dir = self.duck.spill_temp_dir().map(Path::to_path_buf);
                for file_path in expanded {
                    match discover_file_sources_with_temp_dir(
                        &file_path,
                        &vault_secrets,
                        None,
                        spill_dir.as_deref(),
                    ) {
                        Ok(sources) => {
                            for src in sources {
                                match src {
                                    DiscoveredImportSource::ParsedGrid(raw_sheet) => {
                                        let hdr = detect_header_row(&raw_sheet.rows);
                                        match self.duck.stage_parsed_sheet(
                                            &raw_sheet, hdr, None, None, None, None, true,
                                        ) {
                                            Ok(staged) => {
                                                self.import_raw_sheets
                                                    .insert(staged.id.clone(), raw_sheet);
                                                session.tables.push(staged);
                                                staged_now += 1;
                                            }
                                            Err(e) => {
                                                if first_err.is_none() {
                                                    first_err = Some(format!("{}", e));
                                                }
                                            }
                                        }
                                    }
                                    DiscoveredImportSource::StreamedExcelFile(pending) => {
                                        match self.duck.stage_streamed_excel_file(
                                            &pending,
                                            &vault_secrets,
                                            None,
                                        ) {
                                            Ok((pairs, maybe_locked)) => {
                                                for (staged, desc) in pairs {
                                                    self.import_streamed_excel
                                                        .insert(staged.id.clone(), desc);
                                                    session.tables.push(staged);
                                                    staged_now += 1;
                                                }
                                                if let Some(locked) = maybe_locked {
                                                    session.locked_files.push(locked);
                                                }
                                            }
                                            Err(e) => {
                                                if first_err.is_none() {
                                                    first_err = Some(format!("{}", e));
                                                }
                                            }
                                        }
                                    }
                                    DiscoveredImportSource::DirectFile(direct) => {
                                        if let Some(ref tmp) = direct.temp_transcoded_file {
                                            self.import_temp_files.push(tmp.clone());
                                        }
                                        match self.duck.stage_direct_file(&direct) {
                                            Ok(staged) => {
                                                session.tables.push(staged);
                                                staged_now += 1;
                                            }
                                            Err(e) => {
                                                if first_err.is_none() {
                                                    first_err = Some(format!("{}", e));
                                                }
                                            }
                                        }
                                    }
                                    DiscoveredImportSource::Locked(locked) => {
                                        session.locked_files.push(locked);
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            if first_err.is_none() {
                                first_err = Some(format!("{}", e));
                            }
                        }
                    }
                }

                if session.tables.is_empty() && session.locked_files.is_empty() {
                    bail!(
                        "{}",
                        first_err.unwrap_or_else(|| "未能从所选文件中解析出有效数据表".into())
                    );
                }

                if session.merged_table_name.is_empty() {
                    session.merged_table_name = session
                        .tables
                        .first()
                        .map(|t| format!("{}_合并", t.target_table_name))
                        .unwrap_or_else(|| "合并导入表".into());
                }

                // 主从一体化工作台：只要有已解析表，默认立即可见首张表的实时全屏预览（多表时左侧列清单随时切换）
                if session.inspected_table_id.is_none()
                    && let Some(first) = session.tables.first()
                {
                    session.inspected_table_id = Some(first.id.clone());
                }

                self.import_session = Some(session);
                self.refresh_import_inspect_page()?;
                self.stage = SpatialStage::ImportStaging;
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("暂存 {} 张待导入数据表", staged_now),
                    None,
                    None,
                    Some(staged_now as u64),
                    None,
                );
            }
            WorkbenchAction::StageClipboardText {
                text,
                suggested_name,
            } => {
                let raw_sheet = parse_clipboard_grid(&text, suggested_name.as_deref())?;
                let hdr = detect_header_row(&raw_sheet.rows);
                let staged = self
                    .duck
                    .stage_parsed_sheet(&raw_sheet, hdr, None, None, None, None, true)?;
                if self.import_session.is_none() {
                    self.pre_import_stage = match self.stage {
                        SpatialStage::Sheet if self.sheet_page.is_some() => SpatialStage::Sheet,
                        _ => SpatialStage::Folio,
                    };
                }
                let mut session = self.import_session.take().unwrap_or_default();
                let new_id = staged.id.clone();
                self.import_raw_sheets.insert(new_id.clone(), raw_sheet);
                session.tables.push(staged);
                if session.tables.len() == 1 && session.locked_files.is_empty() {
                    session.inspected_table_id = Some(new_id);
                }
                if session.merged_table_name.is_empty() {
                    session.merged_table_name = "剪贴板合并表".into();
                }
                self.import_session = Some(session);
                self.refresh_import_inspect_page()?;
                self.stage = SpatialStage::ImportStaging;
            }
            WorkbenchAction::UnlockLockedImportFile {
                locked_id,
                password,
                remember_in_vault,
            } => {
                let Some(mut session) = self.import_session.take() else {
                    bail!("当前没有等待解密的导入任务");
                };
                let Some(pos) = session.locked_files.iter().position(|l| l.id == locked_id) else {
                    self.import_session = Some(session);
                    bail!("未找到对应加密文件");
                };
                let target_locked = session.locked_files[pos].clone();
                let vault_secrets = self
                    .meta
                    .list_vault_password_secrets()
                    .unwrap_or_default();
                let spill_dir = self.duck.spill_temp_dir().map(Path::to_path_buf);
                let discovered = discover_file_sources_with_temp_dir(
                    &target_locked.path,
                    &vault_secrets,
                    Some(&password),
                    spill_dir.as_deref(),
                )?;

                let mut unlocked_any = false;
                for src in discovered {
                    match src {
                        DiscoveredImportSource::ParsedGrid(raw_sheet) => {
                            let hdr = detect_header_row(&raw_sheet.rows);
                            let staged = self.duck.stage_parsed_sheet(
                                &raw_sheet, hdr, None, None, None, None, true,
                            )?;
                            self.import_raw_sheets
                                .insert(staged.id.clone(), raw_sheet);
                            session.tables.push(staged);
                            unlocked_any = true;
                        }
                        DiscoveredImportSource::StreamedExcelFile(pending) => {
                            let (pairs, _still_locked) = self.duck.stage_streamed_excel_file(
                                &pending,
                                &vault_secrets,
                                Some(&password),
                            )?;
                            for (staged, desc) in pairs {
                                self.import_streamed_excel
                                    .insert(staged.id.clone(), desc);
                                session.tables.push(staged);
                                unlocked_any = true;
                            }
                        }
                        _ => {}
                    }
                }

                if unlocked_any {
                    session.locked_files.remove(pos);
                    if remember_in_vault && !password.trim().is_empty() {
                        let _ = self
                            .meta
                            .add_vault_password(&target_locked.file_name, &password);
                    }
                    if session.inspected_table_id.is_none()
                        && let Some(first) = session.tables.first()
                    {
                        session.inspected_table_id = Some(first.id.clone());
                    }
                    self.import_session = Some(session);
                    self.refresh_import_inspect_page()?;
                } else {
                    session.locked_files[pos].last_error = Some("密码不正确，请核对后重试".into());
                    self.import_session = Some(session);
                    bail!("解密失败：密码不正确");
                }
            }
            WorkbenchAction::UnlockAllLockedImportFiles {
                passwords,
                remember_in_vault,
            } => {
                let Some(mut session) = self.import_session.take() else {
                    bail!("当前没有等待解密的导入任务");
                };
                if session.locked_files.is_empty() {
                    self.import_session = Some(session);
                    return Ok(());
                }

                // 解析并去重多口令输入（兼容换行/逗号/中文逗号/分号/中文分号/制表符/空格，且保留含空格整行兜底）
                let mut user_pwds: Vec<String> = Vec::new();
                for raw in passwords {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let split_tokens: Vec<&str> = trimmed
                        .split(['\n', '\r', ',', '，', ';', '；', '\t', ' '])
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect();
                    for tok in &split_tokens {
                        let s = (*tok).to_string();
                        if !user_pwds.contains(&s) {
                            user_pwds.push(s);
                        }
                    }
                    // 若整行包含空格且未出现分隔符，保留整行作为兼容口令（支持带空格的密码）
                    if split_tokens.len() > 1
                        && !trimmed.contains([',', '，', ';', '；', '\n', '\r', '\t'])
                        && !user_pwds.iter().any(|p| p == trimmed)
                    {
                        user_pwds.push(trimmed.to_string());
                    }
                }

                let vault_secrets = self
                    .meta
                    .list_vault_password_secrets()
                    .unwrap_or_default();
                let mut all_secrets: Vec<EphemeralSecret> = user_pwds
                    .iter()
                    .map(|p| EphemeralSecret::new(p.clone()))
                    .collect();
                for vs in vault_secrets {
                    if !all_secrets.iter().any(|e| e.expose() == vs.expose()) {
                        all_secrets.push(vs);
                    }
                }
                let tried_count = all_secrets.len();
                let spill_dir = self.duck.spill_temp_dir().map(Path::to_path_buf);

                let mut unlocked_files_total = 0usize;
                let mut added_tables_total = 0usize;
                let mut successful_pwds: Vec<(String, String)> = Vec::new();

                // 最多 3 轮不动点扫描，一次自动打通「加密 ZIP 内含加密 .xlsx/.et」嵌套加密包！
                for _round in 0..3 {
                    let pending = std::mem::take(&mut session.locked_files);
                    if pending.is_empty() {
                        break;
                    }
                    let mut next_locked = Vec::new();
                    let mut round_unlocked = 0usize;

                    for mut target_locked in pending {
                        let discovered = match discover_file_sources_with_temp_dir(
                            &target_locked.path,
                            &all_secrets,
                            None,
                            spill_dir.as_deref(),
                        ) {
                            Ok(d) => d,
                            Err(e) => {
                                target_locked.last_error = Some(format!("{}", e));
                                next_locked.push(target_locked);
                                continue;
                            }
                        };

                        let mut this_unlocked = false;
                        for src in discovered {
                            match src {
                                DiscoveredImportSource::ParsedGrid(raw_sheet) => {
                                    let hdr = detect_header_row(&raw_sheet.rows);
                                    if let Ok(staged) = self.duck.stage_parsed_sheet(
                                        &raw_sheet, hdr, None, None, None, None, true,
                                    ) {
                                        self.import_raw_sheets
                                            .insert(staged.id.clone(), raw_sheet);
                                        session.tables.push(staged);
                                        this_unlocked = true;
                                        added_tables_total += 1;
                                    }
                                }
                                DiscoveredImportSource::StreamedExcelFile(pending_xl) => {
                                    if let Ok((pairs, still_locked)) = self
                                        .duck
                                        .stage_streamed_excel_file(&pending_xl, &all_secrets, None)
                                    {
                                        for (staged, desc) in pairs {
                                            self.import_streamed_excel
                                                .insert(staged.id.clone(), desc);
                                            session.tables.push(staged);
                                            this_unlocked = true;
                                            added_tables_total += 1;
                                        }
                                        if let Some(lk) = still_locked {
                                            next_locked.push(lk);
                                        }
                                    }
                                }
                                DiscoveredImportSource::DirectFile(direct) => {
                                    if let Some(ref tmp) = direct.temp_transcoded_file {
                                        self.import_temp_files.push(tmp.clone());
                                    }
                                    if let Ok(staged) = self.duck.stage_direct_file(&direct) {
                                        session.tables.push(staged);
                                        this_unlocked = true;
                                        added_tables_total += 1;
                                    }
                                }
                                DiscoveredImportSource::Locked(nested_lk) => {
                                    if nested_lk.path != target_locked.path {
                                        this_unlocked = true;
                                        next_locked.push(nested_lk);
                                    }
                                }
                            }
                        }

                        if this_unlocked {
                            round_unlocked += 1;
                            unlocked_files_total += 1;
                            if remember_in_vault && !user_pwds.is_empty() {
                                // 仅将实际命中的口令写入密码本，避免无效口令污染密码本
                                if user_pwds.len() == 1 {
                                    let p = user_pwds[0].clone();
                                    if !successful_pwds.iter().any(|(_, x)| x == &p) {
                                        successful_pwds.push((target_locked.file_name.clone(), p));
                                    }
                                } else {
                                    for cand in &user_pwds {
                                        if successful_pwds.iter().any(|(_, x)| x == cand) {
                                            continue;
                                        }
                                        let probe = [EphemeralSecret::new(cand.clone())];
                                        if let Ok(items) = discover_file_sources_with_temp_dir(
                                            &target_locked.path,
                                            &probe,
                                            None,
                                            spill_dir.as_deref(),
                                        ) && items.iter().any(|s| {
                                            !matches!(s, DiscoveredImportSource::Locked(l) if l.path == target_locked.path)
                                        }) {
                                            successful_pwds
                                                .push((target_locked.file_name.clone(), cand.clone()));
                                            break;
                                        }
                                    }
                                }
                            }
                        } else {
                            target_locked.last_error = Some(format!(
                                "已尝试 {} 组口令，未匹配（可追加其他口令再试）",
                                tried_count
                            ));
                            next_locked.push(target_locked);
                        }
                    }

                    session.locked_files = next_locked;
                    if round_unlocked == 0 {
                        break;
                    }
                }

                for (label, pwd) in successful_pwds {
                    let _ = self.meta.add_vault_password(&label, &pwd);
                }

                if unlocked_files_total > 0 {
                    if session.inspected_table_id.is_none()
                        && let Some(first) = session.tables.first()
                    {
                        session.inspected_table_id = Some(first.id.clone());
                    }
                    if session.merged_table_name.is_empty()
                        && let Some(first) = session.tables.first()
                    {
                        session.merged_table_name = format!("{}_合并", first.target_table_name);
                    }
                    self.import_session = Some(session);
                    self.refresh_import_inspect_page()?;
                    self.log_telemetry(
                        AgentTelemetryKind::WorkspaceLifecycle,
                        actor,
                        &format!(
                            "批量矩阵解锁 {} 个加密文件（新增 {} 张表）",
                            unlocked_files_total, added_tables_total
                        ),
                        None,
                        None,
                        Some(added_tables_total as u64),
                        None,
                    );
                } else {
                    self.import_session = Some(session);
                    bail!(
                        "已对全部加密文件批量尝试 {} 组口令，均未匹配，请核对或补充口令",
                        tried_count
                    );
                }
            }
            WorkbenchAction::UpdateStagedImport {
                id,
                target_name,
                target_schema,
                selected,
                header_row_idx,
            } => {
                let Some(mut session) = self.import_session.take() else {
                    return Ok(());
                };
                if let Some(entry) = session.tables.iter_mut().find(|t| t.id == id) {
                    if let Some(nm) = target_name {
                        let clean = sanitize_table_name(&nm);
                        entry.target_table_name = clean;
                    }
                    if let Some(sc) = target_schema {
                        let clean_sc = sc.trim();
                        entry.target_schema = if clean_sc.is_empty() {
                            "main".to_string()
                        } else {
                            clean_sc.to_string()
                        };
                    }
                    if let Some(sel) = selected {
                        entry.selected = sel;
                    }
                    if let Some(new_hdr) = header_row_idx
                        && entry.supports_header_adjust
                    {
                        if let Some(raw_sheet) = self.import_raw_sheets.get(&id) {
                            let clamped = new_hdr.min(raw_sheet.rows.len().saturating_sub(1));
                            let restaged = self.duck.stage_parsed_sheet(
                                raw_sheet,
                                clamped,
                                Some(&entry.temp_table_name),
                                Some(&entry.id),
                                Some(&entry.target_table_name),
                                Some(&entry.target_schema),
                                entry.selected,
                            )?;
                            *entry = restaged;
                        } else if let Some(desc) = self.import_streamed_excel.get(&id) {
                            let restaged = self.duck.restage_streamed_excel_sheet(
                                desc,
                                new_hdr,
                                Some(&entry.temp_table_name),
                                Some(&entry.id),
                                Some(&entry.target_table_name),
                                Some(&entry.target_schema),
                                entry.selected,
                            )?;
                            *entry = restaged;
                        }
                    }
                }
                self.import_session = Some(session);
                self.refresh_import_inspect_page()?;
            }
            WorkbenchAction::RemoveStagedImport { id } => {
                let Some(mut session) = self.import_session.take() else {
                    return Ok(());
                };
                if let Some(pos) = session.tables.iter().position(|t| t.id == id) {
                    let removed = session.tables.remove(pos);
                    self.duck.drop_temp_table(&removed.temp_table_name);
                    self.import_raw_sheets.remove(&removed.id);
                    self.import_streamed_excel.remove(&removed.id);
                    if session.inspected_table_id.as_deref() == Some(removed.id.as_str()) {
                        session.inspected_table_id = session.tables.first().map(|t| t.id.clone());
                    }
                }
                if session.tables.is_empty() && session.locked_files.is_empty() {
                    self.import_inspect_page = None;
                    self.stage = self.pre_import_stage.clone();
                } else {
                    self.import_session = Some(session);
                    self.refresh_import_inspect_page()?;
                }
            }
            WorkbenchAction::ToggleAllStagedImports { selected } => {
                if let Some(ref mut session) = self.import_session {
                    for tbl in &mut session.tables {
                        tbl.selected = selected;
                    }
                }
            }
            WorkbenchAction::SetAllStagedImportSchema { target_schema } => {
                if let Some(ref mut session) = self.import_session {
                    let clean_sc = target_schema.trim();
                    let next_sc = if clean_sc.is_empty() {
                        "main".to_string()
                    } else {
                        clean_sc.to_string()
                    };
                    for tbl in &mut session.tables {
                        tbl.target_schema = next_sc.clone();
                    }
                }
            }
            WorkbenchAction::ToggleImportTableStorageMode { id } => {
                if let Some(ref mut session) = self.import_session
                    && let Some(entry) = session.tables.iter_mut().find(|t| t.id == id)
                    && entry.supports_zero_copy_link
                {
                    entry.storage_mode = entry.storage_mode.toggle();
                }
            }
            WorkbenchAction::InspectStagedTable { id } => {
                if let Some(ref mut session) = self.import_session {
                    session.inspected_table_id = id;
                }
                self.refresh_import_inspect_page()?;
            }
            WorkbenchAction::SetImportOptions {
                conflict_policy,
                merge_into_single,
                merged_table_name,
                add_source_column,
            } => {
                if let Some(ref mut session) = self.import_session {
                    if let Some(p) = conflict_policy {
                        session.conflict_policy = p;
                    }
                    if let Some(m) = merge_into_single {
                        session.merge_into_single = m;
                    }
                    if let Some(nm) = merged_table_name {
                        let clean = sanitize_table_name(&nm);
                        session.merged_table_name = clean;
                    }
                    if let Some(add_col) = add_source_column {
                        session.add_source_column_on_merge = add_col;
                    }
                }
            }
            WorkbenchAction::UpdateStagedImportColumn {
                table_id,
                source_name,
                include,
                target_name,
                type_override,
                sensitivity_override,
            } => {
                if let Some(ref mut session) = self.import_session
                    && let Some(entry) = session.tables.iter_mut().find(|t| t.id == table_id)
                {
                    if entry.column_plans.is_empty() {
                        entry.column_plans = default_import_column_plans(&entry.columns);
                    }
                    if let Some(plan) = entry
                        .column_plans
                        .iter_mut()
                        .find(|p| p.source_name == source_name)
                    {
                        if let Some(inc) = include {
                            plan.include = inc;
                        }
                        if let Some(tn) = target_name {
                            let clean = tn.trim();
                            plan.target_name = if clean.is_empty() {
                                plan.source_name.clone()
                            } else {
                                clean.to_string()
                            };
                        }
                        if let Some(to) = type_override {
                            plan.type_override = to;
                        }
                        if let Some(so) = sensitivity_override {
                            plan.sensitivity_override = so;
                        }
                    }
                    entry.has_secret_columns = entry.columns.iter().any(|c| {
                        let plan = entry.column_plans.iter().find(|p| p.source_name == c.name);
                        let included = plan.map(|p| p.include).unwrap_or(true);
                        if !included {
                            return false;
                        }
                        let eff = plan
                            .and_then(|p| p.sensitivity_override)
                            .unwrap_or(c.sensitivity);
                        matches!(eff, SensitivityLevel::Secret)
                    });
                }
            }
            WorkbenchAction::BatchUpdateStagedImportColumns {
                table_id,
                set_all_include,
                set_all_varchar,
                trim_header_names,
            } => {
                if let Some(ref mut session) = self.import_session
                    && let Some(entry) = session.tables.iter_mut().find(|t| t.id == table_id)
                {
                    if entry.column_plans.is_empty() {
                        entry.column_plans = default_import_column_plans(&entry.columns);
                    }
                    for plan in &mut entry.column_plans {
                        if let Some(inc) = set_all_include {
                            plan.include = inc;
                        }
                        if set_all_varchar {
                            plan.type_override = ImportColumnTypeOverride::Varchar;
                        }
                        if trim_header_names {
                            let cleaned: String = plan
                                .target_name
                                .replace('\u{3000}', " ")
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join("_");
                            if !cleaned.is_empty() {
                                plan.target_name = cleaned;
                            }
                        }
                    }
                }
            }
            WorkbenchAction::SetImportCleanOptions(clean) => {
                if let Some(ref mut session) = self.import_session {
                    session.clean_options = clean;
                }
            }
            WorkbenchAction::RemoveLockedImportFile { id } => {
                let Some(mut session) = self.import_session.take() else {
                    return Ok(());
                };
                session.locked_files.retain(|l| l.id != id);
                if session.tables.is_empty() && session.locked_files.is_empty() {
                    self.import_inspect_page = None;
                    self.stage = self.pre_import_stage.clone();
                } else {
                    self.import_session = Some(session);
                }
            }
            WorkbenchAction::CommitImportSession => {
                let Some(session) = self.import_session.take() else {
                    return Ok(());
                };
                let chosen: Vec<_> = session
                    .tables
                    .iter()
                    .filter(|t| t.selected)
                    .cloned()
                    .collect();
                if chosen.is_empty() {
                    self.import_session = Some(session);
                    bail!("请至少勾选一张待入库的数据表");
                }

                // 预先校验每张表至少保留 1 列并生成原生向量化 SELECT SQL，异常时保留完整暂存会话
                let db_key = self.duck.db_key();
                let mut created_tables: Vec<TableRef> = Vec::new();
                let mut total_rows_imported = 0u64;

                if session.merge_into_single && chosen.len() >= 2 {
                    let branch_clean = ImportCleanOptions {
                        deduplicate_rows: false,
                        ..session.clean_options
                    };
                    let mut branch_sqls: Vec<String> = Vec::with_capacity(chosen.len());
                    let mut merged_sens: HashMap<String, SensitivityLevel> = HashMap::new();
                    for tbl in &chosen {
                        let extra_src = session
                            .add_source_column_on_merge
                            .then_some(tbl.target_table_name.as_str());
                        let (sql, sens_list) = match build_staged_import_select_sql(
                            &tbl.temp_table_name,
                            &tbl.columns,
                            &tbl.column_plans,
                            branch_clean,
                            extra_src,
                        ) {
                            Ok(v) => v,
                            Err(e) => {
                                self.import_session = Some(session);
                                return Err(e);
                            }
                        };
                        branch_sqls.push(format!("({})", sql));
                        for (col_nm, lvl) in sens_list {
                            merged_sens
                                .entry(col_nm)
                                .and_modify(|cur| {
                                    if matches!(lvl, SensitivityLevel::Secret)
                                        || (matches!(lvl, SensitivityLevel::Sensitive)
                                            && matches!(cur, SensitivityLevel::Public))
                                    {
                                        *cur = lvl;
                                    }
                                })
                                .or_insert(lvl);
                        }
                    }
                    let combined_sql = if session.clean_options.deduplicate_rows {
                        format!(
                            "SELECT DISTINCT * FROM ({}) AS __imp_merge_u",
                            branch_sqls.join("\nUNION ALL BY NAME\n")
                        )
                    } else {
                        branch_sqls.join("\nUNION ALL BY NAME\n")
                    };
                    let target_schema = session
                        .inspected_table_id
                        .as_deref()
                        .and_then(|id| chosen.iter().find(|t| t.id == id))
                        .unwrap_or(&chosen[0])
                        .target_schema
                        .clone();
                    let (created, actual_rows) = match self.duck.materialize_select_query_as_table(
                        &combined_sql,
                        &target_schema,
                        &session.merged_table_name,
                        session.conflict_policy,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            self.import_session = Some(session);
                            return Err(e);
                        }
                    };
                    total_rows_imported = actual_rows;
                    let note = format!("合并导入自 {} 张表", chosen.len());
                    let _ = self
                        .meta
                        .set_provenance(&db_key, &created.schema, &created.name, &note);
                    for (col_nm, lvl) in merged_sens {
                        let _ = self.meta.set_column_sensitivity(
                            &db_key,
                            &created.schema,
                            &created.name,
                            &col_nm,
                            lvl,
                        );
                    }
                    created_tables.push(created);
                } else {
                    // 预校验所有选中表至少有 1 个导入列
                    let mut prepared: Vec<(Option<String>, Vec<(String, SensitivityLevel)>)> =
                        Vec::with_capacity(chosen.len());
                    for tbl in &chosen {
                        let is_zero_copy = tbl.storage_mode
                            == ImportStorageMode::ZeroCopyExternalView
                            && tbl.supports_zero_copy_link
                            && tbl.direct_reader_sql.is_some();
                        if is_zero_copy {
                            let sens: Vec<(String, SensitivityLevel)> = tbl
                                .column_plans
                                .iter()
                                .filter_map(|p| {
                                    p.sensitivity_override
                                        .map(|lv| (p.source_name.clone(), lv))
                                })
                                .collect();
                            prepared.push((None, sens));
                        } else {
                            match build_staged_import_select_sql(
                                &tbl.temp_table_name,
                                &tbl.columns,
                                &tbl.column_plans,
                                session.clean_options,
                                None,
                            ) {
                                Ok((sql, sens)) => prepared.push((Some(sql), sens)),
                                Err(e) => {
                                    self.import_session = Some(session);
                                    return Err(e);
                                }
                            }
                        }
                    }

                    for (tbl, (select_sql_opt, sens_list)) in chosen.iter().zip(prepared) {
                        let (created, note, actual_rows) = if let Some(ref reader_sql) =
                            tbl.direct_reader_sql
                            && select_sql_opt.is_none()
                        {
                            let c = self.duck.materialize_zero_copy_external_view(
                                reader_sql,
                                &tbl.target_schema,
                                &tbl.target_table_name,
                                session.conflict_policy,
                            )?;
                            (c, format!("零拷贝外链自 {}", tbl.source_file_name), tbl.row_count)
                        } else {
                            let sql = select_sql_opt.as_deref().unwrap_or("");
                            let (c, rows_n) = self.duck.materialize_select_query_as_table(
                                sql,
                                &tbl.target_schema,
                                &tbl.target_table_name,
                                session.conflict_policy,
                            )?;
                            let n = match &tbl.sheet_name {
                                Some(sn) => format!("导入自 {} · {}", tbl.source_file_name, sn),
                                None => format!("导入自 {}", tbl.source_file_name),
                            };
                            (c, n, rows_n)
                        };
                        total_rows_imported += actual_rows;
                        let _ = self.meta.set_provenance(
                            &db_key,
                            &created.schema,
                            &created.name,
                            &note,
                        );
                        for (col_nm, lvl) in sens_list {
                            let _ = self.meta.set_column_sensitivity(
                                &db_key,
                                &created.schema,
                                &created.name,
                                &col_nm,
                                lvl,
                            );
                        }
                        created_tables.push(created);
                    }
                }

                // 清理全部 temp 暂存表、流式描述与临时转码文件
                for t in &session.tables {
                    self.duck.drop_temp_table(&t.temp_table_name);
                }
                self.import_raw_sheets.clear();
                self.import_streamed_excel.clear();
                for tmp in self.import_temp_files.drain(..) {
                    let _ = std::fs::remove_file(tmp);
                }
                self.import_inspect_page = None;
                self.invalidate_catalog_cache();

                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("正式入库 {} 张数据表", created_tables.len()),
                    None,
                    None,
                    Some(total_rows_imported),
                    None,
                );

                // 单表导入直开全屏数据表；多表导入直达库表展厅一览全貌
                if created_tables.len() == 1 {
                    let only_tbl = created_tables.remove(0);
                    self.dispatch(WorkbenchAction::FocusTable { table: only_tbl }, actor)?;
                } else {
                    self.stage = SpatialStage::Folio;
                }
            }
            WorkbenchAction::DiscardImportSession => {
                self.clear_import_session_state();
                self.stage = self.pre_import_stage.clone();
            }
            WorkbenchAction::ExportQueryResult {
                sql,
                target_path,
                options,
            } => {
                let db_key = self.duck.db_key();
                let focused_ctx = self.focused_table.clone();
                let receipt = self.duck.export_query_with_options(
                    &sql,
                    &target_path,
                    &options,
                    |col| {
                        let t = focused_ctx.as_ref()?;
                        self.meta
                            .get_column_sensitivity(&db_key, &t.schema, &t.name, col)
                    },
                )?;
                let rows = receipt.row_count;
                let ms = receipt.elapsed_ms;
                self.last_export_receipt = Some(receipt);
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("导出 {} 文件", options.format.label_cn()),
                    Some(&target_path.to_string_lossy()),
                    None,
                    Some(rows),
                    Some(ms),
                );
            }
            WorkbenchAction::ExportTablesToWorkbook {
                tables,
                target_path,
                mask_secret_columns,
            } => {
                let db_key = self.duck.db_key();
                let sens_map = self.meta.list_all_column_sensitivities(&db_key);
                let receipt = self.duck.export_tables_to_xlsx_workbook(
                    &tables,
                    &target_path,
                    mask_secret_columns,
                    |tbl, col| {
                        sens_map
                            .get(&(tbl.schema.clone(), tbl.name.clone(), col.to_string()))
                            .copied()
                    },
                )?;
                let rows = receipt.row_count;
                let ms = receipt.elapsed_ms;
                self.last_export_receipt = Some(receipt);
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("批量导出 {} 张表为 Excel 工作簿", tables.len()),
                    Some(&target_path.to_string_lossy()),
                    None,
                    Some(rows),
                    Some(ms),
                );
            }
            WorkbenchAction::ExportQueriesToWorkbook {
                sheets,
                target_path,
                mask_secret_columns,
            } => {
                let db_key = self.duck.db_key();
                let sens_map = self.meta.list_all_column_sensitivities(&db_key);
                let mut col_highest_sens: HashMap<String, SensitivityLevel> = HashMap::new();
                for ((_, _, col_name), level) in sens_map {
                    col_highest_sens
                        .entry(col_name)
                        .and_modify(|cur| {
                            if matches!(level, SensitivityLevel::Secret)
                                || (matches!(level, SensitivityLevel::Sensitive)
                                    && matches!(cur, SensitivityLevel::Public))
                            {
                                *cur = level;
                            }
                        })
                        .or_insert(level);
                }
                let receipt = self.duck.export_queries_to_xlsx_workbook(
                    &sheets,
                    &target_path,
                    mask_secret_columns,
                    |col| col_highest_sens.get(col).copied(),
                )?;
                let rows = receipt.row_count;
                let ms = receipt.elapsed_ms;
                self.last_export_receipt = Some(receipt);
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("导出 {} 个自定义 Sheet 为 Excel 工作簿", sheets.len()),
                    Some(&target_path.to_string_lossy()),
                    None,
                    Some(rows),
                    Some(ms),
                );
            }
            WorkbenchAction::ExportTablesToDirectory {
                tables,
                target_dir,
                options,
            } => {
                if tables.is_empty() {
                    bail!("请至少选择一张要导出的数据表");
                }
                std::fs::create_dir_all(&target_dir)?;
                let db_key = self.duck.db_key();
                let sens_map = self.meta.list_all_column_sensitivities(&db_key);
                let started = std::time::Instant::now();
                let mut total_rows = 0u64;
                let mut max_cols = 0usize;
                // macOS APFS 默认大小写不敏感，必须做跨 Schema 大小写不敏感去重与字节长度护栏（<=120 字节）
                let mut used_stems_lower: HashSet<String> = HashSet::new();
                for tbl in &tables {
                    let raw_stem = safe_export_filename_stem(&tbl.name, 112);
                    let stem = unique_export_filename_stem(
                        &raw_stem,
                        &tbl.schema,
                        &mut used_stems_lower,
                    );
                    let fname = format!("{}.{}", stem, options.format.extension());
                    let dest = target_dir.join(fname);
                    let sql = format!("SELECT * FROM {}", tbl.qualified_sql());
                    let mut tbl_opts = options.clone();
                    tbl_opts.sheet_name = Some(tbl.name.clone());
                    let r = self.duck.export_query_with_options(
                        &sql,
                        &dest,
                        &tbl_opts,
                        |col| {
                            sens_map
                                .get(&(tbl.schema.clone(), tbl.name.clone(), col.to_string()))
                                .copied()
                        },
                    )?;
                    total_rows += r.row_count;
                    max_cols = max_cols.max(r.col_count);
                }
                let elapsed_ms = started.elapsed().as_millis() as u64;
                self.last_export_receipt = Some(ExportReceipt {
                    path: target_dir.clone(),
                    format: options.format,
                    row_count: total_rows,
                    col_count: max_cols,
                    elapsed_ms,
                });
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("批量导出 {} 张表至文件夹", tables.len()),
                    Some(&target_dir.to_string_lossy()),
                    None,
                    Some(total_rows),
                    Some(elapsed_ms),
                );
            }
            WorkbenchAction::AddVaultPassword { label, password } => {
                self.meta.add_vault_password(&label, &password)?;
                self.invalidate_meta_vault();
            }
            WorkbenchAction::RemoveVaultPassword { id } => {
                self.meta.remove_vault_password(id)?;
                self.invalidate_meta_vault();
            }
            WorkbenchAction::UpdateLlmConfig { config, api_key } => {
                let pkey = config.active_keychain_key();
                let model_label = config.model.clone();
                let provider_label = config.active_display_name();
                self.meta.patch_llm_config(config)?;
                if let Some(key) = api_key {
                    let trimmed = key.trim();
                    if !trimmed.is_empty() {
                        self.meta.set_llm_api_key(&pkey, trimmed)?;
                    }
                }
                self.invalidate_meta_settings();
                self.llm_secret_gen
                    .fetch_add(1, std::sync::atomic::Ordering::Release);
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("更新模型引擎：{} · {}", provider_label, model_label),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::ClearLlmApiKey { provider_key } => {
                self.meta.clear_llm_api_key(&provider_key)?;
                self.invalidate_meta_settings();
                self.llm_secret_gen
                    .fetch_add(1, std::sync::atomic::Ordering::Release);
            }
            WorkbenchAction::AddCustomSecretTerm { term } => {
                self.meta.add_custom_secret_term(&term)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::RemoveCustomSecretTerm { term } => {
                self.meta.remove_custom_secret_term(&term)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::AddWorkspaceMemory {
                scope,
                title,
                content,
            } => {
                let effective_scope = if scope == "current" {
                    self.duck.db_key()
                } else {
                    scope
                };
                self.meta
                    .add_workspace_memory(&effective_scope, &title, &content)?;
                self.invalidate_meta_memories();
            }
            WorkbenchAction::RemoveWorkspaceMemory { id } => {
                self.meta.remove_workspace_memory(id)?;
                self.invalidate_meta_memories();
            }
            WorkbenchAction::SaveProceduralSkill {
                trigger,
                description,
                prompt_template,
            } => {
                self.meta
                    .save_procedural_skill(&trigger, &description, &prompt_template)?;
                self.invalidate_meta_skills();
            }
            WorkbenchAction::SavePythonRecipe {
                trigger,
                description,
                script,
            } => {
                self.meta.save_procedural_skill_with_kind(
                    &trigger,
                    &description,
                    &script,
                    aurry_proto::SkillKind::PythonRecipe,
                )?;
                self.invalidate_meta_skills();
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    &format!("固化 0 Token Python 配方「{}」", trigger),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::RemoveProceduralSkill { id } => {
                self.meta.remove_procedural_skill(id)?;
                self.invalidate_meta_skills();
            }
            WorkbenchAction::ClearAirlockAuditLogs => {
                self.meta.clear_airlock_audit_logs()?;
            }
            WorkbenchAction::SeedSampleAuditWorkspace => {
                let notes = self.duck.seed_sample_audit_workspace()?;
                let db_key = self.duck.db_key();
                for (sc, tbl, note) in notes {
                    let _ = self.meta.set_provenance(&db_key, &sc, &tbl, &note);
                }
                self.invalidate_catalog_cache();
                self.stage = SpatialStage::Folio;
                self.focused_table = None;
                self.active_base_sql = None;
                self.active_filters.clear();
                self.global_search_filter = None;
                self.active_sorts.clear();
                self.sheet_page = None;
                self.pending_mutation = None;
                self.log_telemetry(
                    AgentTelemetryKind::WorkspaceLifecycle,
                    actor,
                    "载入示例审计数据集（3 表）",
                    None,
                    None,
                    Some(12_886),
                    None,
                );
            }
            WorkbenchAction::SwitchStage(next) => {
                self.stage = next;
            }
            WorkbenchAction::SetTheme(theme) => {
                self.meta.patch_theme(theme)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetFontScale(scale) => {
                self.meta.patch_font_scale(scale)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetUiFontSize(size) => {
                self.meta.patch_ui_font_size(size)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetEditorFontFamily(family) => {
                self.meta.patch_editor_font_family(family)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetEditorFontSize(size) => {
                self.meta.patch_editor_font_size(size)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetChatFontSize(size) => {
                self.meta.patch_chat_font_size(size)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetAmbientPondEnabled(enabled) => {
                self.meta.patch_ambient_pond_enabled(enabled)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetReducedMotion(enabled) => {
                self.meta.patch_reduced_motion(enabled)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetUiDensity(density) => {
                self.meta.patch_ui_density(density)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetFolioViewMode(mode) => {
                self.meta.patch_folio_view_mode(mode)?;
                self.invalidate_meta_settings();
            }
            WorkbenchAction::SetSecurityPosture(posture) => {
                self.meta.patch_security_posture(posture)?;
                self.invalidate_meta_settings();
                self.log_telemetry(
                    AgentTelemetryKind::SecurityPosture,
                    actor,
                    &format!("切换安全护栏 {}", posture.badge_label()),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::SetAirlockComplianceTier(tier) => {
                self.meta.patch_airlock_tier(tier)?;
                self.invalidate_meta_settings();
                self.log_telemetry(
                    AgentTelemetryKind::SecurityPosture,
                    actor,
                    &format!("切换双域涉密合规档位：{}", tier.label_cn()),
                    None,
                    None,
                    None,
                    None,
                );
            }
            WorkbenchAction::SetAirlockKFloor(k) => {
                self.meta.patch_airlock_k_floor(k)?;
                self.invalidate_meta_settings();
            }
        }
        Ok(())
    }

    fn rerun_filtered_sorted_view(&mut self, actor: &str, summary: &str) -> Result<()> {
        let base_sql = self
            .active_base_sql
            .clone()
            .or_else(|| self.sheet_page.as_ref().map(|p| p.sql.clone()));
        let Some(base) = base_sql else {
            return Ok(());
        };
        let db_key = self.duck.db_key();
        let focused_ctx = self.focused_table.clone();
        let physical_tbl_sql = self.resolve_physical_table_sql(&base);
        let page = match self.duck.query_with_filters_and_sort_fast(
            &base,
            physical_tbl_sql.as_deref(),
            &self.active_filters,
            self.global_search_filter.as_deref(),
            &self.active_sorts,
            DEFAULT_SHEET_WINDOW,
            |col| {
                let t = focused_ctx.as_ref()?;
                self.meta
                    .get_column_sensitivity(&db_key, &t.schema, &t.name, col)
            },
        ) {
            Ok(p) => p,
            Err(e) => {
                self.log_telemetry(
                    AgentTelemetryKind::FilterOrSort,
                    actor,
                    summary,
                    Some(&base),
                    Some(&format!("{}", e)),
                    None,
                    None,
                );
                return Err(e);
            }
        };
        let rows = page.total_rows;
        let ms = page.elapsed_ms;
        let final_sql = page.sql.clone();
        self.sheet_page = Some(page);
        self.pending_mutation = None;
        self.log_telemetry(
            AgentTelemetryKind::FilterOrSort,
            actor,
            summary,
            Some(&final_sql),
            None,
            Some(rows),
            Some(ms),
        );
        Ok(())
    }

    /// 判断当前基表能否走物理表 rowid 索引通道（物理表直开，或已物化到 `__aurry_scratch` 的加速表）。
    /// 内核筛选与 UI 流式筛选共用这一判定，保证两条路径选择同一种执行方式。
    pub fn resolve_physical_table_sql(&self, base: &str) -> Option<String> {
        self.focused_table
            .as_ref()
            .filter(|t| !t.is_view)
            .map(|t| t.qualified_sql())
            .filter(|q| base.trim().eq_ignore_ascii_case(&format!("SELECT * FROM {}", q)))
            .or_else(|| {
                self.sheet_page
                    .as_ref()
                    .and_then(|p| p.direct_table_sql.clone())
                    .filter(|d| d.starts_with("__aurry_scratch."))
            })
    }

    /// 双击表头计算指定列的统计与分布画像（直接作用于当前视图 SQL，支持日期按年/季/月/周/日/时切换）
    pub fn profile_column(
        &self,
        column_name: &str,
        temporal_granularity: TemporalGranularity,
    ) -> Result<ColumnProfile> {
        let Some(ref page) = self.sheet_page else {
            bail!("当前无活跃数据视图");
        };
        let Some(col) = page.columns.iter().find(|c| c.name == column_name) else {
            bail!("未找到字段：{}", column_name);
        };
        self.duck.profile_column(&page.sql, col, temporal_granularity)
    }

    pub fn set_table_provenance(&self, schema: &str, table: &str, note: &str) -> Result<()> {
        let key = self.duck.db_key();
        self.meta.set_provenance(&key, schema, table, note)?;
        self.invalidate_catalog_cache();
        Ok(())
    }

    pub fn snapshot(&self) -> Result<WorkbenchSnapshot> {
        let (schemas, folio_cards, completions) = self.load_or_refresh_catalog()?;
        let db_key = self.duck.db_key();
        let attached_databases = self.duck.list_attached_databases();

        let (
            settings,
            llm_api_key_masked,
            raw_recents,
            recent_user_dbs,
            vault_passwords,
            workspace_memories,
            procedural_skills,
        ) = {
            let mut mc = self.meta_cache.lock();
            if mc.cached_db_key != db_key {
                mc.cached_db_key = db_key.clone();
                mc.recents_dirty = true;
                mc.memories_dirty = true;
            }
            let mut reloaded = false;
            if mc.settings_dirty {
                let s = self.meta.load_settings()?;
                let active_llm_key = s.llm_config.active_keychain_key();
                mc.llm_api_key_masked = self.meta.get_llm_api_key_masked(&active_llm_key);
                mc.settings = s;
                mc.settings_dirty = false;
                reloaded = true;
            }
            if mc.recents_dirty {
                mc.raw_recent_tables = self.meta.list_recent_tables(&db_key, 8).unwrap_or_default();
                mc.recent_user_dbs = self.meta.list_recent_user_dbs(5)?;
                mc.recents_dirty = false;
                reloaded = true;
            }
            if mc.vault_dirty {
                mc.vault_passwords = self.meta.list_vault_passwords_masked().unwrap_or_default();
                mc.vault_dirty = false;
                reloaded = true;
            }
            if mc.memories_dirty {
                mc.workspace_memories = self
                    .meta
                    .list_workspace_memories(&db_key)
                    .unwrap_or_default();
                mc.memories_dirty = false;
                reloaded = true;
            }
            if mc.skills_dirty {
                mc.procedural_skills = self.meta.list_procedural_skills().unwrap_or_default();
                mc.skills_dirty = false;
                reloaded = true;
            }
            if reloaded {
                mc.reload_count = mc.reload_count.saturating_add(1);
            }
            (
                mc.settings.clone(),
                mc.llm_api_key_masked.clone(),
                mc.raw_recent_tables.clone(),
                mc.recent_user_dbs.clone(),
                mc.vault_passwords.clone(),
                mc.workspace_memories.clone(),
                mc.procedural_skills.clone(),
            )
        };
        // 第四道铁闸 SHA-256 防篡改链始终实时校验磁盘 SQLite，确保外部篡改即时告警
        let (airlock_audit_logs, airlock_chain_intact) = self
            .meta
            .list_airlock_audit_logs(24)
            .unwrap_or_else(|_| (Vec::new(), true));

        let recent_tables: Vec<TableRef> = raw_recents
            .into_iter()
            .filter(|rt| folio_cards.iter().any(|c| &c.table_ref == rt))
            .collect();

        Ok(WorkbenchSnapshot {
            workspace_kind: self.duck.kind().clone(),
            file_size_bytes: self.duck.file_size_bytes(),
            stage: self.stage.clone(),
            settings,
            schemas,
            folio_cards,
            recent_tables,
            recent_user_dbs,
            attached_databases,
            focused_table: self.focused_table.clone(),
            sheet_page: self.sheet_page.clone(),
            active_base_sql: self.active_base_sql.clone(),
            active_physical_table_sql: self
                .active_base_sql
                .clone()
                .or_else(|| self.sheet_page.as_ref().map(|p| p.sql.clone()))
                .and_then(|b| self.resolve_physical_table_sql(&b)),
            pending_mutation: self.pending_mutation.clone(),
            import_session: self.import_session.clone(),
            import_inspect_page: self.import_inspect_page.clone(),
            vault_passwords,
            last_export_receipt: self.last_export_receipt.clone(),
            llm_api_key_masked,
            workspace_memories,
            procedural_skills,
            airlock_audit_logs,
            airlock_chain_intact,
            keychain_backend: self.meta.keychain_backend_label().to_string(),
            completions,
            resume_fallback_notice: self.resume_fallback_notice.clone(),
            can_restore_deleted: self.duck.can_restore_deleted(),
            can_undo_mutation: self.duck.can_undo_mutation(),
        })
    }

    // ===== M4：专供 Agent Harness 与四道涉密铁闸调用的微内核桥接接口 =====

    pub fn db_key(&self) -> String {
        self.duck.db_key()
    }

    pub fn get_llm_api_key_secret(&self, provider_key: &str) -> Option<EphemeralSecret> {
        self.meta.get_llm_api_key_secret(provider_key)
    }

    pub fn llm_secret_generation(&self) -> u64 {
        self.llm_secret_gen.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn active_llm_api_key_secret(&self) -> Option<EphemeralSecret> {
        let settings = self.meta.load_settings().ok()?;
        let pkey = settings.llm_config.active_keychain_key();
        self.meta.get_llm_api_key_secret(&pkey)
    }

    /// 零查询读取当前内存缓存的涉密实体词表（未预热时返回 `None`，绝不触发 DuckDB 扫描）
    pub fn cached_secret_entities_opt(&self) -> Option<Vec<(String, String)>> {
        self.secret_entities_cache.lock().clone()
    }

    /// 实时读取最近 `limit` 条空气锁出境审计记录并即时校验 SHA-256 防篡改链（不走元数据缓存）
    pub fn recent_airlock_audit(&self, limit: usize) -> (Vec<AirlockAuditRecord>, bool) {
        self.meta
            .list_airlock_audit_logs(limit)
            .unwrap_or_else(|_| (Vec::new(), true))
    }

    /// 在后台静默执行智能助手的 DDL/可逆建表语句，刷新目录缓存而不覆盖用户当前正在浏览的表格视图与编辑器
    pub fn execute_agent_ddl_sql(&mut self, sql: &str, actor: &str) -> Result<()> {
        self.duck.execute_raw(sql)?;
        self.invalidate_catalog_cache();
        self.log_telemetry(
            AgentTelemetryKind::SqlExecution,
            actor,
            "后台执行建表/视图 DDL（保持当前浏览表不变）",
            Some(sql),
            None,
            None,
            None,
        );
        Ok(())
    }

    /// 离线导出空气锁出境合规审计报告至指定目录（含实时 SHA-256 防篡改链校验结论，零涉密明文）
    pub fn export_airlock_audit_report_to_dir(
        &self,
        target_dir: &Path,
        format: AuditReportFormat,
    ) -> Result<AuditReportReceipt> {
        let settings = self.meta.load_settings()?;
        let label = match self.duck.kind() {
            WorkspaceKind::InMemory => "临时内存工作台".to_string(),
            WorkspaceKind::UserFile(p) => p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("本地数据库")
                .to_string(),
        };
        let receipt = self.meta.export_airlock_audit_report(
            target_dir,
            &label,
            settings.security_posture,
            format,
        )?;
        self.log_telemetry(
            AgentTelemetryKind::SecurityPosture,
            "用户",
            &format!(
                "导出{}（{} 笔记录，链校验：{}）",
                format.label(),
                receipt.record_count,
                if receipt.chain_intact { "完整" } else { "异常" }
            ),
            None,
            None,
            Some(receipt.record_count as u64),
            None,
        );
        Ok(receipt)
    }

    /// 离线导出空气锁出境合规审计报告至桌面（坚守仅允许导出至桌面的安全边界）
    pub fn export_airlock_audit_report_to_desktop(
        &self,
        format: AuditReportFormat,
    ) -> Result<AuditReportReceipt> {
        let desktop = dirs::desktop_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        self.export_airlock_audit_report_to_dir(&desktop, format)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_airlock_audit(
        &self,
        provider: &str,
        model: &str,
        posture: SecurityPosture,
        endpoint: &str,
        blocked: bool,
        block_reason: Option<&str>,
        fpe_count: usize,
        entity_count: usize,
        masked_payload_preview: &str,
    ) -> Result<AirlockAuditRecord> {
        self.meta.record_airlock_audit(
            provider,
            model,
            posture,
            endpoint,
            blocked,
            block_reason,
            fpe_count,
            entity_count,
            masked_payload_preview,
        )
    }

    /// 采集当前库内所有 `Secret` 涉密文本列的去重词集（供第三道铁闸 Aho-Corasick 双向代号化编译）
    /// v4.5：内置结果缓存 + 跳过同步 COUNT(*)，毫秒级完成且不阻塞 UI
    pub fn collect_secret_entity_values(&self, max_terms: usize) -> Vec<(String, String)> {
        {
            let guard = self.secret_entities_cache.lock();
            if let Some(ref cached) = *guard {
                return cached.iter().take(max_terms).cloned().collect();
            }
        }
        let mut out: Vec<(String, String)> = Vec::new();
        let db_key = self.duck.db_key();
        let Ok((_, cards, _)) = self.load_or_refresh_catalog() else {
            return out;
        };

        for card in cards.into_iter().filter(|c| c.has_secret_columns).take(12) {
            let direct_tbl = if !card.table_ref.is_view {
                Some(card.table_ref.qualified_sql())
            } else {
                None
            };
            let Ok(page) = self.duck.query_sheet_page_fast(
                &format!("SELECT * FROM {}", card.table_ref.qualified_sql()),
                None,
                0,
                160,
                Vec::new(),
                Vec::new(),
                direct_tbl,
                Some(card.row_count.max(1)),
                |col| {
                    self.meta.get_column_sensitivity(
                        &db_key,
                        &card.table_ref.schema,
                        &card.table_ref.name,
                        col,
                    )
                },
            ) else {
                continue;
            };
            for (ci, col) in page.columns.iter().enumerate() {
                if col.sensitivity != SensitivityLevel::Secret {
                    continue;
                }
                let category = if col.name.contains("姓名")
                    || col.name.contains("名字")
                    || col.name.contains("联系人")
                    || col.name.contains("法人")
                    || col.name.contains("收款人")
                    || col.name.contains("户名")
                {
                    "人名"
                } else if col.name.contains("单位")
                    || col.name.contains("公司")
                    || col.name.contains("机构")
                    || col.name.contains("部门")
                {
                    "单位"
                } else if col.name.contains("地址") || col.name.contains("住址") {
                    "住址"
                } else {
                    "密值"
                };
                for row in &page.rows {
                    if out.len() >= max_terms.max(240) {
                        break;
                    }
                    if let Some(Some(val)) = row.get(ci) {
                        let trimmed = val.trim();
                        // 过滤过短的 1 字词，避免误伤常见中文虚词；纯数字证件由 FF1 精确处理
                        if trimmed.chars().count() >= 2
                            && !trimmed
                                .bytes()
                                .all(|b| b.is_ascii_digit() || b == b'X' || b == b'x')
                        {
                            out.push((category.to_string(), trimmed.to_string()));
                        }
                    }
                }
            }
        }
        *self.secret_entities_cache.lock() = Some(out.clone());
        out.truncate(max_terms);
        out
    }

    /// 供内嵌 RustPython 沙箱读取指定数据表（或当前暂存导入表）的原始行列矩阵
    pub fn fetch_table_matrix_for_python(
        &self,
        table_name_or_sql: &str,
        max_rows: usize,
    ) -> Result<(Vec<String>, Vec<Vec<String>>)> {
        // 优先匹配暂存导入中的原始二维矩阵（连同未跳过的合并表头说明行，专治奇葩异形表！）
        if let Some(ref session) = self.import_session
            && let Some(staged) = session.tables.iter().find(|t| {
                t.target_table_name == table_name_or_sql
                    || t.source_file_name == table_name_or_sql
                    || t.id == table_name_or_sql
            })
            && let Some(raw) = self.import_raw_sheets.get(&staged.id)
        {
            let col_n = raw.rows.iter().map(|r| r.len()).max().unwrap_or(0);
            let headers = (0..col_n).map(|i| format!("col_{}", i + 1)).collect();
            let rows = raw
                .rows
                .iter()
                .take(max_rows)
                .map(|r| r.iter().map(RawCell::as_display_string).collect())
                .collect();
            return Ok((headers, rows));
        }

        // 否则按正式表或 SELECT 查询提取矩阵
        let trimmed = table_name_or_sql.trim();
        let lower = trimmed.to_ascii_lowercase();
        let sql = if lower.starts_with("select ") || lower.starts_with("with ") {
            trimmed.to_string()
        } else {
            let (_, cards, _) = self.load_or_refresh_catalog()?;
            if let Some(card) = cards
                .into_iter()
                .find(|c| c.table_ref.name == trimmed || c.table_ref.qualified_sql() == trimmed)
            {
                format!("SELECT * FROM {}", card.table_ref.qualified_sql())
            } else {
                format!("SELECT * FROM {}", quote_ident(trimmed))
            }
        };

        let page = self.duck.query_sheet_page(
            &sql,
            None,
            0,
            max_rows as u64,
            Vec::new(),
            Vec::new(),
            |_| None,
        )?;
        let headers: Vec<String> = page.columns.into_iter().map(|c| c.name).collect();
        let rows: Vec<Vec<String>> = page
            .rows
            .into_iter()
            .map(|r| r.into_iter().map(|c| c.unwrap_or_default()).collect())
            .collect();
        Ok((headers, rows))
    }

    /// 将 RustPython 沙箱清洗产出的二维表通过 DuckDB Native Appender 零损物化为正式表并直开预览
    pub fn materialize_python_cleaned_table(
        &mut self,
        target_schema: &str,
        target_name: &str,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        provenance_note: &str,
        actor: &str,
    ) -> Result<TableRef> {
        self.materialize_python_cleaned_table_opts(
            target_schema,
            target_name,
            headers,
            rows,
            provenance_note,
            actor,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn materialize_python_cleaned_table_opts(
        &mut self,
        target_schema: &str,
        target_name: &str,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        provenance_note: &str,
        actor: &str,
        focus_after: bool,
    ) -> Result<TableRef> {
        if headers.is_empty() {
            bail!("Python 清洗结果表头为空，未写入任何数据表");
        }
        let mut raw_grid: Vec<Vec<RawCell>> = Vec::with_capacity(rows.len() + 1);
        raw_grid.push(headers.into_iter().map(RawCell::Text).collect());
        raw_grid.extend(rows.into_iter().map(|r| {
            r.into_iter()
                .map(|c| {
                    if c.trim().is_empty() {
                        RawCell::Empty
                    } else {
                        RawCell::Text(c)
                    }
                })
                .collect()
        }));

        let clean_name = sanitize_table_name(target_name);
        let raw_sheet = ParsedRawSheet {
            source_path: None,
            source_file_name: "Python 清洗沙箱".to_string(),
            source_format: "Python".to_string(),
            sheet_name: None,
            encoding_note: "UTF-8 · RustPython".to_string(),
            suggested_table_name: clean_name.clone(),
            rows: raw_grid,
        };
        let staged = self.duck.stage_parsed_sheet(
            &raw_sheet,
            0,
            None,
            None,
            Some(&clean_name),
            Some(target_schema),
            true,
        )?;
        let created = self.duck.materialize_staged_table(
            &staged.temp_table_name,
            target_schema,
            &clean_name,
            ImportConflictPolicy::AutoRename,
        )?;
        self.duck.drop_temp_table(&staged.temp_table_name);
        let db_key = self.duck.db_key();
        let _ = self
            .meta
            .set_provenance(&db_key, &created.schema, &created.name, provenance_note);
        self.invalidate_catalog_cache();
        self.log_telemetry(
            AgentTelemetryKind::WorkspaceLifecycle,
            actor,
            &format!("Python 沙箱清洗生成表「{}」", created.name),
            Some(provenance_note),
            None,
            Some(staged.row_count),
            None,
        );
        if focus_after {
            self.dispatch(
                WorkbenchAction::FocusTable {
                    table: created.clone(),
                },
                actor,
            )?;
        }
        Ok(created)
    }

    /// 绝密零知识仿真沙箱：在隐藏 `__aurry_synth` 分区原地物化零真值合成仿真表（绝不污染用户目录）
    pub fn materialize_hidden_synth_table(
        &mut self,
        schema: &str,
        exact_name: &str,
        columns: &[(String, String)],
        rows: &[Vec<Option<String>>],
    ) -> Result<TableRef> {
        self.duck
            .replace_hidden_synth_table(schema, exact_name, columns, rows)
    }

    /// Python Workbench 高速流式写表第 1 步：在 DuckDB 中建表并返回标准列类型
    pub fn begin_python_streaming_table(
        &mut self,
        target_schema: &str,
        target_name: &str,
        columns: &[(String, String)],
    ) -> Result<(TableRef, Vec<String>)> {
        self.duck
            .begin_streaming_table(target_schema, target_name, columns)
    }

    /// Python Workbench 高速流式写表第 2 步：通过 DuckDB Appender 原生列式批量灌入
    pub fn append_python_streaming_rows(
        &mut self,
        table: &TableRef,
        col_types: &[String],
        rows: &[Vec<Option<String>>],
    ) -> Result<u64> {
        self.duck.append_streaming_rows(table, col_types, rows)
    }

    /// Python Workbench 高速流式写表第 3 步：落盘、记录血缘、刷新目录并按需打开预览
    pub fn finish_python_streaming_table(
        &mut self,
        table: &TableRef,
        total_rows: u64,
        provenance_note: &str,
        actor: &str,
        focus_after: bool,
    ) -> Result<()> {
        self.duck.finish_streaming_table_checkpoint();
        let db_key = self.duck.db_key();
        let _ = self
            .meta
            .set_provenance(&db_key, &table.schema, &table.name, provenance_note);
        self.invalidate_catalog_cache();
        self.log_telemetry(
            AgentTelemetryKind::WorkspaceLifecycle,
            actor,
            &format!("Python 流式写表生成「{}」({} 行)", table.name, total_rows),
            Some(provenance_note),
            None,
            Some(total_rows),
            None,
        );
        if focus_after {
            self.dispatch(
                WorkbenchAction::FocusTable {
                    table: table.clone(),
                },
                actor,
            )?;
        }
        Ok(())
    }

    /// 涉密治理中心「库表密级雷达」：全库扫描字段密级、识别原因与柔化样本
    pub fn scan_asset_classification(&self) -> Result<Vec<AssetClassificationItem>> {
        let db_key = self.duck.db_key();
        let sens_map = self.meta.list_all_column_sensitivities(&db_key);
        self.duck.scan_asset_classification(|sc, tbl, col| {
            sens_map
                .get(&(sc.to_string(), tbl.to_string(), col.to_string()))
                .copied()
        })
    }

    /// 从当前库自动抽取 1 条含真实涉密字段的业务句，供「脱敏实测沙盘」一键试跑（纯本机内存，不出网）
    pub fn sample_secret_row_sentence(&self) -> Option<String> {
        let (_, cards, _) = self.load_or_refresh_catalog().ok()?;
        let target = cards
            .iter()
            .find(|c| c.has_secret_columns && c.row_count > 0)
            .or_else(|| cards.iter().find(|c| c.row_count > 0))?;
        let page = self.preview_table_for_export(&target.table_ref, 3).ok()?;
        let row = page.rows.first()?;
        let mut parts = Vec::new();
        for (ci, col) in page.columns.iter().enumerate().take(6) {
            if let Some(Some(val)) = row.get(ci) {
                let t = val.trim();
                if !t.is_empty() {
                    parts.push(format!("{}「{}」", col.name, t));
                }
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(format!(
                "核查表 {} 真实记录：{}。",
                target.table_ref.name,
                parts.join("，")
            ))
        }
    }

    /// 供批量导出预演台读取指定表的实时预览窗口（含精确列密级，不干扰主数据表状态）
    pub fn preview_table_for_export(&self, table: &TableRef, limit: u64) -> Result<SheetPage> {
        let db_key = self.duck.db_key();
        let sql = format!("SELECT * FROM {}", table.qualified_sql());
        self.duck.query_sheet_page(
            &sql,
            Some(table.name.clone()),
            0,
            limit.clamp(1, 1_000),
            Vec::new(),
            Vec::new(),
            |col| {
                self.meta
                    .get_column_sensitivity(&db_key, &table.schema, &table.name, col)
            },
        )
    }

    /// 供 Agent 后台执行只读查询（带行数上限与列敏感标记，不强行跳页，可按需投影到 UI）
    pub fn query_readonly_for_agent(&self, sql: &str, limit: u64) -> Result<SheetPage> {
        self.execute_readonly_sql_for_bridge(sql, limit.clamp(1, 500))
    }

    /// 供 Python Workbench 原生能力桥执行本地只读 SQL（支持最高 100,000 行本地数据面计算，走独立 Agent 读通道 + LIMIT N+1 探测免 COUNT(*)）
    pub fn execute_readonly_sql_for_bridge(&self, sql: &str, max_rows: u64) -> Result<SheetPage> {
        let col_highest_sens = self.all_column_highest_sensitivities();
        let pool = self.duck.read_pool().load_full();
        pool.query_readonly_on_agent(sql, max_rows.clamp(1, 100_000), &col_highest_sens)
    }

    /// 按表名或 `schema.table` 坐标解析当前库表引用
    pub fn resolve_table_ref(&self, table_name: &str) -> Result<TableRef> {
        let trimmed = table_name.trim().trim_matches('"');
        if trimmed.is_empty() {
            bail!("表名不能为空");
        }
        let (_, cards, _) = self.load_or_refresh_catalog()?;
        if let Some(card) = cards.iter().find(|c| {
            let plain = format!("{}.{}", c.table_ref.schema, c.table_ref.name);
            c.table_ref.name == trimmed
                || plain == trimmed
                || c.table_ref.qualified_sql() == table_name.trim()
        }) {
            return Ok(card.table_ref.clone());
        }
        bail!("未在当前工作区找到数据表「{}」", trimmed)
    }

    /// 获取指定表的完整列结构（包含类型与最新敏感度，不截断前 6 列）
    pub fn list_table_columns_full(
        &self,
        table_name: &str,
    ) -> Result<(TableRef, Vec<aurry_proto::SheetColumn>)> {
        let tbl = self.resolve_table_ref(table_name)?;
        let db_key = self.duck.db_key();
        let cols = self.duck.describe_columns(&tbl, |col| {
            self.meta
                .get_column_sensitivity(&db_key, &tbl.schema, &tbl.name, col)
        })?;
        Ok((tbl, cols))
    }

    /// 对任意表或 SELECT SQL 中的指定列执行全量统计与分布画像（无需切换 UI 页面）
    pub fn profile_table_column(
        &self,
        table_or_sql: &str,
        column_name: &str,
        granularity: TemporalGranularity,
    ) -> Result<ColumnProfile> {
        let trimmed = table_or_sql.trim();
        let lower = trimmed.to_ascii_lowercase();
        let (sql, cols) = if lower.starts_with("select ") || lower.starts_with("with ") {
            let preview = self.execute_readonly_sql_for_bridge(trimmed, 10)?;
            (trimmed.to_string(), preview.columns)
        } else {
            let (tbl, cols) = self.list_table_columns_full(trimmed)?;
            (format!("SELECT * FROM {}", tbl.qualified_sql()), cols)
        };
        let Some(col) = cols.iter().find(|c| c.name == column_name) else {
            bail!("表或查询中不存在字段「{}」", column_name);
        };
        self.duck.profile_column(&sql, col, granularity)
    }

    /// 百万行级纯 DuckDB `CREATE TABLE ... AS SELECT` 零拷贝物化（自动防覆盖、建区、记血缘与遥测）
    pub fn materialize_sql_as_table(
        &mut self,
        target_schema: &str,
        target_name: &str,
        select_sql: &str,
        provenance_note: &str,
        actor: &str,
        focus_after: bool,
    ) -> Result<(TableRef, u64)> {
        let (created, row_count) = self.duck.materialize_select_as_table(
            target_schema,
            target_name,
            select_sql,
            ImportConflictPolicy::AutoRename,
        )?;
        let db_key = self.duck.db_key();
        let _ = self
            .meta
            .set_provenance(&db_key, &created.schema, &created.name, provenance_note);
        self.invalidate_catalog_cache();
        self.log_telemetry(
            AgentTelemetryKind::WorkspaceLifecycle,
            actor,
            &format!("SQL 物化派生表「{}」", created.name),
            Some(select_sql),
            None,
            Some(row_count),
            None,
        );
        if focus_after {
            let _ = self.dispatch(
                WorkbenchAction::FocusTable {
                    table: created.clone(),
                },
                actor,
            );
        }
        Ok((created, row_count))
    }

    fn clear_import_session_state(&mut self) {
        if let Some(session) = self.import_session.take() {
            for t in &session.tables {
                self.duck.drop_temp_table(&t.temp_table_name);
            }
        }
        self.import_raw_sheets.clear();
        self.import_streamed_excel.clear();
        for tmp in self.import_temp_files.drain(..) {
            let _ = std::fs::remove_file(tmp);
        }
        self.import_inspect_page = None;
    }

    fn restore_persisted_attached_databases(&mut self) {
        let db_key = self.duck.db_key();
        if let Ok(saved) = self.meta.list_attached_databases(&db_key) {
            for (alias, path, read_only) in saved {
                if path.exists() {
                    let _ = self.duck.attach_external(&path, Some(&alias), read_only);
                }
            }
        }
    }

    /// 持久化保存单条沉浸式 Agent 对话会话（跨关闭/重启完整保留）
    pub fn save_agent_conversation(&self, record: &PersistedAgentSessionRecord) -> Result<()> {
        self.meta.save_agent_conversation(record)
    }

    /// 加载持久化沉浸式 Agent 对话列表（当前库优先，其余库历史同样完整保留可随时切回）
    pub fn list_agent_conversations(
        &self,
        limit: usize,
    ) -> Result<Vec<PersistedAgentSessionRecord>> {
        let key = self.duck.db_key();
        let prefer = if key == "__memory__" {
            None
        } else {
            Some(key.as_str())
        };
        self.meta.list_agent_conversations(prefer, limit)
    }

    pub fn delete_agent_conversation(&self, session_id: &str) -> Result<()> {
        self.meta.delete_agent_conversation(session_id)
    }

    pub fn record_code_run(
        &self,
        mode: &str,
        code: &str,
        summary: &str,
        elapsed_ms: u64,
        ok: bool,
    ) -> Result<i64> {
        let key = self.duck.db_key();
        self.meta
            .record_code_run(&key, mode, code, summary, elapsed_ms, ok)
    }

    pub fn list_code_run_history(&self, limit: usize) -> Result<Vec<aurry_proto::CodeRunHistoryItem>> {
        let key = self.duck.db_key();
        self.meta.list_code_run_history(&key, limit)
    }

    pub fn toggle_pin_code_run(&self, id: i64) -> Result<bool> {
        self.meta.toggle_pin_code_run(id)
    }

    pub fn delete_code_run(&self, id: i64) -> Result<()> {
        self.meta.delete_code_run(id)
    }

    fn refresh_import_inspect_page(&mut self) -> Result<()> {
        let Some(ref session) = self.import_session else {
            self.import_inspect_page = None;
            return Ok(());
        };
        let Some(ref target_id) = session.inspected_table_id else {
            self.import_inspect_page = None;
            return Ok(());
        };
        let Some(staged) = session.tables.iter().find(|t| &t.id == target_id) else {
            self.import_inspect_page = None;
            return Ok(());
        };
        let sql = format!("SELECT * FROM temp.{}", quote_ident(&staged.temp_table_name));
        let page = self.duck.query_sheet_page(
            &sql,
            None,
            0,
            DEFAULT_SHEET_WINDOW,
            Vec::new(),
            Vec::new(),
            |_| None,
        )?;
        self.import_inspect_page = Some(page);
        Ok(())
    }

    /// 百万行虚拟列表专用极速分块取数（零 snapshot 重建、零 SQLite 开销，走独立 UI 读通道）
    pub fn fetch_sheet_block(
        &self,
        sql: &str,
        col_len: usize,
        offset: u64,
        limit: u64,
    ) -> Result<Vec<Vec<Option<String>>>> {
        let matched = self.sheet_page.as_ref().filter(|p| p.sql == sql);
        let direct_tbl = matched.and_then(|p| p.direct_table_sql.as_deref());
        let total_rows = matched.map(|p| p.total_rows).unwrap_or(0);
        self.duck
            .read_pool()
            .load()
            .fetch_sheet_window_fast(sql, direct_tbl, col_len, offset, limit, total_rows)
    }

    /// 判断关闭窗口时是否需要呈现全屏内存暗场退场确认
    pub fn needs_memory_close_prompt(&self) -> bool {
        self.duck.kind().is_in_memory() && self.duck.has_visible_tables()
    }

    /// 彻底安全收尾退出：若在内存库则抹除会话续接点并物理清空；若在用户库则强制 CHECKPOINT
    pub fn shutdown(&mut self) -> Result<()> {
        let was_user_file = matches!(self.duck.kind(), WorkspaceKind::UserFile(_));
        match self.duck.kind().clone() {
            WorkspaceKind::InMemory => {
                let _ = self.meta.clear_memory_ephemeral_marks();
                self.meta.record_session_target(None, None)?;
            }
            WorkspaceKind::UserFile(p) => {
                self.meta
                    .record_session_target(Some(&p), self.focused_table.as_ref())?;
            }
        }
        self.duck.graceful_shutdown();
        // 立即释放用户 `.duckdb` 文件句柄，避免 Windows 强制文件锁阻断紧随其后的重开/备份
        if was_user_file
            && let Ok(empty_mem) = DuckStore::open_in_memory()
        {
            self.duck = empty_mem;
        }
        Ok(())
    }

    fn auto_focus_initial_table(&mut self, preferred: Option<TableRef>) {
        if let Some(pref) = preferred
            && self
                .dispatch(WorkbenchAction::FocusTable { table: pref }, "系统")
                .is_ok()
        {
            return;
        }
        if let Some(only_tbl) = self.duck.single_visible_table_if_only_one() {
            let _ = self.dispatch(
                WorkbenchAction::FocusTable { table: only_tbl },
                "系统",
            );
        }
    }
}

fn describe_human_action(action: &WorkbenchAction) -> Option<String> {
    match action {
        WorkbenchAction::FocusTable { table } => {
            Some(format!("打开表 {}.{}", table.schema, table.name))
        }
        WorkbenchAction::ExecuteSheetSql { sql, summary_tag } => {
            let brief: String = summary_tag
                .clone()
                .unwrap_or_else(|| sql.replace('\n', " ").chars().take(48).collect());
            Some(format!("执行 SQL「{}」", brief))
        }
        WorkbenchAction::SortByColumn { column, descending } => Some(format!(
            "按列「{}」{}排序",
            column,
            if *descending { "降序" } else { "升序" }
        )),
        WorkbenchAction::ToggleColumnSort { column, multi } => Some(format!(
            "切换列「{}」{}排序",
            column,
            if *multi { "多重" } else { "" }
        )),
        WorkbenchAction::SetColumnFilter { column, expression } => match expression {
            Some(e) if !e.trim().is_empty() => {
                Some(format!("筛选列「{}」条件 [{}]", column, e.trim()))
            }
            _ => Some(format!("清除列「{}」筛选", column)),
        },
        WorkbenchAction::SetGlobalTableFilter { query } => match query {
            Some(q) if !q.trim().is_empty() => Some(format!("全表放大镜过滤 [{}]", q.trim())),
            _ => Some("清除全表放大镜过滤".to_string()),
        },
        WorkbenchAction::AdoptGlobalTableFilterResult { query, .. } => {
            Some(format!("全表流式筛选 [{}]", query.trim()))
        }
        WorkbenchAction::ClearColumnFilters => Some("清空全部筛选".to_string()),
        WorkbenchAction::PromoteShadowTable {
            table,
            target_schema,
            ..
        } => Some(format!(
            "将影子草稿表「{}」转正至 {}",
            table.name, target_schema
        )),
        WorkbenchAction::DiscardShadowSchema => Some("清空影子草稿分区".to_string()),
        WorkbenchAction::RenameTable { table, new_name } => {
            Some(format!("重命名表「{}」为「{}」", table.name, new_name))
        }
        WorkbenchAction::SoftDeleteTable { table } => Some(format!("软删除表「{}」", table.name)),
        WorkbenchAction::CommitImportSession => Some("确认并入库暂存导入文件".to_string()),
        WorkbenchAction::ExportQueryResult { target_path, .. } => {
            let fname = target_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("文件");
            Some(format!("导出当前视图至 {}", fname))
        }
        WorkbenchAction::ExportTablesToDirectory { target_dir, tables, .. } => {
            let dname = target_dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("目录");
            Some(format!("批量导出 {} 张表至 {}", tables.len(), dname))
        }
        WorkbenchAction::AttachExternalDatabase {
            path,
            alias,
            read_only,
        } => {
            let label = alias.clone().unwrap_or_else(|| {
                path.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("外部库")
                    .to_string()
            });
            Some(format!(
                "挂载{}协同库「{}」",
                if *read_only { "只读" } else { "读写" },
                label
            ))
        }
        WorkbenchAction::ToggleAttachedDatabaseMode { alias } => {
            Some(format!("切换协同库「{}」读写模式", alias))
        }
        WorkbenchAction::DetachExternalDatabase { alias } => {
            Some(format!("卸载外部协同库「{}」", alias))
        }
        WorkbenchAction::SetColumnSensitivity {
            table,
            column,
            level,
        } => Some(format!(
            "标定 {}.{} 列「{}」密级为 {:?}",
            table.schema, table.name, column, level
        )),
        _ => None,
    }
}

fn sql_may_mutate_catalog(sql: &str) -> bool {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.contains(';') {
        return true;
    }
    let first_word = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    !matches!(
        first_word.as_str(),
        "select" | "with" | "describe" | "show" | "explain" | "summarize" | "values" | "from"
    )
}

/// 将任意极端超长中文/符号表名安全裁切为跨平台文件系统安全词干（严格按 UTF-8 字符边界截断）
fn safe_export_filename_stem(raw: &str, max_bytes: usize) -> String {
    let sanitized: String = sanitize_table_name(raw)
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            c if (c as u32) < 0x20 => '_',
            other => other,
        })
        .collect();
    let trimmed = sanitized.trim().trim_matches('.');
    let base = if trimmed.is_empty() {
        "未命名表"
    } else {
        trimmed
    };
    if base.len() <= max_bytes {
        return base.to_string();
    }
    let mut out = String::new();
    for ch in base.chars() {
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "导出表".to_string()
    } else {
        out
    }
}

fn unique_export_filename_stem(
    raw_stem: &str,
    schema: &str,
    used_lower: &mut HashSet<String>,
) -> String {
    if used_lower.insert(raw_stem.to_lowercase()) {
        return raw_stem.to_string();
    }
    if schema != "main" {
        let with_schema = safe_export_filename_stem(&format!("{}_{}", schema, raw_stem), 124);
        if used_lower.insert(with_schema.to_lowercase()) {
            return with_schema;
        }
    }
    for n in 2..=99_999 {
        let suffix = format!("_{}", n);
        let prefix = safe_export_filename_stem(raw_stem, 124usize.saturating_sub(suffix.len()));
        let cand = format!("{}{}", prefix, suffix);
        if used_lower.insert(cand.to_lowercase()) {
            return cand;
        }
    }
    let fallback = format!("export_{}", used_lower.len() + 1);
    used_lower.insert(fallback.to_lowercase());
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurry_proto::{ColumnProfileKind, FolioViewMode};
    use tempfile::tempdir;

    #[test]
    fn lifecycle_memory_vs_user_db_and_recent_tables() -> Result<()> {
        let dir = tempdir()?;
        let meta_path = dir.path().join("meta.sqlite");
        let user_db_path = dir.path().join("2026审计.duckdb");

        let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
        assert!(kernel.snapshot()?.workspace_kind.is_in_memory());
        assert!(!kernel.needs_memory_close_prompt());

        kernel.dispatch(
            WorkbenchAction::CreateSchema {
                name: "原始底册".into(),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::ExecuteSheetSql {
                sql: "CREATE TABLE 原始底册.补贴明细 (街道 VARCHAR, 姓名 VARCHAR, 身份证号 VARCHAR, 实发金额 DOUBLE);
                      INSERT INTO 原始底册.补贴明细 VALUES
                        ('西湖区', '王建国', '33010619850612341X', 8500),
                        ('上城区', '李梅', '330102199011082128', 12000);"
                    .into(),
                summary_tag: Some("创建测试补贴表".into()),
            },
            "Agent",
        )?;
        kernel.set_table_provenance("原始底册", "补贴明细", "3月台账.xls")?;
        assert!(kernel.needs_memory_close_prompt());

        let snap = kernel.snapshot()?;
        assert_eq!(snap.folio_cards.len(), 1);
        let card = &snap.folio_cards[0];
        assert!(card.has_secret_columns);
        assert_eq!(card.preview_headers.len(), 4);
        assert_eq!(card.preview_rows[0][1], "王··");

        // 打开表后应记录进 recent_tables
        let tbl_ref = card.table_ref.clone();
        kernel.dispatch(
            WorkbenchAction::FocusTable {
                table: tbl_ref.clone(),
            },
            "用户",
        )?;
        assert_eq!(kernel.snapshot()?.recent_tables.len(), 1);
        assert_eq!(kernel.snapshot()?.recent_tables[0].name, "补贴明细");

        // 三态视图持久化
        kernel.dispatch(
            WorkbenchAction::SetFolioViewMode(FolioViewMode::SampleStrip),
            "用户",
        )?;
        assert_eq!(
            kernel.snapshot()?.settings.folio_view_mode,
            FolioViewMode::SampleStrip
        );

        // 另存为正式用户库并验证 recent_tables 自动迁移
        kernel.dispatch(
            WorkbenchAction::SaveMemoryToUserDatabase {
                path: user_db_path.clone(),
            },
            "用户",
        )?;
        assert!(!kernel.needs_memory_close_prompt());
        assert_eq!(kernel.snapshot()?.recent_tables.len(), 1);
        kernel.shutdown()?;

        // 验证 P0 启动行为：普通重启默认直达干净的开始屏幕（内存态 Folio，不自动打开上次关闭的库），同时保留最近库记录
        let resumed = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
        let resumed_snap = resumed.snapshot()?;
        assert!(
            resumed_snap.workspace_kind.is_in_memory(),
            "普通启动应始终从干净开始屏幕开始，不得自动打开上次关闭的数据库"
        );
        assert_eq!(resumed_snap.stage, SpatialStage::Folio);
        assert!(resumed_snap.focused_table.is_none());
        assert!(resumed_snap.folio_cards.is_empty());
        assert!(
            resumed_snap
                .recent_user_dbs
                .iter()
                .any(|p| p.path == user_db_path),
            "最近打开过的用户库必须保留在开始屏幕快捷入口中"
        );

        // 验证 Agent 内部遥测黑匣子日志已正常记录
        let telemetry = resumed.query_agent_telemetry(false, None, 20)?;
        assert!(!telemetry.is_empty());

        // 验证系统文件关联双击（传入 launch_file）仍可直接打开对应用户库
        let launched =
            WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), Some(user_db_path.clone()))?;
        let launched_snap = launched.snapshot()?;
        assert!(!launched_snap.workspace_kind.is_in_memory());
        assert_eq!(launched_snap.folio_cards.len(), 1);
        assert_eq!(launched_snap.folio_cards[0].table_ref.name, "补贴明细");

        Ok(())
    }

    #[test]
    fn column_funnel_filters_and_distribution_profile() -> Result<()> {
        let mut kernel = WorkbenchKernel::bootstrap_with_meta(None, None)?;
        kernel.dispatch(WorkbenchAction::SeedSampleAuditWorkspace, "用户")?;
        let snap = kernel.snapshot()?;
        let main_tbl = snap
            .folio_cards
            .iter()
            .find(|c| c.table_ref.name == "民生补贴发放明细")
            .unwrap()
            .table_ref
            .clone();

        kernel.dispatch(
            WorkbenchAction::FocusTable {
                table: main_tbl.clone(),
            },
            "用户",
        )?;

        // 1. 数值列漏斗筛选 `>15000`
        kernel.dispatch(
            WorkbenchAction::SetColumnFilter {
                column: "实发金额".into(),
                expression: Some(">15000".into()),
            },
            "用户",
        )?;
        let after_num = kernel.snapshot()?.sheet_page.unwrap();
        assert!(after_num.total_rows > 0 && after_num.total_rows < 12800);
        assert_eq!(after_num.active_filters.len(), 1);

        // 2. 叠加文本列包含筛选 `西湖`
        kernel.dispatch(
            WorkbenchAction::SetColumnFilter {
                column: "所属街道".into(),
                expression: Some("西湖".into()),
            },
            "用户",
        )?;
        let after_both = kernel.snapshot()?.sheet_page.unwrap();
        assert!(after_both.total_rows > 0 && after_both.total_rows < after_num.total_rows);
        assert_eq!(after_both.active_filters.len(), 2);

        // 3. 在筛选结果上叠加中文拼音排序，再用 Shift 多重排序叠加「实发金额」
        kernel.dispatch(
            WorkbenchAction::ToggleColumnSort {
                column: "姓名".into(),
                multi: false,
            },
            "用户",
        )?;
        let sorted = kernel.snapshot()?.sheet_page.unwrap();
        assert_eq!(sorted.active_filters.len(), 2);
        assert_eq!(sorted.sort_states.len(), 1);
        assert!(sorted.sort_states[0].pinyin_collation);

        kernel.dispatch(
            WorkbenchAction::ToggleColumnSort {
                column: "实发金额".into(),
                multi: true,
            },
            "用户",
        )?;
        let multi_sorted = kernel.snapshot()?.sheet_page.unwrap();
        assert_eq!(multi_sorted.sort_states.len(), 2);
        assert_eq!(multi_sorted.sort_states[0].column, "姓名");
        assert_eq!(multi_sorted.sort_states[1].column, "实发金额");
        assert!(multi_sorted.sort_states[1].descending);

        // 普通点击单列立即替换掉多重排序
        kernel.dispatch(
            WorkbenchAction::ToggleColumnSort {
                column: "发放日期".into(),
                multi: false,
            },
            "用户",
        )?;
        let single_again = kernel.snapshot()?.sheet_page.unwrap();
        assert_eq!(single_again.sort_states.len(), 1);
        assert_eq!(single_again.sort_states[0].column, "发放日期");

        // 4. 清空筛选后测试全表放大镜跨列原地过滤（无需指定列，仅保留命中行，且可与列筛选叠加、可一键还原）
        kernel.dispatch(WorkbenchAction::ClearColumnFilters, "用户")?;
        let full_rows = kernel.snapshot()?.sheet_page.unwrap().total_rows;
        kernel.dispatch(
            WorkbenchAction::SetGlobalTableFilter {
                query: Some("西湖".into()),
            },
            "用户",
        )?;
        let global_filtered = kernel.snapshot()?.sheet_page.unwrap();
        assert_eq!(global_filtered.global_search_query.as_deref(), Some("西湖"));
        assert!(
            global_filtered.total_rows > 0 && global_filtered.total_rows < full_rows,
            "全表过滤应仅保留命中行"
        );
        kernel.dispatch(
            WorkbenchAction::SetGlobalTableFilter { query: None },
            "用户",
        )?;
        let restored = kernel.snapshot()?.sheet_page.unwrap();
        assert_eq!(restored.global_search_query, None);
        assert_eq!(restored.total_rows, full_rows);

        // 5. 测试三种列类型分布画像（含日期按年/按月/自动粒度切换与周内节律）
        let num_prof = kernel.profile_column("实发金额", TemporalGranularity::Auto)?;
        assert_eq!(num_prof.kind, ColumnProfileKind::Numeric);
        assert_eq!(num_prof.total_rows, 12800);
        assert_eq!(num_prof.buckets.len(), 12);
        assert!(num_prof.numeric.is_some());

        let cat_prof = kernel.profile_column("所属街道", TemporalGranularity::Auto)?;
        assert_eq!(cat_prof.kind, ColumnProfileKind::Categorical);
        assert_eq!(cat_prof.distinct_count, 6);
        assert_eq!(cat_prof.buckets.len(), 6);

        let date_auto = kernel.profile_column("发放日期", TemporalGranularity::Auto)?;
        assert_eq!(date_auto.kind, ColumnProfileKind::Temporal);
        let tm_auto = date_auto.temporal.as_ref().unwrap();
        assert_eq!(tm_auto.weekday_counts.iter().sum::<u64>(), 12800);
        assert!(!date_auto.buckets.is_empty());

        let date_by_year = kernel.profile_column("发放日期", TemporalGranularity::Year)?;
        assert_eq!(
            date_by_year.temporal.as_ref().unwrap().active_granularity,
            TemporalGranularity::Year
        );
        assert!(!date_by_year.buckets.is_empty());
        assert!(date_by_year.buckets[0].filter_expr.is_some());

        let date_by_month = kernel.profile_column("发放日期", TemporalGranularity::Month)?;
        assert_eq!(
            date_by_month.temporal.as_ref().unwrap().active_granularity,
            TemporalGranularity::Month
        );
        assert!(!date_by_month.buckets.is_empty());

        Ok(())
    }

    #[test]
    fn m3_offline_import_export_merge_and_vault_roundtrip() -> Result<()> {
        use aurry_proto::{ExportFormat, ExportOptions, ImportConflictPolicy};
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aurry_m3_test_{}", stamp));
        std::fs::create_dir_all(&dir)?;

        let mut kernel = WorkbenchKernel::bootstrap_with_meta(None, None)?;

        // 1. 测试常用解密密码本（脱敏存储与删除）
        kernel.dispatch(
            WorkbenchAction::AddVaultPassword {
                label: "财务季度报表".into(),
                password: "Gz2026!Secret".into(),
            },
            "用户",
        )?;
        let vault_items = kernel.snapshot()?.vault_passwords;
        assert_eq!(vault_items.len(), 1);
        assert_eq!(vault_items[0].label, "财务季度报表");
        assert!(!vault_items[0].masked_preview.contains("2026"));

        // 2. 构造带 2 行非表头说明行 + 18 位身份证 + 前导零编码的 CSV 并导入预演
        let csv_path = dir.join("一季度台账.csv");
        std::fs::write(
            &csv_path,
            "2026年一季度台账汇总表\n说明：单位（元）\n姓名,身份证号,编号,实发金额,发放日期\n张三,33010619880101123X,000881,12345.67,2026-01-15\n李四,330106199002024567,000882,9800.00,2026-02-20\n",
        )?;

        kernel.dispatch(
            WorkbenchAction::StageImportFiles {
                paths: vec![csv_path],
            },
            "用户",
        )?;
        let staged_snap = kernel.snapshot()?;
        assert_eq!(staged_snap.stage, SpatialStage::ImportStaging);
        let session = staged_snap.import_session.as_ref().unwrap();
        assert_eq!(session.tables.len(), 1);
        assert!(session.inspected_table_id.is_some(), "单表导入应直接展开二级全屏预演");
        assert_eq!(session.tables[0].header_row_idx, 2);
        assert_eq!(session.tables[0].row_count, 2);

        // 放弃导入必须零残留
        kernel.dispatch(WorkbenchAction::DiscardImportSession, "用户")?;
        assert!(kernel.snapshot()?.folio_cards.is_empty());

        // 3. 剪贴板粘贴建表（故意包含 6 字中文 = 18 字节 UTF-8 回归用例，确保导入/导出绝不触发 char boundary panic）
        kernel.dispatch(
            WorkbenchAction::StageClipboardText {
                text: "姓名\t身份证号\t补贴类型\t实发金额\n王五\t330106199505056789\t低保特困救助\t6600.50\n赵六\t33010619960606789X\t养老高龄起补\t7200.00\n"
                    .into(),
                suggested_name: Some("剪贴板测试表".into()),
            },
            "用户",
        )?;
        kernel.dispatch(WorkbenchAction::CommitImportSession, "用户")?;
        let after_commit = kernel.snapshot()?;
        assert_eq!(after_commit.stage, SpatialStage::Sheet);
        assert_eq!(after_commit.folio_cards.len(), 1);
        let sheet_sql = after_commit.sheet_page.as_ref().unwrap().sql.clone();

        // 4. 全格式防损导出：Excel (.xlsx) + CSV (UTF-8 BOM + 脱敏) + Parquet + JSON
        let xlsx_path = dir.join("导出测试.xlsx");
        kernel.dispatch(
            WorkbenchAction::ExportQueryResult {
                sql: sheet_sql.clone(),
                target_path: xlsx_path.clone(),
                options: ExportOptions {
                    format: ExportFormat::Xlsx,
                    csv_utf8_bom: true,
                    mask_secret_columns: false,
                    sheet_name: Some("明细".into()),
                    ..Default::default()
                },
            },
            "用户",
        )?;
        assert!(xlsx_path.exists());

        let csv_masked_path = dir.join("脱敏导出.csv");
        kernel.dispatch(
            WorkbenchAction::ExportQueryResult {
                sql: sheet_sql.clone(),
                target_path: csv_masked_path.clone(),
                options: ExportOptions {
                    format: ExportFormat::Csv,
                    csv_utf8_bom: true,
                    mask_secret_columns: true,
                    ..Default::default()
                },
            },
            "用户",
        )?;
        let csv_raw = std::fs::read(&csv_masked_path)?;
        assert!(csv_raw.starts_with(&[0xEF, 0xBB, 0xBF]), "CSV 应包含 UTF-8 BOM");
        let csv_str = String::from_utf8_lossy(&csv_raw[3..]);
        assert!(csv_str.contains("王·") && !csv_str.contains("王五"), "涉密姓名列应已自动柔化脱敏");
        assert!(!csv_str.contains("330106199505056789"), "涉密身份证原值不应泄漏");

        let parquet_path = dir.join("归档.parquet");
        kernel.dispatch(
            WorkbenchAction::ExportQueryResult {
                sql: sheet_sql.clone(),
                target_path: parquet_path.clone(),
                options: ExportOptions {
                    format: ExportFormat::Parquet,
                    ..Default::default()
                },
            },
            "用户",
        )?;
        assert!(parquet_path.exists());

        let json_path = dir.join("数据.json");
        kernel.dispatch(
            WorkbenchAction::ExportQueryResult {
                sql: sheet_sql,
                target_path: json_path.clone(),
                options: ExportOptions {
                    format: ExportFormat::Json,
                    ..Default::default()
                },
            },
            "用户",
        )?;
        assert!(json_path.exists());

        // 5. 批量导出多 Sheet 工作簿 -> 再纯 Rust calamine 反向导入 -> 勾选纵向合并为一张表
        kernel.dispatch(WorkbenchAction::SeedSampleAuditWorkspace, "用户")?;
        let sample_tables: Vec<TableRef> = kernel
            .snapshot()?
            .folio_cards
            .iter()
            .filter(|c| !c.table_ref.is_view && c.row_count < 100)
            .map(|c| c.table_ref.clone())
            .collect();
        assert_eq!(sample_tables.len(), 2);

        let multi_xlsx = dir.join("多表工作簿.xlsx");
        kernel.dispatch(
            WorkbenchAction::ExportTablesToWorkbook {
                tables: sample_tables,
                target_path: multi_xlsx.clone(),
                mask_secret_columns: false,
            },
            "用户",
        )?;
        assert!(multi_xlsx.exists());

        // 切回全新内存库并重新导入该多 Sheet Excel
        kernel.dispatch(WorkbenchAction::OpenMemoryWorkspace, "用户")?;
        kernel.dispatch(
            WorkbenchAction::StageImportFiles {
                paths: vec![multi_xlsx, xlsx_path],
            },
            "用户",
        )?;
        let multi_snap = kernel.snapshot()?;
        let multi_sess = multi_snap.import_session.as_ref().unwrap();
        assert_eq!(multi_sess.tables.len(), 3, "2 Sheet + 1 Sheet 应识别为 3 张待导表");
        assert!(multi_sess.inspected_table_id.is_some(), "主从一体化工作台应默认立即预览首张表");

        // 测试合并模式 + 来源表追溯列
        kernel.dispatch(
            WorkbenchAction::SetImportOptions {
                conflict_policy: Some(ImportConflictPolicy::Replace),
                merge_into_single: Some(true),
                merged_table_name: Some("全量合并台账".into()),
                add_source_column: Some(true),
            },
            "用户",
        )?;
        kernel.dispatch(WorkbenchAction::CommitImportSession, "用户")?;
        let merged_snap = kernel.snapshot()?;
        assert_eq!(merged_snap.folio_cards.len(), 1);
        assert_eq!(merged_snap.folio_cards[0].table_ref.name, "全量合并台账");
        assert!(
            merged_snap
                .sheet_page
                .as_ref()
                .unwrap()
                .columns
                .iter()
                .any(|c| c.name == "来源表")
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn m3_selective_directory_export_and_queue_management() -> Result<()> {
        use aurry_proto::{ExportFormat, ExportOptions};
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aurry_m3_sel_{}", stamp));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;

        let mut kernel = WorkbenchKernel::bootstrap_with_meta(None, None)?;
        kernel.dispatch(WorkbenchAction::SeedSampleAuditWorkspace, "用户")?;
        let snap = kernel.snapshot()?;
        // 从 3 张示例表中仅勾选其中 2 张导出，验证选择性目录导出而非全量倾倒
        let mut cards = snap.folio_cards.clone();
        cards.sort_by_key(|c| c.row_count);
        let picked: Vec<TableRef> = cards.into_iter().take(2).map(|c| c.table_ref).collect();
        assert_eq!(picked.len(), 2);

        // 1. 选择性批量导出至目标文件夹（CSV 带 BOM + 涉密脱敏）
        let out_dir = dir.join("selective_csv");
        kernel.dispatch(
            WorkbenchAction::ExportTablesToDirectory {
                tables: picked.clone(),
                target_dir: out_dir.clone(),
                options: ExportOptions {
                    format: ExportFormat::Csv,
                    csv_utf8_bom: true,
                    mask_secret_columns: true,
                    ..Default::default()
                },
            },
            "用户",
        )?;
        let exported_files: Vec<PathBuf> = std::fs::read_dir(&out_dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("csv"))
            .collect();
        assert_eq!(exported_files.len(), 2, "应仅导出用户选中的 2 张表为独立 CSV");

        // 2. 反向批量导入该文件夹 -> 测试全选/清空与单表移出清单
        kernel.dispatch(WorkbenchAction::OpenMemoryWorkspace, "用户")?;
        kernel.dispatch(
            WorkbenchAction::StageImportFiles {
                paths: vec![out_dir.clone()],
            },
            "用户",
        )?;
        let st1 = kernel.snapshot()?;
        let sess1 = st1.import_session.as_ref().unwrap();
        assert_eq!(sess1.tables.len(), 2);
        let first_id = sess1.tables[0].id.clone();

        kernel.dispatch(
            WorkbenchAction::ToggleAllStagedImports { selected: false },
            "用户",
        )?;
        assert!(
            kernel
                .snapshot()?
                .import_session
                .as_ref()
                .unwrap()
                .tables
                .iter()
                .all(|t| !t.selected),
            "清空全选应取消所有勾选"
        );

        kernel.dispatch(
            WorkbenchAction::ToggleAllStagedImports { selected: true },
            "用户",
        )?;
        assert!(
            kernel
                .snapshot()?
                .import_session
                .as_ref()
                .unwrap()
                .tables
                .iter()
                .all(|t| t.selected),
            "全选应勾选清单全部表"
        );

        // 移出第一张表，剩余 1 张且自动切换右侧预览
        kernel.dispatch(WorkbenchAction::RemoveStagedImport { id: first_id }, "用户")?;
        let st2 = kernel.snapshot()?;
        let sess2 = st2.import_session.as_ref().unwrap();
        assert_eq!(sess2.tables.len(), 1);
        assert_eq!(
            sess2.inspected_table_id.as_deref(),
            Some(sess2.tables[0].id.as_str())
        );

        // 移出最后一张表，自动干净退出预演态回到原舞台
        let last_id = sess2.tables[0].id.clone();
        kernel.dispatch(WorkbenchAction::RemoveStagedImport { id: last_id }, "用户")?;
        let st3 = kernel.snapshot()?;
        assert!(st3.import_session.is_none());
        assert_eq!(st3.stage, SpatialStage::Folio);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn m3_new_schema_import_xlsx_split_and_m4_meta_airlock_chain() -> Result<()> {
        use aurry_proto::{ExportFormat, ExportOptions, LlmConfig, LlmProviderPreset};
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aurry_m4_e2e_{}", stamp));
        std::fs::create_dir_all(&dir)?;

        let mut kernel = WorkbenchKernel::bootstrap_with_meta(None, None)?;

        // 1. 导入时动态指定尚不存在的新 Schema，入库自动建区
        let csv_path = dir.join("区县台账.csv");
        std::fs::write(&csv_path, "姓名,金额\n王建国,18500\n李梅,9200\n")?;
        kernel.dispatch(
            WorkbenchAction::StageImportFiles {
                paths: vec![csv_path],
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::SetAllStagedImportSchema {
                target_schema: "2026专项审计".into(),
            },
            "用户",
        )?;
        kernel.dispatch(WorkbenchAction::CommitImportSession, "用户")?;
        let snap1 = kernel.snapshot()?;
        assert!(
            snap1
                .schemas
                .iter()
                .any(|s| s.name == "2026专项审计"),
            "导入指定的新 Schema 应在提交后自动创建"
        );
        assert_eq!(snap1.folio_cards[0].table_ref.schema, "2026专项审计");

        // 2. 批量导出支持 Excel 每表独立文件至目录
        let xlsx_dir = dir.join("per_table_xlsx");
        kernel.dispatch(
            WorkbenchAction::ExportTablesToDirectory {
                tables: snap1.folio_cards.iter().map(|c| c.table_ref.clone()).collect(),
                target_dir: xlsx_dir.clone(),
                options: ExportOptions {
                    format: ExportFormat::Xlsx,
                    csv_utf8_bom: true,
                    mask_secret_columns: true,
                    ..Default::default()
                },
            },
            "用户",
        )?;
        let xlsx_files: Vec<_> = std::fs::read_dir(&xlsx_dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("xlsx"))
            .collect();
        assert_eq!(xlsx_files.len(), 1, "应成功按表独立写出 .xlsx 文件");

        // 3. M4 模型配置（掩码密钥隔离）、自定义涉密词、业务记忆、个人口令与 SHA-256 出境审计链
        let mut cfg = LlmConfig::default();
        cfg.provider = LlmProviderPreset::DeepSeek;
        cfg.model = "deepseek-reasoner".into();
        kernel.dispatch(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: Some("sk-aurry-secret-998877".into()),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::AddCustomSecretTerm {
                term: "星火专项工程".into(),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::AddWorkspaceMemory {
                scope: "current".into(),
                title: "有效补贴".into(),
                content: "实发金额 > 0 且排除测试街道".into(),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::SaveProceduralSkill {
                trigger: "洗月报".into(),
                description: "月报体检".into(),
                prompt_template: "检查空值与异常金额并汇总".into(),
            },
            "用户",
        )?;
        kernel.record_airlock_audit(
            "DeepSeek",
            "deepseek-reasoner",
            SecurityPosture::PublicAirlock,
            "https://api.deepseek.com/v1/chat/completions",
            false,
            None,
            2,
            3,
            "[用户] 核查 ⟨人名_01⟩ 补贴明细",
        )?;
        kernel.record_airlock_audit(
            "DeepSeek",
            "deepseek-reasoner",
            SecurityPosture::OfflineAirgap,
            "https://api.deepseek.com/v1/chat/completions",
            true,
            Some("离线熔断"),
            0,
            0,
            "0 字节出境",
        )?;

        let snap2 = kernel.snapshot()?;
        assert_eq!(
            snap2.llm_api_key_masked.as_deref(),
            Some("sk-a••••8877"),
            "界面仅应展示脱敏掩码 API Key"
        );
        assert!(snap2
            .settings
            .custom_secret_terms
            .contains(&"星火专项工程".to_string()));
        assert_eq!(snap2.workspace_memories.len(), 1);
        assert_eq!(snap2.procedural_skills.len(), 1);
        assert_eq!(snap2.procedural_skills[0].trigger, "/洗月报");
        assert_eq!(snap2.airlock_audit_logs.len(), 2);
        assert!(snap2.airlock_chain_intact, "SHA-256 防篡改哈希链应校验完整");

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn meta_snapshot_cache_skips_reloads_on_sheet_ops_and_invalidates_precisely() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let meta_path = dir.path().join("meta.sqlite");
        let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

        kernel.dispatch(
            WorkbenchAction::ExecuteSheetSql {
                sql: "CREATE TABLE t_cache AS SELECT i AS id, '西湖_' || CAST(i AS VARCHAR) AS name FROM range(1, 51) r(i);".into(),
                summary_tag: None,
            },
            "测试",
        )?;
        let snap0 = kernel.snapshot()?;
        let tbl = snap0
            .folio_cards
            .iter()
            .find(|c| c.table_ref.name == "t_cache")
            .unwrap()
            .table_ref
            .clone();
        kernel.dispatch(WorkbenchAction::FocusTable { table: tbl }, "用户")?;
        let _ = kernel.snapshot()?;
        let base_reloads = kernel.meta_cache_reload_count();

        // 高频表格交互：排序、列筛、全表筛、清筛、切视图都不应触发任何 SQLite / 钥匙串元数据重载
        kernel.dispatch(
            WorkbenchAction::ToggleColumnSort {
                column: "id".into(),
                multi: false,
            },
            "用户",
        )?;
        let _ = kernel.snapshot()?;
        kernel.dispatch(
            WorkbenchAction::SetColumnFilter {
                column: "id".into(),
                expression: Some(">10".into()),
            },
            "用户",
        )?;
        let _ = kernel.snapshot()?;
        kernel.dispatch(
            WorkbenchAction::SetGlobalTableFilter {
                query: Some("西湖".into()),
            },
            "用户",
        )?;
        let _ = kernel.snapshot()?;
        kernel.dispatch(WorkbenchAction::ClearColumnFilters, "用户")?;
        let _ = kernel.snapshot()?;
        kernel.dispatch(WorkbenchAction::SwitchStage(SpatialStage::Folio), "用户")?;
        let _ = kernel.snapshot()?;

        assert_eq!(
            kernel.meta_cache_reload_count(),
            base_reloads,
            "排序/筛选/切页期间元数据缓存必须 100% 命中，零额外 SQLite/钥匙串查询"
        );

        // 真正修改设置 / 记忆 / 审计时必须立即失效并反映在快照中
        kernel.dispatch(
            WorkbenchAction::SetTheme(aurry_proto::ThemePreference::PaperLight),
            "用户",
        )?;
        let s_theme = kernel.snapshot()?;
        assert_eq!(s_theme.settings.theme, aurry_proto::ThemePreference::PaperLight);
        assert_eq!(kernel.meta_cache_reload_count(), base_reloads + 1);

        kernel.dispatch(
            WorkbenchAction::AddWorkspaceMemory {
                scope: "current".into(),
                title: "缓存失效校验".into(),
                content: "修改记忆后应立即可见".into(),
            },
            "用户",
        )?;
        let s_mem = kernel.snapshot()?;
        assert_eq!(s_mem.workspace_memories.len(), 1);
        assert_eq!(kernel.meta_cache_reload_count(), base_reloads + 2);

        Ok(())
    }

    #[test]
    fn kernel_actor_event_bus_broadcasts_accurate_topic_events() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let meta_path = dir.path().join("meta.sqlite");
        let kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
        let handle = KernelHandle::spawn(kernel)?;
        let mut rx = handle.subscribe_events();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            handle
                .dispatch_and_snapshot(
                    WorkbenchAction::CreateSchema {
                        name: "审计分区".into(),
                    },
                    "用户",
                )
                .await
                .unwrap();
            assert_eq!(rx.recv().await.unwrap(), KernelEvent::CatalogChanged);

            handle
                .dispatch_and_snapshot(
                    WorkbenchAction::SetTheme(aurry_proto::ThemePreference::PaperLight),
                    "用户",
                )
                .await
                .unwrap();
            assert_eq!(rx.recv().await.unwrap(), KernelEvent::SettingsChanged);

            handle
                .dispatch_and_snapshot(WorkbenchAction::SwitchStage(SpatialStage::AgentSpace), "用户")
                .await
                .unwrap();
            assert_eq!(
                rx.recv().await.unwrap(),
                KernelEvent::StageChanged(SpatialStage::AgentSpace)
            );
        });
        handle.shutdown_graceful();
        Ok(())
    }

    #[test]
    fn ui_density_and_airlock_audit_report_export_and_tamper_verdict() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let meta_path = dir.path().join("meta.sqlite");
        let export_dir = dir.path().join("reports");
        let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;

        // 1. 界面密度切换与持久化
        assert_eq!(kernel.snapshot()?.settings.ui_density, aurry_proto::UiDensity::Comfortable);
        kernel.dispatch(WorkbenchAction::SetUiDensity(aurry_proto::UiDensity::Compact), "用户")?;
        assert_eq!(kernel.snapshot()?.settings.ui_density, aurry_proto::UiDensity::Compact);

        // 2. 写入两笔已脱敏出境审计记录并导出 Markdown + JSON 合规报告
        kernel.record_airlock_audit(
            "OpenAI",
            "gpt-5",
            SecurityPosture::PublicAirlock,
            "https://api.openai.com/v1/chat/completions",
            false,
            None,
            3,
            2,
            "统计 ⟨人名_01⟩ 的汇总",
        )?;
        kernel.record_airlock_audit(
            "DeepSeek",
            "deepseek-reasoner",
            SecurityPosture::PublicAirlock,
            "https://api.deepseek.com/v1/chat/completions",
            false,
            None,
            1,
            4,
            "核查 ⟨密数_01⟩ 异常",
        )?;

        let md_rec = kernel.export_airlock_audit_report_to_dir(&export_dir, AuditReportFormat::Markdown)?;
        assert_eq!(md_rec.record_count, 2);
        assert!(md_rec.chain_intact);
        assert_eq!(md_rec.total_fpe, 4);
        assert_eq!(md_rec.total_entity, 6);
        let md_body = std::fs::read_to_string(&md_rec.path)?;
        assert!(md_body.contains("SHA-256 PASS"));
        assert!(md_body.contains("⟨人名_01⟩"));
        assert!(md_body.contains("⟨密数_01⟩"));

        let json_rec = kernel.export_airlock_audit_report_to_dir(&export_dir, AuditReportFormat::Json)?;
        assert!(json_rec.chain_intact);
        let json_body = std::fs::read_to_string(&json_rec.path)?;
        assert!(json_body.contains("\"verdict\": \"PASS\""));

        // 3. 模拟外部篡改磁盘 SQLite 后再次导出，报告必须如实签发 TAMPER_DETECTED
        let raw_conn = rusqlite::Connection::open(&meta_path)?;
        raw_conn.execute(
            "UPDATE airlock_outbound_logs SET masked_payload_preview = 'TAMPERED' WHERE id = 1",
            [],
        )?;
        drop(raw_conn);

        let tamper_rec = kernel.export_airlock_audit_report_to_dir(&export_dir, AuditReportFormat::Json)?;
        assert!(!tamper_rec.chain_intact);
        let tamper_body = std::fs::read_to_string(&tamper_rec.path)?;
        assert!(tamper_body.contains("\"verdict\": \"TAMPER_DETECTED\""));
        Ok(())
    }

    #[test]
    fn import_studio_commit_persists_cleaning_renames_and_sensitivity_overrides() -> Result<()> {
        let dir = tempdir()?;
        let meta = dir.path().join("meta.sqlite");
        let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta), None)?;

        let tsv = "部门\t姓名\t原金额\t备注\t废列\n\
                   \u{3000}研发部\u{3000}\t张绝密\t¥12,500.50元\t暂无\tx1\n\
                   \u{3000}研发部\u{3000}\t张绝密\t¥12,500.50元\tN/A\tx2\n\
                   \t\t\t—\tx3\n\
                   财务部\t李清和\t¥9,800元\t已复核\tx4\n";
        kernel.dispatch(
            WorkbenchAction::StageClipboardText {
                text: tsv.into(),
                suggested_name: Some("补贴清单".into()),
            },
            "用户",
        )?;

        let staged_id = kernel
            .snapshot()?
            .import_session
            .as_ref()
            .expect("staged session")
            .tables[0]
            .id
            .clone();

        // 排除「废列」，重命名「原金额」→「实发金额」并强转 DOUBLE，预标「姓名」为涉密
        kernel.dispatch(
            WorkbenchAction::UpdateStagedImportColumn {
                table_id: staged_id.clone(),
                source_name: "废列".into(),
                include: Some(false),
                target_name: None,
                type_override: None,
                sensitivity_override: None,
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::UpdateStagedImportColumn {
                table_id: staged_id.clone(),
                source_name: "原金额".into(),
                include: None,
                target_name: Some("实发金额".into()),
                type_override: Some(ImportColumnTypeOverride::Double),
                sensitivity_override: None,
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::UpdateStagedImportColumn {
                table_id: staged_id,
                source_name: "姓名".into(),
                include: None,
                target_name: None,
                type_override: None,
                sensitivity_override: Some(Some(SensitivityLevel::Secret)),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::SetImportCleanOptions(ImportCleanOptions {
                trim_whitespace: true,
                drop_empty_rows: true,
                normalize_null_literals: true,
                deduplicate_rows: true,
            }),
            "用户",
        )?;
        kernel.dispatch(WorkbenchAction::CommitImportSession, "用户")?;

        let snap = kernel.snapshot()?;
        let page = snap.sheet_page.expect("单表导入完成后自动打开预览页");
        assert_eq!(page.total_rows, 2, "清洗空行并去重后应为 2 行");
        assert_eq!(page.columns.len(), 4, "排除废列后应剩 4 列");
        assert_eq!(page.columns[2].name, "实发金额");
        assert!(page.columns[2].is_numeric, "强转 DOUBLE 后应为数值列");
        assert_eq!(
            page.columns[1].sensitivity,
            SensitivityLevel::Secret,
            "入库前预标的涉密分级必须自动持久化至内务库并即时生效"
        );
        Ok(())
    }

    #[test]
    fn folio_card_carries_full_columns_and_rename_migrates_metadata_and_recents() -> Result<()> {
        let dir = tempdir()?;
        let meta = dir.path().join("meta.sqlite");
        let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta), None)?;

        // 构造 10 列宽表（远超旧版 6 列 preview_headers 上限），通过导入写出来源血缘
        let tsv = "编号\t部门\t姓名\t手机号\t身份证号\t入职日期\t基本工资\t绩效奖金\t交通补贴\t备注说明\n\
                   1\t研发部\t张建国\t13800138000\t33010619850612341X\t2024-01-10\t20000\t5000\t800\t核心骨干\n";
        kernel.dispatch(
            WorkbenchAction::StageClipboardText {
                text: tsv.into(),
                suggested_name: Some("原始宽表".into()),
            },
            "用户",
        )?;
        kernel.dispatch(WorkbenchAction::CommitImportSession, "用户")?;

        let snap1 = kernel.snapshot()?;
        let card1 = snap1
            .folio_cards
            .iter()
            .find(|c| c.table_ref.name == "原始宽表")
            .expect("folio card exists");
        assert_eq!(card1.column_count, 10);
        assert_eq!(
            card1.columns.len(),
            10,
            "FolioTableCard.columns 必须完整携带全部 10 列以支撑右侧检查舱 0ms 瞬开"
        );
        assert_eq!(card1.columns[9].name, "备注说明");
        let orig_prov = card1.provenance.clone().expect("导入表应带来源血缘");

        // 手动将「备注说明」标记为涉密，验证重命名后涉密标记、血缘来源与最近打开全部无损迁移
        let tbl_ref = card1.table_ref.clone();
        kernel.dispatch(
            WorkbenchAction::SetColumnSensitivity {
                table: tbl_ref.clone(),
                column: "备注说明".into(),
                level: SensitivityLevel::Secret,
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::RenameTable {
                table: tbl_ref,
                new_name: "2026年第一季度研发补贴核查明细表_终版".into(),
            },
            "用户",
        )?;

        let snap2 = kernel.snapshot()?;
        let card2 = snap2
            .folio_cards
            .iter()
            .find(|c| c.table_ref.name == "2026年第一季度研发补贴核查明细表_终版")
            .expect("renamed folio card exists");
        assert_eq!(card2.columns.len(), 10);
        assert_eq!(
            card2.columns[9].sensitivity,
            SensitivityLevel::Secret,
            "重命名表后，用户手工标记的空气锁涉密分级必须 100% 延续保留"
        );
        assert_eq!(
            card2.provenance.as_deref(),
            Some(orig_prov.as_str()),
            "重命名表后，表来源血缘备注必须无损迁移"
        );
        assert!(
            snap2
                .recent_tables
                .iter()
                .any(|r| r.name == "2026年第一季度研发补贴核查明细表_终版"),
            "重命名表后，最近打开清单应自动同步为新表名而非消失"
        );
        Ok(())
    }

    #[test]
    fn folio_pin_note_and_move_schema_migrate_all_metadata_atomically() -> Result<()> {
        let dir = tempdir()?;
        let meta = dir.path().join("meta.sqlite");
        let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta), None)?;

        let tsv = "编号\t项目名\t金额\t机密备注\n1\t一期工程\t50000\t内部核定\n";
        kernel.dispatch(
            WorkbenchAction::StageClipboardText {
                text: tsv.into(),
                suggested_name: Some("项目底账".into()),
            },
            "用户",
        )?;
        kernel.dispatch(WorkbenchAction::CommitImportSession, "用户")?;

        let orig_ref = kernel
            .snapshot()?
            .folio_cards
            .iter()
            .find(|c| c.table_ref.name == "项目底账")
            .expect("table imported")
            .table_ref
            .clone();

        // 1. 置顶 + 写入业务备注 + 标记涉密列
        kernel.dispatch(
            WorkbenchAction::TogglePinTable {
                table: orig_ref.clone(),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::SetTableNote {
                table: orig_ref.clone(),
                note: "财务部月度对账主表（口径：含税）".into(),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::SetColumnSensitivity {
                table: orig_ref.clone(),
                column: "机密备注".into(),
                level: SensitivityLevel::Secret,
            },
            "用户",
        )?;

        let snap1 = kernel.snapshot()?;
        let c1 = snap1
            .folio_cards
            .iter()
            .find(|c| c.table_ref == orig_ref)
            .expect("card1");
        assert!(c1.is_pinned);
        assert_eq!(c1.user_note.as_deref(), Some("财务部月度对账主表（口径：含税）"));
        let prov1 = c1.provenance.clone();

        // 2. 重命名后再新建「财务归档」分区并跨分区迁移，全部元资产必须 100% 原子继承
        kernel.dispatch(
            WorkbenchAction::RenameTable {
                table: orig_ref,
                new_name: "核心项目底账".into(),
            },
            "用户",
        )?;
        let renamed_ref = kernel
            .snapshot()?
            .folio_cards
            .iter()
            .find(|c| c.table_ref.name == "核心项目底账")
            .expect("renamed")
            .table_ref
            .clone();
        assert!(
            kernel
                .snapshot()?
                .folio_cards
                .iter()
                .find(|c| c.table_ref == renamed_ref)
                .unwrap()
                .is_pinned
        );

        kernel.dispatch(
            WorkbenchAction::CreateSchema {
                name: "财务归档".into(),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::MoveTableToSchema {
                table: renamed_ref,
                target_schema: "财务归档".into(),
            },
            "用户",
        )?;

        let snap2 = kernel.snapshot()?;
        let moved = snap2
            .folio_cards
            .iter()
            .find(|c| c.table_ref.schema == "财务归档" && c.table_ref.name == "核心项目底账")
            .expect("moved card exists in target schema");
        assert!(moved.is_pinned, "跨分区迁移必须无损保留置顶状态");
        assert_eq!(
            moved.user_note.as_deref(),
            Some("财务部月度对账主表（口径：含税）"),
            "跨分区迁移必须无损保留自定义业务备注"
        );
        assert_eq!(moved.provenance, prov1, "跨分区迁移必须无损保留来源血缘");
        assert_eq!(
            moved.columns[3].sensitivity,
            SensitivityLevel::Secret,
            "跨分区迁移必须无损保留空气锁列涉密分级"
        );
        assert!(
            snap2
                .recent_tables
                .iter()
                .any(|r| r.schema == "财务归档" && r.name == "核心项目底账"),
            "跨分区迁移后最近打开锚点必须同步指向新分区"
        );

        // 3. 再次 TogglePinTable 应取消置顶，清空备注应移除 user_note
        kernel.dispatch(
            WorkbenchAction::TogglePinTable {
                table: moved.table_ref.clone(),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::SetTableNote {
                table: moved.table_ref.clone(),
                note: "   ".into(),
            },
            "用户",
        )?;
        let snap3 = kernel.snapshot()?;
        let final_card = snap3
            .folio_cards
            .iter()
            .find(|c| c.table_ref == moved.table_ref)
            .expect("final card");
        assert!(!final_card.is_pinned);
        assert_eq!(final_card.user_note, None);
        Ok(())
    }
}
