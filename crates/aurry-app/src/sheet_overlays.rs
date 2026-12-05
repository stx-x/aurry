//! 表格工作台 · 导出格式浮窗与列头漏斗筛选浮窗

use aurry_proto::{ExportFormat, SheetColumn, SheetPage, WorkbenchAction};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 极简精工导出浮窗（零多余解释文案 · 筛选态提供「当前筛选 / 整张原表」二选一 + 纯净格式菜单 + 涉密脱敏开关）
    pub(crate) fn render_export_format_popover(
        &self,
        page: SheetPage,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused_table = self.snapshot.focused_table.clone();
        let default_stem = focused_table
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "查询结果".to_string());
        let mask_on = self.io.export_mask_secret;
        let can_choose_scope = (!page.active_filters.is_empty()
            || page.global_search_query.is_some())
            && focused_table.is_some();
        let export_full = can_choose_scope && self.io.sheet_export_full_table;
        let effective_sql = if export_full {
            focused_table
                .as_ref()
                .map(|t| format!("SELECT * FROM {}", t.qualified_sql()))
                .unwrap_or_else(|| page.sql.clone())
        } else {
            page.sql.clone()
        };

        let has_save_pill = self.snapshot.workspace_kind.is_in_memory()
            && !self.snapshot.folio_cards.is_empty();
        let popover_right_px = if has_save_pill { 132.0 } else { 58.0 };

        div()
            .id("export-popover-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.io.export_popover_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("export-popover-card")
                    .occlude()
                    .absolute()
                    .top(px(6.0))
                    .right(px(popover_right_px))
                    .w(px(220.0))
                    .p(px(6.0))
                    .rounded(px(12.0))
                    .bg(pal.glass_hud)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // 当表头存在活跃筛选时，允许自由选择导出「当前筛选」还是「整张原表」
                    .when(can_choose_scope, |el| {
                        el.child(
                            div()
                                .mb(px(4.0))
                                .p(px(2.5))
                                .rounded(px(8.0))
                                .bg(pal.surface_subtle)
                                .border_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .gap(px(2.5))
                                .child(
                                    div()
                                        .id("exp-scope-filtered")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(24.0))
                                        .rounded(px(6.0))
                                        .when(!export_full, |d| {
                                            d.bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent)
                                        })
                                        .when(export_full, |d| {
                                            d.text_color(pal.ink_muted)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.5))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.io.sheet_export_full_table = false;
                                            cx.notify();
                                        }))
                                        .child("当前筛选"),
                                )
                                .child(
                                    div()
                                        .id("exp-scope-full")
                                        .cursor_pointer()
                                        .flex_1()
                                        .h(px(24.0))
                                        .rounded(px(6.0))
                                        .when(export_full, |d| {
                                            d.bg(pal.surface)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent)
                                        })
                                        .when(!export_full, |d| {
                                            d.text_color(pal.ink_muted)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.5))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.io.sheet_export_full_table = true;
                                            cx.notify();
                                        }))
                                        .child("整张原表"),
                                ),
                        )
                    })
                    .children(ExportFormat::ALL.into_iter().enumerate().map(|(i, fmt)| {
                        let (icon, tint) = match fmt {
                            ExportFormat::Xlsx => (IconName::FileSpreadsheet, pal.jade_ok),
                            ExportFormat::Csv => (IconName::FileText, pal.accent),
                            ExportFormat::Parquet => (IconName::Layers, pal.pulse),
                            ExportFormat::Json => (IconName::Braces, pal.amber_warn),
                        };
                        let sql = effective_sql.clone();
                        let stem = default_stem.clone();
                        div()
                            .id(("exp-fmt-opt", i))
                            .cursor_pointer()
                            .h(px(34.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_between()
                            .on_click(cx.listener(move |this, _, win, cx| {
                                this.pick_and_export_query(
                                    sql.clone(),
                                    stem.clone(),
                                    fmt,
                                    this.io.export_mask_secret,
                                    win,
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .child(vec_icon(icon, 14.0, tint))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child(fmt.short_name()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(format!(".{}", fmt.extension())),
                            )
                    }))
                    .child(div().my(px(4.0)).h(px(1.0)).w_full().bg(pal.hairline))
                    // 涉密列脱敏微型拨动开关
                    .child(
                        div()
                            .id("exp-toggle-mask-secret")
                            .cursor_pointer()
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_between()
                            .tooltip(|window, cx| {
                                Tooltip::new("仅对涉密列柔化脱敏后写出，原表不受影响")
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.io.export_mask_secret = !this.io.export_mask_secret;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(ts.micro)
                                    .text_color(if mask_on {
                                        pal.ink_primary
                                    } else {
                                        pal.ink_muted
                                    })
                                    .child(vec_icon(
                                        IconName::Shield,
                                        12.5,
                                        if mask_on {
                                            pal.amber_warn
                                        } else {
                                            pal.ink_faint
                                        },
                                    ))
                                    .child("涉密脱敏"),
                            )
                            .child(Self::render_micro_switch(mask_on, pal.amber_warn, pal)),
                    )
                    .when(!self.snapshot.folio_cards.is_empty(), |el| {
                        el.child(div().my(px(4.0)).h(px(1.0)).w_full().bg(pal.hairline))
                            .child(
                                div()
                                    .id("exp-open-batch-staging")
                                    .cursor_pointer()
                                    .h(px(32.0))
                                    .px(px(10.0))
                                    .rounded(px(8.0))
                                    .hover(|s| s.bg(pal.jade_soft))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.io.export_popover_open = false;
                                        this.open_export_staging_stage(win, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.5))
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.jade_ok)
                                            .child(vec_icon(
                                                IconName::Layers,
                                                12.5,
                                                pal.jade_ok,
                                            ))
                                            .child("批量导出多表工作台"),
                                    )
                                    .child(vec_icon(IconName::ArrowRight, 11.5, pal.jade_ok)),
                            )
                    }),
            )
    }

    /// 精密表头漏斗筛选悬浮窗（按真实点击坐标与当前视口宽度精准锚定在对应列下方）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_column_filter_popover(
        &self,
        col: SheetColumn,
        funnel_click_x: f32,
        grid_avail_w: f32,
        is_col_filtered: bool,
        total_active_filters: usize,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let popover_w = 308.0f32;
        let top_px = f32::from(ts.header_height) + 4.0;
        let max_left = (grid_avail_w - popover_w - 14.0).max(14.0);
        // 让漏斗图标自然落在弹窗右上方区域，左列/中列/最右列均精准贴合对应列且绝不溢出窗口
        let left_px = (funnel_click_x - (popover_w - 42.0)).clamp(14.0, max_left);

        let syntax_hint = if col.is_numeric {
            ">33   >=1000   10..50   !=0   空值"
        } else if col.is_temporal() {
            ">2026-02   2026-01..2026-03   包含日期"
        } else {
            "直接输入即包含   =精确   !排除   ^前缀"
        };

        let quick_tokens: Vec<(&'static str, &'static str)> = if col.is_numeric {
            vec![(">0", ">0"), (">1万", ">10000"), ("!=0", "!=0"), ("非空", "!null")]
        } else if col.is_temporal() {
            vec![(">2026-02", ">2026-02-01"), ("非空", "!null"), ("为空", "null")]
        } else {
            vec![("非空", "!null"), ("为空", "null")]
        };

        div()
            .id("col-filter-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.sheet.open_filter_column = None;
                    this.sheet.filter_error_msg = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("col-filter-card")
                    .occlude()
                    .absolute()
                    .top(px(top_px))
                    .left(px(left_px))
                    .w(px(308.0))
                    .p(px(12.0))
                    .rounded(px(11.0))
                    .bg(pal.surface_elevated)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.accent_border)
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .child(vec_icon(IconName::Funnel, 12.0, pal.accent))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(col.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(pal.surface_subtle)
                                            .text_size(px(9.5))
                                            .text_color(pal.accent)
                                            .child(col.short_type_badge()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("close-flt-pop")
                                    .cursor_pointer()
                                    .p(px(2.5))
                                    .rounded(px(4.5))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sheet.open_filter_column = None;
                                        this.sheet.filter_error_msg = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 12.0, pal.ink_muted)),
                            ),
                    )
                    .child(
                        div()
                            .px(px(9.0))
                            .py(px(5.0))
                            .rounded(px(7.5))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border_strong)
                            .font_family(mono_font_family())
                            .text_color(pal.ink_primary)
                            .child(Input::new(&self.sheet.column_filter_input).appearance(false)),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(pal.ink_muted)
                            .child(syntax_hint),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(5.0))
                            .children(quick_tokens.into_iter().enumerate().map(|(i, (lbl, expr))| {
                                div()
                                    .id(("flt-quick", i))
                                    .cursor_pointer()
                                    .px(px(7.5))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.border_color(pal.accent_border)
                                            .text_color(pal.accent)
                                    })
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_open_column_filter(expr, win, cx);
                                    }))
                                    .child(lbl)
                            })),
                    )
                    .when_some(self.sheet.filter_error_msg.clone(), |d, err| {
                        d.child(
                            div()
                                .text_size(ts.micro)
                                .text_color(pal.cinnabar_danger)
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .pt(px(2.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id("flt-clear-btn")
                                            .cursor_pointer()
                                            .px(px(8.5))
                                            .py(px(4.0))
                                            .rounded(px(6.0))
                                            .when(is_col_filtered, |d| {
                                                d.bg(pal.amber_soft)
                                                    .text_color(pal.amber_warn)
                                                    .font_weight(FontWeight::MEDIUM)
                                            })
                                            .when(!is_col_filtered, |d| {
                                                d.text_color(pal.ink_muted)
                                            })
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .text_size(ts.micro)
                                            .on_click(cx.listener(|this, _, win, cx| {
                                                this.apply_open_column_filter("", win, cx);
                                            }))
                                            .child(if is_col_filtered {
                                                "取消筛选"
                                            } else {
                                                "清空"
                                            }),
                                    )
                                    .when(total_active_filters > 1, |d| {
                                        d.child(
                                            div()
                                                .id("flt-clear-all-btn")
                                                .cursor_pointer()
                                                .px(px(7.0))
                                                .py(px(4.0))
                                                .rounded(px(6.0))
                                                .hover(|s| {
                                                    s.bg(pal.surface_hover)
                                                        .text_color(pal.ink_primary)
                                                })
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_faint)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.sheet.open_filter_column = None;
                                                    this.sheet.filter_error_msg = None;
                                                    this.apply_action(
                                                        WorkbenchAction::ClearColumnFilters,
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("清空全部"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("flt-apply-btn")
                                    .cursor_pointer()
                                    .px(px(12.0))
                                    .py(px(4.5))
                                    .rounded(px(6.5))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.9))
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        let val =
                                            this.sheet.column_filter_input.read(cx).value().to_string();
                                        this.apply_open_column_filter(&val, win, cx);
                                    }))
                                    .child("应用筛选"),
                            ),
                    ),
            )
    }
}
