//! 企业级库表目录检查舱（Schema Inspector Drawer）、全局表原地重命名与目录排序控制面
//!
//! 设计原则：专业 · 强大 · 克制
//! - 默认零占空；点击任意表的「N 列」徽标、悬停「看列」图标或右键「查看表结构」时，右侧平滑呈现 `364px` 精密检查舱；
//! - 完整表名无任何截断（支持多行自然折行）+ 原地内联重命名（带重名冲突校验与空气锁元数据无损迁移）；
//! - 0 ms 瞬开全量表列（支持列名与中文拼音检索、类型/涉密快捷过滤、单击复制列名、原地切换空气锁密级）。

use aurry_proto::{FolioTableCard, SensitivityLevel, SheetColumn, TableRef, WorkbenchAction};
use aurry_storage::cn_format::{
    compare_zh_pinyin, format_cn_table_rows, matches_pinyin_text,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, render_precision_search_box, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

/// 库表展厅排序策略（克制单键循环切换，零冗余弹窗）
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
            Self::ColsDesc => {
                cards.sort_by(|a, b| {
                    b.column_count
                        .cmp(&a.column_count)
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

/// 库表展厅交互状态舱（收纳右侧检查舱、原地重命名与排序状态，严守顶层字段预算）
pub(crate) struct FolioDomainState {
    pub(crate) inspected_table: Option<TableRef>,
    pub(crate) col_search_input: Entity<InputState>,
    pub(crate) col_filter: FolioColFilter,
    pub(crate) sort_mode: FolioSortMode,
    pub(crate) renaming_table: Option<TableRef>,
    pub(crate) rename_input: Entity<InputState>,
    pub(crate) rename_error: Option<String>,
    pub(crate) rename_submitting: bool,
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

        cx.subscribe_in(
            &col_search_input,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();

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
            inspected_table: None,
            col_search_input,
            col_filter: FolioColFilter::All,
            sort_mode: FolioSortMode::Default,
            renaming_table: None,
            rename_input,
            rename_error: None,
            rename_submitting: false,
        }
    }
}

/// 构造统一的表完整身份悬浮提示（完整分区、完整表名、类型与数据血缘，彻底告别截断失明）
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
            cx.notify();
            return;
        }
        self.folio.inspected_table = Some(table);
        self.folio.col_filter = FolioColFilter::All;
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

    /// 校验并原子提交表重命名（同步刷新右侧检查舱锚点与批量导出选中态，零状态失步）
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

        // 同分区重名实时前置校验（大小写不敏感）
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

        // 同步跟进所有前端引用锚点（右侧检查舱 + 导出清单）
        if self.folio.inspected_table.as_ref() == Some(&target) {
            self.folio.inspected_table = Some(renamed_ref.clone());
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
        self.show_ephemeral_toast(format!("已将表重命名为「{}」（涉密标记与来源已自动保留）", toast_name), cx);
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

    /// 旗舰右侧「结构检查舱（Schema Inspector Drawer）」（364px 宽，0 ms 展示完整表名 + 全量表列 + 空气锁密级直调）
    pub(crate) fn render_folio_schema_inspector(
        &self,
        card: &FolioTableCard,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_view = card.table_ref.is_view;
        let is_ext = card.table_ref.is_external;
        let is_renaming = self.folio.renaming_table.as_ref() == Some(&card.table_ref);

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

        // 优先使用全量 `card.columns`；兼容旧快照回退至 `preview_headers`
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
                    || c.data_type.to_ascii_lowercase().contains(&col_q.to_ascii_lowercase())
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

        let tref_rename = card.table_ref.clone();
        let name_copy = card.table_ref.name.clone();
        let tref_open = card.table_ref.clone();
        let tref_sql = card.table_ref.clone();
        let tref_export = card.table_ref.clone();
        let tref_sens = card.table_ref.clone();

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
                let col_tip = format!(
                    "{}\nDuckDB 类型：{}\n单击复制列名",
                    col.name, raw_dtype
                );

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
                        // 1-based 等宽列号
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
                        // 完整列名（允许优雅换行，点击一键复制）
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
                        // 数据类型微标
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
                        // 空气锁密级徽标（本地表可直接点击切换 公开 ⇄ 敏感 ⇄ 涉密！）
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
            // 顶部极细资产语义光丝
            .child(div().w_full().h(px(2.0)).bg(accent_bar.opacity(0.72)))
            // 第一区：完整无截断表名铭牌 + 原地重命名 + 血缘来源
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(14.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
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
                                            .bg(accent_bar.opacity(if pal.is_dark { 0.18 } else { 0.10 }))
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
                                    .gap(px(3.0))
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
                                                    12.5,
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
                                            .tooltip(|w, cx| Tooltip::new("关闭结构检查舱 (ESC)").build(w, cx))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.folio.inspected_table = None;
                                                cx.notify();
                                            }))
                                            .child(vec_icon(IconName::X, 13.0, pal.ink_muted)),
                                    ),
                            ),
                    )
                    // 完整无截断表名（支持多行自然显示）或原地重命名输入框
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
                    .when_some(card.provenance.clone(), |d, prov| {
                        d.child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.ink_muted)
                                .line_height(relative(1.35))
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
                                        d.child(div().h_full().w(relative(num_ratio)).bg(pal.accent))
                                    })
                                    .when(temp_ratio > 0.0, |d| {
                                        d.child(div().h_full().w(relative(temp_ratio)).bg(pal.pulse))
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
