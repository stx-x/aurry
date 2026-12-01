use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aurry_core::{WorkbenchKernel, WorkbenchSnapshot};
use aurry_proto::{
    FontScale, LedgerCategory, SchemaCompletionItem, SpatialStage, ThemePreference,
    WorkbenchAction,
};
use aurry_storage::cn_format::format_cn_rows;
use aurry_storage::quote_ident;
use gpui_kit::component::TitleBar;
use gpui_kit::component::input::{EditorState, InputEvent, InputState};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use parking_lot::Mutex;

use crate::palette::{InkPalette, TypeScale};
use crate::sql_lsp::{
    SqlLspCompletionProvider, apply_duckdb_diagnostic, clear_duckdb_diagnostics,
};
use crate::ui_kit::mono_font_family;
use crate::{
    CopySelectionTsv, EscapeBack, FocusOmniInput, OpenControlStage, RunActiveSql, ToggleSqlChamber,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlTab {
    Security,
    Preferences,
    Ledger,
}

pub struct AurryWorkspace {
    pub(crate) kernel: Arc<Mutex<WorkbenchKernel>>,
    pub(crate) snapshot: WorkbenchSnapshot,
    pub(crate) focus_handle: FocusHandle,

    /// 全屏画卷当前选中的 Schema 索引（`None` 表示「全部分区」）
    pub(crate) selected_schema_filter: Option<(String, String)>,
    /// 左上角数据库书签单开关 & 右上角安全境界浮窗开关
    pub(crate) db_menu_open: bool,
    pub(crate) security_menu_open: bool,
    /// 底部对话工作坞是否收起为极薄底栏
    pub(crate) dock_collapsed: bool,

    /// 单表账册 SQL 工作舱状态
    pub(crate) sql_pane_open: bool,
    pub(crate) sql_history: Vec<String>,
    pub(crate) sql_history_open: bool,
    pub(crate) last_sql_error: Option<String>,
    pub(crate) completion_items_shared: Arc<Mutex<Vec<SchemaCompletionItem>>>,

    /// 单表账册当前聚焦的列名 & 右侧停靠详阅抽屉
    pub(crate) focused_column: Option<String>,
    pub(crate) inspected_cell: Option<(String, String)>,

    /// 百万行虚拟表格状态：列宽、矩形选区、双轴滚动句柄、2000行分块缓存
    pub(crate) col_widths: HashMap<String, f32>,
    pub(crate) resizing_col: Option<(String, f32, f32)>,
    pub(crate) selection_anchor: Option<(usize, usize)>,
    pub(crate) selection_focus: Option<(usize, usize)>,
    pub(crate) sheet_scroll_handle: UniformListScrollHandle,
    pub(crate) sheet_h_scroll_handle: ScrollHandle,
    pub(crate) diff_scroll_handle: UniformListScrollHandle,
    pub(crate) diff_h_scroll_handle: ScrollHandle,
    pub(crate) sheet_block_cache: HashMap<u64, Arc<Vec<Vec<Option<String>>>>>,
    pub(crate) loading_blocks: HashSet<u64>,
    pub(crate) sheet_epoch: u64,

    /// 总控与审计账本状态
    pub(crate) control_tab: ControlTab,
    pub(crate) ledger_filter: Option<LedgerCategory>,
    pub(crate) ledger_search_input: Entity<InputState>,
    pub(crate) expanded_ledger_ids: HashSet<i64>,

    /// 内存工作台非空关闭时的信笺确认卡开关
    pub(crate) close_confirm_open: bool,
    pub(crate) allow_immediate_close: Arc<Mutex<bool>>,

    /// 底部对话输入与 SQL 编辑器实体
    pub(crate) omni_input: Entity<InputState>,
    pub(crate) sql_editor: Entity<EditorState>,
    pub(crate) partner_whisper: Option<String>,
}

impl AurryWorkspace {
    pub fn new(
        kernel: Arc<Mutex<WorkbenchKernel>>,
        allow_immediate_close: Arc<Mutex<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = kernel
            .lock()
            .snapshot()
            .expect("加载工作台初始快照失败");

        Self::sync_gpui_theme(snapshot.settings.theme, snapshot.settings.font_scale, cx);

        let completion_items_shared = Arc::new(Mutex::new(snapshot.completions.clone()));

        let omni_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("说句话办任何事，敲 @ 加拼音引表/列，或直接写 SQL…")
        });

        let ledger_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索操作摘要、SQL 明细、执行人或哈希…")
        });

        let initial_sql = snapshot
            .sheet_page
            .as_ref()
            .map(|p| p.sql.clone())
            .unwrap_or_default();
        let comp_for_editor = completion_items_shared.clone();
        let sql_editor = cx.new(|cx| {
            let mut st = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .auto_close(true)
                .smart_indent(true)
                .searchable(true);
            SqlLspCompletionProvider::attach(&mut st, comp_for_editor);
            if !initial_sql.is_empty() {
                st.set_value(initial_sql, window, cx);
            }
            st
        });

        cx.subscribe_in(
            &omni_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    let raw = state.read(cx).value().to_string();
                    let trimmed = raw.trim().to_string();
                    if !trimmed.is_empty() {
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                        this.handle_omni_submit(&trimmed, window, cx);
                    }
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &ledger_search_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

        if snapshot.folio_cards.is_empty() {
            omni_input.update(cx, |s, cx| s.focus(window, cx));
        }

        let kernel_for_close = kernel.clone();
        let allow_flag = allow_immediate_close.clone();
        let entity_weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_win, cx| {
            if *allow_flag.lock() {
                let _ = kernel_for_close.lock().shutdown();
                return true;
            }
            let needs_prompt = kernel_for_close.lock().needs_memory_close_prompt();
            if !needs_prompt {
                let _ = kernel_for_close.lock().shutdown();
                return true;
            }
            if let Some(view) = entity_weak.upgrade() {
                view.update(cx, |this, cx| {
                    this.close_confirm_open = true;
                    cx.notify();
                });
            }
            false
        });

        let mut sheet_block_cache = HashMap::new();
        if let Some(ref page) = snapshot.sheet_page {
            sheet_block_cache.insert(0, Arc::new(page.rows.clone()));
        }

        let partner_whisper = snapshot
            .resume_fallback_notice
            .as_ref()
            .map(|(_, msg)| msg.clone());

        Self {
            kernel,
            snapshot,
            focus_handle: cx.focus_handle(),
            selected_schema_filter: None,
            db_menu_open: false,
            security_menu_open: false,
            dock_collapsed: false,
            sql_pane_open: false,
            sql_history: Vec::new(),
            sql_history_open: false,
            last_sql_error: None,
            completion_items_shared,
            focused_column: None,
            inspected_cell: None,
            col_widths: HashMap::new(),
            resizing_col: None,
            selection_anchor: None,
            selection_focus: None,
            sheet_scroll_handle: UniformListScrollHandle::new(),
            sheet_h_scroll_handle: ScrollHandle::new(),
            diff_scroll_handle: UniformListScrollHandle::new(),
            diff_h_scroll_handle: ScrollHandle::new(),
            sheet_block_cache,
            loading_blocks: HashSet::new(),
            sheet_epoch: 1,
            control_tab: ControlTab::Ledger,
            ledger_filter: None,
            ledger_search_input,
            expanded_ledger_ids: HashSet::new(),
            close_confirm_open: false,
            allow_immediate_close,
            omni_input,
            sql_editor,
            partner_whisper,
        }
    }

    /// 将 Aurry 宣纸/曜石色系与字号完整投影至 `gpui-component` 底层（确保 Editor、滚动条、右键菜单、分隔条视觉完全统一）
    pub(crate) fn sync_gpui_theme(pref: ThemePreference, scale: FontScale, cx: &mut App) {
        let mode = match pref {
            ThemePreference::PaperLight => ThemeMode::Light,
            ThemePreference::ObsidianDark => ThemeMode::Dark,
        };
        let pal = InkPalette::for_theme(pref);
        let ts = TypeScale::for_scale(scale);

        Theme::change(mode, None, cx);
        Theme::update(cx, |theme| {
            theme.font_size = ts.body;
            theme.mono_font_size = ts.cell;
            theme.mono_font_family = mono_font_family().into();
            theme.radius = px(8.0);
            theme.radius_lg = px(12.0);
            theme.focus_ring = false;

            theme.colors.title_bar = pal.surface;
            theme.colors.title_bar_border = pal.border;
            theme.colors.background = pal.surface;
            theme.colors.foreground = pal.ink_primary;
            theme.colors.muted = pal.surface_subtle;
            theme.colors.muted_foreground = pal.ink_muted;
            theme.colors.border = pal.border;
            theme.colors.input = pal.border_strong;
            theme.colors.ring = pal.accent;
            theme.colors.caret = pal.accent;

            theme.colors.primary = pal.accent;
            theme.colors.primary_hover = pal.accent;
            theme.colors.primary_active = pal.accent;
            theme.colors.primary_foreground = gpui_kit::white();

            theme.colors.secondary = pal.surface_subtle;
            theme.colors.secondary_hover = pal.surface_hover;
            theme.colors.secondary_foreground = pal.ink_primary;

            theme.colors.accent = pal.accent_soft;
            theme.colors.accent_foreground = pal.accent;

            theme.colors.popover = pal.surface_elevated;
            theme.colors.popover_foreground = pal.ink_primary;

            theme.colors.list = pal.surface_elevated;
            theme.colors.list_hover = pal.accent_soft;
            theme.colors.list_active = pal.accent_soft;
            theme.colors.list_active_border = pal.accent_border;

            theme.colors.scrollbar = pal.surface_subtle;
            theme.colors.scrollbar_thumb = pal.ink_faint;
            theme.colors.scrollbar_thumb_hover = pal.ink_muted;

            theme.colors.danger = pal.cinnabar_danger;
            theme.colors.danger_foreground = gpui_kit::white();
            theme.colors.warning = pal.amber_warn;
            theme.colors.success = pal.jade_ok;
        });
    }

    pub(crate) fn apply_action(
        &mut self,
        action: WorkbenchAction,
        actor: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resets_scroll = matches!(
            action,
            WorkbenchAction::FocusTable { .. }
                | WorkbenchAction::ExecuteSheetSql { .. }
                | WorkbenchAction::SortByColumn { .. }
                | WorkbenchAction::ResetSheetToBaseTable
                | WorkbenchAction::CommitPendingMutation
                | WorkbenchAction::MaterializePendingMutationAsTable { .. }
                | WorkbenchAction::UndoLastMutation
        );

        let res = {
            let mut k = self.kernel.lock();
            k.dispatch(action, actor).and_then(|_| k.snapshot())
        };
        match res {
            Ok(next_snap) => {
                if next_snap.settings.theme != self.snapshot.settings.theme
                    || next_snap.settings.font_scale != self.snapshot.settings.font_scale
                {
                    Self::sync_gpui_theme(
                        next_snap.settings.theme,
                        next_snap.settings.font_scale,
                        cx,
                    );
                }

                *self.completion_items_shared.lock() = next_snap.completions.clone();

                if resets_scroll {
                    self.sheet_epoch = self.sheet_epoch.wrapping_add(1);
                    self.sheet_block_cache.clear();
                    self.loading_blocks.clear();
                    if let Some(ref page) = next_snap.sheet_page {
                        self.sheet_block_cache
                            .insert(0, Arc::new(page.rows.clone()));
                    }
                    self.sheet_scroll_handle
                        .scroll_to_item(0, ScrollStrategy::Top);
                }

                if let Some(ref preview) = next_snap.pending_mutation {
                    let sql_copy = preview.sql.clone();
                    self.sql_editor.update(cx, |ed, cx| {
                        ed.set_value(sql_copy, window, cx);
                        clear_duckdb_diagnostics(ed, cx);
                    });
                } else if resets_scroll
                    && let Some(ref page) = next_snap.sheet_page
                {
                    let sql_copy = page.sql.clone();
                    self.sql_editor.update(cx, |ed, cx| {
                        ed.set_value(sql_copy, window, cx);
                        clear_duckdb_diagnostics(ed, cx);
                    });
                }

                self.last_sql_error = None;
                self.snapshot = next_snap;
                self.db_menu_open = false;
                cx.notify();
            }
            Err(err) => {
                let msg = format!("{}", err);
                if self.sql_pane_open {
                    self.last_sql_error = Some(msg.clone());
                    let err_for_diag = msg.clone();
                    self.sql_editor.update(cx, |ed, cx| {
                        apply_duckdb_diagnostic(ed, &err_for_diag, cx);
                    });
                }
                self.partner_whisper = Some(format!("执行受阻：{}", msg));
                cx.notify();
            }
        }
    }

    pub(crate) fn run_sql_editor_contents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (target_sql, is_partial) = {
            let ed = self.sql_editor.read(cx);
            let sel = ed.selected_text().to_string();
            if !sel.trim().is_empty() {
                (sel, true)
            } else {
                (ed.value().to_string(), false)
            }
        };
        let trimmed = target_sql.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if self.sql_history.last() != Some(&trimmed) {
            self.sql_history.push(trimmed.clone());
            if self.sql_history.len() > 30 {
                self.sql_history.remove(0);
            }
        }
        let tag = if is_partial {
            "SQL 选中片段结果"
        } else {
            "SQL 查询结果"
        };
        self.apply_action(
            WorkbenchAction::ExecuteSheetSql {
                sql: trimmed,
                summary_tag: Some(tag.into()),
            },
            "用户",
            window,
            cx,
        );
    }

    pub(crate) fn pick_and_export_current_sheet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref page) = self.snapshot.sheet_page else {
            return;
        };
        let default_stem = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.as_str())
            .unwrap_or("查询结果");
        let picked = rfd::FileDialog::new()
            .set_title("导出当前账册视图数据")
            .set_file_name(format!("{}.csv", default_stem))
            .add_filter("CSV 表格 (.csv)", &["csv"])
            .add_filter("Parquet 列式归档 (.parquet)", &["parquet"])
            .add_filter("JSON 数据 (.json)", &["json"])
            .save_file();
        if let Some(target_path) = picked {
            let sql = page.sql.clone();
            let display = target_path.display().to_string();
            self.apply_action(
                WorkbenchAction::ExportQueryResult { sql, target_path },
                "用户",
                window,
                cx,
            );
            self.partner_whisper = Some(format!("已极速导出当前视图数据至 {}", display));
        }
    }

    pub(crate) fn handle_omni_submit(
        &mut self,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lower = input.to_ascii_lowercase();

        if input.contains("示例") || input.contains("演示") || input == "/demo" {
            self.apply_action(
                WorkbenchAction::SeedSampleAuditWorkspace,
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper =
                Some("已铺好 3 张中文审计示例表（主表 1.3 万行，纯内存无痕运行）。".into());
            return;
        }
        if self.snapshot.pending_mutation.is_some()
            && (input == "确认" || input == "确认生效" || input == "生效")
        {
            self.apply_action(WorkbenchAction::CommitPendingMutation, "智能搭档", window, cx);
            self.partner_whisper = Some("预演变更已正式生效，并已生成会话撤回点。".into());
            return;
        }
        if input.contains("深色")
            || input.contains("暗色")
            || input.contains("曜石")
            || lower == "/dark"
        {
            self.apply_action(
                WorkbenchAction::SetTheme(ThemePreference::ObsidianDark),
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper = Some("已切换至曜石深色模式。".into());
            return;
        }
        if input.contains("浅色") || input.contains("宣纸") || lower == "/light" {
            self.apply_action(
                WorkbenchAction::SetTheme(ThemePreference::PaperLight),
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper = Some("已切换至宣纸浅色模式。".into());
            return;
        }
        if input.contains("大字") || input.contains("舒展") {
            self.apply_action(
                WorkbenchAction::SetFontScale(FontScale::Relaxed),
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper = Some("已调至舒展大字档，久看不累。".into());
            return;
        }
        if input.contains("标准字") {
            self.apply_action(
                WorkbenchAction::SetFontScale(FontScale::Standard),
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper = Some("已恢复标准精密字号。".into());
            return;
        }
        if input.contains("找回") || input.contains("恢复") || input.contains("撤回") {
            if self.snapshot.pending_mutation.is_some() {
                self.apply_action(
                    WorkbenchAction::CancelPendingMutation,
                    "智能搭档",
                    window,
                    cx,
                );
                self.partner_whisper = Some("已取消当前预演修改。".into());
            } else if self.snapshot.can_undo_mutation {
                self.apply_action(WorkbenchAction::UndoLastMutation, "智能搭档", window, cx);
                self.partner_whisper = Some("已无损撤回最近一次已生效的数据修改。".into());
            } else if self.snapshot.can_restore_deleted {
                self.apply_action(
                    WorkbenchAction::RestoreLastDeletedTable,
                    "智能搭档",
                    window,
                    cx,
                );
                self.partner_whisper = Some("已无损找回刚才移除的数据表。".into());
            } else if self
                .snapshot
                .sheet_page
                .as_ref()
                .and_then(|p| p.summary_tag.as_ref())
                .is_some()
            {
                self.apply_action(
                    WorkbenchAction::ResetSheetToBaseTable,
                    "智能搭档",
                    window,
                    cx,
                );
                self.partner_whisper = Some("已还原至全表原始视图。".into());
            } else {
                self.partner_whisper = Some("当前没有待撤回的表、数据修改或过滤视图。".into());
                cx.notify();
            }
            return;
        }
        if let Some(rest) = input
            .strip_prefix("新建分区")
            .or_else(|| input.strip_prefix("创建分区"))
        {
            let sc = rest.trim().trim_matches(['"', '\'', '“', '”', '「', '」']);
            if !sc.is_empty() {
                self.apply_action(
                    WorkbenchAction::CreateSchema {
                        name: sc.to_string(),
                    },
                    "智能搭档",
                    window,
                    cx,
                );
                self.partner_whisper = Some(format!("已创建「{}」分区。", sc));
                return;
            }
        }

        let is_sql = [
            "select ",
            "with ",
            "create ",
            "insert ",
            "update ",
            "delete ",
            "alter ",
            "drop ",
            "summarize ",
            "describe ",
            "show ",
            "from ",
        ]
        .iter()
        .any(|kw| lower.starts_with(kw));

        if is_sql {
            if self.sql_history.last().map(|s| s.as_str()) != Some(input) {
                self.sql_history.push(input.to_string());
            }
            self.apply_action(
                WorkbenchAction::ExecuteSheetSql {
                    sql: input.to_string(),
                    summary_tag: Some("SQL 查询视图".into()),
                },
                "用户",
                window,
                cx,
            );
            if let Some(ref mut_prev) = self.snapshot.pending_mutation {
                self.partner_whisper = Some(format!(
                    "已拦截修改并标出 {} 行差异，请核对对比后点击「确认生效」或「另存为新表」。",
                    mut_prev.affected_rows
                ));
            } else if let Some(ref p) = self.snapshot.sheet_page {
                self.partner_whisper = Some(format!(
                    "执行完成，共 {}（耗时 {} ms）。",
                    format_cn_rows(p.total_rows),
                    p.elapsed_ms
                ));
            }
            return;
        }

        if let Some(card) = self
            .snapshot
            .folio_cards
            .iter()
            .find(|c| input.contains(&c.table_ref.name))
            .cloned()
            && (self.snapshot.stage == SpatialStage::Folio
                || input.contains("打开")
                || input.contains("查看"))
        {
            let tname = card.table_ref.name.clone();
            self.apply_action(
                WorkbenchAction::FocusTable {
                    table: card.table_ref,
                },
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper = Some(format!("已展开《{}》。", tname));
            return;
        }

        if let Some(tbl) = self.snapshot.focused_table.clone() {
            if input.contains("画像") || input.contains("统计摘要") {
                let sql = format!("SUMMARIZE SELECT * FROM {}", tbl.qualified_sql());
                self.apply_action(
                    WorkbenchAction::ExecuteSheetSql {
                        sql,
                        summary_tag: Some(format!("《{}》统计画像", tbl.name)),
                    },
                    "智能搭档",
                    window,
                    cx,
                );
                return;
            }

            let mentioned_col = self
                .snapshot
                .sheet_page
                .as_ref()
                .and_then(|p| {
                    p.columns
                        .iter()
                        .find(|c| input.contains(&c.name))
                        .map(|c| c.name.clone())
                })
                .or_else(|| self.focused_column.clone());

            if let Some(col) = mentioned_col {
                if input.contains("从大到小")
                    || input.contains("从高到低")
                    || input.contains("降序")
                {
                    self.apply_action(
                        WorkbenchAction::SortByColumn {
                            column: col.clone(),
                            descending: true,
                        },
                        "智能搭档",
                        window,
                        cx,
                    );
                    self.partner_whisper = Some(format!("已按「{}」从高到低排好。", col));
                    return;
                }
                if input.contains("从小到大")
                    || input.contains("从低到高")
                    || input.contains("升序")
                    || input.contains("拼音")
                    || input.contains("排序")
                {
                    self.apply_action(
                        WorkbenchAction::SortByColumn {
                            column: col.clone(),
                            descending: false,
                        },
                        "智能搭档",
                        window,
                        cx,
                    );
                    self.partner_whisper =
                        Some(format!("已按「{}」正序（含汉语拼音序）排好。", col));
                    return;
                }
                if input.contains("去重") || input.contains("唯一") {
                    let q_tbl = tbl.qualified_sql();
                    let q_col = quote_ident(&col);
                    let sql = format!("SELECT DISTINCT {} FROM {}", q_col, q_tbl);
                    self.apply_action(
                        WorkbenchAction::ExecuteSheetSql {
                            sql,
                            summary_tag: Some(format!("「{}」唯一值列表", col)),
                        },
                        "智能搭档",
                        window,
                        cx,
                    );
                    return;
                }
            }
        }

        self.partner_whisper = Some(
            "支持直接运行任意 SQL（含 UPDATE/DELETE 安全预演）、输入 @ 拼音引表引列、排序/画像/撤回与外观指令；完整多模型 AI Agent 将在 M4 阶段挂载。".into(),
        );
        cx.notify();
    }

    pub(crate) fn pick_and_open_user_db(
        &mut self,
        create: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = if create {
            rfd::FileDialog::new()
                .set_title("新建用户数据库")
                .set_file_name("2026工作库.duckdb")
                .add_filter("DuckDB 数据库", &["duckdb"])
                .save_file()
        } else {
            rfd::FileDialog::new()
                .set_title("打开本地用户数据库")
                .add_filter("DuckDB 数据库", &["duckdb", "db", "ddb"])
                .pick_file()
        };
        if let Some(path) = picked {
            self.apply_action(
                WorkbenchAction::OpenUserDatabase { path, create },
                "用户",
                window,
                cx,
            );
        }
    }

    pub(crate) fn pick_and_save_memory_db(
        &mut self,
        close_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = rfd::FileDialog::new()
            .set_title("将内存工作台保存为用户库")
            .set_file_name("未命名工作库.duckdb")
            .add_filter("DuckDB 数据库", &["duckdb"])
            .save_file();
        if let Some(path) = picked {
            self.apply_action(
                WorkbenchAction::SaveMemoryToUserDatabase { path },
                "用户",
                window,
                cx,
            );
            if close_after {
                *self.allow_immediate_close.lock() = true;
                window.remove_window();
            } else {
                self.partner_whisper = Some("已妥善落盘保存为正式用户库。".into());
            }
        }
    }

    pub(crate) fn pick_and_attach_external(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = rfd::FileDialog::new()
            .set_title("挂载只读参考数据库")
            .add_filter("DuckDB / SQLite", &["duckdb", "db", "sqlite", "sqlite3"])
            .pick_file();
        if let Some(path) = picked {
            self.apply_action(
                WorkbenchAction::AttachExternalDatabase { path, alias: None },
                "用户",
                window,
                cx,
            );
            self.partner_whisper = Some("已以只读保护模式挂载参考库。".into());
        }
    }

    /// 渲染跨平台原生一体化 44px 顶栏（红绿灯与导航/工具簇同处于一条精工水平线，支持空白处拖拽与双击缩放）
    fn render_integrated_title_bar(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let inner: AnyElement = match self.snapshot.stage {
            SpatialStage::Folio => self.render_folio_titlebar_row(pal, ts, cx).into_any_element(),
            SpatialStage::Sheet => self.render_sheet_titlebar_row(pal, ts, cx).into_any_element(),
            SpatialStage::Control => self
                .render_control_titlebar_row(pal, ts, cx)
                .into_any_element(),
        };

        TitleBar::new()
            .h(px(44.0))
            .pr(px(14.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .child(div().size_full().flex().items_center().child(inner))
    }
}

impl Render for AurryWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = InkPalette::for_theme(self.snapshot.settings.theme);
        let ts = TypeScale::for_scale(self.snapshot.settings.font_scale);

        let title_bar = self
            .render_integrated_title_bar(pal, ts, cx)
            .into_any_element();
        let stage_body: AnyElement = match self.snapshot.stage {
            SpatialStage::Folio => self
                .render_folio_stage(pal, ts, window, cx)
                .into_any_element(),
            SpatialStage::Sheet => self
                .render_sheet_stage(pal, ts, window, cx)
                .into_any_element(),
            SpatialStage::Control => self
                .render_control_stage(pal, ts, window, cx)
                .into_any_element(),
        };

        div()
            .id("aurry-root-surface")
            .key_context("AurryWorkspace")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(pal.canvas)
            .text_color(pal.ink_primary)
            .text_size(ts.body)
            .on_action(cx.listener(|this, _: &FocusOmniInput, window, cx| {
                this.dock_collapsed = false;
                this.omni_input.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleSqlChamber, window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet {
                    this.sql_pane_open = !this.sql_pane_open;
                    if this.sql_pane_open {
                        this.sql_editor.update(cx, |ed, cx| ed.focus(window, cx));
                    }
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &OpenControlStage, window, cx| {
                if this.snapshot.stage == SpatialStage::Control {
                    let back = this.return_stage_from_control();
                    this.apply_action(WorkbenchAction::SwitchStage(back), "用户", window, cx);
                } else {
                    this.control_tab = ControlTab::Preferences;
                    this.apply_action(
                        WorkbenchAction::SwitchStage(SpatialStage::Control),
                        "用户",
                        window,
                        cx,
                    );
                }
            }))
            .on_action(cx.listener(|this, _: &RunActiveSql, window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet && this.sql_pane_open {
                    this.run_sql_editor_contents(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionTsv, _window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet && this.selection_anchor.is_some() {
                    this.copy_selection_to_clipboard(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EscapeBack, window, cx| {
                if this.close_confirm_open {
                    this.close_confirm_open = false;
                    cx.notify();
                } else if this.security_menu_open {
                    this.security_menu_open = false;
                    cx.notify();
                } else if this.db_menu_open {
                    this.db_menu_open = false;
                    cx.notify();
                } else if this.inspected_cell.is_some() {
                    this.inspected_cell = None;
                    cx.notify();
                } else if this.snapshot.pending_mutation.is_some() {
                    this.apply_action(
                        WorkbenchAction::CancelPendingMutation,
                        "用户",
                        window,
                        cx,
                    );
                } else if this.snapshot.stage == SpatialStage::Control {
                    let back = this.return_stage_from_control();
                    this.apply_action(WorkbenchAction::SwitchStage(back), "用户", window, cx);
                } else if this.snapshot.stage == SpatialStage::Sheet {
                    this.apply_action(
                        WorkbenchAction::SwitchStage(SpatialStage::Folio),
                        "用户",
                        window,
                        cx,
                    );
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Some((ref col_name, start_x, start_w)) = this.resizing_col {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.resizing_col = None;
                        return;
                    }
                    let delta = f32::from(ev.position.x) - start_x;
                    this.col_widths
                        .insert(col_name.clone(), (start_w + delta).clamp(84.0, 580.0));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resizing_col.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            // 1. 一体化 44px 原生顶栏（消除多余空白额头，原生窗口拖拽与双击缩放）
            .child(title_bar)
            // 2. 主空间视图（与底部对话坞上下物理分离，零遮挡）
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(stage_body),
            )
            // 3. 架构式零遮挡底部对话工作坞
            .when(self.snapshot.stage != SpatialStage::Control, |el| {
                el.child(self.render_bottom_command_dock(pal, ts, window, cx))
            })
            .when(self.db_menu_open, |el| {
                el.child(self.render_db_switcher_sheet(pal, ts, window, cx))
            })
            .when(self.security_menu_open, |el| {
                el.child(self.render_security_airlock_popover(pal, ts, cx))
            })
            .when(self.close_confirm_open, |el| {
                el.child(self.render_memory_close_stationery(pal, ts, window, cx))
            })
    }
}
