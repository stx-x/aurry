use std::path::PathBuf;
use std::sync::Arc;

use aurry_core::{WorkbenchKernel, WorkbenchSnapshot};
use aurry_proto::{
    FolioTableCard, FontScale, LedgerCategory, SecurityPosture, SensitivityLevel, SpatialStage,
    ThemePreference, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, format_warm_time, greeting_for_now};
use aurry_storage::quote_ident;
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use parking_lot::Mutex;

use crate::palette::{InkPalette, TypeScale};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlTab {
    Security,
    Preferences,
    Ledger,
}

pub struct AurryWorkspace {
    kernel: Arc<Mutex<WorkbenchKernel>>,
    snapshot: WorkbenchSnapshot,

    /// 全屏画卷当前选中的 Schema 索引（`None` 表示「全部」）
    selected_schema_filter: Option<(String, String)>,
    /// 是否展开左上角数据库切换书签单
    db_menu_open: bool,

    /// 单表账册下是否掀开顶部 SQL 代码舱
    sql_pane_open: bool,
    /// 单表账册当前聚焦的列名（用于隐式视线指代与情境灵光胶囊）
    focused_column: Option<String>,
    /// 双击超长单元格展开的阅读便签
    inspected_cell: Option<(String, String)>,

    /// 总控扉页当前子栏
    control_tab: ControlTab,
    ledger_filter: Option<LedgerCategory>,

    /// 内存工作台非空关闭时的信笺确认卡开关
    close_confirm_open: bool,
    allow_immediate_close: Arc<Mutex<bool>>,

    /// 底部悬浮对话镇纸输入状态与温润回执
    omni_input: Entity<InputState>,
    sql_editor: Entity<EditorState>,
    partner_whisper: Option<String>,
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
            InputState::new(window, cx).placeholder("说句话办任何事，或输入 SQL…")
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

        // 监听底部对话镇纸回车提交
        cx.subscribe_in(&omni_input, window, |this, state, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                let raw = state.read(cx).value().to_string();
                let trimmed = raw.trim().to_string();
                if !trimmed.is_empty() {
                    state.update(cx, |s, cx| s.set_value("", window, cx));
                    this.handle_omni_submit(&trimmed, window, cx);
                }
            }
        })
        .detach();

        // 启动时若处于空白内存工作台，自动聚焦主输入框，手直接敲字即可对话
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
            selected_schema_filter: None,
            db_menu_open: false,
            sql_pane_open: false,
            focused_column: None,
            inspected_cell: None,
            control_tab: ControlTab::Security,
            ledger_filter: None,
            close_confirm_open: false,
            allow_immediate_close,
            omni_input,
            sql_editor,
            partner_whisper,
        }
    }

    fn sync_gpui_theme(pref: ThemePreference, cx: &mut App) {
        let mode = match pref {
            ThemePreference::PaperLight => ThemeMode::Light,
            ThemePreference::ObsidianDark => ThemeMode::Dark,
        };
        Theme::change(mode, None, cx);
    }

    fn apply_action(
        &mut self,
        action: WorkbenchAction,
        actor: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                if let Some(ref page) = next_snap.sheet_page {
                    let sql_copy = page.sql.clone();
                    self.sql_editor.update(cx, |ed, cx| {
                        ed.set_value(sql_copy, window, cx);
                    });
                }
                self.snapshot = next_snap;
                self.db_menu_open = false;
                cx.notify();
            }
            Err(err) => {
                self.partner_whisper = Some(format!("未能完成该操作：{}", err));
                cx.notify();
            }
        }
    }

    /// 处理底部对话镇纸输入（M1 先行打通原生 SQL 直跑、快捷偏好、防误删找回与演练建表；M4 挂载完整 LLM Harness）
    fn handle_omni_submit(&mut self, input: &str, window: &mut Window, cx: &mut Context<Self>) {
        let lower = input.to_ascii_lowercase();

        // 1. 外观与境界自然口令快路
        if input.contains("深色") || input.contains("暗色") || lower == "/dark" {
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
            self.partner_whisper = Some("已恢复标准字号。".into());
            return;
        }
        if input.contains("找回") || input.contains("恢复") || input == "撤回" {
            if self.snapshot.can_restore_deleted {
                self.apply_action(WorkbenchAction::RestoreLastDeletedTable, "智能搭档", window, cx);
                self.partner_whisper = Some("已为你无损找回刚才移除的表。".into());
            } else if self.snapshot.sheet_page.as_ref().and_then(|p| p.summary_tag.as_ref()).is_some() {
                self.apply_action(WorkbenchAction::ResetSheetToBaseTable, "智能搭档", window, cx);
                self.partner_whisper = Some("已还原至全表原始视图。".into());
            } else {
                self.partner_whisper = Some("当前没有需要找回的表或过滤视图。".into());
            }
            return;
        }
        if let Some(rest) = input.strip_prefix("新建分区").or_else(|| input.strip_prefix("创建分区")) {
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

        // 2. 若输入以常见 SQL 关键字起始，直接作为真实 DuckDB SQL 执行
        let is_sql = ["select ", "with ", "create ", "insert ", "update ", "delete ", "alter ", "drop ", "summarize ", "describe ", "show "]
            .iter()
            .any(|kw| lower.starts_with(kw));

        if is_sql {
            self.apply_action(
                WorkbenchAction::ExecuteSheetSql {
                    sql: input.to_string(),
                    summary_tag: Some("SQL 查询结果".into()),
                },
                "用户",
                window,
                cx,
            );
            if let Some(ref p) = self.snapshot.sheet_page {
                self.partner_whisper = Some(format!(
                    "执行完成，共 {}（耗时 {} ms）。",
                    format_cn_rows(p.total_rows),
                    p.elapsed_ms
                ));
            }
            return;
        }

        // 3. 隐式视线焦点快路（例如点中某列后直接敲“从高到低” / “去重”）
        if let (Some(tbl), Some(col)) = (self.snapshot.focused_table.clone(), self.focused_column.clone()) {
            let q_tbl = tbl.qualified_sql();
            let q_col = quote_ident(&col);
            if input.contains("从大到小") || input.contains("从高到低") || input.contains("降序") {
                let sql = format!("SELECT * FROM {} ORDER BY {} DESC", q_tbl, q_col);
                self.apply_action(
                    WorkbenchAction::ExecuteSheetSql {
                        sql,
                        summary_tag: Some(format!("按「{}」从高到低", col)),
                    },
                    "智能搭档",
                    window,
                    cx,
                );
                self.partner_whisper = Some(format!("已按「{}」从高到低排好。", col));
                return;
            }
            if input.contains("从小到大") || input.contains("从低到高") || input.contains("升序") {
                let sql = format!("SELECT * FROM {} ORDER BY {} ASC", q_tbl, q_col);
                self.apply_action(
                    WorkbenchAction::ExecuteSheetSql {
                        sql,
                        summary_tag: Some(format!("按「{}」从低到高", col)),
                    },
                    "智能搭档",
                    window,
                    cx,
                );
                self.partner_whisper = Some(format!("已按「{}」从低到高排好。", col));
                return;
            }
            if input.contains("去重") {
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
                if let Some(ref p) = self.snapshot.sheet_page {
                    self.partner_whisper =
                        Some(format!("「{}」去重后共有 {}。", col, format_cn_rows(p.total_rows)));
                }
                return;
            }
        }

        self.partner_whisper = Some(
            "底层空间基座已就绪；大模型智能体内核将在 M4 阶段接入（当前可直接输入 SQL、切换深浅色/大字号，或点选列头体验极速指令）。".into(),
        );
        cx.notify();
    }

    fn pick_and_open_user_db(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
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

    fn pick_and_save_memory_db(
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
                self.partner_whisper = Some("已妥善保存为正式用户库。".into());
            }
        }
    }

    fn pick_and_attach_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            SpatialStage::Folio => self.render_folio_stage(pal, ts, window, cx).into_any_element(),
            SpatialStage::Sheet => self.render_sheet_stage(pal, ts, window, cx).into_any_element(),
            SpatialStage::Control => self
                .render_control_stage(pal, ts, window, cx)
                .into_any_element(),
        };

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(pal.canvas)
            .text_color(pal.ink_primary)
            .text_size(ts.body)
            // macOS 沉浸式标题栏拖拽留白带
            .child(div().h(px(34.0)).w_full().flex_shrink_0())
            .child(div().flex_1().min_h_0().w_full().overflow_hidden().child(stage_body))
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

impl AurryWorkspace {
    /* ─────────────────────────────────────────────────────────────
     * 宏观态：全屏册页画卷（The Folio）
     * ───────────────────────────────────────────────────────────── */
    fn render_folio_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let db_title = self.snapshot.workspace_kind.display_title();
        let total_tables = self.snapshot.folio_cards.len();

        let subtitle = if is_mem {
            if total_tables == 0 {
                "纯内存无痕桌面 · 关闭软件即彻底清空".to_string()
            } else {
                format!("{} 张表 · 纯内存运行 · 关闭即清空", total_tables)
            }
        } else {
            let size_mb = self
                .snapshot
                .file_size_bytes
                .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)))
                .unwrap_or_else(|| "已就绪".into());
            format!("{} 张表 · {}", total_tables, size_mb)
        };

        let show_schema_bar = self.snapshot.schemas.len() > 1
            || self
                .snapshot
                .schemas
                .iter()
                .any(|s| s.name != "main" || s.is_external);

        let visible_cards: Vec<FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| match &self.selected_schema_filter {
                None => true,
                Some((cat, sc)) => &c.table_ref.catalog == cat && &c.table_ref.schema == sc,
            })
            .cloned()
            .collect();

        div()
            .size_full()
            .overflow_y_scrollbar()
            .px(px(64.0))
            .pt(px(12.0))
            .pb(px(140.0))
            .flex()
            .flex_col()
            .gap(px(28.0))
            // 1. 天际抬头（大字号库名 + 右上角唯一状态印章）
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("folio-db-plaque")
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.db_menu_open = !this.db_menu_open;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .size(px(9.0))
                                            .rounded_full()
                                            .when(is_mem, |d| {
                                                d.border_1().border_color(pal.amber_warn)
                                            })
                                            .when(!is_mem, |d| d.bg(pal.jade_ok)),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.title_lg)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!("{} ▾", db_title)),
                                    ),
                            )
                            .child(
                                div()
                                    .pl(px(19.0))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_muted)
                                    .child(subtitle),
                            ),
                    )
                    .child(self.render_security_seal(pal, ts, cx)),
            )
            // 2. 无框墨迹 Schema 索引带（多分区或有挂载参考库时自然显形）
            .when(show_schema_bar, |el| {
                let all_active = self.selected_schema_filter.is_none();
                el.child(
                    div()
                        .pl(px(19.0))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(24.0))
                        .child(
                            div()
                                .id("schema-tab-all")
                                .cursor_pointer()
                                .pb(px(4.0))
                                .when(all_active, |d| {
                                    d.border_b_2()
                                        .border_color(pal.ink_primary)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_primary)
                                })
                                .when(!all_active, |d| d.text_color(pal.ink_muted))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.selected_schema_filter = None;
                                    cx.notify();
                                }))
                                .child(format!("全部 {}", total_tables)),
                        )
                        .children(self.snapshot.schemas.iter().enumerate().map(|(idx, sc)| {
                            let key = (sc.catalog.clone(), sc.name.clone());
                            let active = self.selected_schema_filter.as_ref() == Some(&key);
                            let label = format!("{} {}", sc.display_name(), sc.table_count);
                            div()
                                .id(("schema-tab", idx))
                                .cursor_pointer()
                                .pb(px(4.0))
                                .when(active, |d| {
                                    d.border_b_2()
                                        .border_color(pal.ink_primary)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_primary)
                                })
                                .when(!active, |d| d.text_color(pal.ink_muted))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.selected_schema_filter = Some(key.clone());
                                    cx.notify();
                                }))
                                .child(label)
                        })),
                )
            })
            // 3. 主体：空库温润迎宾态 vs 微缩真表剪影卡片矩阵
            .child(if total_tables == 0 {
                self.render_empty_welcome(pal, ts, window, cx).into_any_element()
            } else {
                let card_elements: Vec<AnyElement> = visible_cards
                    .into_iter()
                    .enumerate()
                    .map(|(idx, card)| {
                        self.render_folio_card(idx, card, pal, ts, cx)
                            .into_any_element()
                    })
                    .collect();
                div()
                    .pl(px(19.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(22.0))
                    .children(card_elements)
                    .into_any_element()
            })
    }

    fn render_empty_welcome(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let recents = self.snapshot.recent_user_dbs.clone();

        div()
            .w_full()
            .pt(px(72.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(28.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(ts.title_lg)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child(greeting_for_now()),
                    )
                    .child(
                        div()
                            .text_size(ts.body)
                            .text_color(pal.ink_muted)
                            .child("将表格或数据库文件拖入窗口，或直接在下方开口吩咐"),
                    ),
            )
            // 最近打开过的用户库温润书签
            .when(!recents.is_empty(), |el| {
                el.child(
                    div()
                        .pt(px(12.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_faint)
                                .child("最近使用的用户库"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_center()
                                .gap(px(12.0))
                                .children(recents.into_iter().enumerate().map(|(i, item)| {
                                    let p: PathBuf = item.path.clone();
                                    let warm_ts = format_warm_time(item.last_opened_ts);
                                    div()
                                        .id(("recent-db-bookmark", i))
                                        .cursor_pointer()
                                        .px(px(16.0))
                                        .py(px(10.0))
                                        .rounded(px(8.0))
                                        .bg(pal.surface)
                                        .border_1()
                                        .border_color(pal.hairline)
                                        .hover(|s| s.border_color(pal.border_strong))
                                        .flex()
                                        .items_center()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::OpenUserDatabase {
                                                    path: p.clone(),
                                                    create: false,
                                                },
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .size(px(6.0))
                                                .rounded_full()
                                                .bg(pal.jade_ok),
                                        )
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(ts.caption)
                                                .child(item.name),
                                        )
                                        .child(
                                            div()
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_muted)
                                                .child(warm_ts),
                                        )
                                })),
                        ),
                )
            })
    }

    /// 册页表卡片：「上层 62% 微缩真表剪影 + 下层 38% 两行素签」
    fn render_folio_card(
        &self,
        idx: usize,
        card: FolioTableCard,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target_ref = card.table_ref.clone();
        let schema_badge = if card.table_ref.is_external {
            card.table_ref.catalog.clone()
        } else if card.table_ref.schema == "main" {
            String::new()
        } else {
            card.table_ref.schema.clone()
        };

        div()
            .id(("folio-card", idx))
            .cursor_pointer()
            .w(px(276.0))
            .h(px(184.0))
            .rounded(px(10.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.hairline)
            .hover(|s| s.border_color(pal.border_strong))
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focused_column = None;
                this.apply_action(
                    WorkbenchAction::FocusTable {
                        table: target_ref.clone(),
                    },
                    "用户",
                    window,
                    cx,
                );
            }))
            // 上半部：微缩真表肌理窗
            .child(
                div()
                    .h(px(112.0))
                    .w_full()
                    .bg(pal.surface_subtle)
                    .px(px(14.0))
                    .py(px(12.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .pb(px(3.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .children(card.preview_headers.iter().enumerate().map(|(c_i, h)| {
                                let is_num =
                                    card.preview_numeric.get(c_i).copied().unwrap_or(false);
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_muted)
                                    .when(is_num, |d| d.flex().justify_end())
                                    .child(h.clone())
                            })),
                    )
                    .children(card.preview_rows.iter().map(|r| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .children(r.iter().enumerate().map(|(c_i, cell)| {
                                let is_num =
                                    card.preview_numeric.get(c_i).copied().unwrap_or(false);
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_secondary)
                                    .when(is_num, |d| d.flex().justify_end())
                                    .child(cell.clone())
                            }))
                    })),
            )
            // 下半部：两行素净底签
            .child(
                div()
                    .flex_1()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_size(ts.title_md)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(card.table_ref.name.clone()),
                            )
                            .when(card.has_secret_columns, |d| {
                                d.child(
                                    div()
                                        .text_size(ts.micro)
                                        .text_color(pal.amber_warn)
                                        .child("🔒"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(format_cn_rows(card.row_count))
                            .child(
                                card.provenance
                                    .clone()
                                    .unwrap_or(schema_badge),
                            ),
                    ),
            )
    }

    /* ─────────────────────────────────────────────────────────────
     * 微观态：100% 无遮挡全屏数据账册 + 所见即 SQL 代码舱
     * ───────────────────────────────────────────────────────────── */
    fn render_sheet_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let db_title = self.snapshot.workspace_kind.display_title();
        let table_crumb = match &self.snapshot.focused_table {
            Some(t) if t.schema != "main" => format!("{} · {}", t.schema, t.name),
            Some(t) => t.name.clone(),
            None => "查询视图".to_string(),
        };
        let page_opt = self.snapshot.sheet_page.clone();
        let row_badge = page_opt
            .as_ref()
            .map(|p| format_cn_rows(p.total_rows))
            .unwrap_or_default();

        div()
            .size_full()
            .flex()
            .flex_col()
            // 1. 极简天际线（左：返回画卷坐标胶囊；中：过滤视图状态签；右：SQL 与安全印章）
            .child(
                div()
                    .h(px(40.0))
                    .w_full()
                    .px(px(24.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .id("sheet-back-to-folio")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .hover(|s| s.bg(pal.surface_subtle))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.apply_action(
                                            WorkbenchAction::SwitchStage(SpatialStage::Folio),
                                            "用户",
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .text_color(pal.ink_muted)
                                            .child(format!("{}  /", db_title)),
                                    )
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(table_crumb),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_faint)
                                    .child(row_badge),
                            ),
                    )
                    // 中部：当处于筛选/计算视图时浮现温和状态签与 [还原]
                    .child(if let Some(tag) = page_opt.as_ref().and_then(|p| p.summary_tag.clone())
                    {
                        div()
                            .px(px(12.0))
                            .py(px(3.0))
                            .rounded_full()
                            .bg(pal.accent_soft)
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .text_size(ts.caption)
                            .child(
                                div()
                                    .text_color(pal.accent)
                                    .child(format!("✦ {}", tag)),
                            )
                            .when(self.snapshot.focused_table.is_some(), |d| {
                                d.child(
                                    div()
                                        .id("reset-sheet-filter")
                                        .cursor_pointer()
                                        .text_color(pal.ink_secondary)
                                        .hover(|s| s.text_color(pal.ink_primary))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::ResetSheetToBaseTable,
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child("还原"),
                                )
                            })
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    })
                    // 右端：SQL 掀开键 + 唯一状态印章
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .id("toggle-sql-pane")
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .when(self.sql_pane_open, |d| {
                                        d.bg(pal.accent_soft).text_color(pal.accent)
                                    })
                                    .when(!self.sql_pane_open, |d| {
                                        d.text_color(pal.ink_secondary)
                                            .hover(|s| s.bg(pal.surface_subtle))
                                    })
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sql_pane_open = !this.sql_pane_open;
                                        cx.notify();
                                    }))
                                    .child("SQL"),
                            )
                            .child(self.render_security_seal(pal, ts, cx)),
                    ),
            )
            // 2. 按需掀开的「所见即 SQL」代码编辑舱
            .when(self.sql_pane_open, |el| {
                el.child(
                    div()
                        .w_full()
                        .bg(pal.surface_subtle)
                        .border_b_1()
                        .border_color(pal.hairline)
                        .px(px(24.0))
                        .py(px(10.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            Editor::new(&self.sql_editor)
                                .h(px(128.0))
                                .bordered(true),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child("当前画面与上方 SQL 实时对应，可直接修改运行")
                                .child(
                                    div()
                                        .id("run-sql-btn")
                                        .cursor_pointer()
                                        .px(px(14.0))
                                        .py(px(5.0))
                                        .rounded(px(6.0))
                                        .bg(pal.accent)
                                        .text_color(gpui_kit::white())
                                        .text_size(ts.caption)
                                        .font_weight(FontWeight::MEDIUM)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let sql =
                                                this.sql_editor.read(cx).value().to_string();
                                            this.apply_action(
                                                WorkbenchAction::ExecuteSheetSql {
                                                    sql,
                                                    summary_tag: Some("自定义 SQL".into()),
                                                },
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child("运行"),
                                ),
                        ),
                )
            })
            // 3. 100% 无遮挡数据账册网格
            .child(if let Some(page) = page_opt {
                self.render_sheet_grid(page, pal, ts, cx).into_any_element()
            } else {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(pal.ink_muted)
                    .child("尚未加载表数据")
                    .into_any_element()
            })
    }

    fn render_sheet_grid(
        &self,
        page: aurry_proto::SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cols = page.columns.clone();

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_scrollbar()
            .pb(px(120.0))
            .flex()
            .flex_col()
            // 表头行
            .child(
                div()
                    .h(ts.row_height)
                    .flex()
                    .flex_shrink_0()
                    .bg(pal.surface_subtle)
                    .border_b_1()
                    .border_color(pal.hairline)
                    .child(
                        div()
                            .w(px(56.0))
                            .flex_shrink_0()
                            .px(px(10.0))
                            .border_r_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_end()
                            .text_size(ts.micro)
                            .text_color(pal.ink_faint)
                            .child("#"),
                    )
                    .children(cols.iter().enumerate().map(|(c_idx, col)| {
                        let col_name = col.name.clone();
                        let focused = self.focused_column.as_deref() == Some(col.name.as_str());
                        div()
                            .id(("sheet-col-hdr", c_idx))
                            .cursor_pointer()
                            .w(px(180.0))
                            .flex_shrink_0()
                            .px(px(12.0))
                            .border_r_1()
                            .border_color(pal.hairline)
                            .when(focused, |d| d.bg(pal.accent_soft))
                            .flex()
                            .items_center()
                            .justify_between()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.focused_column.as_deref() == Some(col_name.as_str()) {
                                    this.focused_column = None;
                                } else {
                                    this.focused_column = Some(col_name.clone());
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(ts.caption)
                                    .when(focused, |d| d.text_color(pal.accent))
                                    .child(col.name.clone()),
                            )
                            .when(col.sensitivity == SensitivityLevel::Secret, |d| {
                                d.child(
                                    div()
                                        .text_size(ts.micro)
                                        .text_color(pal.amber_warn)
                                        .child("🔒"),
                                )
                            })
                    })),
            )
            // 数据行
            .children(page.rows.into_iter().enumerate().map(|(r_idx, row)| {
                let row_num = page.offset + r_idx as u64 + 1;
                div()
                    .h(ts.row_height)
                    .flex()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(pal.hairline)
                    .hover(|s| s.bg(pal.surface_subtle))
                    .child(
                        div()
                            .w(px(56.0))
                            .flex_shrink_0()
                            .px(px(10.0))
                            .border_r_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_end()
                            .text_size(ts.micro)
                            .text_color(pal.ink_faint)
                            .child(row_num.to_string()),
                    )
                    .children(cols.iter().enumerate().map(|(c_idx, col)| {
                        let raw_opt = row.get(c_idx).cloned().flatten();
                        let col_focused =
                            self.focused_column.as_deref() == Some(col.name.as_str());
                        let col_title = col.name.clone();
                        let click_val = raw_opt.clone().unwrap_or_else(|| "NULL".into());

                        div()
                            .id(("cell", r_idx * 256 + c_idx))
                            .w(px(180.0))
                            .flex_shrink_0()
                            .px(px(12.0))
                            .border_r_1()
                            .border_color(pal.hairline)
                            .when(col_focused, |d| d.bg(pal.accent_soft))
                            .flex()
                            .items_center()
                            .when(col.is_numeric, |d| d.justify_end())
                            .overflow_hidden()
                            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                                if ev.click_count() >= 2 {
                                    this.inspected_cell =
                                        Some((col_title.clone(), click_val.clone()));
                                    cx.notify();
                                }
                            }))
                            .child(match raw_opt {
                                None => div()
                                    .text_size(ts.cell)
                                    .text_color(pal.ink_faint)
                                    .child("—"),
                                Some(v) => div()
                                    .overflow_hidden()
                                    .text_size(ts.cell)
                                    .text_color(pal.ink_primary)
                                    .child(v),
                            })
                    }))
            }))
    }

    /* ─────────────────────────────────────────────────────────────
     * 扉页态：总控三栏页（涉密与护栏 / 模型与偏好 / 运行账本）
     * ───────────────────────────────────────────────────────────── */
    fn render_control_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let back_target = if self.snapshot.focused_table.is_some() {
            SpatialStage::Sheet
        } else {
            SpatialStage::Folio
        };

        div()
            .size_full()
            .overflow_y_scrollbar()
            .px(px(64.0))
            .pt(px(12.0))
            .pb(px(64.0))
            .flex()
            .flex_col()
            .gap(px(28.0))
            // 返回 + 无框墨迹三栏索引
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(18.0))
                    .child(
                        div()
                            .id("control-back-btn")
                            .cursor_pointer()
                            .w(px(72.0))
                            .text_size(ts.body)
                            .text_color(pal.ink_secondary)
                            .hover(|s| s.text_color(pal.ink_primary))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_action(
                                    WorkbenchAction::SwitchStage(back_target.clone()),
                                    "用户",
                                    window,
                                    cx,
                                );
                            }))
                            .child("← 返回"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(32.0))
                            .children(
                                [
                                    (ControlTab::Security, "涉密与护栏"),
                                    (ControlTab::Preferences, "模型与偏好"),
                                    (ControlTab::Ledger, "运行账本"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(idx, (tab, title))| {
                                    let active = self.control_tab == tab;
                                    div()
                                        .id(("ctrl-tab", idx))
                                        .cursor_pointer()
                                        .pb(px(6.0))
                                        .text_size(ts.title_md)
                                        .when(active, |d| {
                                            d.border_b_2()
                                                .border_color(pal.ink_primary)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.ink_primary)
                                        })
                                        .when(!active, |d| d.text_color(pal.ink_muted))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.control_tab = tab;
                                            cx.notify();
                                        }))
                                        .child(title)
                                }),
                            ),
                    ),
            )
            // 三栏内容
            .child(match self.control_tab {
                ControlTab::Security => self
                    .render_control_security(pal, ts, window, cx)
                    .into_any_element(),
                ControlTab::Preferences => self
                    .render_control_preferences(pal, ts, window, cx)
                    .into_any_element(),
                ControlTab::Ledger => self
                    .render_control_ledger(pal, ts, cx)
                    .into_any_element(),
            })
    }

    fn render_control_security(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cur = self.snapshot.settings.security_posture;
        let options = [
            (
                SecurityPosture::PublicAirlock,
                "🛡️ 公网零真值脱敏",
                "身份证、手机与人名经本机加密代号化，查询明细仅直投屏幕不回传模型",
            ),
            (
                SecurityPosture::TrustedIntranet,
                "🟢 可信内网直连",
                "仅允许政务内网或本机私有化大模型连接，物理拦截非白名单公网地址",
            ),
            (
                SecurityPosture::OfflineAirgap,
                "🔒 纯离线红机熔断",
                "物理切断一切外部网络请求，100% 纯本机分析与离线脚本运行",
            ),
        ];

        div()
            .max_w(px(860.0))
            .flex()
            .flex_col()
            .gap(px(28.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_secondary)
                            .child("运行安全境界"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(16.0))
                            .children(options.into_iter().enumerate().map(
                                |(i, (posture, title, desc))| {
                                    let selected = cur == posture;
                                    div()
                                        .id(("posture-card", i))
                                        .cursor_pointer()
                                        .w(px(268.0))
                                        .p(px(16.0))
                                        .rounded(px(10.0))
                                        .bg(pal.surface)
                                        .border_1()
                                        .when(selected, |d| d.border_color(pal.accent))
                                        .when(!selected, |d| d.border_color(pal.hairline))
                                        .flex()
                                        .flex_col()
                                        .gap(px(8.0))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetSecurityPosture(posture),
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_size(ts.body)
                                                .when(selected, |d| d.text_color(pal.accent))
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_size(ts.caption)
                                                .text_color(pal.ink_muted)
                                                .child(desc),
                                        )
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .p(px(18.0))
                    .rounded(px(10.0))
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_secondary)
                            .child("出境报文实时透视镜"),
                    )
                    .child(
                        div()
                            .text_size(ts.caption)
                            .text_color(pal.ink_muted)
                            .child("当前会话尚未向外部大模型发送任何网络报文（0 字节出境）。"),
                    ),
            )
    }

    fn render_control_preferences(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cur_theme = self.snapshot.settings.theme;
        let cur_scale = self.snapshot.settings.font_scale;

        div()
            .max_w(px(720.0))
            .flex()
            .flex_col()
            .gap(px(28.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_secondary)
                            .child("器物外观"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.0))
                            .children(
                                [
                                    (ThemePreference::PaperLight, "宣纸浅色"),
                                    (ThemePreference::ObsidianDark, "曜石深色"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (th, label))| {
                                    let active = cur_theme == th;
                                    div()
                                        .id(("pref-theme", i))
                                        .cursor_pointer()
                                        .px(px(18.0))
                                        .py(px(9.0))
                                        .rounded(px(8.0))
                                        .bg(pal.surface)
                                        .border_1()
                                        .when(active, |d| {
                                            d.border_color(pal.accent).text_color(pal.accent)
                                        })
                                        .when(!active, |d| d.border_color(pal.hairline))
                                        .text_size(ts.body)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetTheme(th),
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(label)
                                }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_secondary)
                            .child("字号呼吸档位"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.0))
                            .children(
                                [
                                    (FontScale::Standard, "标准字号"),
                                    (FontScale::Relaxed, "舒展大字（护眼审阅）"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (sc, label))| {
                                    let active = cur_scale == sc;
                                    div()
                                        .id(("pref-scale", i))
                                        .cursor_pointer()
                                        .px(px(18.0))
                                        .py(px(9.0))
                                        .rounded(px(8.0))
                                        .bg(pal.surface)
                                        .border_1()
                                        .when(active, |d| {
                                            d.border_color(pal.accent).text_color(pal.accent)
                                        })
                                        .when(!active, |d| d.border_color(pal.hairline))
                                        .text_size(ts.body)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetFontScale(sc),
                                                "用户",
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(label)
                                }),
                            ),
                    ),
            )
    }

    fn render_control_ledger(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entries = self
            .kernel
            .lock()
            .list_ledger(self.ledger_filter)
            .unwrap_or_default();

        let filters: [(Option<LedgerCategory>, &str); 4] = [
            (None, "全部记录"),
            (Some(LedgerCategory::DataChange), "数据变更"),
            (Some(LedgerCategory::SecurityAirlock), "涉密审计 🛡️"),
            (Some(LedgerCategory::Anomaly), "异常"),
        ];

        div()
            .max_w(px(900.0))
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(20.0))
                    .children(filters.into_iter().enumerate().map(|(i, (flt, label))| {
                        let active = self.ledger_filter == flt;
                        div()
                            .id(("ledger-flt", i))
                            .cursor_pointer()
                            .text_size(ts.caption)
                            .when(active, |d| {
                                d.font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                            })
                            .when(!active, |d| d.text_color(pal.ink_muted))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ledger_filter = flt;
                                cx.notify();
                            }))
                            .child(label)
                    })),
            )
            .child(if entries.is_empty() {
                div()
                    .py(px(36.0))
                    .text_size(ts.caption)
                    .text_color(pal.ink_faint)
                    .child("暂无运行记录")
                    .into_any_element()
            } else {
                div()
                    .rounded(px(10.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .children(entries.into_iter().enumerate().map(|(idx, item)| {
                        div()
                            .px(px(16.0))
                            .py(px(11.0))
                            .when(idx > 0, |d| d.border_t_1().border_color(pal.hairline))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(14.0))
                                    .child(
                                        div()
                                            .w(px(76.0))
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child(format_warm_time(item.ts)),
                                    )
                                    .child(
                                        div()
                                            .w(px(68.0))
                                            .text_size(ts.caption)
                                            .text_color(pal.ink_secondary)
                                            .child(item.actor),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.body)
                                            .text_color(pal.ink_primary)
                                            .child(item.summary),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_faint)
                                    .child(format!("校验 {}", &item.sha256_chain[..8])),
                            )
                    }))
                    .into_any_element()
            })
    }

    /* ─────────────────────────────────────────────────────────────
     * 共享轻盈微件：右上角安全印章、底部悬浮对话镇纸、数据库书签单、关闭信笺卡
     * ───────────────────────────────────────────────────────────── */
    fn render_security_seal(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let label = self.snapshot.settings.security_posture.badge_label();
        div()
            .id("top-security-seal")
            .cursor_pointer()
            .px(px(12.0))
            .py(px(5.0))
            .rounded_full()
            .bg(pal.surface)
            .border_1()
            .border_color(pal.hairline)
            .hover(|s| s.border_color(pal.border_strong))
            .text_size(ts.caption)
            .text_color(pal.ink_secondary)
            .on_click(cx.listener(|this, _, window, cx| {
                this.apply_action(
                    WorkbenchAction::SwitchStage(SpatialStage::Control),
                    "用户",
                    window,
                    cx,
                );
            }))
            .child(label)
    }

    fn render_floating_omni_dock(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused_col = self.focused_column.clone();

        div()
            .absolute()
            .bottom(px(22.0))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            // 1. 情境灵光胶囊（当用户点中某列头时静默浮现，0 打字 10ms 直达）
            .when_some(focused_col, |el, col_name| {
                let c1 = col_name.clone();
                let c2 = col_name.clone();
                let c3 = col_name.clone();
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .child(format!("已指向「{}」：", col_name)),
                        )
                        .child(self.render_quick_chip("chip-desc", "✦ 从高到低排", pal, ts, cx, move |this, win, cx| {
                            this.handle_omni_submit("从高到低", win, cx);
                            let _ = &c1;
                        }))
                        .child(self.render_quick_chip("chip-asc", "✦ 从低到高排", pal, ts, cx, move |this, win, cx| {
                            this.handle_omni_submit("从低到高", win, cx);
                            let _ = &c2;
                        }))
                        .child(self.render_quick_chip("chip-dedup", "✦ 看去重唯一值", pal, ts, cx, move |this, win, cx| {
                            this.handle_omni_submit("去重", win, cx);
                            let _ = &c3;
                        })),
                )
            })
            // 2. 搭档一句话温润回执气泡
            .when_some(self.partner_whisper.clone(), |el, msg| {
                el.child(
                    div()
                        .w(px(600.0))
                        .px(px(16.0))
                        .py(px(9.0))
                        .rounded(px(10.0))
                        .bg(pal.surface_elevated)
                        .border_1()
                        .border_color(pal.hairline)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .text_size(ts.caption)
                        .text_color(pal.ink_secondary)
                        .child(div().flex_1().child(format!("✦ {}", msg)))
                        .child(
                            div()
                                .id("dismiss-whisper")
                                .cursor_pointer()
                                .text_color(pal.ink_faint)
                                .hover(|s| s.text_color(pal.ink_primary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.partner_whisper = None;
                                    cx.notify();
                                }))
                                .child("×"),
                        ),
                )
            })
            // 3. 主对话输入镇纸
            .child(
                div()
                    .w(px(600.0))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(12.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.border_strong)
                    .child(Input::new(&self.omni_input).appearance(false)),
            )
    }

    fn render_quick_chip(
        &self,
        id: &'static str,
        label: &'static str,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
        on_tap: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .cursor_pointer()
            .px(px(10.0))
            .py(px(3.0))
            .rounded_full()
            .bg(pal.surface)
            .border_1()
            .border_color(pal.hairline)
            .hover(|s| s.border_color(pal.accent).text_color(pal.accent))
            .text_size(ts.micro)
            .text_color(pal.ink_secondary)
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(label)
    }

    fn render_db_switcher_sheet(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let has_tables = !self.snapshot.folio_cards.is_empty();
        let recents = self.snapshot.recent_user_dbs.clone();

        div()
            .id("db-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.db_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("db-menu-card")
                    .absolute()
                    .top(px(82.0))
                    .left(px(64.0))
                    .w(px(300.0))
                    .p(px(8.0))
                    .rounded(px(10.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(is_mem && has_tables, |el| {
                        el.child(
                            div()
                                .id("menu-save-mem-db")
                                .cursor_pointer()
                                .px(px(12.0))
                                .py(px(8.0))
                                .rounded(px(6.0))
                                .hover(|s| s.bg(pal.accent_soft))
                                .text_size(ts.caption)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.db_menu_open = false;
                                    this.pick_and_save_memory_db(false, win, cx);
                                }))
                                .child("✦ 将当前内存库存为用户库…"),
                        )
                    })
                    .child(
                        div()
                            .id("menu-open-mem")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(pal.surface_subtle))
                            .text_size(ts.caption)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::OpenMemoryWorkspace,
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child("◌ 全新空白内存工作台"),
                    )
                    .child(
                        div()
                            .id("menu-create-user-db")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(pal.surface_subtle))
                            .text_size(ts.caption)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.db_menu_open = false;
                                this.pick_and_open_user_db(true, win, cx);
                            }))
                            .child("新建用户库…"),
                    )
                    .child(
                        div()
                            .id("menu-open-user-db")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(pal.surface_subtle))
                            .text_size(ts.caption)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.db_menu_open = false;
                                this.pick_and_open_user_db(false, win, cx);
                            }))
                            .child("打开本地用户库…"),
                    )
                    .child(
                        div()
                            .id("menu-attach-ref-db")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(pal.surface_subtle))
                            .text_size(ts.caption)
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.db_menu_open = false;
                                this.pick_and_attach_external(win, cx);
                            }))
                            .child("🔗 挂载只读参考库…"),
                    )
                    .when(!recents.is_empty(), |el| {
                        el.child(div().my(px(4.0)).h(px(1.0)).bg(pal.hairline))
                            .children(recents.into_iter().enumerate().map(|(i, r)| {
                                let p = r.path.clone();
                                div()
                                    .id(("menu-recent", i))
                                    .cursor_pointer()
                                    .px(px(12.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .hover(|s| s.bg(pal.surface_subtle))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(ts.caption)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::OpenUserDatabase {
                                                path: p.clone(),
                                                create: false,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(r.name)
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child(format_warm_time(r.last_opened_ts)),
                                    )
                            }))
                    }),
            )
    }

    fn render_cell_note_overlay(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        col_name: String,
        full_val: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .absolute()
            .right(px(28.0))
            .bottom(px(92.0))
            .w(px(380.0))
            .p(px(16.0))
            .rounded(px(10.0))
            .bg(pal.surface_elevated)
            .border_1()
            .border_color(pal.border_strong)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(ts.caption)
                            .child(col_name),
                    )
                    .child(
                        div()
                            .id("close-cell-note")
                            .cursor_pointer()
                            .text_color(pal.ink_muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.inspected_cell = None;
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .max_h(px(200.0))
                    .overflow_y_scrollbar()
                    .text_size(ts.body)
                    .text_color(pal.ink_primary)
                    .child(full_val),
            )
    }

    fn render_memory_close_stationery(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| !c.table_ref.is_external)
            .count();

        div()
            .id("close-confirm-layer")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000044))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(440.0))
                    .p(px(26.0))
                    .rounded(px(12.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(
                        div()
                            .text_size(ts.title_md)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("内存工作台里还有 {} 张表", count)),
                    )
                    .child(
                        div()
                            .text_size(ts.body)
                            .text_color(pal.ink_secondary)
                            .child("离开后内存库将彻底清零，电脑硬盘上不会留下任何数据痕迹。"),
                    )
                    .child(
                        div()
                            .pt(px(6.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .id("stay-btn")
                                    .cursor_pointer()
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded(px(7.0))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .hover(|s| s.bg(pal.surface_subtle))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_confirm_open = false;
                                        cx.notify();
                                    }))
                                    .child("留下继续"),
                            )
                            .child(
                                div()
                                    .id("save-before-exit-btn")
                                    .cursor_pointer()
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(pal.border_strong)
                                    .text_size(ts.caption)
                                    .hover(|s| s.bg(pal.surface_subtle))
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.pick_and_save_memory_db(true, win, cx);
                                    }))
                                    .child("存为用户库再走…"),
                            )
                            .child(
                                div()
                                    .id("wipe-and-exit-btn")
                                    .cursor_pointer()
                                    .px(px(16.0))
                                    .py(px(7.0))
                                    .rounded(px(7.0))
                                    .bg(pal.cinnabar_danger)
                                    .text_color(gpui_kit::white())
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .on_click(cx.listener(|this, _, win, _cx| {
                                        *this.allow_immediate_close.lock() = true;
                                        let _ = this.kernel.lock().shutdown();
                                        win.remove_window();
                                    }))
                                    .child("清空并退出"),
                            ),
                    ),
            )
    }
}
