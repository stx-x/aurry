//! 企业级库表目录检查舱（Schema Inspector Drawer）、全局表原地重命名、置顶/备注/分区治理与多选批量栏
//!
//! 设计原则：专业 · 强大 · 克制
//! - 默认零占空；点击任意表的「N 列」徽标、悬停「看列」图标或右键「查看表结构」时，右侧平滑呈现 `364px` 精密检查舱；
//! - 完整表名无任何截断（支持多行自然折行）+ 原地内联重命名 + 置顶核心表 + 自定义业务备注 + 跨分区无损迁移；
//! - 0 ms 瞬开全量表列（支持列名与中文拼音检索、类型/涉密快捷过滤、单击复制列名、原地切换空气锁密级）。

use std::collections::HashSet;

use aurry_proto::{FolioTableCard, SensitivityLevel, SheetColumn, TableRef, WorkbenchAction};
use aurry_storage::cn_format::{compare_zh_pinyin, format_cn_table_rows, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

/// 库表展厅排序策略（置顶表始终优先浮现，其后按所选策略排序）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FolioSortMode {
    #[default]
    Default,
    NamePinyin,
    RowsDesc,
    ColsDesc,
}

impl FolioSortMode {
    pub(crate) fn label_cn(self) -> &'static str {
        match self {
            Self::Default => "默认序",
            Self::NamePinyin => "表名拼音",
            Self::RowsDesc => "行数优先",
            Self::ColsDesc => "列数优先",
        }
    }

    pub(crate) fn cycle_next(self) -> Self {
        match self {
            Self::Default => Self::NamePinyin,
            Self::NamePinyin => Self::RowsDesc,
            Self::RowsDesc => Self::ColsDesc,
            Self::ColsDesc => Self::Default,
        }
    }

    pub(crate) fn sort_cards(self, cards: &mut [FolioTableCard]) {
        match self {
            Self::Default => {
                cards.sort_by(|a, b| b.is_pinned.cmp(&a.is_pinned));
            }
            Self::NamePinyin => {
                cards.sort_by(|a, b| {
                    b.is_pinned
                        .cmp(&a.is_pinned)
                        .then_with(|| compare_zh_pinyin(&a.table_ref.name, &b.table_ref.name))
                });
            }
            Self::RowsDesc => {
                cards.sort_by(|a, b| {
                    b.is_pinned
                        .cmp(&a.is_pinned)
                        .then_with(|| b.row_count.cmp(&a.row_count))
                        .then_with(|| compare_zh_pinyin(&a.table_ref.name, &b.table_ref.name))
                });
            }
            Self::ColsDesc => {
                cards.sort_by(|a, b| {
                    b.is_pinned
                        .cmp(&a.is_pinned)
                        .then_with(|| b.column_count.cmp(&a.column_count))
                        .then_with(|| compare_zh_pinyin(&a.table_ref.name, &b.table_ref.name))
                });
            }
        }
    }
}

/// 右侧结构检查舱内的列类型/密级过滤胶囊
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FolioColFilter {
    #[default]
    All,
    Numeric,
    Temporal,
    Text,
    Secret,
}

/// 数据表单元格完整值透视弹窗快照（支持超长中文备注、JSON 格式化与一键复制）
#[derive(Debug, Clone)]
pub(crate) struct InspectedCellSnapshot {
    pub(crate) column_name: String,
    pub(crate) data_type: String,
    pub(crate) row_number_1based: u64,
    pub(crate) raw_value: String,
    pub(crate) is_null: bool,
    pub(crate) is_secret: bool,
}

/// 库表展厅与多表穿梭状态舱（集中托管检查舱、重命名、备注、分区治理、批量多选、多表标签与单元格透视）
pub(crate) struct FolioDomainState {
    pub(crate) inspected_table: Option<TableRef>,
    pub(crate) col_search_input: Entity<InputState>,
    pub(crate) col_filter: FolioColFilter,
    pub(crate) sort_mode: FolioSortMode,
    pub(crate) renaming_table: Option<TableRef>,
    pub(crate) rename_input: Entity<InputState>,
    pub(crate) rename_error: Option<String>,
    pub(crate) rename_submitting: bool,
    /// 展厅新建分区内联输入态
    pub(crate) creating_schema: bool,
    pub(crate) new_schema_input: Entity<InputState>,
    /// 检查舱内编辑自定义表业务备注态
    pub(crate) editing_note_table: Option<TableRef>,
    pub(crate) note_input: Entity<InputState>,
    /// 检查舱内「迁移分区」内联选择器开关
    pub(crate) insp_move_open: bool,
    /// 展厅批量多选表集合与批量迁移分区开关
    pub(crate) batch_selected: HashSet<TableRef>,
    pub(crate) batch_move_open: bool,
    /// 数据表视图多表快速切换标签栈（最多保留 10 张活跃打开表）
    pub(crate) open_sheet_tabs: Vec<TableRef>,
    /// 数据表顶栏快速切表浮层与拼音检索框
    pub(crate) quick_switcher_open: bool,
    pub(crate) quick_switcher_input: Entity<InputState>,
    /// 数据表单元格超长文本 / JSON 完整透视浮层
    pub(crate) inspected_cell: Option<InspectedCellSnapshot>,
    /// 全局极速命令面板状态（`⌘P` / `⌘⇧K`）
    pub(crate) palette: crate::command_palette::CommandPaletteState,
    /// 双表极速对账与差异核查模态舱状态
    pub(crate) table_diff: crate::table_diff_modal::TableDiffState,
}

impl FolioDomainState {
    pub(crate) fn init_for_workspace(
        window: &mut Window,
        cx: &mut Context<AurryWorkspace>,
    ) -> Self {
        let col_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜列名或拼音首字母…")
        });
        let rename_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入新表名，回车确认")
        });
        let new_schema_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("新分区名，回车创建")
        });
        let note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入业务口径或用途说明，回车保存…")
        });
        let quick_switcher_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜表名、列名或拼音直达…")
        });

        for ent in [&col_search_input, &quick_switcher_input] {
            cx.subscribe_in(
                ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            )
            .detach();
        }

        cx.subscribe_in(
            &rename_input,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.folio.rename_error.is_some() {
                        this.folio.rename_error = None;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.commit_table_rename(window, cx);
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &new_schema_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.commit_create_folio_schema(window, cx);
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &note_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.commit_table_note_edit(window, cx);
                }
            },
        )
        .detach();

        Self {
            inspected_table: None,
            col_search_input,
            col_filter: FolioColFilter::All,
            sort_mode: FolioSortMode::Default,
            renaming_table: None,
            rename_input,
            rename_error: None,
            rename_submitting: false,
            creating_schema: false,
            new_schema_input,
            editing_note_table: None,
            note_input,
            insp_move_open: false,
            batch_selected: HashSet::new(),
            batch_move_open: false,
            open_sheet_tabs: Vec::new(),
            quick_switcher_open: false,
            quick_switcher_input,
            inspected_cell: None,
            palette: crate::command_palette::CommandPaletteState::init_for_workspace(window, cx),
            table_diff: crate::table_diff_modal::TableDiffState::default(),
        }
    }
}

/// 构造统一的表完整身份悬浮提示（完整分区、完整表名、类型、业务备注与来源血缘，彻底告别截断失明）
pub(crate) fn format_full_table_tooltip(card: &FolioTableCard) -> String {
    let scope = if card.table_ref.is_external {
        format!("外联库 · {}.{}", card.table_ref.catalog, card.table_ref.schema)
    } else if card.table_ref.schema == "main" {
        "默认分区".to_string()
    } else {
        format!("分区 · {}", card.table_ref.schema)
    };
    let kind = if card.table_ref.is_view { "SQL 视图" } else { "物理表" };
    let mut lines = vec![
        card.table_ref.name.clone(),
        format!(
            "{} · {} · {} · {} 列",
            scope,
            kind,
            format_cn_table_rows(card.row_count, card.table_ref.is_view),
            card.column_count
        ),
    ];
    if let Some(ref note) = card.user_note
        && !note.trim().is_empty()
    {
        lines.push(format!("备注：{}", note.trim()));
    }
    if let Some(ref prov) = card.provenance
        && !prov.trim().is_empty()
    {
        lines.push(prov.trim().to_string());
    }
    lines.join("\n")
}

/// 在展厅搜索词非空时，找出该表中首个命中搜索词的列名（供卡片展示「含列：xxx」提示）
pub(crate) fn first_matching_column_name(card: &FolioTableCard, query: &str) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    if matches_pinyin_text(&card.table_ref.name, query)
        || matches_pinyin_text(&card.table_ref.schema, query)
        || card
            .user_note
            .as_deref()
            .is_some_and(|n| matches_pinyin_text(n, query))
    {
        return None;
    }
    card.columns
        .iter()
        .find(|c| matches_pinyin_text(&c.name, query))
        .map(|c| c.name.clone())
        .or_else(|| {
            card.preview_headers
                .iter()
                .find(|h| matches_pinyin_text(h, query))
                .cloned()
        })
}

fn next_sensitivity_cycle(cur: SensitivityLevel) -> SensitivityLevel {
    match cur {
        SensitivityLevel::Public => SensitivityLevel::Sensitive,
        SensitivityLevel::Sensitive => SensitivityLevel::Secret,
        SensitivityLevel::Secret => SensitivityLevel::Public,
    }
}

impl AurryWorkspace {
    /// 打开或切换右侧「结构检查舱」（再次点击同一张表时优雅收起）
    pub(crate) fn inspect_folio_table_schema(
        &mut self,
        table: TableRef,
        toggle_if_same: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if toggle_if_same && self.folio.inspected_table.as_ref() == Some(&table) {
            self.folio.inspected_table = None;
            self.folio.insp_move_open = false;
            self.folio.editing_note_table = None;
            cx.notify();
            return;
        }
        self.folio.inspected_table = Some(table);
        self.folio.col_filter = FolioColFilter::All;
        self.folio.insp_move_open = false;
        self.folio.editing_note_table = None;
        self.folio
            .col_search_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    /// 激活指定表的原地内联重命名模式（同时支持展厅三态、最近打开、右侧检查舱与数据表顶栏）
    pub(crate) fn begin_table_rename(
        &mut self,
        table: TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if table.is_external {
            self.show_ephemeral_toast("外部只读参考库数据表不支持重命名", cx);
            return;
        }
        let cur_name = table.name.clone();
        self.folio.renaming_table = Some(table);
        self.folio.rename_error = None;
        self.folio.rename_submitting = false;
        self.folio.rename_input.update(cx, |s, cx| {
            s.set_value(cur_name, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    /// 取消当前正在进行的表重命名
    pub(crate) fn cancel_table_rename(&mut self, cx: &mut Context<Self>) {
        if self.folio.renaming_table.is_some() || self.folio.rename_error.is_some() {
            self.folio.renaming_table = None;
            self.folio.rename_error = None;
            self.folio.rename_submitting = false;
            cx.notify();
        }
    }

    /// 校验并原子提交表重命名（同步刷新检查舱、多表标签栈与批量导出选中态，零状态失步）
    pub(crate) fn commit_table_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.folio.rename_submitting {
            return;
        }
        let Some(target) = self.folio.renaming_table.clone() else {
            return;
        };
        let new_name = self
            .folio
            .rename_input
            .read(cx)
            .value()
            .trim()
            .to_string();

        if new_name.is_empty() {
            self.folio.rename_error = Some("表名不能为空".into());
            cx.notify();
            return;
        }
        if new_name == target.name {
            self.cancel_table_rename(cx);
            return;
        }

        let conflict = self.snapshot.folio_cards.iter().any(|c| {
            c.table_ref != target
                && c.table_ref.catalog == target.catalog
                && c.table_ref.schema == target.schema
                && c.table_ref.name.eq_ignore_ascii_case(&new_name)
        });
        if conflict {
            self.folio.rename_error = Some(format!("当前分区已存在「{}」", new_name));
            cx.notify();
            return;
        }

        self.folio.rename_submitting = true;
        let mut renamed_ref = target.clone();
        renamed_ref.name = new_name.clone();

        if self.folio.inspected_table.as_ref() == Some(&target) {
            self.folio.inspected_table = Some(renamed_ref.clone());
        }
        if self.folio.batch_selected.remove(&target) {
            self.folio.batch_selected.insert(renamed_ref.clone());
        }
        for tab in &mut self.folio.open_sheet_tabs {
            if tab == &target {
                *tab = renamed_ref.clone();
            }
        }
        if self.io.folio_export_selected.remove(&target) {
            self.io.folio_export_selected.insert(renamed_ref.clone());
        }
        if self.io.export_inspected_table.as_ref() == Some(&target) {
            self.io.export_inspected_table = Some(renamed_ref.clone());
        }
        if let Some(plans) = self.io.export_table_column_plans.remove(&target) {
            self.io.export_table_column_plans.insert(renamed_ref, plans);
        }

        self.folio.renaming_table = None;
        self.folio.rename_error = None;
        self.folio.rename_submitting = false;

        let toast_name = new_name.clone();
        self.apply_action(
            WorkbenchAction::RenameTable {
                table: target,
                new_name,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(
            format!("已重命名为「{}」（涉密标记、置顶与备注已无损保留）", toast_name),
            cx,
        );
    }

    /// 展厅内联创建新 Schema 分区
    pub(crate) fn commit_create_folio_schema(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .folio
            .new_schema_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.folio.creating_schema = false;
        self.folio
            .new_schema_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        if name.is_empty() {
            cx.notify();
            return;
        }
        let disp = name.clone();
        self.apply_action(WorkbenchAction::CreateSchema { name }, "用户", window, cx);
        self.show_ephemeral_toast(format!("已新建分区「{}」", disp), cx);
    }

    /// 启动/提交表的自定义业务备注编辑
    pub(crate) fn begin_table_note_edit(
        &mut self,
        table: TableRef,
        existing: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.folio.editing_note_table = Some(table);
        let init = existing.unwrap_or_default();
        self.folio.note_input.update(cx, |s, cx| {
            s.set_value(init, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn commit_table_note_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.folio.editing_note_table.take() else {
            return;
        };
        let note = self.folio.note_input.read(cx).value().trim().to_string();
        let is_clear = note.is_empty();
        self.apply_action(
            WorkbenchAction::SetTableNote { table, note },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(
            if is_clear {
                "已清除该表业务备注"
            } else {
                "已保存表业务备注（支持展厅拼音搜索与重命名继承）"
            },
            cx,
        );
    }

    /// 将指定表跨分区迁移并同步前端检查舱与标签栈锚点
    pub(crate) fn move_folio_table_to_schema(
        &mut self,
        table: TableRef,
        target_schema: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if table.is_external || table.is_view {
            self.show_ephemeral_toast("仅支持迁移本地物理表", cx);
            return;
        }
        if table.schema == target_schema {
            return;
        }
        let mut moved_ref = table.clone();
        moved_ref.schema = target_schema.clone();
        if self.folio.inspected_table.as_ref() == Some(&table) {
            self.folio.inspected_table = Some(moved_ref.clone());
        }
        if self.folio.batch_selected.remove(&table) {
            self.folio.batch_selected.insert(moved_ref.clone());
        }
        for tab in &mut self.folio.open_sheet_tabs {
            if tab == &table {
                *tab = moved_ref.clone();
            }
        }
        self.folio.insp_move_open = false;
        let sc_disp = if target_schema == "main" {
            "默认分区".to_string()
        } else {
            target_schema.clone()
        };
        let t_name = table.name.clone();
        self.apply_action(
            WorkbenchAction::MoveTableToSchema {
                table,
                target_schema,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(format!("已将「{}」迁移至「{}」", t_name, sc_disp), cx);
    }

    /// 切换展厅批量多选中的单张表
    pub(crate) fn toggle_folio_batch_select(&mut self, table: TableRef, cx: &mut Context<Self>) {
        if !self.folio.batch_selected.remove(&table) {
            self.folio.batch_selected.insert(table);
        }
        if self.folio.batch_selected.is_empty() {
            self.folio.batch_move_open = false;
        }
        cx.notify();
    }

    /// 原子批量派发多个治理指令（通过单写者 KernelActor 一次顺序落库并仅刷新一次快照，绝不中途取消丢失）
    pub(crate) fn apply_action_batch(
        &mut self,
        actions: Vec<WorkbenchAction>,
        toast_on_ok: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if actions.is_empty() {
            return;
        }
        let seq = self.tasks.action_slot.begin().generation;
        let op_id = self.begin_heavy_op(
            "正在批量执行治理操作…",
            crate::workspace::HeavyOpKind::Write,
            cx,
        );
        let kernel = self.kernel.clone();
        self.tasks.action_slot.attach_current(cx.spawn_in(
            window,
            async move |this, cx| {
                let res = kernel.dispatch_batch_and_snapshot(actions, "用户").await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.end_heavy_op(op_id, cx);
                    if !this.tasks.action_slot.is_current(seq) {
                        return;
                    }
                    this.tasks.action_slot.finish(seq);
                    let succeeded = res.is_ok();
                    this.finish_apply_action(
                        res.map(|(snap, _pool)| snap),
                        false,
                        false,
                        false,
                        true,
                        false,
                        true,
                        window,
                        cx,
                    );
                    if succeeded
                        && let Some(msg) = toast_on_ok
                    {
                        this.show_ephemeral_toast(msg, cx);
                    }
                });
            },
        ));
    }

    /// 通用精工原地重命名编辑器（复用于名录/样本/卡片/检查舱/数据表顶栏，零模态框打断）
    pub(crate) fn render_inline_table_rename_editor(
        &self,
        id_prefix: &'static str,
        compact: bool,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let err_msg = self.folio.rename_error.clone();
        let h_px = if compact { 25.0 } else { 29.0 };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .h(px(h_px))
                    .px(px(6.0))
                    .rounded(px(6.5))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(if err_msg.is_some() {
                        pal.cinnabar_danger
                    } else {
                        pal.accent
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Input::new(&self.folio.rename_input)
                                    .appearance(false)
                                    .cleanable(false),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{}-ok", id_prefix)))
                            .cursor_pointer()
                            .flex_shrink_0()
                            .size(px(19.0))
                            .rounded(px(4.5))
                            .bg(pal.jade_soft)
                            .hover(|s| s.bg(pal.jade_ok.opacity(0.28)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|w, cx| Tooltip::new("确认重命名 (Enter)").build(w, cx))
                            .on_click(cx.listener(|this, _, win, cx| {
                                cx.stop_propagation();
                                this.commit_table_rename(win, cx);
                            }))
                            .child(vec_icon(IconName::Check, 11.0, pal.jade_ok)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{}-cancel", id_prefix)))
                            .cursor_pointer()
                            .flex_shrink_0()
                            .size(px(19.0))
                            .rounded(px(4.5))
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|w, cx| Tooltip::new("取消 (ESC)").build(w, cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.cancel_table_rename(cx);
                            }))
                            .child(vec_icon(IconName::X, 11.0, pal.ink_muted)),
                    ),
            )
            .when_some(err_msg, |d, msg| {
                d.child(
                    div()
                        .px(px(4.0))
                        .text_size(px(10.0))
                        .text_color(pal.cinnabar_danger)
                        .child(msg),
                )
            })
    }

    /// 展厅底部悬浮批量治理操作条（仅当多选 ≥ 1 张表时优雅浮起：批量导出 / 迁移分区 / 批量移除 / 取消）
    pub(crate) fn render_folio_batch_bar(
        &self,
        visible_refs: &[TableRef],
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let count = self.folio.batch_selected.len();
        if count == 0 {
            return None;
        }
        let selected_list: Vec<TableRef> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| self.folio.batch_selected.contains(&c.table_ref))
            .map(|c| c.table_ref.clone())
            .collect();
        let movable_local: Vec<TableRef> = selected_list
            .iter()
            .filter(|t| !t.is_external && !t.is_view)
            .cloned()
            .collect();
        let deletable_local: Vec<TableRef> = selected_list
            .iter()
            .filter(|t| !t.is_external)
            .cloned()
            .collect();
        let all_visible = visible_refs.to_vec();
        let export_list = selected_list.clone();

        let mut local_schemas: Vec<String> = vec!["main".to_string()];
        for sc in &self.snapshot.schemas {
            if !sc.is_external && !local_schemas.contains(&sc.name) {
                local_schemas.push(sc.name.clone());
            }
        }
        let show_move_strip = self.folio.batch_move_open && !movable_local.is_empty();

        let mut move_chips = div()
            .px(px(12.0))
            .py(px(7.0))
            .rounded(px(10.0))
            .bg(pal.surface_elevated)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(pal.popover_shadow())
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child("选择目标分区："),
            );
        for (i, sc) in local_schemas.into_iter().enumerate() {
            let disp = if sc == "main" {
                "默认分区".to_string()
            } else {
                sc.clone()
            };
            let targets = movable_local.clone();
            move_chips = move_chips.child(
                div()
                    .id(("f-batch-mv-sc", i))
                    .cursor_pointer()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.border)
                    .hover(|s| s.bg(pal.accent_soft).border_color(pal.accent_border))
                    .text_size(ts.micro)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.ink_primary)
                    .on_click(cx.listener(move |this, _, win, cx| {
                        let mut actions = Vec::new();
                        for tbl in &targets {
                            if tbl.schema != sc {
                                let mut moved_ref = tbl.clone();
                                moved_ref.schema = sc.clone();
                                if this.folio.inspected_table.as_ref() == Some(tbl) {
                                    this.folio.inspected_table = Some(moved_ref.clone());
                                }
                                for tab in &mut this.folio.open_sheet_tabs {
                                    if tab == tbl {
                                        *tab = moved_ref.clone();
                                    }
                                }
                                actions.push(WorkbenchAction::MoveTableToSchema {
                                    table: tbl.clone(),
                                    target_schema: sc.clone(),
                                });
                            }
                        }
                        this.folio.batch_selected.clear();
                        this.folio.batch_move_open = false;
                        if actions.is_empty() {
                            this.show_ephemeral_toast("所选表已在目标分区中", cx);
                        } else {
                            let moved_cnt = actions.len();
                            let sc_disp = if sc == "main" {
                                "默认分区".to_string()
                            } else {
                                sc.clone()
                            };
                            this.apply_action_batch(
                                actions,
                                Some(format!("已批量迁移 {} 张表至「{}」", moved_cnt, sc_disp)),
                                win,
                                cx,
                            );
                        }
                    }))
                    .child(disp),
            );
        }

        Some(
            div()
                .absolute()
                .bottom(px(86.0))
                .left_0()
                .right_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(show_move_strip, |d| d.child(move_chips))
                .child(
                    div()
                        .h(px(42.0))
                        .px(px(14.0))
                        .rounded_full()
                        .bg(pal.glass_hud)
                        .border_1()
                        .border_color(pal.accent_border)
                        .shadow(pal.hud_glow_shadow(false))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(1.5))
                                        .rounded_full()
                                        .bg(pal.accent)
                                        .font_features(tabular_nums())
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent_fg)
                                        .child(format!("{}", count)),
                                )
                                .child(
                                    div()
                                        .text_size(ts.caption)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_primary)
                                        .child("张表已选"),
                                ),
                        )
                        .child(div().w(px(1.0)).h(px(16.0)).bg(pal.border))
                        .child(
                            div()
                                .id("f-batch-sel-all")
                                .cursor_pointer()
                                .px(px(7.0))
                                .py(px(3.5))
                                .rounded(px(6.0))
                                .hover(|s| s.bg(pal.surface_hover))
                                .text_size(ts.micro)
                                .text_color(pal.ink_secondary)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    for t in &all_visible {
                                        this.folio.batch_selected.insert(t.clone());
                                    }
                                    cx.notify();
                                }))
                                .child("全选当前"),
                        )
                        .child(
                            div()
                                .id("f-batch-export")
                                .cursor_pointer()
                                .h(px(28.0))
                                .px(px(11.0))
                                .rounded_full()
                                .bg(pal.jade_ok)
                                .hover(|s| s.opacity(0.92))
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(ts.micro)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.jade_fg)
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    this.io.folio_export_selected =
                                        export_list.iter().cloned().collect();
                                    this.io.export_inspected_table = export_list.first().cloned();
                                    this.folio.batch_selected.clear();
                                    this.folio.batch_move_open = false;
                                    this.open_export_staging_stage(win, cx);
                                }))
                                .child(vec_icon(IconName::ArrowUpFromLine, 11.5, pal.jade_fg))
                                .child("批量导出"),
                        )
                        // 恰好选中 2 张表时自动浮现「双表对账」极速核查入口
                        .when(selected_list.len() == 2, |d| {
                            let left_t = selected_list[0].clone();
                            let right_t = selected_list[1].clone();
                            d.child(
                                div()
                                    .id("f-batch-diff-two")
                                    .cursor_pointer()
                                    .h(px(28.0))
                                    .px(px(11.0))
                                    .rounded_full()
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.folio.batch_selected.clear();
                                        this.folio.batch_move_open = false;
                                        this.open_table_diff_modal(
                                            Some(left_t.clone()),
                                            Some(right_t.clone()),
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(
                                        IconName::GitCompareArrows,
                                        11.5,
                                        pal.accent_fg,
                                    ))
                                    .child("双表对账"),
                            )
                        })
                        .when(!movable_local.is_empty(), |d| {
                            d.child(
                                div()
                                    .id("f-batch-move")
                                    .cursor_pointer()
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded_full()
                                    .bg(if show_move_strip {
                                        pal.accent_soft
                                    } else {
                                        pal.surface_subtle
                                    })
                                    .border_1()
                                    .border_color(if show_move_strip {
                                        pal.accent_border
                                    } else {
                                        pal.border
                                    })
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.folio.batch_move_open = !this.folio.batch_move_open;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::FolderInput, 11.5, pal.accent))
                                    .child("迁移分区"),
                            )
                        })
                        .when(!deletable_local.is_empty(), |d| {
                            let del_list = deletable_local.clone();
                            d.child(
                                div()
                                    .id("f-batch-del")
                                    .cursor_pointer()
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded_full()
                                    .bg(pal.cinnabar_soft)
                                    .border_1()
                                    .border_color(pal.cinnabar_danger.opacity(0.4))
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.cinnabar_danger)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let n = del_list.len();
                                        let actions: Vec<WorkbenchAction> = del_list
                                            .iter()
                                            .map(|tbl| WorkbenchAction::SoftDeleteTable {
                                                table: tbl.clone(),
                                            })
                                            .collect();
                                        this.folio.batch_selected.clear();
                                        this.folio.batch_move_open = false;
                                        this.apply_action_batch(
                                            actions,
                                            Some(format!("已移除 {} 张数据表（可逐张还原）", n)),
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::Trash, 11.5, pal.cinnabar_danger))
                                    .child("移除"),
                            )
                        })
                        .child(
                            div()
                                .id("f-batch-clear")
                                .cursor_pointer()
                                .size(px(24.0))
                                .rounded_full()
                                .hover(|s| s.bg(pal.surface_hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(|w, cx| Tooltip::new("取消多选 (ESC)").build(w, cx))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.folio.batch_selected.clear();
                                    this.folio.batch_move_open = false;
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::X, 12.0, pal.ink_muted)),
                        ),
                ),
        )
    }

    /// 旗舰右侧「结构检查舱（Schema Inspector Drawer）」（364px 宽：完整表名 + 置顶/迁分区/改名/业务备注 + 全量列 + 密级直调）
    pub(crate) fn render_folio_schema_inspector(
        &self,
        card: &FolioTableCard,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_view = card.table_ref.is_view;
        let is_ext = card.table_ref.is_external;
        let is_pinned = card.is_pinned;
        let is_renaming = self.folio.renaming_table.as_ref() == Some(&card.table_ref);
        let is_editing_note = self.folio.editing_note_table.as_ref() == Some(&card.table_ref);

        let accent_bar = if card.has_secret_columns {
            pal.amber_warn
        } else if is_view {
            pal.pulse
        } else {
            pal.accent
        };

        let schema_label = if is_ext {
            format!("{}.{}", card.table_ref.catalog, card.table_ref.schema)
        } else if card.table_ref.schema == "main" {
            "默认分区".to_string()
        } else {
            card.table_ref.schema.clone()
        };
        let kind_label = if is_ext {
            "只读外联"
        } else if is_view {
            "SQL 视图"
        } else {
            "物理表"
        };

        let all_cols: Vec<SheetColumn> = if !card.columns.is_empty() {
            card.columns.clone()
        } else {
            card.preview_headers
                .iter()
                .enumerate()
                .map(|(i, h)| SheetColumn {
                    name: h.clone(),
                    data_type: card
                        .preview_types
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| "VARCHAR".into()),
                    is_numeric: card.preview_numeric.get(i).copied().unwrap_or(false),
                    sensitivity: if card.preview_secret.get(i).copied().unwrap_or(false) {
                        SensitivityLevel::Secret
                    } else {
                        SensitivityLevel::Public
                    },
                })
                .collect()
        };

        let total_cols = all_cols.len();
        let secret_cnt = all_cols
            .iter()
            .filter(|c| c.sensitivity == SensitivityLevel::Secret)
            .count();
        let num_cnt = all_cols.iter().filter(|c| c.is_numeric).count();
        let temp_cnt = all_cols
            .iter()
            .filter(|c| !c.is_numeric && c.is_temporal())
            .count();
        let text_cnt = total_cols.saturating_sub(num_cnt + temp_cnt);

        let col_q = self
            .folio
            .col_search_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let active_filter = self.folio.col_filter;

        let filtered_cols: Vec<(usize, SheetColumn)> = all_cols
            .into_iter()
            .enumerate()
            .filter(|(_, c)| match active_filter {
                FolioColFilter::All => true,
                FolioColFilter::Numeric => c.is_numeric,
                FolioColFilter::Temporal => !c.is_numeric && c.is_temporal(),
                FolioColFilter::Text => !c.is_numeric && !c.is_temporal(),
                FolioColFilter::Secret => c.sensitivity != SensitivityLevel::Public,
            })
            .filter(|(_, c)| {
                col_q.is_empty()
                    || matches_pinyin_text(&c.name, &col_q)
                    || c.data_type
                        .to_ascii_lowercase()
                        .contains(&col_q.to_ascii_lowercase())
            })
            .collect();

        let match_badge = if !col_q.is_empty() || active_filter != FolioColFilter::All {
            Some(format!("{}/{}", filtered_cols.len(), total_cols))
        } else {
            None
        };

        let denom = total_cols.max(1) as f32;
        let num_ratio = (num_cnt as f32) / denom;
        let temp_ratio = (temp_cnt as f32) / denom;
        let text_ratio = (text_cnt as f32) / denom;

        let tref_pin = card.table_ref.clone();
        let tref_rename = card.table_ref.clone();
        let tref_note = card.table_ref.clone();
        let note_existing = card.user_note.clone();
        let name_copy = card.table_ref.name.clone();
        let tref_open = card.table_ref.clone();
        let tref_sql = card.table_ref.clone();
        let tref_export = card.table_ref.clone();
        let tref_sens = card.table_ref.clone();

        // 本地目标分区列表（供检查舱内一键迁移分区）
        let mut local_schemas: Vec<String> = vec!["main".to_string()];
        for sc in &self.snapshot.schemas {
            if !sc.is_external && !local_schemas.contains(&sc.name) {
                local_schemas.push(sc.name.clone());
            }
        }
        let can_move = !is_ext && !is_view && local_schemas.len() > 1;
        let show_move_strip = can_move && self.folio.insp_move_open;

        let mut move_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        if show_move_strip {
            for (i, sc) in local_schemas.into_iter().enumerate() {
                let is_cur = sc == card.table_ref.schema;
                let disp = if sc == "main" {
                    "默认分区".to_string()
                } else {
                    sc.clone()
                };
                let tbl_mv = card.table_ref.clone();
                move_row = move_row.child(
                    div()
                        .id(("f-insp-mv-sc", i))
                        .px(px(7.5))
                        .py(px(2.5))
                        .rounded(px(5.5))
                        .bg(if is_cur {
                            pal.accent_soft
                        } else {
                            pal.surface_subtle
                        })
                        .border_1()
                        .border_color(if is_cur {
                            pal.accent_border
                        } else {
                            pal.border
                        })
                        .when(!is_cur, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(pal.surface_hover).border_color(pal.accent_border))
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    this.move_folio_table_to_schema(
                                        tbl_mv.clone(),
                                        sc.clone(),
                                        win,
                                        cx,
                                    );
                                }))
                        })
                        .text_size(px(10.5))
                        .font_weight(if is_cur {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if is_cur { pal.accent } else { pal.ink_secondary })
                        .child(disp),
                );
            }
        }

        // 构造表列清单行
        let mut col_rows = div().flex().flex_col();
        if filtered_cols.is_empty() {
            col_rows = col_rows.child(
                div()
                    .py(px(36.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(vec_icon(IconName::Search, 18.0, pal.ink_faint))
                    .child(
                        div()
                            .text_size(ts.caption)
                            .text_color(pal.ink_muted)
                            .child("未匹配到符合条件的表列"),
                    ),
            );
        } else {
            for (list_i, (orig_idx, col)) in filtered_cols.into_iter().enumerate() {
                let col_copy = col.name.clone();
                let raw_dtype = col.data_type.clone();
                let short_ty = col.short_type_badge();
                let ty_tint = if col.is_numeric {
                    pal.accent
                } else if col.is_temporal() {
                    pal.pulse
                } else {
                    pal.ink_muted
                };
                let (sens_lbl, sens_tint) = match col.sensitivity {
                    SensitivityLevel::Secret => ("涉密", pal.cinnabar_danger),
                    SensitivityLevel::Sensitive => ("敏感", pal.amber_warn),
                    SensitivityLevel::Public => ("公开", pal.ink_faint),
                };
                let next_sens = next_sensitivity_cycle(col.sensitivity);
                let sens_tbl = tref_sens.clone();
                let sens_col = col.name.clone();
                let col_tip = format!("{}\nDuckDB 类型：{}\n单击复制列名", col.name, raw_dtype);

                col_rows = col_rows.child(
                    div()
                        .min_h(px(36.0))
                        .px(px(12.0))
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(pal.hairline)
                        .when(list_i % 2 == 1, |d| d.bg(pal.grid().zebra))
                        .hover(|s| s.bg(pal.surface_hover))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(22.0))
                                .flex_shrink_0()
                                .font_family(mono_font_family())
                                .font_features(tabular_nums())
                                .text_size(px(10.0))
                                .text_color(pal.ink_faint)
                                .child(format!("{:02}", orig_idx + 1)),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("f-insp-col-{}", list_i)))
                                .flex_1()
                                .min_w_0()
                                .cursor_pointer()
                                .tooltip(move |w, cx| Tooltip::new(col_tip.clone()).build(w, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        col_copy.clone(),
                                    ));
                                    this.show_ephemeral_toast(
                                        format!("已复制列名「{}」", col_copy),
                                        cx,
                                    );
                                }))
                                .text_size(ts.caption)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .child(col.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(5.5))
                                .py(px(1.5))
                                .rounded(px(4.5))
                                .bg(ty_tint.opacity(if pal.is_dark { 0.16 } else { 0.10 }))
                                .text_size(px(9.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ty_tint)
                                .child(short_ty),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("f-insp-sens-{}", list_i)))
                                .flex_shrink_0()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(4.5))
                                .bg(if col.sensitivity == SensitivityLevel::Public {
                                    pal.surface_subtle
                                } else {
                                    sens_tint.opacity(if pal.is_dark { 0.22 } else { 0.13 })
                                })
                                .border_1()
                                .border_color(if col.sensitivity == SensitivityLevel::Public {
                                    pal.hairline
                                } else {
                                    sens_tint.opacity(0.42)
                                })
                                .when(!is_ext, |d| {
                                    d.cursor_pointer()
                                        .hover(|s| s.opacity(0.85))
                                        .tooltip(|w, cx| {
                                            Tooltip::new("点击切换空气锁密级（公开 → 敏感 → 涉密）")
                                                .build(w, cx)
                                        })
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetColumnSensitivity {
                                                    table: sens_tbl.clone(),
                                                    column: sens_col.clone(),
                                                    level: next_sens,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                })
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .text_size(px(9.5))
                                .font_weight(if col.sensitivity == SensitivityLevel::Public {
                                    FontWeight::NORMAL
                                } else {
                                    FontWeight::SEMIBOLD
                                })
                                .text_color(sens_tint)
                                .when(col.sensitivity == SensitivityLevel::Secret, |d| {
                                    d.child(vec_icon(IconName::LockKeyhole, 9.0, sens_tint))
                                })
                                .child(sens_lbl),
                        ),
                );
            }
        }

        div()
            .w(px(364.0))
            .flex_shrink_0()
            .h_full()
            .bg(pal.surface)
            .border_l_1()
            .border_color(pal.border_strong)
            .shadow(pal.card_shadow())
            .relative()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().w_full().h(px(2.0)).bg(accent_bar.opacity(0.72)))
            // 第一区：完整无截断表名铭牌 + 置顶 / 迁移分区 / 重命名 / 复制 / 自定义业务备注
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(14.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(8.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.5))
                                    .child(vec_icon(
                                        if is_ext {
                                            IconName::Link2
                                        } else if is_view {
                                            IconName::Eye
                                        } else {
                                            IconName::Table2
                                        },
                                        13.0,
                                        accent_bar,
                                    ))
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.5))
                                            .bg(pal.surface_subtle)
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_secondary)
                                            .child(schema_label),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.5))
                                            .bg(accent_bar
                                                .opacity(if pal.is_dark { 0.18 } else { 0.10 }))
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(accent_bar)
                                            .child(kind_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.5))
                                    // 置顶核心表
                                    .child(
                                        div()
                                            .id("f-insp-pin-btn")
                                            .cursor_pointer()
                                            .size(px(24.0))
                                            .rounded(px(6.0))
                                            .bg(if is_pinned {
                                                pal.amber_soft
                                            } else {
                                                Hsla::transparent_black()
                                            })
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .tooltip(move |w, cx| {
                                                Tooltip::new(if is_pinned {
                                                    "取消置顶"
                                                } else {
                                                    "置顶为核心表"
                                                })
                                                .build(w, cx)
                                            })
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.apply_action(
                                                    WorkbenchAction::TogglePinTable {
                                                        table: tref_pin.clone(),
                                                    },
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                            }))
                                            .child(vec_icon(
                                                if is_pinned {
                                                    IconName::PinOff
                                                } else {
                                                    IconName::Pin
                                                },
                                                12.0,
                                                if is_pinned {
                                                    pal.amber_warn
                                                } else {
                                                    pal.ink_muted
                                                },
                                            )),
                                    )
                                    .when(can_move, |d| {
                                        d.child(
                                            div()
                                                .id("f-insp-move-btn")
                                                .cursor_pointer()
                                                .size(px(24.0))
                                                .rounded(px(6.0))
                                                .bg(if show_move_strip {
                                                    pal.accent_soft
                                                } else {
                                                    Hsla::transparent_black()
                                                })
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|w, cx| {
                                                    Tooltip::new("迁移至其他分区").build(w, cx)
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.folio.insp_move_open =
                                                        !this.folio.insp_move_open;
                                                    cx.notify();
                                                }))
                                                .child(vec_icon(
                                                    IconName::FolderInput,
                                                    12.0,
                                                    if show_move_strip {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_secondary
                                                    },
                                                )),
                                        )
                                    })
                                    .when(!is_ext && !is_renaming, |d| {
                                        d.child(
                                            div()
                                                .id("f-insp-rename-btn")
                                                .cursor_pointer()
                                                .size(px(24.0))
                                                .rounded(px(6.0))
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|w, cx| {
                                                    Tooltip::new("重命名此表").build(w, cx)
                                                })
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.begin_table_rename(
                                                        tref_rename.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(
                                                    IconName::FilePenLine,
                                                    12.0,
                                                    pal.ink_secondary,
                                                )),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("f-insp-copy-name")
                                            .cursor_pointer()
                                            .size(px(24.0))
                                            .rounded(px(6.0))
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .tooltip(|w, cx| Tooltip::new("复制完整表名").build(w, cx))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    name_copy.clone(),
                                                ));
                                                this.show_ephemeral_toast(
                                                    format!("已复制完整表名「{}」", name_copy),
                                                    cx,
                                                );
                                            }))
                                            .child(vec_icon(
                                                IconName::Copy,
                                                12.0,
                                                pal.ink_secondary,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("f-insp-close")
                                            .cursor_pointer()
                                            .size(px(24.0))
                                            .rounded(px(6.0))
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .tooltip(|w, cx| {
                                                Tooltip::new("关闭结构检查舱 (ESC)").build(w, cx)
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.folio.inspected_table = None;
                                                this.folio.insp_move_open = false;
                                                cx.notify();
                                            }))
                                            .child(vec_icon(IconName::X, 13.0, pal.ink_muted)),
                                    ),
                            ),
                    )
                    // 完整无截断表名或原地重命名输入框
                    .child(if is_renaming {
                        self.render_inline_table_rename_editor("f-insp-rn", false, pal, ts, cx)
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .text_size(ts.title_md)
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.38))
                            .text_color(pal.ink_primary)
                            .child(card.table_ref.name.clone())
                            .into_any_element()
                    })
                    .when(show_move_strip, |d| {
                        d.child(
                            div()
                                .p(px(8.0))
                                .rounded(px(8.0))
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_muted)
                                        .child("一键迁移至目标分区（自动保留涉密标记与备注）"),
                                )
                                .child(move_row),
                        )
                    })
                    // 自定义业务备注（点击原地编辑）
                    .child(if is_editing_note {
                        div()
                            .w_full()
                            .h(px(28.0))
                            .px(px(7.0))
                            .rounded(px(6.5))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.accent)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        Input::new(&self.folio.note_input)
                                            .appearance(false)
                                            .cleanable(false),
                                    ),
                            )
                            .child(
                                div()
                                    .id("f-insp-note-ok")
                                    .cursor_pointer()
                                    .size(px(19.0))
                                    .rounded(px(4.5))
                                    .bg(pal.jade_soft)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.commit_table_note_edit(win, cx);
                                    }))
                                    .child(vec_icon(IconName::Check, 11.0, pal.jade_ok)),
                            )
                            .child(
                                div()
                                    .id("f-insp-note-cancel")
                                    .cursor_pointer()
                                    .size(px(19.0))
                                    .rounded(px(4.5))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.folio.editing_note_table = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 11.0, pal.ink_muted)),
                            )
                            .into_any_element()
                    } else {
                        let has_note = note_existing
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty());
                        let disp = note_existing
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| "+ 添加业务口径备注（支持展厅检索）".to_string());
                        div()
                            .id("f-insp-note-display")
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(6.5))
                            .bg(if has_note {
                                pal.surface_subtle
                            } else {
                                Hsla::transparent_black()
                            })
                            .border_1()
                            .border_color(if has_note {
                                pal.hairline
                            } else {
                                Hsla::transparent_black()
                            })
                            .hover(|s| s.bg(pal.surface_hover).border_color(pal.border))
                            .text_size(ts.micro)
                            .line_height(relative(1.38))
                            .text_color(if has_note {
                                pal.ink_secondary
                            } else {
                                pal.ink_faint
                            })
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.begin_table_note_edit(
                                    tref_note.clone(),
                                    note_existing.clone(),
                                    win,
                                    cx,
                                );
                            }))
                            .child(disp)
                            .into_any_element()
                    })
                    .when_some(card.provenance.clone(), |d, prov| {
                        d.child(
                            div()
                                .text_size(px(10.0))
                                .text_color(pal.ink_faint)
                                .line_height(relative(1.3))
                                .child(prov),
                        )
                    }),
            )
            // 第二区：精密体量遥测 + 字段类型光谱条
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(pal.surface_subtle)
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(Self::folio_inspector_metric(
                                "总行数",
                                format_cn_table_rows(card.row_count, is_view),
                                pal.ink_primary,
                                pal,
                                ts,
                            ))
                            .child(Self::folio_inspector_metric(
                                "总列数",
                                format!("{} 列", total_cols),
                                pal.accent,
                                pal,
                                ts,
                            ))
                            .child(Self::folio_inspector_metric(
                                "涉密列",
                                if secret_cnt > 0 {
                                    format!("{} 列", secret_cnt)
                                } else {
                                    "无".into()
                                },
                                if secret_cnt > 0 {
                                    pal.cinnabar_danger
                                } else {
                                    pal.jade_ok
                                },
                                pal,
                                ts,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.5))
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.0))
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(pal.border)
                                    .flex()
                                    .when(num_ratio > 0.0, |d| {
                                        d.child(
                                            div().h_full().w(relative(num_ratio)).bg(pal.accent),
                                        )
                                    })
                                    .when(temp_ratio > 0.0, |d| {
                                        d.child(
                                            div().h_full().w(relative(temp_ratio)).bg(pal.pulse),
                                        )
                                    })
                                    .when(text_ratio > 0.0, |d| {
                                        d.child(
                                            div()
                                                .h_full()
                                                .w(relative(text_ratio))
                                                .bg(pal.ink_faint),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_muted)
                                    .child(format!("数值 {}", num_cnt))
                                    .child(format!("日期 {}", temp_cnt))
                                    .child(format!("文本 {}", text_cnt)),
                            ),
                    ),
            )
            // 第三区：全量表列搜索 + 过滤胶囊 + 完整可滚列表
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(12.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(render_precision_search_box(
                        "f-insp-col-search",
                        &self.folio.col_search_input,
                        pal.accent,
                        match_badge,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(self.render_insp_col_filter_pill(
                                "f-cf-all",
                                "全部",
                                FolioColFilter::All,
                                pal.accent,
                                pal,
                                ts,
                                cx,
                            ))
                            .child(self.render_insp_col_filter_pill(
                                "f-cf-num",
                                "数值",
                                FolioColFilter::Numeric,
                                pal.accent,
                                pal,
                                ts,
                                cx,
                            ))
                            .child(self.render_insp_col_filter_pill(
                                "f-cf-date",
                                "日期",
                                FolioColFilter::Temporal,
                                pal.pulse,
                                pal,
                                ts,
                                cx,
                            ))
                            .child(self.render_insp_col_filter_pill(
                                "f-cf-txt",
                                "文本",
                                FolioColFilter::Text,
                                pal.ink_secondary,
                                pal,
                                ts,
                                cx,
                            ))
                            .child(self.render_insp_col_filter_pill(
                                "f-cf-sec",
                                "涉密",
                                FolioColFilter::Secret,
                                pal.cinnabar_danger,
                                pal,
                                ts,
                                cx,
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("f-insp-cols-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(col_rows),
                    ),
            )
            // 第四区：底栏精工主操作（打开数据表 / SQL 查表 / 导出）
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(12.0))
                    .bg(pal.surface_subtle)
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(
                        div()
                            .id("f-insp-open-table")
                            .cursor_pointer()
                            .flex_1()
                            .h(px(32.0))
                            .rounded(px(8.0))
                            .bg(pal.accent)
                            .hover(|s| s.opacity(0.92))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_fg)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.open_table_from_folio(tref_open.clone(), win, cx);
                            }))
                            .child(vec_icon(IconName::Table2, 13.0, pal.accent_fg))
                            .child("打开数据表"),
                    )
                    .child(
                        div()
                            .id("f-insp-open-sql")
                            .cursor_pointer()
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(ts.caption)
                            .text_color(pal.ink_primary)
                            .tooltip(|w, cx| Tooltip::new("打开并展开 SQL 编辑器").build(w, cx))
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.sheet.sql_pane_open = true;
                                this.open_table_from_folio(tref_sql.clone(), win, cx);
                            }))
                            .child(vec_icon(IconName::CodeXml, 12.5, pal.accent))
                            .child("SQL"),
                    )
                    .child(
                        div()
                            .id("f-insp-open-export")
                            .cursor_pointer()
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .bg(pal.jade_soft)
                            .border_1()
                            .border_color(pal.jade_ok.opacity(0.45))
                            .hover(|s| s.opacity(0.9))
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.jade_ok)
                            .tooltip(|w, cx| Tooltip::new("在导出工作台预演并导出此表").build(w, cx))
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.io.folio_export_selected.clear();
                                this.io.folio_export_selected.insert(tref_export.clone());
                                this.io.export_inspected_table = Some(tref_export.clone());
                                this.open_export_staging_stage(win, cx);
                            }))
                            .child(vec_icon(IconName::ArrowUpFromLine, 12.5, pal.jade_ok))
                            .child("导出"),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_insp_col_filter_pill(
        &self,
        id: &'static str,
        label: &'static str,
        target: FolioColFilter,
        tint: Hsla,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.folio.col_filter == target;
        div()
            .id(id)
            .cursor_pointer()
            .flex_1()
            .h(px(23.0))
            .rounded(px(6.0))
            .bg(if active {
                tint.opacity(if pal.is_dark { 0.22 } else { 0.13 })
            } else {
                pal.surface_subtle
            })
            .border_1()
            .border_color(if active {
                tint.opacity(0.45)
            } else {
                pal.hairline
            })
            .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.5))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(if active { tint } else { pal.ink_muted })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.folio.col_filter = target;
                cx.notify();
            }))
            .child(label)
    }

    fn folio_inspector_metric(
        label: &'static str,
        value: String,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
    ) -> Div {
        div()
            .flex_1()
            .px(px(9.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.hairline)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(pal.ink_muted)
                    .child(label),
            )
            .child(
                div()
                    .font_features(tabular_nums())
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tint)
                    .child(value),
            )
    }
}
