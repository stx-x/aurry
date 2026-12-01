use std::collections::HashMap;
use std::sync::Arc;

use aurry_core::{WorkbenchKernel, WorkbenchSnapshot};
use aurry_proto::{
    FontScale, LedgerCategory, SpatialStage, ThemePreference, WorkbenchAction,
};
use aurry_storage::cn_format::format_cn_rows;
use aurry_storage::quote_ident;
use gpui_kit::component::input::{EditorState, InputEvent, InputState};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use parking_lot::Mutex;

use crate::palette::{InkPalette, TypeScale};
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
    /// 是否展开左上角数据库切换书签单
    pub(crate) db_menu_open: bool,

    /// 单表账册下是否掀开顶部 SQL 代码舱
    pub(crate) sql_pane_open: bool,
    pub(crate) last_sql_error: Option<String>,
    /// 单表账册当前聚焦的列名（用于隐式视线指代与情境灵光胶囊）
    pub(crate) focused_column: Option<String>,
    /// 双击超长单元格展开的阅读便签
    pub(crate) inspected_cell: Option<(String, String)>,

    /// 百万行虚拟表格状态：自定义列宽、列宽拖拽中状态、矩形选区、滚动句柄
    pub(crate) col_widths: HashMap<String, f32>,
    pub(crate) resizing_col: Option<(String, f32, f32)>,
    pub(crate) selection_anchor: Option<(usize, usize)>,
    pub(crate) selection_focus: Option<(usize, usize)>,
    pub(crate) sheet_scroll_handle: UniformListScrollHandle,

    /// 总控扉页当前子栏
    pub(crate) control_tab: ControlTab,
    pub(crate) ledger_filter: Option<LedgerCategory>,

    /// 内存工作台非空关闭时的信笺确认卡开关
    pub(crate) close_confirm_open: bool,
    pub(crate) allow_immediate_close: Arc<Mutex<bool>>,

    /// 底部悬浮对话镇纸输入状态与温润回执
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

        Self::sync_gpui_theme(snapshot.settings.theme, cx);

        let omni_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("说句话办任何事，输入 @ 拼音引表/列，或直接写 SQL…")
        });

        let initial_sql = snapshot
            .sheet_page
            .as_ref()
            .map(|p| p.sql.clone())
            .unwrap_or_default();
        let sql_editor = cx.new(|cx| {
            let mut st = EditorState::new(window, cx).language("sql");
            if !initial_sql.is_empty() {
                st.set_value(initial_sql, window, cx);
            }
            st
        });

        // 监听底部对话镇纸回车提交与输入变更刷新（用于 `@` 拼音实时弹窗）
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
                InputEvent::Change => {
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();

        if snapshot.folio_cards.is_empty() {
            omni_input.update(cx, |s, cx| s.focus(window, cx));
        }

        // 注册窗口关闭守门钩子：用户库零弹窗秒关；非空内存库浮现温润信笺确认卡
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
            sql_pane_open: false,
            last_sql_error: None,
            focused_column: None,
            inspected_cell: None,
            col_widths: HashMap::new(),
            resizing_col: None,
            selection_anchor: None,
            selection_focus: None,
            sheet_scroll_handle: UniformListScrollHandle::new(),
            control_tab: ControlTab::Security,
            ledger_filter: None,
            close_confirm_open: false,
            allow_immediate_close,
            omni_input,
            sql_editor,
            partner_whisper,
        }
    }

    pub(crate) fn sync_gpui_theme(pref: ThemePreference, cx: &mut App) {
        let mode = match pref {
            ThemePreference::PaperLight => ThemeMode::Light,
            ThemePreference::ObsidianDark => ThemeMode::Dark,
        };
        Theme::change(mode, None, cx);
    }

    pub(crate) fn apply_action(
        &mut self,
        action: WorkbenchAction,
        actor: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_window_slide = matches!(action, WorkbenchAction::LoadSheetWindow { .. });
        let res = {
            let mut k = self.kernel.lock();
            k.dispatch(action, actor).and_then(|_| k.snapshot())
        };
        match res {
            Ok(next_snap) => {
                let prev_theme = self.snapshot.settings.theme;
                if next_snap.settings.theme != prev_theme {
                    Self::sync_gpui_theme(next_snap.settings.theme, cx);
                }
                if !is_window_slide {
                    if let Some(ref preview) = next_snap.pending_mutation {
                        let sql_copy = preview.sql.clone();
                        self.sql_editor.update(cx, |ed, cx| {
                            ed.set_value(sql_copy, window, cx);
                        });
                    } else if let Some(ref page) = next_snap.sheet_page {
                        let sql_copy = page.sql.clone();
                        self.sql_editor.update(cx, |ed, cx| {
                            ed.set_value(sql_copy, window, cx);
                        });
                    }
                    self.last_sql_error = None;
                }
                self.snapshot = next_snap;
                self.db_menu_open = false;
                cx.notify();
            }
            Err(err) => {
                let msg = format!("{}", err);
                if self.sql_pane_open {
                    self.last_sql_error = Some(msg.clone());
                }
                self.partner_whisper = Some(format!("执行受阻：{}", msg));
                cx.notify();
            }
        }
    }

    pub(crate) fn run_sql_editor_contents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self.sql_editor.read(cx).value().to_string();
        if sql.trim().is_empty() {
            return;
        }
        self.apply_action(
            WorkbenchAction::ExecuteSheetSql {
                sql,
                summary_tag: Some("SQL 查询视图".into()),
            },
            "用户",
            window,
            cx,
        );
    }

    /// 处理底部对话镇纸输入（打通 SQL 直跑、预演确认/撤回、`@` 引表引列与自然语言快路；M4 挂载完整 LLM Harness）
    pub(crate) fn handle_omni_submit(
        &mut self,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lower = input.to_ascii_lowercase();

        // 1. 外观、示例与预演确认口令快路
        if input.contains("示例") || input.contains("演示") || input == "/demo" {
            self.apply_action(
                WorkbenchAction::SeedSampleAuditWorkspace,
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper =
                Some("已为你铺好 3 张中文审计示例表（纯内存无痕运行）。".into());
            return;
        }
        if self.snapshot.pending_mutation.is_some()
            && (input == "确认" || input == "确认生效" || input == "生效")
        {
            self.apply_action(WorkbenchAction::CommitPendingMutation, "智能搭档", window, cx);
            self.partner_whisper = Some("预演变更已正式生效，并已生成会话撤回点。".into());
            return;
        }
        if input.contains("深色") || input.contains("暗色") || input.contains("曜石") || lower == "/dark"
        {
            self.apply_action(
                WorkbenchAction::SetTheme(ThemePreference::ObsidianDark),
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper = Some("已为你切换至曜石深色模式。".into());
            return;
        }
        if input.contains("浅色") || input.contains("宣纸") || lower == "/light" {
            self.apply_action(
                WorkbenchAction::SetTheme(ThemePreference::PaperLight),
                "智能搭档",
                window,
                cx,
            );
            self.partner_whisper = Some("已为你切换至宣纸浅色模式。".into());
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

        // 2. 若输入以常见 SQL 关键字起始，直接交由 DuckDB 执行（UPDATE/DELETE 自动进入原地对比预演）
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
                    "已拦截修改并在表中标出 {} 行差异，请核对上方绿/红对比后点击「确认生效」或「另存为新表」。",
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

        // 3. 匹配直接点名打开某张表（例如 `@` 插入「民生补贴发放明细」后回车）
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
            self.partner_whisper = Some(format!("已为你展开《{}》。", tname));
            return;
        }

        // 4. 单表下按列排序 / 去重 / 画像快路（支持隐式聚焦列或句子中直接提及列名）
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
                    self.partner_whisper = Some(format!("已按「{}」正序（含汉语拼音序）排好。", col));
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
            "当前支持直接运行任意 SQL（含 UPDATE/DELETE 安全预演）、输入 @ 拼音引表引列、排序/画像/撤回与外观指令；完整多模型 AI Agent 将在 M4 阶段挂载。".into(),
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
}

impl Render for AurryWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = InkPalette::for_theme(self.snapshot.settings.theme);
        let ts = TypeScale::for_scale(self.snapshot.settings.font_scale);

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
            // 全局快捷键响应
            .on_action(cx.listener(|this, _: &FocusOmniInput, window, cx| {
                this.omni_input.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleSqlChamber, _window, cx| {
                if this.snapshot.stage == SpatialStage::Sheet {
                    this.sql_pane_open = !this.sql_pane_open;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &OpenControlStage, window, cx| {
                let target = if this.snapshot.stage == SpatialStage::Control {
                    if this.snapshot.focused_table.is_some() {
                        SpatialStage::Sheet
                    } else {
                        SpatialStage::Folio
                    }
                } else {
                    SpatialStage::Control
                };
                this.apply_action(WorkbenchAction::SwitchStage(target), "用户", window, cx);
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
                } else if this.snapshot.stage != SpatialStage::Folio {
                    this.apply_action(
                        WorkbenchAction::SwitchStage(SpatialStage::Folio),
                        "用户",
                        window,
                        cx,
                    );
                }
            }))
            // 列宽无级拖拽全局跟踪
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Some((ref col_name, start_x, start_w)) = this.resizing_col {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.resizing_col = None;
                        return;
                    }
                    let delta = f32::from(ev.position.x) - start_x;
                    this.col_widths
                        .insert(col_name.clone(), (start_w + delta).clamp(84.0, 560.0));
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
            // macOS 沉浸式标题栏红绿灯留白带
            .child(div().h(px(34.0)).w_full().flex_shrink_0())
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(stage_body),
            )
            // 底部常驻悬浮「对话镇纸」（总控扉页时自动隐退保持清净）
            .when(self.snapshot.stage != SpatialStage::Control, |el| {
                el.child(self.render_floating_omni_dock(pal, ts, window, cx))
            })
            // 左上角数据库书签单浮层
            .when(self.db_menu_open, |el| {
                el.child(self.render_db_switcher_sheet(pal, ts, window, cx))
            })
            // 双击长单元格展开的阅读便签
            .when_some(self.inspected_cell.clone(), |el, (col_name, full_val)| {
                el.child(self.render_cell_note_overlay(pal, ts, col_name, full_val, cx))
            })
            // 内存工作台非空退出时的温润信笺道别确认卡
            .when(self.close_confirm_open, |el| {
                el.child(self.render_memory_close_stationery(pal, ts, window, cx))
            })
    }
}
