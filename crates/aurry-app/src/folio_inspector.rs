//! 库表空间状态舱与通用原地重命名原语（精简极净版：仅保留不可少的状态与交互）

use aurry_proto::{FolioTableCard, SensitivityLevel, TableRef, WorkbenchAction};
use aurry_storage::cn_format::{compare_zh_pinyin, format_cn_table_rows, matches_pinyin_text};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::vec_icon;
use crate::workspace::AurryWorkspace;

/// 库表名录极简排序策略（默认最近序 → 拼音序 → 行数序）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FolioSortMode {
    #[default]
    Default,
    NamePinyin,
    RowsDesc,
}

impl FolioSortMode {
    pub(crate) fn label_cn(self) -> &'static str {
        match self {
            Self::Default => "默认序",
            Self::NamePinyin => "按表名",
            Self::RowsDesc => "按行数",
        }
    }

    pub(crate) fn cycle_next(self) -> Self {
        match self {
            Self::Default => Self::NamePinyin,
            Self::NamePinyin => Self::RowsDesc,
            Self::RowsDesc => Self::Default,
        }
    }

    pub(crate) fn sort_cards(self, cards: &mut [FolioTableCard]) {
        match self {
            Self::Default => {}
            Self::NamePinyin => {
                cards.sort_by(|a, b| compare_zh_pinyin(&a.table_ref.name, &b.table_ref.name));
            }
            Self::RowsDesc => {
                cards.sort_by(|a, b| {
                    b.row_count
                        .cmp(&a.row_count)
                        .then_with(|| compare_zh_pinyin(&a.table_ref.name, &b.table_ref.name))
                });
            }
        }
    }
}

/// 数据表单元格完整值透视弹窗快照（支持超长文本、JSON 自动格式化与一键复制）
#[derive(Debug, Clone)]
pub(crate) struct InspectedCellSnapshot {
    pub(crate) column_name: String,
    pub(crate) data_type: String,
    pub(crate) row_number_1based: u64,
    pub(crate) raw_value: String,
    pub(crate) is_null: bool,
    pub(crate) is_secret: bool,
}

/// 库表空间与表格穿梭精简状态舱（零冗余字段）
pub(crate) struct FolioDomainState {
    /// 右境全息标本观察舱当前聚焦的表
    pub(crate) selected_table: Option<TableRef>,
    /// 宽表字段图谱内联筛选框
    pub(crate) col_search_input: Entity<InputState>,
    /// 名录排序模式
    pub(crate) sort_mode: FolioSortMode,
    /// 原地内联重命名态（复用于 Folio 标本舱标题与 Sheet 顶栏表名）
    pub(crate) renaming_table: Option<TableRef>,
    pub(crate) rename_input: Entity<InputState>,
    pub(crate) rename_error: Option<String>,
    pub(crate) rename_submitting: bool,
    /// Sheet 现有顶栏表名点击展开的零占空瞬时切表浮窗
    pub(crate) sheet_switcher_open: bool,
    pub(crate) sheet_switcher_input: Entity<InputState>,
    /// 数据表单元格超长文本 / JSON 完整透视浮层
    pub(crate) inspected_cell: Option<InspectedCellSnapshot>,
}

impl FolioDomainState {
    pub(crate) fn init_for_workspace(
        window: &mut Window,
        cx: &mut Context<AurryWorkspace>,
    ) -> Self {
        let col_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("筛字段名或拼音…"));
        let rename_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入新表名，回车确认"));
        let sheet_switcher_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜表名、列名或拼音直达…"));

        for ent in [&col_search_input, &sheet_switcher_input] {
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

        Self {
            selected_table: None,
            col_search_input,
            sort_mode: FolioSortMode::Default,
            renaming_table: None,
            rename_input,
            rename_error: None,
            rename_submitting: false,
            sheet_switcher_open: false,
            sheet_switcher_input,
            inspected_cell: None,
        }
    }
}

/// 构造统一的表完整身份悬浮提示
pub(crate) fn format_full_table_tooltip(card: &FolioTableCard) -> String {
    let scope = if card.table_ref.is_external {
        format!("外联 · {}.{}", card.table_ref.catalog, card.table_ref.schema)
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
    if let Some(ref prov) = card.provenance
        && !prov.trim().is_empty()
    {
        lines.push(prov.trim().to_string());
    }
    lines.join("\n")
}

/// 搜索词非空且非表名命中时，返回首个命中的列名
pub(crate) fn first_matching_column_name(card: &FolioTableCard, query: &str) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    if matches_pinyin_text(&card.table_ref.name, query)
        || matches_pinyin_text(&card.table_ref.schema, query)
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

pub(crate) fn next_sensitivity_cycle(cur: SensitivityLevel) -> SensitivityLevel {
    match cur {
        SensitivityLevel::Public => SensitivityLevel::Sensitive,
        SensitivityLevel::Sensitive => SensitivityLevel::Secret,
        SensitivityLevel::Secret => SensitivityLevel::Public,
    }
}

impl AurryWorkspace {
    /// 选中右境全息标本舱展示的数据表（清空上一张表的字段搜索词）
    pub(crate) fn select_folio_specimen(
        &mut self,
        table: TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.folio.selected_table.as_ref() != Some(&table) {
            self.folio.selected_table = Some(table);
            self.folio
                .col_search_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            cx.notify();
        }
    }

    /// 激活指定表的原地内联重命名模式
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
        self.folio.selected_table = Some(table.clone());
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

    /// 校验并原子提交表重命名（无损延续涉密分级与来源血缘）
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

        if self.folio.selected_table.as_ref() == Some(&target) {
            self.folio.selected_table = Some(renamed_ref.clone());
        }
        if self.io.folio_export_selected.remove(&target) {
            self.io.folio_export_selected.insert(renamed_ref.clone());
        }
        if self.io.export_inspected_table.as_ref() == Some(&target) {
            self.io.export_inspected_table = Some(renamed_ref);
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
        self.show_ephemeral_toast(format!("已重命名为「{}」", toast_name), cx);
    }

    /// 通用精工原地重命名编辑器（复用于 Folio 标本舱标题与 Sheet 顶栏）
    pub(crate) fn render_inline_table_rename_editor(
        &self,
        id_prefix: &'static str,
        compact: bool,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let err_msg = self.folio.rename_error.clone();
        let h_px = if compact { 26.0 } else { 34.0 };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .h(px(h_px))
                    .px(px(9.0))
                    .rounded(px(8.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(if err_msg.is_some() {
                        pal.cinnabar_danger
                    } else {
                        pal.accent
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div().flex_1().min_w_0().child(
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
                            .size(px(21.0))
                            .rounded(px(5.0))
                            .bg(pal.jade_soft)
                            .hover(|s| s.bg(pal.jade_ok.opacity(0.28)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|w, cx| Tooltip::new("确认 (Enter)").build(w, cx))
                            .on_click(cx.listener(|this, _, win, cx| {
                                cx.stop_propagation();
                                this.commit_table_rename(win, cx);
                            }))
                            .child(vec_icon(IconName::Check, 11.5, pal.jade_ok)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{}-cancel", id_prefix)))
                            .cursor_pointer()
                            .flex_shrink_0()
                            .size(px(21.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|w, cx| Tooltip::new("取消 (ESC)").build(w, cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.cancel_table_rename(cx);
                            }))
                            .child(vec_icon(IconName::X, 11.5, pal.ink_muted)),
                    ),
            )
            .when_some(err_msg, |d, msg| {
                d.child(
                    div()
                        .px(px(4.0))
                        .text_size(px(10.5))
                        .text_color(pal.cinnabar_danger)
                        .child(msg),
                )
            })
    }
}
