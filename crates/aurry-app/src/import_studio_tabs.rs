//! 导入工作台中栏四大交互画布：
//! 1. `数据预览` — 120 FPS 虚拟表格 + 点击列头即时纳入/排除 + 悬浮行号一键设为表头
//! 2. `字段与清洗` — 全宽列级 Schema 编辑器（勾选裁剪、原地改名、5 态类型覆写、3 态涉密预标、样本透视与批处理）
//! 3. `合并对齐矩阵` — 多表纵向合并列对齐可视化矩阵（共有列 / 自动 NULL 补空 / 类型自动宽化预警）
//! 4. `密码解锁台` — 全画布多行多口令矩阵解锁工作台（候选计数、一键矩阵解锁、密码本联动与加密文件队列）

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use aurry_proto::{
    ImportColumnPlan, ImportColumnTypeOverride, ImportSession, SensitivityLevel, SheetColumn,
    SheetPage, StagedImportTable, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, visual_char_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode, ScrollableElement as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sheet_view::ROW_NUM_GUTTER_WIDTH;
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;
use crate::workspace_io_studio::{ImportCenterTab, parse_password_pool_candidates};

pub(crate) fn resolved_import_plan<'a>(
    staged: &'a StagedImportTable,
    col: &SheetColumn,
) -> Option<&'a ImportColumnPlan> {
    staged.column_plans.iter().find(|p| p.source_name == col.name)
}

pub(crate) fn effective_col_sensitivity(
    staged: &StagedImportTable,
    col: &SheetColumn,
) -> SensitivityLevel {
    resolved_import_plan(staged, col)
        .and_then(|p| p.sensitivity_override)
        .unwrap_or(col.sensitivity)
}

impl AurryWorkspace {
    /// Tab 1：实时交互数据预览（支持点击列头纳入/排除 + 悬浮行号一键设为表头）
    pub(crate) fn render_import_preview_tab(
        &self,
        staged: &StagedImportTable,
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
                .child(vec_icon(IconName::Table2, 26.0, pal.ink_muted))
                .child(
                    div()
                        .text_size(ts.body)
                        .text_color(pal.ink_secondary)
                        .child("正在载入数据预览窗口…"),
                );
        };

        let col_count = page.columns.len();
        let row_count = page.rows.len();
        let table_id = staged.id.clone();
        let base_hdr_idx = staged.header_row_idx;
        let can_set_hdr = staged.supports_header_adjust;

        let mut col_widths: Vec<f32> = Vec::with_capacity(col_count);
        for (c_idx, col) in page.columns.iter().enumerate() {
            let plan = resolved_import_plan(staged, col);
            let disp_name = plan
                .map(|p| p.target_name.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(col.name.as_str());
            let mut max_w = visual_char_width(disp_name).max(7);
            for r in page.rows.iter().take(48) {
                if let Some(Some(v)) = r.get(c_idx) {
                    max_w = max_w.max(visual_char_width(v).min(30));
                }
            }
            col_widths.push(((max_w as f32) * 8.4 + 48.0).clamp(112.0, 290.0));
        }
        let total_grid_w: f32 = ROW_NUM_GUTTER_WIDTH + col_widths.iter().sum::<f32>() + 24.0;
        let grid_tones = pal.grid();

        let included_cnt = page
            .columns
            .iter()
            .filter(|c| resolved_import_plan(staged, c).map(|p| p.include).unwrap_or(true))
            .count();

        // 顶部轻量化提示与智能体检徽章条
        let mut info_bar = div()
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
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(pal.accent_soft)
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.accent)
                            .font_features(tabular_nums())
                            .child(format!(
                                "预览前 {} / 共 {} · 已选 {}/{} 列",
                                row_count,
                                format_cn_rows(staged.row_count),
                                included_cnt,
                                col_count
                            )),
                    )
                    .when(!staged.smart_notes.is_empty(), |el| {
                        let first_note = staged.smart_notes[0].clone();
                        el.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(ts.micro)
                                .text_color(pal.jade_ok)
                                .child(vec_icon(IconName::Sparkles, 11.0, pal.jade_ok))
                                .child(first_note),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child("点击列头排除/恢复列")
                    .when(can_set_hdr, |el| {
                        el.child("·").child("点击左侧行号设为表头")
                    }),
            );

        if included_cnt < col_count {
            let tid_restore = table_id.clone();
            info_bar = info_bar.child(
                div()
                    .id("imp-prev-restore-cols")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .hover(|s| s.border_color(pal.accent_border))
                    .text_size(ts.micro)
                    .text_color(pal.accent)
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.apply_action(
                            WorkbenchAction::BatchUpdateStagedImportColumns {
                                table_id: tid_restore.clone(),
                                set_all_include: Some(true),
                                set_all_varchar: false,
                                trim_header_names: false,
                            },
                            "用户",
                            win,
                            cx,
                        );
                    }))
                    .child(format!("恢复 {} 个已排除列", col_count - included_cnt)),
            );
        }

        // 交互式表头行（点击列头切换纳入/排除，展示改名、类型覆写与密级角标）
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

        for (c_idx, col) in page.columns.iter().enumerate() {
            let plan = resolved_import_plan(staged, col);
            let included = plan.map(|p| p.include).unwrap_or(true);
            let target_nm = plan
                .map(|p| p.target_name.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(col.name.as_str())
                .to_string();
            let is_renamed = target_nm != col.name;
            let type_ov = plan
                .map(|p| p.type_override)
                .unwrap_or(ImportColumnTypeOverride::Auto);
            let type_lbl = if type_ov == ImportColumnTypeOverride::Auto {
                col.short_type_badge()
            } else {
                type_ov.label_cn()
            };
            let sens = effective_col_sensitivity(staged, col);
            let is_secret = matches!(sens, SensitivityLevel::Secret);
            let is_sensitive = matches!(sens, SensitivityLevel::Sensitive);
            let tid = table_id.clone();
            let src_name = col.name.clone();
            let tip_text = if included {
                format!("点击排除列「{}」（当前类型：{}）", target_nm, type_lbl)
            } else {
                format!("列「{}」已排除，点击恢复纳入导入", target_nm)
            };

            header_row = header_row.child(
                div()
                    .id(SharedString::from(format!("imp-hdr-{}", c_idx)))
                    .w(px(col_widths[c_idx]))
                    .h_full()
                    .flex_shrink_0()
                    .px(px(9.0))
                    .border_r_1()
                    .border_color(pal.hairline)
                    .cursor_pointer()
                    .when(!included, |d| d.bg(pal.surface_subtle).opacity(0.48))
                    .hover(|s| s.bg(pal.surface_hover))
                    .tooltip(move |win, cx| Tooltip::new(tip_text.clone()).build(win, cx))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.apply_action(
                            WorkbenchAction::UpdateStagedImportColumn {
                                table_id: tid.clone(),
                                source_name: src_name.clone(),
                                include: Some(!included),
                                target_name: None,
                                type_override: None,
                                sensitivity_override: None,
                            },
                            "用户",
                            win,
                            cx,
                        );
                    }))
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
                                    .bg(if included { pal.accent } else { pal.surface })
                                    .border_1()
                                    .border_color(if included { pal.accent } else { pal.border_strong })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(included, |d| {
                                        d.child(vec_icon(IconName::Check, 8.5, pal.accent_fg))
                                    }),
                            )
                            .when(is_secret, |d| {
                                d.child(vec_icon(IconName::LockKeyhole, 11.0, pal.cinnabar_danger))
                            })
                            .when(is_sensitive, |d| {
                                d.child(vec_icon(IconName::Shield, 11.0, pal.amber_warn))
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
                                    .text_color(if is_renamed {
                                        pal.accent
                                    } else {
                                        pal.ink_primary
                                    })
                                    .child(target_nm),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(4.5))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(if type_ov != ImportColumnTypeOverride::Auto {
                                pal.pulse_soft
                            } else {
                                pal.surface_subtle
                            })
                            .text_size(px(9.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if type_ov != ImportColumnTypeOverride::Auto {
                                pal.pulse
                            } else {
                                pal.ink_muted
                            })
                            .child(type_lbl),
                    ),
            );
        }

        // 120 FPS 虚拟行渲染（含行号一键设表头 & 排除列实时淡化）
        let col_meta: Vec<(bool, bool, f32)> = page
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let inc = resolved_import_plan(staged, c)
                    .map(|p| p.include)
                    .unwrap_or(true);
                (inc, c.is_numeric, col_widths[i])
            })
            .collect();
        let rows_arc = std::sync::Arc::new(page.rows.clone());
        let tid_rows = table_id.clone();

        let body_list = uniform_list(
            "import-studio-preview-rows",
            row_count,
            cx.processor(move |_this, range: Range<usize>, _win, cx| {
                let mut items = Vec::with_capacity(range.len());
                for r_idx in range {
                    let row = &rows_arc[r_idx];
                    let is_zebra = r_idx % 2 == 1;
                    let target_sheet_row = base_hdr_idx + 1 + r_idx;
                    let tid_click = tid_rows.clone();

                    let mut gutter = div()
                        .id(SharedString::from(format!("imp-rnum-{}", r_idx)))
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
                        .child(format!("{}", r_idx + 1));

                    if can_set_hdr {
                        let tip = format!(
                            "点击将原表第 {} 行设为表头（当前表头为第 {} 行）",
                            target_sheet_row + 1,
                            base_hdr_idx + 1
                        );
                        gutter = gutter
                            .cursor_pointer()
                            .hover(|s| {
                                s.bg(pal.accent_soft)
                                    .text_color(pal.accent)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .tooltip(move |win, cx| Tooltip::new(tip.clone()).build(win, cx))
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.commit_active_import_name_edit(win, cx);
                                this.apply_action(
                                    WorkbenchAction::UpdateStagedImport {
                                        id: tid_click.clone(),
                                        target_name: None,
                                        target_schema: None,
                                        selected: None,
                                        header_row_idx: Some(target_sheet_row),
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                                this.show_ephemeral_toast(
                                    format!("已将第 {} 行设为新表头并重新推断列类型", target_sheet_row + 1),
                                    cx,
                                );
                            }));
                    }

                    let mut row_el = div()
                        .w(px(total_grid_w))
                        .h(px(30.0))
                        .flex()
                        .items_center()
                        .border_b_1()
                        .border_color(pal.hairline)
                        .when(is_zebra, |d| d.bg(grid_tones.zebra))
                        .hover(|s| s.bg(grid_tones.row_hover))
                        .child(gutter);

                    for (c_idx, &(included, is_num, w)) in col_meta.iter().enumerate() {
                        let cell_val = row.get(c_idx).and_then(|v| v.as_deref());
                        let is_null = cell_val.is_none();
                        let display = cell_val.unwrap_or("NULL").to_string();
                        row_el = row_el.child(
                            div()
                                .w(px(w))
                                .h_full()
                                .flex_shrink_0()
                                .px(px(10.0))
                                .border_r_1()
                                .border_color(pal.hairline)
                                .when(!included, |d| d.opacity(0.28))
                                .flex()
                                .items_center()
                                .when(is_num && !is_null, |d| {
                                    d.justify_end().font_features(tabular_nums())
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .when(is_num && !is_null, |d| d.text_right())
                                        .text_size(ts.caption)
                                        .text_color(if is_null {
                                            pal.ink_faint
                                        } else {
                                            pal.ink_primary
                                        })
                                        .child(display),
                                ),
                        );
                    }
                    items.push(row_el.into_any_element());
                }
                items
            }),
        )
        .flex_1()
        .w_full()
        .track_scroll(&self.io.import_inspect_scroll_handle);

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
                            .id("imp-studio-grid-hscroll")
                            .size_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.io.import_inspect_h_scroll_handle)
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
                        Scrollbar::vertical(&self.io.import_inspect_scroll_handle)
                            .mode(ScrollbarMode::Scrolling),
                    )
                    .child(
                        Scrollbar::horizontal(&self.io.import_inspect_h_scroll_handle)
                            .mode(ScrollbarMode::Scrolling),
                    ),
            )
    }

    /// Tab 2：全宽字段与类型/密级编辑器（列裁剪 + 原地改名 + 5 态强转 + 3 态涉密预标 + 样本透视 + 批量操作）
    pub(crate) fn render_import_columns_tab(
        &self,
        staged: &StagedImportTable,
        page: Option<&SheetPage>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let tid = staged.id.clone();
        let total_cols = staged.columns.len();
        let included_cols = staged
            .columns
            .iter()
            .filter(|c| resolved_import_plan(staged, c).map(|p| p.include).unwrap_or(true))
            .count();
        let overridden_cnt = staged
            .column_plans
            .iter()
            .filter(|p| {
                !p.include
                    || p.target_name != p.source_name
                    || p.type_override != ImportColumnTypeOverride::Auto
                    || p.sensitivity_override.is_some()
            })
            .count();

        let tid_all = tid.clone();
        let tid_none = tid.clone();
        let tid_txt = tid.clone();
        let tid_trim = tid.clone();

        // 顶部批处理操作栏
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
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .font_features(tabular_nums())
                            .child(format!("已纳入 {} / {} 列", included_cols, total_cols)),
                    )
                    .when(overridden_cnt > 0, |d| {
                        d.child(
                            div()
                                .px(px(6.5))
                                .py(px(1.5))
                                .rounded_full()
                                .bg(pal.pulse_soft)
                                .text_size(ts.micro)
                                .text_color(pal.pulse)
                                .child(format!("{} 列已自定义", overridden_cnt)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(Self::studio_toolbar_chip(
                        "imp-col-all",
                        "全选",
                        IconName::Check,
                        pal.ink_secondary,
                        pal,
                        ts,
                        cx.listener(move |this, _, win, cx| {
                            this.apply_action(
                                WorkbenchAction::BatchUpdateStagedImportColumns {
                                    table_id: tid_all.clone(),
                                    set_all_include: Some(true),
                                    set_all_varchar: false,
                                    trim_header_names: false,
                                },
                                "用户",
                                win,
                                cx,
                            );
                        }),
                    ))
                    .child(Self::studio_toolbar_chip(
                        "imp-col-none",
                        "全不选",
                        IconName::Minus,
                        pal.ink_muted,
                        pal,
                        ts,
                        cx.listener(move |this, _, win, cx| {
                            this.apply_action(
                                WorkbenchAction::BatchUpdateStagedImportColumns {
                                    table_id: tid_none.clone(),
                                    set_all_include: Some(false),
                                    set_all_varchar: false,
                                    trim_header_names: false,
                                },
                                "用户",
                                win,
                                cx,
                            );
                        }),
                    ))
                    .child(Self::studio_toolbar_chip(
                        "imp-col-all-varchar",
                        "全部强制文本",
                        IconName::FileText,
                        pal.pulse,
                        pal,
                        ts,
                        cx.listener(move |this, _, win, cx| {
                            this.apply_action(
                                WorkbenchAction::BatchUpdateStagedImportColumns {
                                    table_id: tid_txt.clone(),
                                    set_all_include: None,
                                    set_all_varchar: true,
                                    trim_header_names: false,
                                },
                                "用户",
                                win,
                                cx,
                            );
                            this.show_ephemeral_toast("已将全部列设为强制文本（保护前导零与超长编码）", cx);
                        }),
                    ))
                    .child(Self::studio_toolbar_chip(
                        "imp-col-clean-hdr",
                        "清理列名空格",
                        IconName::WandSparkles,
                        pal.accent,
                        pal,
                        ts,
                        cx.listener(move |this, _, win, cx| {
                            this.apply_action(
                                WorkbenchAction::BatchUpdateStagedImportColumns {
                                    table_id: tid_trim.clone(),
                                    set_all_include: None,
                                    set_all_varchar: false,
                                    trim_header_names: true,
                                },
                                "用户",
                                win,
                                cx,
                            );
                            this.show_ephemeral_toast("已一键清理列名中的首尾空格与换行符", cx);
                        }),
                    )),
            );

        // 表头行
        let tbl_hdr = div()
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
            .child(div().w(px(28.0)).child("选"))
            .child(div().flex_1().min_w(px(160.0)).child("目标列名（点击原地修改）"))
            .child(div().w(px(236.0)).child("入库类型"))
            .child(div().w(px(144.0)).child("涉密分级（入库生效）"))
            .child(div().w(px(196.0)).child("样本值预览"));

        // 列清单行
        let mut rows_col = div().flex().flex_col();
        for (idx, col) in staged.columns.iter().enumerate() {
            let plan = resolved_import_plan(staged, col);
            let included = plan.map(|p| p.include).unwrap_or(true);
            let target_nm = plan
                .map(|p| p.target_name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| col.name.clone());
            let is_renamed = target_nm != col.name;
            let type_ov = plan
                .map(|p| p.type_override)
                .unwrap_or(ImportColumnTypeOverride::Auto);
            let eff_sens = effective_col_sensitivity(staged, col);
            let is_editing = self.io.import_editing_col_source.as_deref() == Some(col.name.as_str());

            // 采集最多 3 个非空样本值
            let samples: Vec<String> = page
                .map(|p| {
                    p.rows
                        .iter()
                        .filter_map(|r| r.get(idx).and_then(|v| v.as_deref()))
                        .filter(|s| !s.trim().is_empty())
                        .take(3)
                        .map(|s| {
                            let t = s.trim();
                            if t.chars().count() > 14 {
                                format!("{}…", t.chars().take(13).collect::<String>())
                            } else {
                                t.to_string()
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let sample_text = if samples.is_empty() {
                "（全空）".to_string()
            } else {
                samples.join(" · ")
            };

            let tid_chk = tid.clone();
            let src_chk = col.name.clone();
            let src_edit = col.name.clone();
            let init_edit_val = target_nm.clone();

            // 5 态类型选择器
            let mut type_seg = div()
                .w(px(236.0))
                .flex_shrink_0()
                .p(px(2.0))
                .rounded(px(7.0))
                .bg(pal.surface_subtle)
                .border_1()
                .border_color(pal.hairline)
                .flex()
                .items_center()
                .gap(px(2.0));
            for (t_i, opt) in ImportColumnTypeOverride::ALL.iter().copied().enumerate() {
                let active = type_ov == opt;
                let tid_t = tid.clone();
                let src_t = col.name.clone();
                let lbl = if opt == ImportColumnTypeOverride::Auto {
                    format!("自动({})", col.short_type_badge())
                } else {
                    opt.label_cn().to_string()
                };
                type_seg = type_seg.child(
                    div()
                        .id(SharedString::from(format!("imp-ct-{}-{}", idx, t_i)))
                        .cursor_pointer()
                        .flex_1()
                        .h(px(22.0))
                        .px(px(3.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            if opt == ImportColumnTypeOverride::Auto {
                                pal.surface_elevated
                            } else {
                                pal.pulse
                            }
                        } else {
                            Hsla::transparent_black()
                        })
                        .hover(|s| {
                            if active {
                                s
                            } else {
                                s.bg(pal.surface_hover)
                            }
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            if opt == ImportColumnTypeOverride::Auto {
                                pal.ink_primary
                            } else {
                                pal.on_vivid()
                            }
                        } else {
                            pal.ink_muted
                        })
                        .on_click(cx.listener(move |this, _, win, cx| {
                            this.apply_action(
                                WorkbenchAction::UpdateStagedImportColumn {
                                    table_id: tid_t.clone(),
                                    source_name: src_t.clone(),
                                    include: None,
                                    target_name: None,
                                    type_override: Some(opt),
                                    sensitivity_override: None,
                                },
                                "用户",
                                win,
                                cx,
                            );
                        }))
                        .child(lbl),
                );
            }

            // 3 态涉密分级选择器
            let mut sens_seg = div()
                .w(px(144.0))
                .flex_shrink_0()
                .p(px(2.0))
                .rounded(px(7.0))
                .bg(pal.surface_subtle)
                .border_1()
                .border_color(pal.hairline)
                .flex()
                .items_center()
                .gap(px(2.0));
            for (s_i, (lv, lbl, tint)) in [
                (SensitivityLevel::Public, "公开", pal.jade_ok),
                (SensitivityLevel::Sensitive, "敏感", pal.amber_warn),
                (SensitivityLevel::Secret, "涉密", pal.cinnabar_danger),
            ]
            .into_iter()
            .enumerate()
            {
                let active = eff_sens == lv;
                let tid_s = tid.clone();
                let src_s = col.name.clone();
                sens_seg = sens_seg.child(
                    div()
                        .id(SharedString::from(format!("imp-cs-{}-{}", idx, s_i)))
                        .cursor_pointer()
                        .flex_1()
                        .h(px(22.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            tint.opacity(if pal.is_dark { 0.24 } else { 0.16 })
                        } else {
                            Hsla::transparent_black()
                        })
                        .when(active, |d| d.border_1().border_color(tint.opacity(0.45)))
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
                        .on_click(cx.listener(move |this, _, win, cx| {
                            this.apply_action(
                                WorkbenchAction::UpdateStagedImportColumn {
                                    table_id: tid_s.clone(),
                                    source_name: src_s.clone(),
                                    include: None,
                                    target_name: None,
                                    type_override: None,
                                    sensitivity_override: Some(Some(lv)),
                                },
                                "用户",
                                win,
                                cx,
                            );
                        }))
                        .child(lbl),
                );
            }

            let name_cell = if is_editing {
                div()
                    .flex_1()
                    .min_w(px(160.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.accent)
                    .flex()
                    .items_center()
                    .child(
                        Input::new(&self.io.import_col_rename_input)
                            .appearance(false)
                            .cleanable(false),
                    )
                    .into_any_element()
            } else {
                div()
                    .id(SharedString::from(format!("imp-cn-{}", idx)))
                    .flex_1()
                    .min_w(px(160.0))
                    .cursor_pointer()
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(pal.surface_hover))
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.commit_import_col_rename(win, cx);
                        this.io.import_editing_col_source = Some(src_edit.clone());
                        let v = init_edit_val.clone();
                        this.io.import_col_rename_input.update(cx, |s, cx| {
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
                            .text_color(if is_renamed { pal.accent } else { pal.ink_primary })
                            .child(target_nm),
                    )
                    .when(is_renamed, |d| {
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
                            .id(SharedString::from(format!("imp-cchk-{}", idx)))
                            .w(px(28.0))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::UpdateStagedImportColumn {
                                        table_id: tid_chk.clone(),
                                        source_name: src_chk.clone(),
                                        include: Some(!included),
                                        target_name: None,
                                        type_override: None,
                                        sensitivity_override: None,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .size(px(15.0))
                                    .rounded(px(4.5))
                                    .bg(if included { pal.accent } else { pal.surface })
                                    .border_1()
                                    .border_color(if included {
                                        pal.accent
                                    } else {
                                        pal.border_strong
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(included, |d| {
                                        d.child(vec_icon(IconName::Check, 10.0, pal.accent_fg))
                                    }),
                            ),
                    )
                    .child(name_cell)
                    .child(type_seg)
                    .child(sens_seg)
                    .child(
                        div()
                            .w(px(196.0))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(mono_font_family())
                            .font_features(tabular_nums())
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(sample_text),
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
            .child(tbl_hdr)
            .child(
                div()
                    .id("imp-cols-editor-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(rows_col),
            )
    }

    /// Tab 3：多表合并列对齐矩阵（可视化展示跨表共有列、自动 NULL 补空列与数值/文本自动宽化列）
    pub(crate) fn render_import_merge_matrix_tab(
        &self,
        session: &ImportSession,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let chosen: Vec<&StagedImportTable> = session.tables.iter().filter(|t| t.selected).collect();
        if chosen.len() < 2 {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(vec_icon(IconName::Merge, 28.0, pal.ink_muted))
                .child(
                    div()
                        .text_size(ts.body)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.ink_primary)
                        .child("请至少勾选 2 张待导入表以查看合并对齐矩阵"),
                )
                .child(
                    div()
                        .text_size(ts.caption)
                        .text_color(pal.ink_muted)
                        .child("系统按目标列名自动执行 UNION ALL BY NAME 对齐，不同表缺失列自动补 NULL"),
                );
        }

        // 统计并集列（尊重每张表的列裁剪、改名与类型覆写！）
        // col_name -> Vec<Option<(&'static str, bool /* is_numeric */)>> per chosen table
        let mut union_map: BTreeMap<String, Vec<Option<(&'static str, bool)>>> = BTreeMap::new();
        let mut union_order: Vec<String> = Vec::new();
        let mut seen_order: HashSet<String> = HashSet::new();

        for (t_idx, tbl) in chosen.iter().enumerate() {
            for col in &tbl.columns {
                let plan = resolved_import_plan(tbl, col);
                if plan.is_some_and(|p| !p.include) {
                    continue;
                }
                let target_nm = plan
                    .map(|p| p.target_name.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(col.name.as_str())
                    .to_string();
                let ov = plan
                    .map(|p| p.type_override)
                    .unwrap_or(ImportColumnTypeOverride::Auto);
                let (badge, is_num) = match ov {
                    ImportColumnTypeOverride::Auto => (col.short_type_badge(), col.is_numeric),
                    ImportColumnTypeOverride::Varchar => ("文本", false),
                    ImportColumnTypeOverride::BigInt => ("整数", true),
                    ImportColumnTypeOverride::Double => ("小数", true),
                    ImportColumnTypeOverride::Date => ("日期", false),
                };
                if seen_order.insert(target_nm.clone()) {
                    union_order.push(target_nm.clone());
                }
                let entry = union_map
                    .entry(target_nm)
                    .or_insert_with(|| vec![None; chosen.len()]);
                entry[t_idx] = Some((badge, is_num));
            }
        }

        let total_union_cols = union_order.len();
        let mut common_cnt = 0usize;
        let mut sparse_cnt = 0usize;
        let mut widen_cnt = 0usize;
        for name in &union_order {
            if let Some(cells) = union_map.get(name) {
                let present: Vec<_> = cells.iter().flatten().copied().collect();
                if present.len() == chosen.len() {
                    common_cnt += 1;
                } else {
                    sparse_cnt += 1;
                }
                let has_num = present.iter().any(|&(_, n)| n);
                let has_txt = present.iter().any(|&(_, n)| !n);
                if has_num && has_txt {
                    widen_cnt += 1;
                }
            }
        }
        let total_rows: u64 = chosen.iter().map(|t| t.row_count).sum();

        let mut container = div().flex_1().min_h_0().min_w_0().flex().flex_col();

        // 若尚未开启多表合并，提供一键开启横幅
        if !session.merge_into_single {
            container = container.child(
                div()
                    .flex_shrink_0()
                    .px(px(16.0))
                    .py(px(10.0))
                    .bg(pal.pulse_soft)
                    .border_b_1()
                    .border_color(pal.pulse_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(vec_icon(IconName::Merge, 14.0, pal.pulse))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_primary)
                                    .child(format!(
                                        "当前为「分别建表」模式；可一键切换将已选 {} 张表按列名合并为单张总表",
                                        chosen.len()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("imp-matrix-enable-merge")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(pal.pulse)
                            .hover(|s| s.opacity(0.92))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.on_vivid())
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::SetImportOptions {
                                        conflict_policy: None,
                                        merge_into_single: Some(true),
                                        merged_table_name: None,
                                        add_source_column: None,
                                    },
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child("启用合并为一表"),
                    ),
            );
        }

        // 指标汇总条
        let kpi_bar = div()
            .flex_shrink_0()
            .px(px(16.0))
            .py(px(10.0))
            .bg(pal.surface_subtle)
            .border_b_1()
            .border_color(pal.hairline)
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(Self::studio_kpi_pill("合并表数", format!("{} 张", chosen.len()), pal.pulse, pal, ts))
            .child(Self::studio_kpi_pill("并集总列", format!("{} 列", total_union_cols), pal.accent, pal, ts))
            .child(Self::studio_kpi_pill("全表共有", format!("{} 列", common_cnt), pal.jade_ok, pal, ts))
            .child(Self::studio_kpi_pill("NULL 补空", format!("{} 列", sparse_cnt), pal.ink_muted, pal, ts))
            .when(widen_cnt > 0, |d| {
                d.child(Self::studio_kpi_pill("类型自动宽化", format!("{} 列", widen_cnt), pal.amber_warn, pal, ts))
            })
            .child(
                div()
                    .ml_auto()
                    .text_size(ts.micro)
                    .font_features(tabular_nums())
                    .text_color(pal.ink_muted)
                    .child(format!("合并后预计 {}", format_cn_rows(total_rows))),
            );

        // 矩阵表（最多展示前 10 张表的横向列对比，超出提示总量）
        let shown_tables = &chosen[..chosen.len().min(10)];
        let mut matrix_hdr = div()
            .flex_shrink_0()
            .h(px(34.0))
            .px(px(16.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .w(px(180.0))
                    .flex_shrink_0()
                    .text_size(ts.micro)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_muted)
                    .child("并集目标列名"),
            );
        for tbl in shown_tables {
            matrix_hdr = matrix_hdr.child(
                div()
                    .flex_1()
                    .min_w(px(96.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(ts.micro)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .child(tbl.target_table_name.clone()),
            );
        }

        let mut matrix_rows = div().flex().flex_col();
        for (r_idx, col_name) in union_order.iter().enumerate() {
            let cells = &union_map[col_name];
            let has_num = cells.iter().flatten().any(|&(_, n)| n);
            let has_txt = cells.iter().flatten().any(|&(_, n)| !n);
            let is_widen = has_num && has_txt;

            let mut row = div()
                .h(px(36.0))
                .px(px(16.0))
                .border_b_1()
                .border_color(pal.hairline)
                .when(r_idx % 2 == 1, |d| d.bg(pal.grid().zebra))
                .hover(|s| s.bg(pal.surface_hover))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(180.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(ts.caption)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .child(col_name.clone()),
                        )
                        .when(is_widen, |d| {
                            d.child(vec_icon(IconName::TriangleAlert, 11.5, pal.amber_warn))
                        }),
                );

            for cell in &cells[..shown_tables.len()] {
                row = row.child(
                    div()
                        .flex_1()
                        .min_w(px(96.0))
                        .flex()
                        .items_center()
                        .child(match cell {
                            Some((badge, _)) => div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(if is_widen { pal.amber_soft } else { pal.jade_soft })
                                .text_size(ts.micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_widen { pal.amber_warn } else { pal.jade_ok })
                                .child(format!("✓ {}", badge)),
                            None => div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(pal.surface_subtle)
                                .font_family(mono_font_family())
                                .text_size(px(10.0))
                                .text_color(pal.ink_faint)
                                .child("NULL 补空"),
                        }),
                );
            }
            matrix_rows = matrix_rows.child(row);
        }

        container
            .child(kpi_bar)
            .child(matrix_hdr)
            .child(
                div()
                    .id("imp-matrix-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(matrix_rows),
            )
    }

    /// Tab 4：全画布多口令矩阵解锁工作台（彻底取代逼仄单行输入框）
    pub(crate) fn render_import_unlock_studio_tab(
        &self,
        session: &ImportSession,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let locked_cnt = session.locked_files.len();
        let vault_cnt = self.snapshot.vault_passwords.len();
        let raw_pool = self.io.import_password_pool_input.read(cx).value().to_string();
        let parsed_pwds = parse_password_pool_candidates(&raw_pool);
        let input_cnt = parsed_pwds.len();
        let total_candidates = input_cnt + vault_cnt;
        let max_probes = total_candidates * locked_cnt;
        let remember_on = self.io.import_remember_password;

        let mut file_rows = div().flex().flex_col();
        for (idx, lf) in session.locked_files.iter().enumerate() {
            let rm_id = lf.id.clone();
            let parent_path = lf
                .path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            file_rows = file_rows.child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .hover(|s| s.bg(pal.surface_hover))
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
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(30.0))
                                    .flex_shrink_0()
                                    .rounded(px(8.0))
                                    .bg(pal.amber_soft)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(vec_icon(IconName::LockKeyhole, 14.0, pal.amber_warn)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(lf.file_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(ts.micro)
                                            .text_color(if lf.last_error.is_some() {
                                                pal.cinnabar_danger
                                            } else {
                                                pal.ink_muted
                                            })
                                            .child(
                                                lf.last_error
                                                    .clone()
                                                    .unwrap_or(parent_path),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("imp-rm-lk-{}", idx)))
                            .cursor_pointer()
                            .size(px(24.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(pal.cinnabar_soft))
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|w, cx| Tooltip::new("移出待解锁队列").build(w, cx))
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.apply_action(
                                    WorkbenchAction::RemoveLockedImportFile { id: rm_id.clone() },
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::X, 12.0, pal.ink_muted)),
                    ),
            );
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("imp-unlock-studio-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p(px(24.0))
                    .child(
                div()
                    .w_full()
                    .max_w(px(760.0))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    // Hero 口令矩阵控制台卡片
                    .child(
                        div()
                            .rounded(px(14.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.amber_warn.opacity(0.38))
                            .shadow(pal.card_shadow())
                            .p(px(20.0))
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(11.0))
                                            .child(
                                                div()
                                                    .size(px(38.0))
                                                    .rounded(px(10.0))
                                                    .bg(pal.amber_soft)
                                                    .border_1()
                                                    .border_color(pal.amber_warn.opacity(0.35))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(vec_icon(
                                                        IconName::KeyRound,
                                                        18.0,
                                                        pal.amber_warn,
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
                                                            .child("多口令批量矩阵解锁台"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(ts.caption)
                                                            .text_color(pal.ink_muted)
                                                            .child("粘贴多组候选密码（支持换行/逗号/分号/空格），一次全组合试探全部加密文件与嵌套压缩包"),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px(px(9.0))
                                            .py(px(3.5))
                                            .rounded_full()
                                            .bg(pal.amber_soft)
                                            .font_features(tabular_nums())
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.amber_warn)
                                            .child(format!("{} 个待解锁", locked_cnt)),
                                    ),
                            )
                            // 多行口令池文本域
                            .child(
                                div()
                                    .w_full()
                                    .min_h(px(96.0))
                                    .px(px(12.0))
                                    .py(px(10.0))
                                    .rounded(px(10.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(if input_cnt > 0 {
                                        pal.amber_warn.opacity(0.55)
                                    } else {
                                        pal.border_strong
                                    })
                                    .font_family(mono_font_family())
                                    .text_size(ts.body)
                                    .text_color(pal.ink_primary)
                                    .child(
                                        Textarea::new(&self.io.import_password_pool_input)
                                            .appearance(false),
                                    ),
                            )
                            // 实时矩阵遥测栏
                            .child(
                                div()
                                    .px(px(11.0))
                                    .py(px(7.0))
                                    .rounded(px(8.0))
                                    .bg(pal.surface_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(ts.micro)
                                            .font_features(tabular_nums())
                                            .text_color(pal.ink_secondary)
                                            .child(vec_icon(IconName::Sparkles, 12.0, pal.amber_warn))
                                            .child(format!(
                                                "已识别 {} 组输入口令 + 本机密码本 {} 条 → 将对 {} 个文件执行最多 {} 次全组合试探",
                                                input_cnt, vault_cnt, locked_cnt, max_probes
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("imp-unlock-remember")
                                            .cursor_pointer()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.io.import_remember_password =
                                                    !this.io.import_remember_password;
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .text_size(ts.micro)
                                                    .text_color(pal.ink_muted)
                                                    .child("记住命中口令"),
                                            )
                                            .child(Self::render_micro_switch(
                                                remember_on,
                                                pal.amber_warn,
                                                pal,
                                            )),
                                    ),
                            )
                            // 主操作按钮栏
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id("imp-unlock-run-matrix")
                                            .cursor_pointer()
                                            .h(px(34.0))
                                            .px(px(16.0))
                                            .rounded(px(8.0))
                                            .bg(pal.amber_warn)
                                            .hover(|s| s.opacity(0.92))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.5))
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.on_amber())
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                let raw = this
                                                    .io
                                                    .import_password_pool_input
                                                    .read(cx)
                                                    .value()
                                                    .to_string();
                                                let rem = this.io.import_remember_password;
                                                this.apply_action(
                                                    WorkbenchAction::UnlockAllLockedImportFiles {
                                                        passwords: vec![raw],
                                                        remember_in_vault: rem,
                                                    },
                                                    "用户",
                                                    win,
                                                    cx,
                                                );
                                                this.io.import_password_pool_input.update(
                                                    cx,
                                                    |s, cx| s.set_value("", win, cx),
                                                );
                                                if this
                                                    .snapshot
                                                    .import_session
                                                    .as_ref()
                                                    .is_some_and(|s| s.locked_files.is_empty())
                                                {
                                                    this.io.import_center_tab =
                                                        ImportCenterTab::Preview;
                                                }
                                            }))
                                            .child(vec_icon(
                                                IconName::LockOpen,
                                                13.5,
                                                pal.on_amber(),
                                            ))
                                            .child(format!("一键矩阵解锁全部 ({} 文件)", locked_cnt)),
                                    )
                                    .when(vault_cnt > 0, |d| {
                                        d.child(
                                            div()
                                                .id("imp-unlock-vault-only")
                                                .cursor_pointer()
                                                .h(px(34.0))
                                                .px(px(12.0))
                                                .rounded(px(8.0))
                                                .bg(pal.surface_subtle)
                                                .border_1()
                                                .border_color(pal.border_strong)
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(ts.caption)
                                                .text_color(pal.ink_primary)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::UnlockAllLockedImportFiles {
                                                            passwords: Vec::new(),
                                                            remember_in_vault: false,
                                                        },
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(
                                                    IconName::RefreshCw,
                                                    12.0,
                                                    pal.ink_secondary,
                                                ))
                                                .child(format!("仅用密码本 ({} 条) 重试", vault_cnt)),
                                        )
                                    })
                                    .when(!raw_pool.trim().is_empty(), |d| {
                                        d.child(
                                            div()
                                                .id("imp-unlock-clear-pool")
                                                .cursor_pointer()
                                                .h(px(34.0))
                                                .px(px(10.0))
                                                .rounded(px(8.0))
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .text_size(ts.caption)
                                                .text_color(pal.ink_muted)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.io.import_password_pool_input.update(
                                                        cx,
                                                        |s, cx| s.set_value("", win, cx),
                                                    );
                                                    cx.notify();
                                                }))
                                                .child("清空"),
                                        )
                                    }),
                            ),
                    )
                    // 待解锁文件清单卡
                    .child(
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
                                    .py(px(10.0))
                                    .bg(pal.surface_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(format!("待解密文件清单 ({})", locked_cnt)),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_muted)
                                            .child("支持 Excel / WPS (.et) / 加密 ZIP 嵌套包"),
                                    ),
                            )
                            .child(file_rows),
                    ),
            )
            )
    }

    pub(crate) fn studio_toolbar_chip(
        id: &'static str,
        label: &'static str,
        icon: IconName,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .cursor_pointer()
            .h(px(26.0))
            .px(px(9.0))
            .rounded(px(6.5))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .hover(|s| s.bg(pal.surface_hover).border_color(tint.opacity(0.45)))
            .flex()
            .items_center()
            .gap(px(4.5))
            .text_size(ts.micro)
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.ink_primary)
            .on_click(on_click)
            .child(vec_icon(icon, 11.5, tint))
            .child(label)
    }

    pub(crate) fn studio_kpi_pill(
        label: &'static str,
        val: String,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
    ) -> Div {
        div()
            .px(px(9.0))
            .py(px(3.5))
            .rounded(px(7.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.hairline)
            .flex()
            .items_center()
            .gap(px(5.0))
            .child(
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child(label),
            )
            .child(
                div()
                    .font_features(tabular_nums())
                    .text_size(ts.micro)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tint)
                    .child(val),
            )
    }
}
