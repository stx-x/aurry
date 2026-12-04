//! 表格工作台 · SQL/Python 双引擎代码舱与 L2 修改预演对照舞台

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
use crate::workspace::{AurryWorkspace, CodeChamberMode};

impl AurryWorkspace {
    /// 极简纯净 SQL / Python 双引擎编辑器（切换与动作全部收敛于顶栏药丸，编辑区零多余栏位）
    pub(crate) fn render_sql_chamber(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editor_font =
            resolve_editor_font_family(&self.snapshot.settings.editor_font_family);
        let is_py = self.sheet.code_chamber_mode == CodeChamberMode::Python;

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
            // 核心代码编辑区（SQL / Python 各自独立保留草稿与光标，切换零丢失）
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .font_family(editor_font)
                    .text_size(ts.code)
                    .child(if is_py {
                        Editor::new(&self.sheet.python_editor)
                            .h(relative(1.0))
                            .bordered(false)
                            .into_any_element()
                    } else {
                        Editor::new(&self.sheet.sql_editor)
                            .h(relative(1.0))
                            .bordered(false)
                            .into_any_element()
                    }),
            )
            // SQL 模式：报错横条（零多余占位，仅出错时附带克制的一键 AI 修复文字入口）
            .when(!is_py, |el| {
                el.when_some(self.sheet.last_sql_error.clone(), |el, err_msg| {
                    let err_for_ai = err_msg.clone();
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
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id("sql-err-ai-fix")
                                            .cursor_pointer()
                                            .px(px(6.5))
                                            .py(px(1.5))
                                            .rounded(px(4.5))
                                            .hover(|s| s.bg(pal.surface.opacity(0.6)))
                                            .flex()
                                            .items_center()
                                            .gap(px(3.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.cinnabar_danger)
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                let cur_sql = this
                                                    .sheet
                                                    .sql_editor
                                                    .read(cx)
                                                    .value()
                                                    .to_string();
                                                let prompt = format!(
                                                    "请帮我诊断并修复这段 DuckDB SQL 报错：\n错误：{}\n```sql\n{}\n```",
                                                    err_for_ai,
                                                    cur_sql.trim()
                                                );
                                                if this.snapshot.stage != aurry_proto::SpatialStage::AgentSpace {
                                                    this.toggle_immersive_agent_mode(win, cx);
                                                }
                                                this.handle_omni_submit(&prompt, win, cx);
                                            }))
                                            .child(vec_icon(
                                                IconName::Sparkles,
                                                10.5,
                                                pal.cinnabar_danger,
                                            ))
                                            .child("AI 修复"),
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
                            ),
                    )
                })
            })
            // Python 模式：实时运行态进度条 + 本地沙箱运行回执控制台
            .when(is_py && self.sheet.python_running, |el| {
                let elapsed_lbl = self
                    .sheet.python_started_at
                    .map(|t| {
                        let s = t.elapsed().as_secs_f32();
                        if s < 10.0 {
                            format!("{:.1}s", s)
                        } else {
                            format!("{:.0}s", s)
                        }
                    })
                    .unwrap_or_else(|| "0.0s".to_string());
                el.child(
                    div()
                        .w_full()
                        .px(px(11.0))
                        .py(px(6.5))
                        .rounded(px(8.0))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent_border)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(div().size(px(7.0)).rounded_full().bg(pal.accent))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent)
                                        .child("Python 剧本执行中（含底层 DuckDB 计算）…"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_secondary)
                                        .child(elapsed_lbl),
                                ),
                        )
                        .child(
                            div()
                                .id("cancel-py-chamber-btn")
                                .cursor_pointer()
                                .h(px(20.0))
                                .px(px(9.0))
                                .rounded_full()
                                .bg(pal.cinnabar_soft)
                                .border_1()
                                .border_color(pal.cinnabar_danger)
                                .hover(|s| {
                                    s.bg(pal.cinnabar_danger).text_color(pal.cinnabar_fg)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.cinnabar_danger)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_active_heavy_op(cx);
                                }))
                                .child("停止运行"),
                        ),
                )
            })
            .when(is_py && !self.sheet.python_running, |el| {
                el.when_some(self.sheet.last_python_output.clone(), |el, res| {
                    let accent_col = if res.ok {
                        pal.jade_ok
                    } else {
                        pal.cinnabar_danger
                    };
                    let copy_out = if res.stdout.is_empty() {
                        res.summary.clone()
                    } else {
                        res.stdout.clone()
                    };
                    el.child(
                        div()
                            .w_full()
                            .max_h(px(220.0))
                            .rounded(px(8.0))
                            .bg(if res.ok {
                                pal.surface_subtle
                            } else {
                                pal.cinnabar_soft
                            })
                            .border_1()
                            .border_color(if res.ok {
                                pal.hairline
                            } else {
                                pal.cinnabar_danger
                            })
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(4.5))
                                    .border_b_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .bg(accent_col),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(accent_col)
                                                    .child(if res.ok {
                                                        format!(
                                                            "{} · {}ms",
                                                            res.summary, res.elapsed_ms
                                                        )
                                                    } else {
                                                        res.summary.clone()
                                                    }),
                                            )
                                            .when(!res.created_tables.is_empty(), |row| {
                                                let first_tbl = res.created_tables[0].0.clone();
                                                let lbl = res.created_tables.iter().map(|(n, r)| format!("{}({}行)", n, r)).collect::<Vec<_>>().join("、");
                                                row.child(
                                                    div()
                                                        .id("py-created-tbl-jump").cursor_pointer()
                                                        .px(px(6.0)).py(px(1.0)).rounded(px(4.0))
                                                        .bg(pal.jade_soft).hover(|s| s.opacity(0.82))
                                                        .text_size(px(9.5)).text_color(pal.jade_ok)
                                                        .on_click(cx.listener(move |this, _, win, cx| {
                                                            if let Some(c) = this.snapshot.folio_cards.iter().find(|c| c.table_ref.name == first_tbl).cloned() {
                                                                this.open_table_from_folio(c.table_ref, win, cx);
                                                            }
                                                        }))
                                                        .child(format!("新表: {} ↗", lbl)),
                                                )
                                            })
                                            .when(!res.exported_files.is_empty(), |row| {
                                                let exp_paths = res.exported_files.clone();
                                                row.child(
                                                    div()
                                                        .id("py-exported-files-reveal").cursor_pointer()
                                                        .px(px(6.0)).py(px(1.0)).rounded(px(4.0))
                                                        .bg(pal.accent_soft).hover(|s| s.opacity(0.82))
                                                        .text_size(px(9.5)).text_color(pal.accent)
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            if let Some(p) = exp_paths.first() {
                                                                cx.reveal_path(std::path::Path::new(p));
                                                                cx.write_to_clipboard(ClipboardItem::new_string(exp_paths.join("\n")));
                                                                this.show_ephemeral_toast(format!("已定位并复制路径：{}", p), cx);
                                                            }
                                                        }))
                                                        .child(format!("已导出 {} 份 ↗", res.exported_files.len())),
                                                )
                                            })
                                            .when(res.charts_count > 0, |row| {
                                                row.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(pal.pulse_soft)
                                                        .text_size(px(9.5))
                                                        .text_color(pal.pulse)
                                                        .child(format!(
                                                            "图表 {} 张",
                                                            res.charts_count
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .id("copy-py-console-out")
                                                    .cursor_pointer()
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .hover(|s| s.text_color(pal.ink_primary))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    copy_out.clone(),
                                                                ),
                                                            );
                                                            this.show_ephemeral_toast(
                                                                "已复制 Python 输出",
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child("复制"),
                                            )
                                            .child(
                                                div()
                                                    .id("dismiss-py-out")
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.sheet.last_python_output = None;
                                                        cx.notify();
                                                    }))
                                                    .child(vec_icon(
                                                        IconName::X,
                                                        11.5,
                                                        pal.ink_muted,
                                                    )),
                                            ),
                                    ),
                            )
                            .when(!res.stdout.trim().is_empty(), |box_el| {
                                box_el.child(
                                    div()
                                        .id("py-console-scroll")
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .font_family(mono_font_family())
                                        .text_size(px(11.0))
                                        .line_height(relative(1.48))
                                        .text_color(if res.ok {
                                            pal.ink_secondary
                                        } else {
                                            pal.cinnabar_danger
                                        })
                                        .child(res.stdout),
                                )
                            }),
                    )
                })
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
