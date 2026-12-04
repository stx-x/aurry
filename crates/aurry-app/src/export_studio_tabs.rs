//! 导出工作台中栏三大实时交互画布：
//! 1. `实时预演` — 120 FPS WYSIWYG 数据预演网格（同步呈现列排除/隐藏、别名、逐列柔化/置空/明文与行数上限）
//! 2. `字段与脱敏` — 全宽逐列导出规划器（勾选裁剪、原地列别名、4 态逐列脱敏覆盖、样本实效预览与批处理）
//! 3. `交付蓝图` — 导出前产物树 + 主动风险预警（Excel 104.8 万行上限 / 明文涉密提醒与一键修复）+ 导出后翡翠回执卡

use std::ops::Range;
use std::sync::Arc;

use aurry_proto::{
    ExportColumnMaskMode, ExportColumnPlan, ExportCsvEncoding, ExportFormat, ExportJsonStyle,
    ExportOptions, FolioTableCard, SensitivityLevel, SheetColumn, SheetPage,
};
use aurry_storage::cn_format::{format_cn_rows, soften_secret_preview, visual_char_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode, ScrollableElement as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sheet_view::ROW_NUM_GUTTER_WIDTH;
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;
use crate::workspace_io_studio::ExportCenterTab;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewMaskEffect {
    Plaintext,
    SoftMask,
    BlankOut,
}

pub(crate) fn resolved_export_plan<'a>(
    plans: Option<&'a [ExportColumnPlan]>,
    col: &SheetColumn,
) -> Option<&'a ExportColumnPlan> {
    plans.and_then(|list| list.iter().find(|p| p.source_name == col.name))
}

pub(crate) fn effective_export_mask(
    col: &SheetColumn,
    plan: Option<&ExportColumnPlan>,
    global_mask: bool,
) -> PreviewMaskEffect {
    match plan
        .map(|p| p.mask_mode)
        .unwrap_or(ExportColumnMaskMode::InheritGlobal)
    {
        ExportColumnMaskMode::SoftMask => PreviewMaskEffect::SoftMask,
        ExportColumnMaskMode::BlankOut => PreviewMaskEffect::BlankOut,
        ExportColumnMaskMode::Plaintext => PreviewMaskEffect::Plaintext,
        ExportColumnMaskMode::InheritGlobal => {
            if global_mask && col.sensitivity == SensitivityLevel::Secret {
                PreviewMaskEffect::SoftMask
            } else {
                PreviewMaskEffect::Plaintext
            }
        }
    }
}

pub(crate) fn export_col_included(
    col: &SheetColumn,
    plan: Option<&ExportColumnPlan>,
    drop_secret: bool,
) -> bool {
    if drop_secret && col.sensitivity == SensitivityLevel::Secret {
        return false;
    }
    plan.map(|p| p.include).unwrap_or(true)
}

pub(crate) fn format_codec_summary(opts: &ExportOptions, is_multi_workbook: bool) -> String {
    match opts.format {
        ExportFormat::Xlsx => {
            if is_multi_workbook {
                "XLSX · 多 Sheet 工作簿".into()
            } else {
                "XLSX · 防损文本护航".into()
            }
        }
        ExportFormat::Csv => format!(
            "CSV · {} · {}",
            opts.csv_encoding.label_cn(),
            opts.csv_delimiter.label_cn()
        ),
        ExportFormat::Parquet => format!("Parquet · {}", opts.parquet_compression.label_cn()),
        ExportFormat::Json => format!("JSON · {}", opts.json_style.label_cn()),
    }
}

fn format_bytes_cn(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

impl AurryWorkspace {
    /// Tab 1：WYSIWYG 实时脱敏与列裁剪预演网格
    pub(crate) fn render_export_preview_tab(
        &self,
        card: &FolioTableCard,
        page: Option<&SheetPage>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(page) = page else {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(vec_icon(IconName::Eye, 26.0, pal.ink_muted))
                .child(
                    div()
                        .text_size(ts.body)
                        .text_color(pal.ink_secondary)
                        .child("正在载入实时导出预演…"),
                );
        };

        let tbl_ref = card.table_ref.clone();
        let plans = self.io.export_table_column_plans.get(&tbl_ref).map(Vec::as_slice);
        let global_mask = self.io.export_mask_secret;
        let drop_secret = self.io.export_options.drop_secret_columns;
        let hide_excluded = self.io.export_hide_excluded_in_preview;
        let row_limit = self.io.export_options.row_limit;

        let total_cols = page.columns.len();
        let kept_cols = page
            .columns
            .iter()
            .filter(|c| export_col_included(c, resolved_export_plan(plans, c), drop_secret))
            .count();

        // 计算可见列索引映射
        let visible_cols: Vec<usize> = (0..total_cols)
            .filter(|&i| {
                !hide_excluded
                    || export_col_included(
                        &page.columns[i],
                        resolved_export_plan(plans, &page.columns[i]),
                        drop_secret,
                    )
            })
            .collect();

        let mut col_widths: Vec<f32> = Vec::with_capacity(visible_cols.len());
        for &c_idx in &visible_cols {
            let col = &page.columns[c_idx];
            let plan = resolved_export_plan(plans, col);
            let alias = plan
                .map(|p| p.alias.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(col.name.as_str());
            let mut max_w = visual_char_width(alias).max(8);
            for r in page.rows.iter().take(48) {
                if let Some(Some(v)) = r.get(c_idx) {
                    max_w = max_w.max(visual_char_width(v).min(30));
                }
            }
            col_widths.push(((max_w as f32) * 8.4 + 52.0).clamp(116.0, 290.0));
        }
        let total_grid_w: f32 = ROW_NUM_GUTTER_WIDTH + col_widths.iter().sum::<f32>() + 24.0;
        let grid_tones = pal.grid();

        let privacy_chip = if drop_secret {
            ("已物理剔除涉密列", pal.jade_ok, pal.jade_soft)
        } else if global_mask {
            ("涉密列自动柔化", pal.jade_ok, pal.jade_soft)
        } else if card.has_secret_columns {
            ("涉密列明文直出", pal.amber_warn, pal.amber_soft)
        } else {
            ("常规公开导出", pal.ink_muted, pal.surface)
        };

        // 顶部 WYSIWYG 状态与「隐藏已排除列」控制条
        let info_bar = div()
            .flex_shrink_0()
            .px(px(16.0))
            .py(px(7.0))
            .bg(pal.surface_subtle)
            .border_b_1()
            .border_color(pal.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .px(px(7.5))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(pal.jade_soft)
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.jade_ok)
                            .child(format!(
                                "将导出 {}/{} 列 · {}",
                                kept_cols,
                                total_cols,
                                match row_limit {
                                    Some(lim) => format!("前 {} 行", lim),
                                    None => format_cn_rows(card.row_count),
                                }
                            )),
                    )
                    .child(
                        div()
                            .px(px(7.5))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(privacy_chip.2)
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(privacy_chip.1)
                            .child(privacy_chip.0),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child("点击列头快速纳入/排除"),
                    )
                    .when(kept_cols < total_cols, |d| {
                        d.child(
                            div()
                                .id("exp-prev-hide-excl")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(2.5))
                                .rounded(px(6.0))
                                .bg(if hide_excluded {
                                    pal.jade_soft
                                } else {
                                    pal.surface
                                })
                                .border_1()
                                .border_color(if hide_excluded {
                                    pal.jade_ok.opacity(0.45)
                                } else {
                                    pal.border
                                })
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if hide_excluded {
                                    pal.jade_ok
                                } else {
                                    pal.ink_secondary
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.io.export_hide_excluded_in_preview =
                                        !this.io.export_hide_excluded_in_preview;
                                    cx.notify();
                                }))
                                .child(if hide_excluded {
                                    "显示已排除列"
                                } else {
                                    "隐藏已排除列"
                                }),
                        )
                    }),
            );

        // 若全部列被隐藏则给出清晰空态 + 一键恢复
        if visible_cols.is_empty() {
            let tbl_restore = tbl_ref.clone();
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(info_bar)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.0))
                        .child(vec_icon(IconName::Columns3, 26.0, pal.amber_warn))
                        .child(
                            div()
                                .text_size(ts.body)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .child("当前全部列均已被排除"),
                        )
                        .child(
                            div()
                                .id("exp-prev-restore-all")
                                .cursor_pointer()
                                .px(px(12.0))
                                .py(px(6.0))
                                .rounded(px(7.0))
                                .bg(pal.jade_ok)
                                .text_size(ts.caption)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.jade_fg)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.io.export_options.drop_secret_columns = false;
                                    this.io.export_table_column_plans.remove(&tbl_restore);
                                    this.io.export_hide_excluded_in_preview = false;
                                    cx.notify();
                                }))
                                .child("恢复全部列"),
                        ),
                );
        }

        // 交互表头行
        let mut header_row = div()
            .w(px(total_grid_w))
            .h(px(36.0))
            .flex_shrink_0()
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .child(
                div()
                    .w(px(ROW_NUM_GUTTER_WIDTH))
                    .h_full()
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(ts.micro)
                    .text_color(pal.ink_faint)
                    .child("#"),
            );

        let cols_snapshot = page.columns.clone();
        for (v_i, &c_idx) in visible_cols.iter().enumerate() {
            let col = &page.columns[c_idx];
            let plan = resolved_export_plan(plans, col);
            let included = export_col_included(col, plan, drop_secret);
            let alias = plan
                .map(|p| p.alias.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(col.name.as_str())
                .to_string();
            let is_aliased = alias != col.name;
            let mask_eff = effective_export_mask(col, plan, global_mask);
            let is_secret_dropped = drop_secret && col.sensitivity == SensitivityLevel::Secret;

            let badge = if is_secret_dropped {
                Some(("已剔密", pal.cinnabar_danger, pal.cinnabar_soft))
            } else if !included {
                Some(("已排除", pal.ink_muted, pal.surface_subtle))
            } else {
                match mask_eff {
                    PreviewMaskEffect::SoftMask => Some(("柔化", pal.amber_warn, pal.amber_soft)),
                    PreviewMaskEffect::BlankOut => Some(("置空", pal.pulse, pal.pulse_soft)),
                    PreviewMaskEffect::Plaintext => None,
                }
            };

            let tbl_click = tbl_ref.clone();
            let src_nm = col.name.clone();
            let cols_for_click = cols_snapshot.clone();
            let tip_txt = if is_secret_dropped {
                format!("涉密列「{}」受全局「物理剔除涉密列」保护不导出", alias)
            } else if included {
                format!("点击排除导出列「{}」", alias)
            } else {
                format!("点击恢复导出列「{}」", alias)
            };

            header_row = header_row.child(
                div()
                    .id(SharedString::from(format!("exp-hdr-{}", v_i)))
                    .w(px(col_widths[v_i]))
                    .h_full()
                    .flex_shrink_0()
                    .px(px(9.0))
                    .border_r_1()
                    .border_color(pal.hairline)
                    .when(!is_secret_dropped, |d| d.cursor_pointer().hover(|s| s.bg(pal.surface_hover)))
                    .when(!included, |d| d.bg(pal.surface_subtle).opacity(0.45))
                    .tooltip(move |w, cx| Tooltip::new(tip_txt.clone()).build(w, cx))
                    .when(!is_secret_dropped, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            let list = this.ensure_export_column_plans(&tbl_click, &cols_for_click);
                            if let Some(p) = list.iter_mut().find(|p| p.source_name == src_nm) {
                                p.include = !p.include;
                            }
                            cx.notify();
                        }))
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .size(px(12.0))
                                    .flex_shrink_0()
                                    .rounded(px(3.5))
                                    .bg(if included { pal.jade_ok } else { pal.surface })
                                    .border_1()
                                    .border_color(if included { pal.jade_ok } else { pal.border_strong })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(included, |d| {
                                        d.child(vec_icon(IconName::Check, 8.5, pal.jade_fg))
                                    }),
                            )
                            .when(col.sensitivity == SensitivityLevel::Secret, |d| {
                                d.child(vec_icon(IconName::LockKeyhole, 10.5, pal.cinnabar_danger))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_aliased {
                                        pal.jade_ok
                                    } else {
                                        pal.ink_primary
                                    })
                                    .child(alias),
                            ),
                    )
                    .when_some(badge, |d, (b_lbl, b_fg, b_bg)| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px(px(4.5))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(b_bg)
                                .text_size(px(9.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(b_fg)
                                .child(b_lbl),
                        )
                    }),
            );
        }

        // 120 FPS WYSIWYG 虚拟数据行
        let col_meta: Vec<(usize, bool, bool, PreviewMaskEffect, f32)> = visible_cols
            .iter()
            .enumerate()
            .map(|(v_i, &c_idx)| {
                let c = &page.columns[c_idx];
                let p = resolved_export_plan(plans, c);
                let inc = export_col_included(c, p, drop_secret);
                let eff = effective_export_mask(c, p, global_mask);
                (c_idx, inc, c.is_numeric, eff, col_widths[v_i])
            })
            .collect();
        let rows_arc = Arc::new(page.rows.clone());
        let row_cnt = rows_arc.len();

        let body_list = uniform_list(
            "export-studio-preview-rows",
            row_cnt,
            cx.processor(move |_this, range: Range<usize>, _win, _cx| {
                let mut out = Vec::with_capacity(range.len());
                for r_idx in range {
                    let row = &rows_arc[r_idx];
                    let beyond_limit = row_limit.is_some_and(|lim| (r_idx as u64) >= lim);
                    let mut row_el = div()
                        .w(px(total_grid_w))
                        .h(px(30.0))
                        .flex()
                        .items_center()
                        .border_b_1()
                        .border_color(pal.hairline)
                        .when(r_idx % 2 == 1, |d| d.bg(grid_tones.zebra))
                        .when(beyond_limit, |d| d.opacity(0.32))
                        .hover(|s| s.bg(grid_tones.row_hover))
                        .child(
                            div()
                                .w(px(ROW_NUM_GUTTER_WIDTH))
                                .h_full()
                                .flex_shrink_0()
                                .border_r_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(mono_font_family())
                                .font_features(tabular_nums())
                                .text_size(ts.micro)
                                .text_color(pal.ink_faint)
                                .child(format!("{}", r_idx + 1)),
                        );

                    for &(src_idx, inc, is_num, mask_eff, w) in &col_meta {
                        let raw_val = row.get(src_idx).and_then(|v| v.as_deref());
                        let (display, fg, right_align) = match mask_eff {
                            PreviewMaskEffect::BlankOut => {
                                ("（已置空）".to_string(), pal.ink_faint, false)
                            }
                            PreviewMaskEffect::SoftMask => match raw_val {
                                Some(v) => (soften_secret_preview(v), pal.amber_warn, false),
                                None => ("NULL".to_string(), pal.ink_faint, false),
                            },
                            PreviewMaskEffect::Plaintext => match raw_val {
                                Some(v) => (v.to_string(), pal.ink_primary, is_num),
                                None => ("NULL".to_string(), pal.ink_faint, false),
                            },
                        };

                        row_el = row_el.child(
                            div()
                                .w(px(w))
                                .h_full()
                                .flex_shrink_0()
                                .px(px(10.0))
                                .border_r_1()
                                .border_color(pal.hairline)
                                .when(!inc, |d| d.opacity(0.26))
                                .flex()
                                .items_center()
                                .when(right_align, |d| {
                                    d.justify_end().font_features(tabular_nums())
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .when(right_align, |d| d.text_right())
                                        .text_size(ts.caption)
                                        .text_color(fg)
                                        .child(display),
                                ),
                        );
                    }
                    out.push(row_el.into_any_element());
                }
                out
            }),
        )
        .flex_1()
        .w_full()
        .track_scroll(&self.io.export_inspect_scroll_handle);

        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(info_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .relative()
                    .child(
                        div()
                            .id("exp-studio-grid-hscroll")
                            .size_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.io.export_inspect_h_scroll_handle)
                            .child(
                                div()
                                    .w(px(total_grid_w))
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .child(header_row)
                                    .child(body_list),
                            ),
                    )
                    .child(
                        Scrollbar::vertical(&self.io.export_inspect_scroll_handle)
                            .mode(ScrollbarMode::Scrolling),
                    )
                    .child(
                        Scrollbar::horizontal(&self.io.export_inspect_h_scroll_handle)
                            .mode(ScrollbarMode::Scrolling),
                    ),
            )
    }

    /// Tab 2：全宽导出字段裁剪、别名与逐列脱敏覆盖配置台
    pub(crate) fn render_export_columns_tab(
        &self,
        card: &FolioTableCard,
        page: Option<&SheetPage>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(page) = page else {
            return div().flex_1().min_h_0();
        };

        let tbl_ref = card.table_ref.clone();
        let plans = self.io.export_table_column_plans.get(&tbl_ref).map(Vec::as_slice);
        let global_mask = self.io.export_mask_secret;
        let drop_secret = self.io.export_options.drop_secret_columns;
        let total_cols = page.columns.len();
        let kept_cols = page
            .columns
            .iter()
            .filter(|c| export_col_included(c, resolved_export_plan(plans, c), drop_secret))
            .count();

        let cols_all = page.columns.clone();
        let cols_drop_sec = page.columns.clone();
        let cols_pub_only = page.columns.clone();
        let tbl_all = tbl_ref.clone();
        let tbl_sec = tbl_ref.clone();
        let tbl_pub = tbl_ref.clone();
        let tbl_reset = tbl_ref.clone();

        let toolbar = div()
            .flex_shrink_0()
            .px(px(16.0))
            .py(px(10.0))
            .bg(pal.surface_subtle)
            .border_b_1()
            .border_color(pal.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_features(tabular_nums())
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(format!("本表将导出 {} / {} 列", kept_cols, total_cols)),
                    )
                    .when(drop_secret, |d| {
                        d.child(
                            div()
                                .px(px(7.0))
                                .py(px(1.5))
                                .rounded_full()
                                .bg(pal.cinnabar_soft)
                                .text_size(ts.micro)
                                .text_color(pal.cinnabar_danger)
                                .child("已启用全局剔除涉密列"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(Self::studio_toolbar_chip(
                        "exp-col-all",
                        "全选列",
                        IconName::Check,
                        pal.jade_ok,
                        pal,
                        ts,
                        cx.listener(move |this, _, _, cx| {
                            let list = this.ensure_export_column_plans(&tbl_all, &cols_all);
                            for p in list.iter_mut() {
                                p.include = true;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(Self::studio_toolbar_chip(
                        "exp-col-drop-sec",
                        "排除涉密列",
                        IconName::Shield,
                        pal.cinnabar_danger,
                        pal,
                        ts,
                        cx.listener(move |this, _, _, cx| {
                            let list = this.ensure_export_column_plans(&tbl_sec, &cols_drop_sec);
                            for (p, c) in list.iter_mut().zip(cols_drop_sec.iter()) {
                                if c.sensitivity == SensitivityLevel::Secret {
                                    p.include = false;
                                }
                            }
                            cx.notify();
                        }),
                    ))
                    .child(Self::studio_toolbar_chip(
                        "exp-col-pub-only",
                        "仅导出公开列",
                        IconName::ShieldCheck,
                        pal.accent,
                        pal,
                        ts,
                        cx.listener(move |this, _, _, cx| {
                            let list = this.ensure_export_column_plans(&tbl_pub, &cols_pub_only);
                            for (p, c) in list.iter_mut().zip(cols_pub_only.iter()) {
                                p.include = c.sensitivity == SensitivityLevel::Public;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(Self::studio_toolbar_chip(
                        "exp-col-reset",
                        "重置",
                        IconName::Undo2,
                        pal.ink_muted,
                        pal,
                        ts,
                        cx.listener(move |this, _, _, cx| {
                            this.io.export_table_column_plans.remove(&tbl_reset);
                            cx.notify();
                        }),
                    )),
            );

        let hdr = div()
            .flex_shrink_0()
            .h(px(32.0))
            .px(px(16.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(10.0))
            .text_size(ts.micro)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.ink_muted)
            .child(div().w(px(28.0)).child("导"))
            .child(div().flex_1().min_w(px(150.0)).child("导出列别名（点击修改）"))
            .child(div().w(px(72.0)).child("类型/密级"))
            .child(div().w(px(244.0)).child("逐列脱敏策略"))
            .child(div().w(px(184.0)).child("实效输出预览"));

        let mut rows_col = div().flex().flex_col();
        let cols_for_rows = page.columns.clone();

        for (idx, col) in page.columns.iter().enumerate() {
            let plan = resolved_export_plan(plans, col);
            let is_secret_dropped = drop_secret && col.sensitivity == SensitivityLevel::Secret;
            let included = export_col_included(col, plan, drop_secret);
            let alias = plan
                .map(|p| p.alias.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| col.name.clone());
            let is_aliased = alias != col.name;
            let cur_mask_mode = plan
                .map(|p| p.mask_mode)
                .unwrap_or(ExportColumnMaskMode::InheritGlobal);
            let eff_mask = effective_export_mask(col, plan, global_mask);
            let is_editing = self.io.export_editing_col_source.as_deref() == Some(col.name.as_str());

            // 采集首条非空真实值并实时应用脱敏预览
            let first_val = page
                .rows
                .iter()
                .find_map(|r| r.get(idx).and_then(|v| v.as_deref()).filter(|s| !s.trim().is_empty()));
            let (preview_txt, preview_color) = if !included {
                ("（不导出）".to_string(), pal.ink_faint)
            } else {
                match eff_mask {
                    PreviewMaskEffect::BlankOut => ("（整列置空）".to_string(), pal.pulse),
                    PreviewMaskEffect::SoftMask => match first_val {
                        Some(v) => (soften_secret_preview(v), pal.amber_warn),
                        None => ("NULL".to_string(), pal.ink_faint),
                    },
                    PreviewMaskEffect::Plaintext => match first_val {
                        Some(v) => (v.to_string(), pal.ink_primary),
                        None => ("NULL".to_string(), pal.ink_faint),
                    },
                }
            };

            let tbl_chk = tbl_ref.clone();
            let cols_chk = cols_for_rows.clone();
            let src_chk = col.name.clone();
            let src_edit = col.name.clone();
            let init_alias = alias.clone();

            let name_cell = if is_editing {
                div()
                    .flex_1()
                    .min_w(px(150.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.jade_ok)
                    .flex()
                    .items_center()
                    .child(
                        Input::new(&self.io.export_col_alias_input)
                            .appearance(false)
                            .cleanable(false),
                    )
                    .into_any_element()
            } else {
                div()
                    .id(SharedString::from(format!("exp-cn-{}", idx)))
                    .flex_1()
                    .min_w(px(150.0))
                    .cursor_pointer()
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(pal.surface_hover))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.commit_export_col_alias(cx);
                        this.io.export_editing_col_source = Some(src_edit.clone());
                        let v = init_alias.clone();
                        this.io.export_col_alias_input.update(cx, |s, cx| {
                            s.set_value(v, win, cx);
                            s.focus(win, cx);
                        });
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_aliased { pal.jade_ok } else { pal.ink_primary })
                            .child(alias),
                    )
                    .when(is_aliased, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.0))
                                .text_color(pal.ink_faint)
                                .child(format!("原:{}", col.name)),
                        )
                    })
                    .into_any_element()
            };

            // 4 态脱敏策略分段控件
            let mut mask_seg = div()
                .w(px(244.0))
                .flex_shrink_0()
                .p(px(2.0))
                .rounded(px(7.0))
                .bg(pal.surface_subtle)
                .border_1()
                .border_color(pal.hairline)
                .flex()
                .items_center()
                .gap(px(2.0));
            for (m_i, (mode, lbl, tint)) in [
                (ExportColumnMaskMode::InheritGlobal, "跟随全局", pal.ink_primary),
                (ExportColumnMaskMode::SoftMask, "柔化脱敏", pal.amber_warn),
                (ExportColumnMaskMode::BlankOut, "整列置空", pal.pulse),
                (ExportColumnMaskMode::Plaintext, "明文", pal.jade_ok),
            ]
            .into_iter()
            .enumerate()
            {
                let active = cur_mask_mode == mode;
                let tbl_m = tbl_ref.clone();
                let cols_m = cols_for_rows.clone();
                let src_m = col.name.clone();
                mask_seg = mask_seg.child(
                    div()
                        .id(SharedString::from(format!("exp-cm-{}-{}", idx, m_i)))
                        .cursor_pointer()
                        .flex_1()
                        .h(px(22.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            if mode == ExportColumnMaskMode::InheritGlobal {
                                pal.surface_elevated
                            } else {
                                tint.opacity(if pal.is_dark { 0.24 } else { 0.15 })
                            }
                        } else {
                            Hsla::transparent_black()
                        })
                        .when(active && mode != ExportColumnMaskMode::InheritGlobal, |d| {
                            d.border_1().border_color(tint.opacity(0.45))
                        })
                        .hover(|s| if active { s } else { s.bg(pal.surface_hover) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active { tint } else { pal.ink_muted })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let list = this.ensure_export_column_plans(&tbl_m, &cols_m);
                            if let Some(p) = list.iter_mut().find(|p| p.source_name == src_m) {
                                p.mask_mode = mode;
                            }
                            cx.notify();
                        }))
                        .child(lbl),
                );
            }

            let (sens_lbl, sens_tint) = match col.sensitivity {
                SensitivityLevel::Secret => ("涉密", pal.cinnabar_danger),
                SensitivityLevel::Sensitive => ("敏感", pal.amber_warn),
                SensitivityLevel::Public => (col.short_type_badge(), pal.ink_muted),
            };

            rows_col = rows_col.child(
                div()
                    .h(px(44.0))
                    .px(px(16.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .when(idx % 2 == 1, |d| d.bg(pal.grid().zebra))
                    .when(!included, |d| d.opacity(0.45))
                    .hover(|s| s.bg(pal.surface_hover))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("exp-cchk-{}", idx)))
                            .w(px(28.0))
                            .flex_shrink_0()
                            .when(!is_secret_dropped, |d| {
                                d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                    let list = this.ensure_export_column_plans(&tbl_chk, &cols_chk);
                                    if let Some(p) = list.iter_mut().find(|p| p.source_name == src_chk) {
                                        p.include = !p.include;
                                    }
                                    cx.notify();
                                }))
                            })
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .size(px(15.0))
                                    .rounded(px(4.5))
                                    .bg(if included { pal.jade_ok } else { pal.surface })
                                    .border_1()
                                    .border_color(if included {
                                        pal.jade_ok
                                    } else {
                                        pal.border_strong
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(included, |d| {
                                        d.child(vec_icon(IconName::Check, 10.0, pal.jade_fg))
                                    }),
                            ),
                    )
                    .child(name_cell)
                    .child(
                        div()
                            .w(px(72.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(sens_tint.opacity(if pal.is_dark { 0.18 } else { 0.11 }))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(sens_tint)
                                    .child(sens_lbl),
                            ),
                    )
                    .child(mask_seg)
                    .child(
                        div()
                            .w(px(184.0))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(mono_font_family())
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .text_color(preview_color)
                            .child(preview_txt),
                    ),
            );
        }

        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(hdr)
            .child(
                div()
                    .id("exp-cols-editor-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(rows_col),
            )
    }

    /// Tab 3：交付蓝图、主动风险预警（Excel 行数上限 / 明文涉密）与导出后翡翠交付回执卡
    pub(crate) fn render_export_delivery_plan_tab(
        &self,
        selected_cards: &[&FolioTableCard],
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let opts = self.build_effective_export_options(None);
        let cur_fmt = opts.format;
        let sel_cnt = selected_cards.len();
        let excel_per_file = self.io.folio_export_excel_per_file;
        let is_workbook = sel_cnt >= 2 && cur_fmt == ExportFormat::Xlsx && !excel_per_file;
        let row_cap = opts.row_limit;
        let active_split = if sel_cnt == 1 {
            self.io.export_split_column.clone().filter(|col| {
                self.io
                    .export_inspect_page
                    .as_ref()
                    .is_some_and(|p| p.columns.iter().any(|c| c.name == *col))
            })
        } else {
            None
        };

        // 主动预警 1：Excel 物理行数上限 (1,048,575 数据行)
        let excel_overflow_tables: Vec<String> = if cur_fmt == ExportFormat::Xlsx {
            selected_cards
                .iter()
                .filter(|c| {
                    let eff_rows = row_cap.map(|l| c.row_count.min(l)).unwrap_or(c.row_count);
                    eff_rows > 1_048_575
                })
                .map(|c| format!("{}（{}）", c.table_ref.name, format_cn_rows(c.row_count)))
                .collect()
        } else {
            Vec::new()
        };

        // 主动预警 2：存在涉密列但处于明文直出状态
        let secret_tables_cnt = selected_cards.iter().filter(|c| c.has_secret_columns).count();
        let plaintext_secret_risk =
            secret_tables_cnt > 0 && !opts.mask_secret_columns && !opts.drop_secret_columns;

        let mut stack = div()
            .w_full()
            .max_w(px(820.0))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(14.0));

        // 导出后翡翠回执卡（若有刚落盘产物）
        if let Some(ref receipt) = self.snapshot.last_export_receipt {
            let exists = receipt.path.exists();
            let size_label = if exists {
                if receipt.path.is_dir() {
                    "输出文件夹".to_string()
                } else {
                    std::fs::metadata(&receipt.path)
                        .map(|m| format_bytes_cn(m.len()))
                        .unwrap_or_else(|_| "已落盘".to_string())
                }
            } else {
                "文件已移动".to_string()
            };
            let p_reveal = receipt.path.clone();
            let p_open = receipt.path.clone();
            let p_copy = receipt.path.to_string_lossy().to_string();

            stack = stack.child(
                div()
                    .rounded(px(14.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.jade_ok.opacity(0.48))
                    .shadow(pal.card_shadow())
                    .p(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .size(px(34.0))
                                            .rounded(px(9.0))
                                            .bg(pal.jade_soft)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(vec_icon(
                                                IconName::CircleCheck,
                                                18.0,
                                                pal.jade_ok,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(ts.title_md)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.ink_primary)
                                                    .child("最近一次导出交付回执"),
                                            )
                                            .child(
                                                div()
                                                    .font_features(tabular_nums())
                                                    .text_size(ts.micro)
                                                    .text_color(pal.jade_ok)
                                                    .child(format!(
                                                        "{} · {} · {} 列 · {} · 耗时 {} ms",
                                                        receipt.format.short_name(),
                                                        format_cn_rows(receipt.row_count),
                                                        receipt.col_count,
                                                        size_label,
                                                        receipt.elapsed_ms
                                                    )),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(pal.surface_subtle)
                            .font_family(mono_font_family())
                            .text_size(ts.micro)
                            .text_color(pal.ink_secondary)
                            .child(receipt.path.to_string_lossy().to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(exists, |d| {
                                d.child(
                                    div()
                                        .id("exp-rcpt-reveal")
                                        .cursor_pointer()
                                        .h(px(30.0))
                                        .px(px(12.0))
                                        .rounded(px(7.5))
                                        .bg(pal.jade_ok)
                                        .hover(|s| s.opacity(0.92))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.5))
                                        .text_size(ts.caption)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.jade_fg)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.reveal_exported_path(&p_reveal, cx);
                                        }))
                                        .child(vec_icon(IconName::FolderOpen, 12.5, pal.jade_fg))
                                        .child("在访达/资源管理器中定位"),
                                )
                                .child(
                                    div()
                                        .id("exp-rcpt-open")
                                        .cursor_pointer()
                                        .h(px(30.0))
                                        .px(px(12.0))
                                        .rounded(px(7.5))
                                        .bg(pal.surface_subtle)
                                        .border_1()
                                        .border_color(pal.border_strong)
                                        .hover(|s| s.bg(pal.surface_hover))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(ts.caption)
                                        .text_color(pal.ink_primary)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_exported_path(&p_open, cx);
                                        }))
                                        .child(vec_icon(
                                            IconName::ArrowUpRight,
                                            12.5,
                                            pal.jade_ok,
                                        ))
                                        .child("直接打开"),
                                )
                            })
                            .child(
                                div()
                                    .id("exp-rcpt-copy")
                                    .cursor_pointer()
                                    .h(px(30.0))
                                    .px(px(11.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            p_copy.clone(),
                                        ));
                                        this.show_ephemeral_toast("已复制导出路径至剪贴板", cx);
                                    }))
                                    .child(vec_icon(IconName::Copy, 12.0, pal.ink_muted))
                                    .child("复制路径"),
                            ),
                    ),
            );
        }

        // 预警 1：Excel 超过 104.8 万行上限
        if !excel_overflow_tables.is_empty() {
            stack = stack.child(
                div()
                    .rounded(px(12.0))
                    .bg(pal.amber_soft)
                    .border_1()
                    .border_color(pal.amber_warn.opacity(0.5))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(vec_icon(IconName::TriangleAlert, 16.0, pal.amber_warn))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("检测到超出 Excel 单表 1,048,575 行物理上限的数据表"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_secondary)
                            .child(format!(
                                "受影响表：{}。继续导出 XLSX 将自动截断至 104.8 万行；推荐一键切换为无损全量列存 Parquet 或流式 CSV。",
                                excel_overflow_tables.join("、")
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("exp-warn-to-pq")
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(11.0))
                                    .rounded(px(7.0))
                                    .bg(pal.amber_warn)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.on_amber())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.io.folio_export_format = ExportFormat::Parquet;
                                        cx.notify();
                                    }))
                                    .child("一键改用 Parquet 无损全量"),
                            )
                            .child(
                                div()
                                    .id("exp-warn-to-csv")
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(11.0))
                                    .rounded(px(7.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border_strong)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .text_size(ts.micro)
                                    .text_color(pal.ink_primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.io.folio_export_format = ExportFormat::Csv;
                                        cx.notify();
                                    }))
                                    .child("改用 CSV 流式全量"),
                            ),
                    ),
            );
        }

        // 预警 2：涉密列明文外发提醒
        if plaintext_secret_risk {
            stack = stack.child(
                div()
                    .rounded(px(12.0))
                    .bg(pal.cinnabar_soft)
                    .border_1()
                    .border_color(pal.cinnabar_danger.opacity(0.45))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(vec_icon(IconName::LockKeyhole, 15.0, pal.cinnabar_danger))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(format!(
                                        "合规护栏提示：所选 {} 张表包含涉密字段，当前将按明文写出",
                                        secret_tables_cnt
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("exp-warn-mask-on")
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(11.0))
                                    .rounded(px(7.0))
                                    .bg(pal.jade_ok)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.jade_fg)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.io.export_mask_secret = true;
                                        cx.notify();
                                    }))
                                    .child("一键开启涉密柔化脱敏"),
                            )
                            .child(
                                div()
                                    .id("exp-warn-drop-sec")
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(11.0))
                                    .rounded(px(7.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.cinnabar_danger.opacity(0.5))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .text_size(ts.micro)
                                    .text_color(pal.cinnabar_danger)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.io.export_options.drop_secret_columns = true;
                                        cx.notify();
                                    }))
                                    .child("物理剔除全部涉密列"),
                            ),
                    ),
            );
        }

        // 交付产物树蓝图卡
        let codec_line = format_codec_summary(&opts, is_workbook);
        let delivery_headline = if sel_cnt == 0 {
            "尚未选择导出表".to_string()
        } else if let Some(ref sc) = active_split {
            if self.io.export_split_per_file {
                format!(
                    "目标文件夹 / <按「{}」每个唯一值生成独立 .{}>",
                    sc,
                    cur_fmt.extension()
                )
            } else {
                format!(
                    "{}_按{}拆分.xlsx（每个分组独占一个工作表）",
                    selected_cards[0].table_ref.name, sc
                )
            }
        } else if sel_cnt == 1 {
            format!("{}.{}", selected_cards[0].table_ref.name, cur_fmt.extension())
        } else if is_workbook {
            format!(
                "{}_交付工作簿.xlsx（内含 {} 个独立工作表）",
                self.snapshot.workspace_kind.display_title(),
                sel_cnt
            )
        } else {
            format!(
                "目标文件夹 / {} 个独立 .{} 文件",
                sel_cnt,
                cur_fmt.extension()
            )
        };

        let mut tree_rows = div().flex().flex_col();
        for (idx, card) in selected_cards.iter().enumerate() {
            let eff_rows = row_cap
                .map(|l| card.row_count.min(l))
                .unwrap_or(card.row_count);
            let custom_plans = self.io.export_table_column_plans.get(&card.table_ref);
            let col_note = match custom_plans {
                Some(pl) => {
                    let inc = pl.iter().filter(|p| p.include).count();
                    format!("自定义 {}/{} 列", inc, card.column_count)
                }
                None => format!("全量 {} 列", card.column_count),
            };
            let item_name = if is_workbook {
                format!("Sheet {}: {}", idx + 1, card.table_ref.name)
            } else {
                format!("{}.{}", card.table_ref.name, cur_fmt.extension())
            };
            let tbl_jump = card.table_ref.clone();

            tree_rows = tree_rows.child(
                div()
                    .id(SharedString::from(format!("exp-bp-row-{}", idx)))
                    .cursor_pointer()
                    .px(px(14.0))
                    .py(px(9.0))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .hover(|s| s.bg(pal.surface_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.io.export_center_tab = ExportCenterTab::Preview;
                        this.inspect_export_table(tbl_jump.clone(), cx);
                    }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(vec_icon(
                                if is_workbook {
                                    IconName::Table2
                                } else {
                                    Self::export_format_icon(cur_fmt)
                                },
                                13.5,
                                pal.jade_ok,
                            ))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(item_name),
                            )
                            .when(card.has_secret_columns, |d| {
                                d.child(vec_icon(IconName::LockKeyhole, 11.0, pal.cinnabar_danger))
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(col_note)
                            .child("·")
                            .child(format_cn_rows(eff_rows)),
                    ),
            );
        }

        stack = stack.child(
            div()
                .rounded(px(12.0))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(px(14.0))
                        .py(px(12.0))
                        .bg(pal.surface_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(ts.caption)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(delivery_headline),
                                )
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .text_color(pal.ink_muted)
                                        .child(format!(
                                            "{} · 范围：{} · 脱敏：{}",
                                            codec_line,
                                            match row_cap {
                                                Some(n) => format!("前 {} 行", n),
                                                None => "全量无损".to_string(),
                                            },
                                            if opts.drop_secret_columns {
                                                "物理剔除涉密列"
                                            } else if opts.mask_secret_columns {
                                                "涉密列柔化脱敏"
                                            } else {
                                                "原样写出"
                                            }
                                        )),
                                ),
                        )
                        .when(sel_cnt > 0, |d| {
                            d.child(
                                div()
                                    .id("exp-bp-trigger-now")
                                    .cursor_pointer()
                                    .h(px(29.0))
                                    .px(px(12.0))
                                    .rounded(px(7.5))
                                    .bg(pal.jade_ok)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.jade_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.trigger_studio_export(win, cx);
                                    }))
                                    .child(vec_icon(IconName::ArrowUpFromLine, 12.0, pal.jade_fg))
                                    .child("立即导出"),
                            )
                        }),
                )
                .child(tree_rows),
        );

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("exp-delivery-plan-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p(px(20.0))
                    .child(stack),
            )
    }

    pub(crate) fn export_format_icon(fmt: ExportFormat) -> IconName {
        match fmt {
            ExportFormat::Xlsx => IconName::FileSpreadsheet,
            ExportFormat::Csv => IconName::FileText,
            ExportFormat::Parquet => IconName::Layers,
            ExportFormat::Json => IconName::Braces,
        }
    }

    /// 格式参数简短微标签（顶栏和状态条展示）
    pub(crate) fn export_codec_short_tag(&self) -> String {
        let o = &self.io.export_options;
        match self.io.folio_export_format {
            ExportFormat::Xlsx => "XLSX".into(),
            ExportFormat::Csv => match o.csv_encoding {
                ExportCsvEncoding::Utf8Bom => "CSV · BOM".into(),
                ExportCsvEncoding::Utf8 => "CSV · UTF-8".into(),
                ExportCsvEncoding::Gb18030 => "CSV · GB18030".into(),
            },
            ExportFormat::Parquet => format!("Parquet · {}", o.parquet_compression.duckdb_token()),
            ExportFormat::Json => match o.json_style {
                ExportJsonStyle::Array => "JSON".into(),
                ExportJsonStyle::JsonLines => "JSONL".into(),
            },
        }
    }
}
