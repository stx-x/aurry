//! 表格工作台 · 纯净 SQL 代码舱与 L2 修改预演对照舞台

use std::ops::Range;

use aurry_proto::{MutationKind, MutationPreview, WorkbenchAction};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Editor;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sheet_view::{BOTTOM_OVERSCROLL_ROWS, ROW_NUM_GUTTER_WIDTH};
use crate::ui_kit::{mono_font_family, resolve_editor_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 极简纯净 SQL 代码舱（动作全部收敛于顶栏药丸，编辑区零多余栏位）
    pub(crate) fn render_sql_chamber(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editor_font =
            resolve_editor_font_family(&self.snapshot.settings.editor_font_family);

        div()
            .size_full()
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .px(px(10.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .font_family(editor_font)
                    .text_size(ts.code)
                    .child(
                        Editor::new(&self.sheet.sql_editor)
                            .h(relative(1.0))
                            .bordered(false),
                    ),
            )
            .when_some(self.sheet.last_sql_error.clone(), |el, err_msg| {
                el.child(
                    div()
                        .px(px(11.0))
                        .py(px(5.0))
                        .rounded(px(6.5))
                        .bg(pal.cinnabar_soft)
                        .border_1()
                        .border_color(pal.cinnabar_danger)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .font_family(mono_font_family())
                        .text_size(ts.micro)
                        .text_color(pal.cinnabar_danger)
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(vec_icon(
                                    IconName::TriangleAlert,
                                    12.5,
                                    pal.cinnabar_danger,
                                ))
                                .child(err_msg),
                        )
                        .child(
                            div()
                                .id("dismiss-sql-err")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sheet.last_sql_error = None;
                                    cx.notify();
                                }))
                                .child(vec_icon(IconName::X, 12.0, pal.cinnabar_danger)),
                        ),
                )
            })
    }

    /// 原地修改预演审阅视图（全中文 + 双向常驻滚动条）
    pub(crate) fn render_mutation_diff_stage(
        &self,
        preview: MutationPreview,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let kind_label = match preview.kind {
            MutationKind::Update => format!(
                "修改预演 · {}（共 {} 行受影响）",
                preview.target_table.name, preview.updated_rows
            ),
            MutationKind::Delete => format!(
                "删除预演 · {}（共 {} 行待移除）",
                preview.target_table.name, preview.deleted_rows
            ),
        };

        let suggested_new_table = format!("{}_修改版", preview.target_table.name);
        let cols = preview.columns.clone();
        let diff_rows = preview.diff_rows.clone();
        let row_count = diff_rows.len();

        let empty_sample: Vec<Vec<Option<String>>> = Vec::new();
        let col_px_widths: Vec<f32> = cols
            .iter()
            .enumerate()
            .map(|(i, c)| (self.effective_col_width(c, &empty_sample, i) + 20.0).clamp(132.0, 360.0))
            .collect();
        let cols_total_w: f32 = col_px_widths.iter().sum::<f32>();

        let cols_for_rows = cols.clone();
        let widths_for_rows = col_px_widths.clone();
        let h_handle_for_rows = self.sheet.diff_h_scroll_handle.clone();
        let sb_size = Scrollbar::width();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(18.0))
                    .py(px(9.0))
                    .bg(pal.amber_soft)
                    .border_b_1()
                    .border_color(pal.amber_warn)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(vec_icon(
                                IconName::GitCompareArrows,
                                15.0,
                                pal.amber_warn,
                            ))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(kind_label),
                            )
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_muted)
                                    .child(format!("{} 毫秒", preview.elapsed_ms)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("diff-cancel-btn")
                                    .cursor_pointer()
                                    .px(px(11.0))
                                    .py(px(4.5))
                                    .rounded(px(6.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| s.border_color(pal.border_strong))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::CancelPendingMutation,
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::X, 12.0, pal.ink_secondary))
                                    .child("放弃"),
                            )
                            .child(
                                div()
                                    .id("diff-save-as-new-btn")
                                    .cursor_pointer()
                                    .px(px(11.5))
                                    .py(px(4.5))
                                    .rounded(px(6.5))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.bg(pal.accent_soft))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let tbl_name = suggested_new_table.clone();
                                        this.apply_action(
                                            WorkbenchAction::MaterializePendingMutationAsTable {
                                                new_name: tbl_name.clone(),
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.show_ephemeral_toast(
                                            format!("已另存为新表 {}", tbl_name),
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::TableProperties, 12.5, pal.accent))
                                    .child("另存新表"),
                            )
                            .child(
                                div()
                                    .id("diff-commit-btn")
                                    .cursor_pointer()
                                    .px(px(13.0))
                                    .py(px(4.5))
                                    .rounded(px(6.5))
                                    .bg(pal.jade_ok)
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.jade_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::CommitPendingMutation,
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.show_ephemeral_toast("变更已提交，随时可撤回", cx);
                                    }))
                                    .child(vec_icon(IconName::Check, 12.5, pal.jade_fg))
                                    .child("确认生效"),
                            ),
                    ),
            )
            .child(if row_count == 0 {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(pal.ink_muted)
                    .child("本次操作未影响任何数据行")
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .bg(pal.surface)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(ts.header_height)
                            .w_full()
                            .pr(sb_size)
                            .flex_shrink_0()
                            .bg(pal.surface_subtle)
                            .border_b_1()
                            .border_color(pal.border)
                            .flex()
                            .child(
                                div()
                                    .w(px(ROW_NUM_GUTTER_WIDTH))
                                    .h_full()
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .border_r_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .font_family(mono_font_family())
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_faint)
                                    .child("#"),
                            )
                            .child(
                                div()
                                    .id("diff-head-hscroll")
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_x_scroll()
                                    .track_scroll(&self.sheet.diff_h_scroll_handle)
                                    .child(
                                        div()
                                            .w(px(cols_total_w))
                                            .h_full()
                                            .flex()
                                            .children(cols.iter().enumerate().map(|(i, col)| {
                                                div()
                                                    .w(px(col_px_widths[i]))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .px(px(11.0))
                                                    .border_r_1()
                                                    .border_color(pal.border)
                                                    .flex()
                                                    .items_center()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.ink_primary)
                                                    .child(col.name.clone())
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .pr(sb_size)
                            .pb(sb_size)
                            .child(
                                uniform_list(
                                    "sheet-diff-virtual-list",
                                    row_count + BOTTOM_OVERSCROLL_ROWS,
                                    move |range: Range<usize>, _win, _cx| {
                                        let sx = h_handle_for_rows.offset().x;
                                        range
                                            .map(|idx| {
                                                if idx >= row_count {
                                                    return div().h(ts.row_height).w_full();
                                                }
                                                let drow = &diff_rows[idx];
                                                let is_del = drow.is_deleted;
                                                div()
                                                    .h(ts.row_height)
                                                    .w_full()
                                                    .border_b_1()
                                                    .border_color(pal.hairline)
                                                    .bg(if is_del {
                                                        pal.cinnabar_soft
                                                    } else {
                                                        pal.surface
                                                    })
                                                    .flex()
                                                    .child(
                                                        div()
                                                            .w(px(ROW_NUM_GUTTER_WIDTH))
                                                            .h_full()
                                                            .flex_shrink_0()
                                                            .px(px(10.0))
                                                            .border_r_1()
                                                            .border_color(pal.border)
                                                            .flex()
                                                            .items_center()
                                                            .justify_end()
                                                            .font_features(tabular_nums())
                                                            .text_size(ts.micro)
                                                            .text_color(if is_del {
                                                                pal.cinnabar_danger
                                                            } else {
                                                                pal.ink_muted
                                                            })
                                                            .child(drow.ordinal.to_string()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .h_full()
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .ml(sx)
                                                                    .w(px(cols_total_w))
                                                                    .h_full()
                                                                    .flex()
                                                                    .children(
                                                                        cols_for_rows
                                                                            .iter()
                                                                            .enumerate()
                                                                            .map(|(c_i, col)| {
                                                                                let cell =
                                                                                    &drow.cells[c_i];
                                                                                let w =
                                                                                    widths_for_rows
                                                                                        [c_i];
                                                                                let old_txt = cell
                                                                                    .old_val
                                                                                    .clone()
                                                                                    .unwrap_or_else(
                                                                                        || {
                                                                                            "—".into()
                                                                                        },
                                                                                    );
                                                                                let new_txt = cell
                                                                                    .new_val
                                                                                    .clone()
                                                                                    .unwrap_or_else(
                                                                                        || {
                                                                                            "—".into()
                                                                                        },
                                                                                    );
                                                                                div()
                                                                                    .w(px(w))
                                                                                    .h_full()
                                                                                    .flex_shrink_0()
                                                                                    .px(px(11.0))
                                                                                    .border_r_1()
                                                                                    .border_color(
                                                                                        pal.hairline,
                                                                                    )
                                                                                    .when(
                                                                                        cell.changed,
                                                                                        |d| {
                                                                                            d.bg(pal
                                                                                                .jade_soft)
                                                                                        },
                                                                                    )
                                                                                    .overflow_hidden()
                                                                                    .flex()
                                                                                    .items_center()
                                                                                    .gap(px(5.0))
                                                                                    .when(
                                                                                        col.is_numeric,
                                                                                        |d| {
                                                                                            d.justify_end()
                                                                                                .font_features(
                                                                                                    tabular_nums(),
                                                                                                )
                                                                                        },
                                                                                    )
                                                                                    .child(
                                                                                        if is_del {
                                                                                            div()
                                                                                                .text_size(ts.cell)
                                                                                                .text_color(pal.cinnabar_danger)
                                                                                                .child(old_txt)
                                                                                                .into_any_element()
                                                                                        } else if cell.changed {
                                                                                            div()
                                                                                                .flex()
                                                                                                .items_center()
                                                                                                .gap(px(5.0))
                                                                                                .child(
                                                                                                    div()
                                                                                                        .text_size(ts.caption)
                                                                                                        .text_color(pal.ink_muted)
                                                                                                        .child(old_txt),
                                                                                                )
                                                                                                .child(vec_icon(
                                                                                                    IconName::ArrowRight,
                                                                                                    11.0,
                                                                                                    pal.jade_ok,
                                                                                                ))
                                                                                                .child(
                                                                                                    div()
                                                                                                        .text_size(ts.cell)
                                                                                                        .font_weight(FontWeight::SEMIBOLD)
                                                                                                        .text_color(pal.jade_ok)
                                                                                                        .child(new_txt),
                                                                                                )
                                                                                                .into_any_element()
                                                                                        } else {
                                                                                            div()
                                                                                                .text_size(ts.cell)
                                                                                                .text_color(pal.ink_secondary)
                                                                                                .child(old_txt)
                                                                                                .into_any_element()
                                                                                        },
                                                                                    )
                                                                            }),
                                                                    ),
                                                            ),
                                                    )
                                            })
                                            .collect()
                                    },
                                )
                                .track_scroll(&self.sheet.diff_scroll_handle)
                                .size_full(),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .w(sb_size)
                            .h(ts.header_height - px(1.0))
                            .bg(pal.surface_subtle)
                            .border_l_1()
                            .border_color(pal.hairline),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(ts.header_height)
                            .right_0()
                            .bottom(sb_size)
                            .w(sb_size)
                            .bg(pal.surface_subtle)
                            .border_l_1()
                            .border_color(pal.hairline)
                            .child(
                                Scrollbar::vertical(&self.sheet.diff_scroll_handle)
                                    .viewport_from_layout()
                                    .mode(ScrollbarMode::Always)
                                    .max_fps(120),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(ROW_NUM_GUTTER_WIDTH))
                            .right(sb_size)
                            .bottom_0()
                            .h(sb_size)
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_color(pal.hairline)
                            .child(
                                Scrollbar::horizontal(&self.sheet.diff_h_scroll_handle)
                                    .viewport_from_layout()
                                    .mode(ScrollbarMode::Always)
                                    .max_fps(120),
                            ),
                    )
                    // 左下角与右下角精密收口，消除 # 列与双滚动条交汇处的露白断层
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .bottom_0()
                            .w(px(ROW_NUM_GUTTER_WIDTH))
                            .h(sb_size)
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_color(pal.hairline)
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .bottom_0()
                                    .w(px(1.0))
                                    .bg(pal.border),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .bottom_0()
                            .w(sb_size)
                            .h(sb_size)
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_l_1()
                            .border_color(pal.hairline),
                    )
                    .into_any_element()
            })
    }
}
