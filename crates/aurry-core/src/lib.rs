use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use aurry_proto::{
    AppSettings, FolioTableCard, LedgerCategory, LedgerEntry, MutationKind, MutationPreview,
    RecentUserDb, SchemaCompletionItem, SchemaSection, SheetPage, SpatialStage, TableRef,
    WorkbenchAction, WorkspaceKind,
};
use aurry_storage::{DuckStore, MetaStore};

pub const DEFAULT_SHEET_WINDOW: u64 = 2_000;

/// 工作台实时态势快照（同时投影给 GPUI 界面渲染与 AI Agent 动态眼睛）
#[derive(Debug, Clone)]
pub struct WorkbenchSnapshot {
    pub workspace_kind: WorkspaceKind,
    pub file_size_bytes: Option<u64>,
    pub stage: SpatialStage,
    pub settings: AppSettings,
    pub schemas: Vec<SchemaSection>,
    pub folio_cards: Vec<FolioTableCard>,
    pub recent_user_dbs: Vec<RecentUserDb>,
    pub focused_table: Option<TableRef>,
    pub sheet_page: Option<SheetPage>,
    pub pending_mutation: Option<MutationPreview>,
    pub completions: Vec<SchemaCompletionItem>,
    /// 当上次打开的用户库离线（如 U 盘未插）时回退至内存库的温和说明
    pub resume_fallback_notice: Option<(PathBuf, String)>,
    pub can_restore_deleted: bool,
    pub can_undo_mutation: bool,
}

/// Aurry v4 核心微内核（人机同权 Action 总线）
pub struct WorkbenchKernel {
    duck: DuckStore,
    meta: MetaStore,
    stage: SpatialStage,
    focused_table: Option<TableRef>,
    /// 当前单表或基础查询 SQL（供排序切换时避免多层嵌套）
    active_base_sql: Option<String>,
    sheet_page: Option<SheetPage>,
    pending_mutation: Option<MutationPreview>,
    resume_fallback_notice: Option<(PathBuf, String)>,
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
        let settings = meta.load_settings()?;

        // 1. 优先响应系统双击文件打开
        if let Some(ref p) = launch_file
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("duckdb") || ext.eq_ignore_ascii_case("db")
                })
            && let Ok(duck) = DuckStore::open_user_file(p, false)
        {
            meta.record_session_target(Some(p), None)?;
            let mut kernel = Self {
                duck,
                meta,
                stage: SpatialStage::Folio,
                focused_table: None,
                active_base_sql: None,
                sheet_page: None,
                pending_mutation: None,
                resume_fallback_notice: None,
            };
            kernel.auto_focus_initial_table(None);
            return Ok(kernel);
        }

        // 2. 若上次是在某个用户库退出的，尝试热续接；若 U 盘未插则温和回退至内存工作台
        if let Some(ref last_path) = settings.last_user_db {
            match DuckStore::open_user_file(last_path, false) {
                Ok(duck) => {
                    let mut kernel = Self {
                        duck,
                        meta,
                        stage: SpatialStage::Folio,
                        focused_table: None,
                        active_base_sql: None,
                        sheet_page: None,
                        pending_mutation: None,
                        resume_fallback_notice: None,
                    };
                    kernel.auto_focus_initial_table(settings.last_focused_table);
                    return Ok(kernel);
                }
                Err(_) => {
                    let name = last_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("用户库")
                        .to_string();
                    let notice = format!(
                        "没找到上次的《{}》（外置存储是不是还没插上？）。已先为你铺好空白内存工作台。",
                        name
                    );
                    let duck = DuckStore::open_in_memory()?;
                    return Ok(Self {
                        duck,
                        meta,
                        stage: SpatialStage::Folio,
                        focused_table: None,
                        active_base_sql: None,
                        sheet_page: None,
                        pending_mutation: None,
                        resume_fallback_notice: Some((last_path.clone(), notice)),
                    });
                }
            }
        }

        // 3. 默认无负担启动：挂载全新空白内存工作台
        let duck = DuckStore::open_in_memory()?;
        Ok(Self {
            duck,
            meta,
            stage: SpatialStage::Folio,
            focused_table: None,
            active_base_sql: None,
            sheet_page: None,
            pending_mutation: None,
            resume_fallback_notice: None,
        })
    }

    /// 统一指令入口：无论是用户鼠标点击还是 AI Agent 调用工具，均通过此方法驱动状态演进
    pub fn dispatch(&mut self, action: WorkbenchAction, actor: &str) -> Result<()> {
        match action {
            WorkbenchAction::OpenMemoryWorkspace => {
                self.duck.graceful_shutdown();
                let _ = self.meta.clear_memory_ephemeral_marks();
                self.duck = DuckStore::open_in_memory()?;
                self.focused_table = None;
                self.active_base_sql = None;
                self.sheet_page = None;
                self.pending_mutation = None;
                self.stage = SpatialStage::Folio;
                self.resume_fallback_notice = None;
                self.meta.record_session_target(None, None)?;
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    "切换至全新空白内存工作台",
                    None,
                )?;
            }
            WorkbenchAction::OpenUserDatabase { path, create } => {
                self.duck.graceful_shutdown();
                self.duck = DuckStore::open_user_file(&path, create)?;
                self.focused_table = None;
                self.active_base_sql = None;
                self.sheet_page = None;
                self.pending_mutation = None;
                self.stage = SpatialStage::Folio;
                self.resume_fallback_notice = None;
                self.meta.record_session_target(Some(&path), None)?;
                let verb = if create {
                    "新建并打开用户库"
                } else {
                    "打开用户库"
                };
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!("{}《{}》", verb, self.duck.kind().display_title()),
                    Some(&path.to_string_lossy()),
                )?;
                self.auto_focus_initial_table(None);
            }
            WorkbenchAction::SaveMemoryToUserDatabase { path } => {
                self.duck.export_memory_to_file(&path)?;
                self.duck.graceful_shutdown();
                self.duck = DuckStore::open_user_file(&path, false)?;
                self.resume_fallback_notice = None;
                self.meta
                    .record_session_target(Some(&path), self.focused_table.as_ref())?;
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!(
                        "将内存工作台保存为用户库《{}》",
                        self.duck.kind().display_title()
                    ),
                    Some(&path.to_string_lossy()),
                )?;
            }
            WorkbenchAction::AttachExternalDatabase { path, alias } => {
                let mounted = self.duck.attach_external_readonly(&path, alias.as_deref())?;
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!("以只读模式挂载外部参考库「{}」", mounted),
                    Some(&path.to_string_lossy()),
                )?;
            }
            WorkbenchAction::DetachExternalDatabase { alias } => {
                self.duck.detach_external(&alias)?;
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!("卸载外部参考库「{}」", alias),
                    None,
                )?;
            }
            WorkbenchAction::CreateSchema { name } => {
                self.duck.create_schema(&name)?;
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!("新建分区「{}」", name.trim()),
                    None,
                )?;
            }
            WorkbenchAction::FocusTable { table } => {
                let sql = format!("SELECT * FROM {}", table.qualified_sql());
                let db_key = self.duck.db_key();
                let sc_name = table.schema.clone();
                let tbl_name = table.name.clone();
                let page = self.duck.query_sheet_page(
                    &sql,
                    None,
                    0,
                    DEFAULT_SHEET_WINDOW,
                    None,
                    |col| {
                        self.meta
                            .get_column_sensitivity(&db_key, &sc_name, &tbl_name, col)
                    },
                )?;
                self.focused_table = Some(table.clone());
                self.active_base_sql = Some(sql);
                self.sheet_page = Some(page);
                self.pending_mutation = None;
                self.stage = SpatialStage::Sheet;
                if let WorkspaceKind::UserFile(ref p) = *self.duck.kind() {
                    let _ = self.meta.record_session_target(Some(p), Some(&table));
                }
            }
            WorkbenchAction::RenameTable { table, new_name } => {
                let updated = self.duck.rename_table(&table, &new_name)?;
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!("将表《{}》重命名为《{}》", table.name, updated.name),
                    None,
                )?;
                if self.focused_table.as_ref() == Some(&table) {
                    self.dispatch(WorkbenchAction::FocusTable { table: updated }, actor)?;
                }
            }
            WorkbenchAction::MoveTableToSchema {
                table,
                target_schema,
            } => {
                let moved = self.duck.move_table_to_schema(&table, &target_schema)?;
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!("将表《{}》归入分区「{}」", moved.name, moved.schema),
                    None,
                )?;
                if self.focused_table.as_ref() == Some(&table) {
                    self.focused_table = Some(moved);
                }
            }
            WorkbenchAction::SoftDeleteTable { table } => {
                self.duck.soft_delete_table(&table)?;
                if self.focused_table.as_ref() == Some(&table) {
                    self.focused_table = None;
                    self.active_base_sql = None;
                    self.sheet_page = None;
                    self.pending_mutation = None;
                    self.stage = SpatialStage::Folio;
                }
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!("移除表《{}》（本会话内可随时恢复）", table.name),
                    None,
                )?;
            }
            WorkbenchAction::RestoreLastDeletedTable => {
                if let Some(restored) = self.duck.restore_last_deleted_table()? {
                    self.meta.append_ledger(
                        LedgerCategory::DataChange,
                        actor,
                        &format!("已恢复误删表《{}》", restored.name),
                        None,
                    )?;
                    self.dispatch(WorkbenchAction::FocusTable { table: restored }, actor)?;
                }
            }
            WorkbenchAction::ExecuteSheetSql { sql, summary_tag } => {
                let db_key = self.duck.db_key();
                // 铁闸护航：若识别为针对物理表的单条 UPDATE / DELETE，自动转入零副作用原地对比预演！
                if let Some(preview) = self.duck.try_preview_mutation(&sql, |tref, col| {
                    self.meta
                        .get_column_sensitivity(&db_key, &tref.schema, &tref.name, col)
                })? {
                    let target = preview.target_table.clone();
                    if self.focused_table.as_ref() != Some(&target) {
                        let base_sql = format!("SELECT * FROM {}", target.qualified_sql());
                        if let Ok(base_page) = self.duck.query_sheet_page(
                            &base_sql,
                            None,
                            0,
                            DEFAULT_SHEET_WINDOW,
                            None,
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
                            self.sheet_page = Some(base_page);
                        }
                    }
                    let kind_cn = match preview.kind {
                        MutationKind::Update => "数据更新预演",
                        MutationKind::Delete => "数据删除预演",
                    };
                    self.meta.append_ledger(
                        LedgerCategory::SecurityAirlock,
                        actor,
                        &format!(
                            "拦截并生成《{}》{}（涉及 {} 行，待确认后落盘）",
                            target.name, kind_cn, preview.affected_rows
                        ),
                        Some(&preview.sql),
                    )?;
                    self.pending_mutation = Some(preview);
                    self.stage = SpatialStage::Sheet;
                    return Ok(());
                }

                let focused_ctx = self.focused_table.clone();
                let page = self.duck.query_sheet_page(
                    &sql,
                    summary_tag.clone(),
                    0,
                    DEFAULT_SHEET_WINDOW,
                    None,
                    |col| {
                        let t = focused_ctx.as_ref()?;
                        self.meta
                            .get_column_sensitivity(&db_key, &t.schema, &t.name, col)
                    },
                )?;
                let rows = page.total_rows;
                self.active_base_sql = Some(sql.clone());
                self.sheet_page = Some(page);
                self.pending_mutation = None;
                self.stage = SpatialStage::Sheet;
                self.meta.append_ledger(
                    if actor == "智能搭档" {
                        LedgerCategory::AiAction
                    } else {
                        LedgerCategory::DataChange
                    },
                    actor,
                    &format!(
                        "{}（返回 {} 行）",
                        summary_tag.as_deref().unwrap_or("执行 SQL 查询"),
                        rows
                    ),
                    Some(&sql),
                )?;
            }
            WorkbenchAction::LoadSheetWindow { offset, limit } => {
                let Some(ref mut page) = self.sheet_page else {
                    return Ok(());
                };
                if page.offset == offset && page.rows.len() as u64 == limit.min(page.total_rows.saturating_sub(offset)) {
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
                let base_sql = self
                    .active_base_sql
                    .clone()
                    .or_else(|| self.sheet_page.as_ref().map(|p| p.sql.clone()));
                let Some(base) = base_sql else {
                    return Ok(());
                };
                let db_key = self.duck.db_key();
                let focused_ctx = self.focused_table.clone();
                let page = self.duck.query_sorted_by_column(
                    &base,
                    &column,
                    descending,
                    DEFAULT_SHEET_WINDOW,
                    |col| {
                        let t = focused_ctx.as_ref()?;
                        self.meta
                            .get_column_sensitivity(&db_key, &t.schema, &t.name, col)
                    },
                )?;
                self.sheet_page = Some(page);
                self.pending_mutation = None;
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
                if let Some(ref mut page) = self.sheet_page
                    && let Some(col_meta) = page.columns.iter_mut().find(|c| c.name == column)
                {
                    col_meta.sensitivity = level;
                }
                self.meta.append_ledger(
                    LedgerCategory::SecurityAirlock,
                    actor,
                    &format!(
                        "将《{}》字段「{}」密级标记为「{}」",
                        table.name,
                        column,
                        level.label_cn()
                    ),
                    None,
                )?;
            }
            WorkbenchAction::CommitPendingMutation => {
                let Some(preview) = self.pending_mutation.take() else {
                    bail!("当前没有待确认的数据变更预演");
                };
                self.duck.commit_mutation(&preview)?;
                let target = preview.target_table.clone();
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!(
                        "确认提交《{}》数据修改（生效 {} 行，已生成会话撤回点）",
                        target.name, preview.affected_rows
                    ),
                    Some(&preview.sql),
                )?;
                self.dispatch(WorkbenchAction::FocusTable { table: target }, actor)?;
            }
            WorkbenchAction::MaterializePendingMutationAsTable { new_name } => {
                let Some(preview) = self.pending_mutation.take() else {
                    bail!("当前没有待另存的数据变更预演");
                };
                let created = self
                    .duck
                    .materialize_mutation_as_table(&preview, &new_name)?;
                let note = format!("由《{}》变更另存生成", preview.target_table.name);
                let _ = self.set_table_provenance(&created.schema, &created.name, &note);
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    &format!(
                        "将《{}》预演修改另存为新表《{}》（原表无损）",
                        preview.target_table.name, created.name
                    ),
                    Some(&preview.sql),
                )?;
                self.dispatch(WorkbenchAction::FocusTable { table: created }, actor)?;
            }
            WorkbenchAction::CancelPendingMutation => {
                self.pending_mutation = None;
            }
            WorkbenchAction::UndoLastMutation => {
                if let Some(restored_tbl) = self.duck.undo_last_mutation()? {
                    self.meta.append_ledger(
                        LedgerCategory::DataChange,
                        actor,
                        &format!("已撤回对表《{}》的最近一次修改", restored_tbl.name),
                        None,
                    )?;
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
                if let Some(tbl) = self.focused_table.clone() {
                    self.dispatch(WorkbenchAction::FocusTable { table: tbl }, actor)?;
                }
            }
            WorkbenchAction::ExportQueryResult { sql, target_path } => {
                self.duck.export_query_to_file(&sql, &target_path)?;
                let fname = target_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("导出文件");
                self.meta.append_ledger(
                    LedgerCategory::SecurityAirlock,
                    actor,
                    &format!("导出当前视图结果至《{}》", fname),
                    Some(&target_path.to_string_lossy()),
                )?;
            }
            WorkbenchAction::SeedSampleAuditWorkspace => {
                let notes = self.duck.seed_sample_audit_workspace()?;
                let db_key = self.duck.db_key();
                for (sc, tbl, note) in notes {
                    let _ = self.meta.set_provenance(&db_key, &sc, &tbl, &note);
                }
                self.stage = SpatialStage::Folio;
                self.focused_table = None;
                self.active_base_sql = None;
                self.sheet_page = None;
                self.pending_mutation = None;
                self.meta.append_ledger(
                    LedgerCategory::DataChange,
                    actor,
                    "载入示例审计工作台（含原始底册与核查底稿共 3 张表）",
                    None,
                )?;
            }
            WorkbenchAction::SwitchStage(next) => {
                self.stage = next;
            }
            WorkbenchAction::SetTheme(theme) => {
                self.meta.patch_theme(theme)?;
            }
            WorkbenchAction::SetFontScale(scale) => {
                self.meta.patch_font_scale(scale)?;
            }
            WorkbenchAction::SetSecurityPosture(posture) => {
                self.meta.patch_security_posture(posture)?;
                self.meta.append_ledger(
                    LedgerCategory::SecurityAirlock,
                    actor,
                    &format!("切换安全境界至「{}」", posture.badge_label()),
                    None,
                )?;
            }
        }
        Ok(())
    }

    pub fn set_table_provenance(&self, schema: &str, table: &str, note: &str) -> Result<()> {
        let key = self.duck.db_key();
        self.meta.set_provenance(&key, schema, table, note)
    }

    pub fn snapshot(&self) -> Result<WorkbenchSnapshot> {
        let settings = self.meta.load_settings()?;
        let schemas = self.duck.list_schemas()?;
        let db_key = self.duck.db_key();
        let folio_cards = self.duck.list_folio_cards(
            |sc, tbl| self.meta.get_provenance(&db_key, sc, tbl),
            |sc, tbl, col| self.meta.get_column_sensitivity(&db_key, sc, tbl, col),
        )?;
        let recent_user_dbs = self.meta.list_recent_user_dbs(5)?;
        let completions = self.duck.list_completion_items().unwrap_or_default();

        Ok(WorkbenchSnapshot {
            workspace_kind: self.duck.kind().clone(),
            file_size_bytes: self.duck.file_size_bytes(),
            stage: self.stage.clone(),
            settings,
            schemas,
            folio_cards,
            recent_user_dbs,
            focused_table: self.focused_table.clone(),
            sheet_page: self.sheet_page.clone(),
            pending_mutation: self.pending_mutation.clone(),
            completions,
            resume_fallback_notice: self.resume_fallback_notice.clone(),
            can_restore_deleted: self.duck.can_restore_deleted(),
            can_undo_mutation: self.duck.can_undo_mutation(),
        })
    }

    /// 百万行虚拟列表专用极速分块取数（纯内存/DuckDB 切片，零 snapshot 重建、零 SQLite 开销）
    pub fn fetch_sheet_block(
        &self,
        sql: &str,
        col_len: usize,
        offset: u64,
        limit: u64,
    ) -> Result<Vec<Vec<Option<String>>>> {
        self.duck.fetch_sheet_window(sql, col_len, offset, limit)
    }

    pub fn list_ledger(&self, filter: Option<LedgerCategory>) -> Result<Vec<LedgerEntry>> {
        self.meta.list_ledger(filter, 300)
    }

    pub fn search_ledger(
        &self,
        filter: Option<LedgerCategory>,
        keyword: &str,
    ) -> Result<Vec<LedgerEntry>> {
        self.meta.search_ledger(filter, keyword, 500)
    }

    pub fn verify_ledger_integrity(&self) -> Result<(bool, usize)> {
        self.meta.verify_ledger_integrity()
    }

    pub fn export_ledger_json(&self, path: &Path) -> Result<usize> {
        self.meta.export_ledger_json(path)
    }

    /// 判断关闭窗口时是否需要弹出“内存工作台非空信笺确认”
    pub fn needs_memory_close_prompt(&self) -> bool {
        self.duck.kind().is_in_memory() && self.duck.has_visible_tables()
    }

    /// 彻底安全收尾退出：若在内存库则抹除会话续接点并物理清空；若在用户库则强制 CHECKPOINT
    pub fn shutdown(&mut self) -> Result<()> {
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
        if let Ok(cards) = self.duck.list_folio_cards(|_, _| None, |_, _, _| None)
            && cards.len() == 1
        {
            let _ = self.dispatch(
                WorkbenchAction::FocusTable {
                    table: cards[0].table_ref.clone(),
                },
                "系统",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn lifecycle_memory_vs_user_db_and_folio_preview() -> Result<()> {
        let dir = tempdir()?;
        let meta_path = dir.path().join("meta.sqlite");
        let user_db_path = dir.path().join("2026审计.duckdb");

        // 1. 首次启动：默认进入纯内存工作台，不产生任何业务 .duckdb 文件
        let mut kernel = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
        assert!(kernel.snapshot()?.workspace_kind.is_in_memory());
        assert!(!kernel.needs_memory_close_prompt());

        // 2. 在内存库中创建真实 Schema 分区与含涉密字段的表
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
            "智能搭档",
        )?;
        kernel.set_table_provenance("原始底册", "补贴明细", "来自《3月台账.xls》")?;
        assert!(kernel.needs_memory_close_prompt());

        // 验证微缩真表剪影中的涉密字段已自动柔化为 `王··`
        let snap = kernel.snapshot()?;
        assert_eq!(snap.folio_cards.len(), 1);
        let card = &snap.folio_cards[0];
        assert!(card.has_secret_columns);
        assert_eq!(card.preview_rows[0][1], "王··");
        assert_eq!(card.provenance.as_deref(), Some("来自《3月台账.xls》"));

        // 验证隐形防误删后悔药：删除后消失，恢复后完好如初
        let tbl_ref = card.table_ref.clone();
        kernel.dispatch(
            WorkbenchAction::SoftDeleteTable {
                table: tbl_ref.clone(),
            },
            "用户",
        )?;
        assert_eq!(kernel.snapshot()?.folio_cards.len(), 0);
        kernel.dispatch(WorkbenchAction::RestoreLastDeletedTable, "智能搭档")?;
        assert_eq!(kernel.snapshot()?.folio_cards.len(), 1);

        // 3. 将内存库一键转存为正式用户库并关闭
        kernel.dispatch(
            WorkbenchAction::SaveMemoryToUserDatabase {
                path: user_db_path.clone(),
            },
            "用户",
        )?;
        assert!(!kernel.needs_memory_close_prompt());
        kernel.shutdown()?;

        // 4. 二次启动：自动热续接至上次的用户库，且 search_path 支持裸表名查询
        let mut resumed = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
        assert_eq!(
            resumed.snapshot()?.workspace_kind,
            WorkspaceKind::UserFile(user_db_path.clone())
        );
        resumed.dispatch(
            WorkbenchAction::ExecuteSheetSql {
                sql: "SELECT 姓名, 实发金额 FROM 补贴明细 ORDER BY 实发金额 DESC".into(),
                summary_tag: Some("按金额降序".into()),
            },
            "智能搭档",
        )?;
        let sheet = resumed.snapshot()?.sheet_page.unwrap();
        assert_eq!(sheet.rows[0][0].as_deref(), Some("李梅"));
        resumed.shutdown()?;

        // 5. 模拟外置移动硬盘拔出（文件移走）：再次启动绝不崩溃，温和回退至空白内存库
        std::fs::remove_file(&user_db_path)?;
        let fallback = WorkbenchKernel::bootstrap_with_meta(Some(&meta_path), None)?;
        let fb_snap = fallback.snapshot()?;
        assert!(fb_snap.workspace_kind.is_in_memory());
        assert!(fb_snap.resume_fallback_notice.is_some());

        // 6. 验证运行账本已生成 SHA-256 哈希链
        let ledger = fallback.list_ledger(None)?;
        assert!(ledger.len() >= 4);
        assert_eq!(ledger[0].sha256_chain.len(), 16);

        Ok(())
    }

    #[test]
    fn m2_pinyin_sort_sliding_window_and_mutation_diff_undo() -> Result<()> {
        let mut kernel = WorkbenchKernel::bootstrap_with_meta(None, None)?;

        // 1. 铺设示例审计工作台（1,280 行补贴明细 + 86 行合同台账 + 1 个视图）
        kernel.dispatch(WorkbenchAction::SeedSampleAuditWorkspace, "用户")?;
        let snap = kernel.snapshot()?;
        assert_eq!(snap.folio_cards.len(), 3);
        // 验证拼音首字母补全词条已生成（民生补贴发放明细 -> msbtffmx）
        assert!(
            snap.completions
                .iter()
                .any(|c| c.display_name == "民生补贴发放明细" && c.pinyin_initials == "msbtffmx")
        );

        let main_tbl = snap
            .folio_cards
            .iter()
            .find(|c| c.table_ref.name == "民生补贴发放明细")
            .unwrap()
            .table_ref
            .clone();

        // 2. 进入单表账册并测试百万行滑动取窗（Offset 600, Limit 120）
        kernel.dispatch(
            WorkbenchAction::FocusTable {
                table: main_tbl.clone(),
            },
            "用户",
        )?;
        kernel.dispatch(
            WorkbenchAction::LoadSheetWindow {
                offset: 600,
                limit: 120,
            },
            "系统",
        )?;
        let paged = kernel.snapshot()?.sheet_page.unwrap();
        assert_eq!(paged.total_rows, 12800);
        assert_eq!(paged.offset, 600);
        assert_eq!(paged.rows.len(), 120);
        // 第 601 行流水号应为 100601
        assert_eq!(paged.rows[0][0].as_deref(), Some("100601"));

        // 3. 验证中文汉语拼音正序排列（阿依古丽 < 白雪 < ... < 周涛；而非 UTF-8 码点乱序！）
        kernel.dispatch(
            WorkbenchAction::SortByColumn {
                column: "姓名".into(),
                descending: false,
            },
            "用户",
        )?;
        let py_sorted = kernel.snapshot()?.sheet_page.unwrap();
        assert_eq!(py_sorted.rows[0][2].as_deref(), Some("阿依古丽"));
        assert!(py_sorted.sort_state.unwrap().pinyin_collation);

        // 4. 验证 UPDATE 自动进入零副作用原地对比预演（原表此时丝毫未改）
        kernel.dispatch(
            WorkbenchAction::ExecuteSheetSql {
                sql: "UPDATE 原始底册.民生补贴发放明细 SET 实发金额 = 99999.0 WHERE 流水号 = 100001".into(),
                summary_tag: None,
            },
            "用户",
        )?;
        let diff_snap = kernel.snapshot()?;
        let preview = diff_snap.pending_mutation.expect("应当触发变更预演");
        assert_eq!(preview.affected_rows, 1);
        assert_eq!(preview.updated_rows, 1);
        assert!(preview.diff_rows[0].cells[5].changed);
        assert_eq!(
            preview.diff_rows[0].cells[5].new_val.as_deref(),
            Some("99999.0")
        );

        // 5. 测试「另存为新表」：新表生效，原表保持原值
        kernel.dispatch(
            WorkbenchAction::MaterializePendingMutationAsTable {
                new_name: "补贴调整试算版".into(),
            },
            "用户",
        )?;
        assert_eq!(kernel.snapshot()?.folio_cards.len(), 4);

        // 6. 再次触发预演 -> 正式提交生效 -> 一键无损撤回
        kernel.dispatch(
            WorkbenchAction::ExecuteSheetSql {
                sql: "DELETE FROM 原始底册.民生补贴发放明细 WHERE 流水号 <= 100010".into(),
                summary_tag: None,
            },
            "用户",
        )?;
        assert_eq!(
            kernel.snapshot()?.pending_mutation.unwrap().deleted_rows,
            10
        );
        kernel.dispatch(WorkbenchAction::CommitPendingMutation, "用户")?;
        assert_eq!(kernel.snapshot()?.sheet_page.unwrap().total_rows, 12790);
        assert!(kernel.snapshot()?.can_undo_mutation);

        kernel.dispatch(WorkbenchAction::UndoLastMutation, "用户")?;
        assert_eq!(kernel.snapshot()?.sheet_page.unwrap().total_rows, 12800);

        // 7. 验证极速 2,000 行分块读取、CSV 导出与 SHA-256 审计哈希链完整性验真
        let page_sql = kernel.snapshot()?.sheet_page.unwrap().sql;
        let blk3 = kernel.fetch_sheet_block(&page_sql, 8, 6000, 2000)?;
        assert_eq!(blk3.len(), 2000);
        assert_eq!(blk3[0][0].as_deref(), Some("106001"));

        let tmp = tempdir()?;
        let csv_out = tmp.path().join("export_test.csv");
        kernel.dispatch(
            WorkbenchAction::ExportQueryResult {
                sql: "SELECT 流水号, 姓名, 实发金额 FROM 原始底册.民生补贴发放明细 LIMIT 10".into(),
                target_path: csv_out.clone(),
            },
            "用户",
        )?;
        assert!(csv_out.exists());

        let audit_json = tmp.path().join("audit.json");
        let (chain_ok, total_logs) = kernel.verify_ledger_integrity()?;
        assert!(chain_ok);
        assert!(total_logs >= 6);
        let exported = kernel.export_ledger_json(&audit_json)?;
        assert_eq!(exported, total_logs);

        Ok(())
    }
}
