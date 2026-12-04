//! 表格右侧「列分布与图表透视抽屉」。
//!
//! 从 `sheet_view.rs` 拆出：数值直方图、分位箱线图、时间粒度分布图与分类环形图。

use aurry_proto::{
    ColumnProfile, ColumnProfileKind, SensitivityLevel, TemporalGranularity, WorkbenchAction,
};
use aurry_storage::cn_format::format_cn_rows;
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{BarChart, PieChart};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

#[derive(Clone)]
struct CategoryPieSlice {
    label: String,
    count: u64,
    share: f64,
    color: Hsla,
}

/// Tukey 1.5×IQR 异常极值上下围栏检测：仅当数据实际存在越界极值时才返回对应阈值
pub(crate) fn compute_tukey_outlier_fences(
    min: f64,
    p25: f64,
    p75: f64,
    max: f64,
) -> (Option<f64>, Option<f64>) {
    let iqr = p75 - p25;
    if !iqr.is_finite() || iqr <= 1e-9 {
        return (None, None);
    }
    let low_fence = p25 - 1.5 * iqr;
    let high_fence = p75 + 1.5 * iqr;
    let low = (min < low_fence).then_some(low_fence);
    let high = (max > high_fence).then_some(high_fence);
    (low, high)
}

/// 生成可直接粘贴至审计底稿、周报或飞书/微信的列分布统计摘要
pub(crate) fn format_profile_markdown_summary(profile: &ColumnProfile) -> String {
    let fill_pct = if profile.total_rows == 0 {
        0.0
    } else {
        (profile.non_null_count as f64) / (profile.total_rows as f64) * 100.0
    };
    let mut lines = vec![
        format!("【列画像】{}（{}）", profile.column_name, profile.data_type),
        format!(
            "- 总行数：{} ｜ 非空完整度：{:.1}%（空值 {} 行）｜ 唯一值：{}",
            profile.total_rows, fill_pct, profile.null_count, profile.distinct_count
        ),
    ];
    if let Some(ref m) = profile.numeric {
        lines.push(format!(
            "- 数值分布：最小 {:.2} ｜ P25 {:.2} ｜ 中位数 {:.2} ｜ 均值 {:.2} ｜ P75 {:.2} ｜ 最大 {:.2}",
            m.min, m.p25, m.median, m.mean, m.p75, m.max
        ));
        let (low_f, high_f) = compute_tukey_outlier_fences(m.min, m.p25, m.p75, m.max);
        if low_f.is_some() || high_f.is_some() {
            let mut notes = Vec::new();
            if let Some(lo) = low_f {
                notes.push(format!("低于 {:.2}", lo));
            }
            if let Some(hi) = high_f {
                notes.push(format!("高于 {:.2}", hi));
            }
            lines.push(format!("- Tukey 1.5×IQR 疑似异常极值：{}", notes.join("，")));
        }
    } else if !profile.buckets.is_empty() {
        let top: Vec<String> = profile
            .buckets
            .iter()
            .take(5)
            .map(|b| format!("{}（{}行 / {:.1}%）", b.label, b.count, b.share * 100.0))
            .collect();
        lines.push(format!("- 高频 Top 分布：{}", top.join("、")));
    }
    lines.join("\n")
}

impl AurryWorkspace {
    /// 双击表头展开的「右侧列分布与图表透视舱」（全中文商业级：BarChart 直方图 + 精密箱线分位图示 + PieChart 环形分布图）
    pub(crate) fn render_column_profile_drawer(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if let Some(ref loading_name) = self.sheet.profile_loading_col
            && self.sheet.column_profile.as_ref().map(|p| p.column_name.as_str())
                != Some(loading_name.as_str())
        {
            return div()
                .size_full()
                .bg(pal.surface)
                .border_l_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(vec_icon(IconName::ChartColumn, 22.0, pal.accent))
                .child(
                    div()
                        .text_size(ts.caption)
                        .text_color(pal.ink_muted)
                        .child(format!("正在统计「{}」列分布…", loading_name)),
                )
                .into_any_element();
        }

        let Some(profile) = self.sheet.column_profile.clone() else {
            return div().size_full().into_any_element();
        };

        let non_null_pct = if profile.total_rows == 0 {
            0.0
        } else {
            (profile.non_null_count as f64) / (profile.total_rows as f64) * 100.0
        };
        let null_pct = (100.0 - non_null_pct).max(0.0);
        let fill_ratio = (non_null_pct / 100.0) as f32;

        let kind_badge = match profile.kind {
            ColumnProfileKind::Numeric => "数值字段",
            ColumnProfileKind::Temporal => "时间字段",
            ColumnProfileKind::Categorical => "分类文本字段",
        };

        let focused_tbl = self.snapshot.focused_table.clone();
        let sens_col_name = profile.column_name.clone();
        let next_sens = profile.sensitivity.cycle_next();
        let summary_copy_txt = format_profile_markdown_summary(&profile);
        let (prev_col_name, next_col_name, col_pos_label) = self
            .snapshot
            .sheet_page
            .as_ref()
            .and_then(|p| {
                let idx = p.columns.iter().position(|c| c.name == profile.column_name)?;
                let total = p.columns.len();
                let prev = idx.checked_sub(1).map(|i| p.columns[i].name.clone());
                let next = (idx + 1 < total).then(|| p.columns[idx + 1].name.clone());
                Some((prev, next, Some(format!("{}/{}", idx + 1, total))))
            })
            .unwrap_or((None, None, None));

        // 构造一键数据体检与 Tukey IQR 异常极值筛选胶囊
        let mut quick_filter_chips: Vec<(String, String, bool)> = Vec::new();
        if profile.null_count > 0 {
            quick_filter_chips.push((
                format!("仅看空值 ({})", format_cn_rows(profile.null_count)),
                "null".to_string(),
                false,
            ));
            quick_filter_chips.push(("排除空值".to_string(), "!null".to_string(), false));
        }
        if profile.sensitivity != SensitivityLevel::Secret
            && let Some(ref m) = profile.numeric
        {
            let (low_f, high_f) = compute_tukey_outlier_fences(m.min, m.p25, m.p75, m.max);
            if let Some(hi) = high_f {
                quick_filter_chips.push((
                    format!("高异常 >{}", Self::fmt_stat(hi)),
                    format!(">{:.4}", hi),
                    true,
                ));
            }
            if let Some(lo) = low_f {
                quick_filter_chips.push((
                    format!("低异常 <{}", Self::fmt_stat(lo)),
                    format!("<{:.4}", lo),
                    true,
                ));
            }
            quick_filter_chips.push((
                format!("高于均值 >{}", Self::fmt_stat(m.mean)),
                format!(">{:.4}", m.mean),
                false,
            ));
        }
        let quick_col_name = profile.column_name.clone();

        div()
            .size_full()
            .bg(pal.surface)
            .border_l_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            // 抽屉顶栏
            .child(
                div()
                    .h(px(42.0))
                    .px(px(14.0))
                    .bg(pal.surface_subtle)
                    .border_b_1()
                    .border_color(pal.border)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(vec_icon(IconName::ChartColumn, 14.0, pal.accent))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(profile.column_name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            // 上一列 / 下一列极速步进器（宽表逐列巡检零来回拖滚动条）
                            .when_some(col_pos_label, |d, pos_lbl| {
                                let has_prev = prev_col_name.is_some();
                                let has_next = next_col_name.is_some();
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(2.0))
                                        .px(px(3.0))
                                        .py(px(1.5))
                                        .rounded(px(5.5))
                                        .bg(pal.surface)
                                        .border_1()
                                        .border_color(pal.hairline)
                                        .child(
                                            div()
                                                .id("prof-prev-col")
                                                .when(has_prev, |el| {
                                                    el.cursor_pointer()
                                                        .hover(|s| s.bg(pal.surface_hover))
                                                })
                                                .size(px(18.0))
                                                .rounded(px(4.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|w, cx| {
                                                    Tooltip::new("剖析上一列").build(w, cx)
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(ref c) = prev_col_name {
                                                        this.request_column_profile(c.clone(), cx);
                                                    }
                                                }))
                                                .child(vec_icon(
                                                    IconName::ChevronLeft,
                                                    11.0,
                                                    if has_prev {
                                                        pal.ink_secondary
                                                    } else {
                                                        pal.ink_faint
                                                    },
                                                )),
                                        )
                                        .child(
                                            div()
                                                .px(px(3.0))
                                                .font_features(tabular_nums())
                                                .text_size(px(9.5))
                                                .text_color(pal.ink_muted)
                                                .child(pos_lbl),
                                        )
                                        .child(
                                            div()
                                                .id("prof-next-col")
                                                .when(has_next, |el| {
                                                    el.cursor_pointer()
                                                        .hover(|s| s.bg(pal.surface_hover))
                                                })
                                                .size(px(18.0))
                                                .rounded(px(4.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .tooltip(|w, cx| {
                                                    Tooltip::new("剖析下一列").build(w, cx)
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(ref c) = next_col_name {
                                                        this.request_column_profile(c.clone(), cx);
                                                    }
                                                }))
                                                .child(vec_icon(
                                                    IconName::ChevronRight,
                                                    11.0,
                                                    if has_next {
                                                        pal.ink_secondary
                                                    } else {
                                                        pal.ink_faint
                                                    },
                                                )),
                                        ),
                                )
                            })
                            // 一键复制列统计摘要（适配审计底稿与周报）
                            .child(
                                div()
                                    .id("prof-copy-summary")
                                    .cursor_pointer()
                                    .p(px(3.5))
                                    .rounded(px(5.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .tooltip(|w, cx| {
                                        Tooltip::new("复制列分布统计摘要").build(w, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            summary_copy_txt.clone(),
                                        ));
                                        this.show_ephemeral_toast("已复制列分布统计摘要", cx);
                                    }))
                                    .child(vec_icon(IconName::Copy, 12.0, pal.ink_muted)),
                            )
                            .when_some(focused_tbl, |d, tbl| {
                                let (s_lbl, s_col, s_bg) = match profile.sensitivity {
                                    SensitivityLevel::Secret => {
                                        ("涉密", pal.amber_warn, pal.amber_soft)
                                    }
                                    SensitivityLevel::Sensitive => {
                                        ("敏感", pal.accent, pal.accent_soft)
                                    }
                                    SensitivityLevel::Public => {
                                        ("公开", pal.ink_muted, pal.surface)
                                    }
                                };
                                d.child(
                                    div()
                                        .id("prof-sens-toggle")
                                        .cursor_pointer()
                                        .px(px(6.5))
                                        .py(px(2.0))
                                        .rounded(px(4.5))
                                        .bg(s_bg)
                                        .border_1()
                                        .border_color(pal.border)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(s_col)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetColumnSensitivity {
                                                    table: tbl.clone(),
                                                    column: sens_col_name.clone(),
                                                    level: next_sens,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.request_column_profile(sens_col_name.clone(), cx);
                                        }))
                                        .child(s_lbl),
                                )
                            })
                            .child(
                                div()
                                    .id("close-col-profile")
                                    .cursor_pointer()
                                    .p(px(3.5))
                                    .rounded(px(5.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sheet.column_profile = None;
                                        this.sheet.profile_loading_col = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 13.0, pal.ink_muted)),
                            ),
                    ),
            )
            // 可滚动内容区
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p(px(14.0))
                    .pb(px(124.0))
                    .flex()
                    .flex_col()
                    .gap(px(15.0))
                    // 字段元数据条
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(format!("{} · {}", kind_badge, profile.data_type))
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .child(format!("耗时 {} 毫秒", profile.elapsed_ms)),
                            ),
                    )
                    // 完整度与三项核心指标卡
                    .child(
                        div()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(ts.micro)
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_secondary)
                                            .child("数据完整度"),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.jade_ok)
                                            .child(format!("{:.1}%", non_null_pct)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(pal.surface)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(fill_ratio.clamp(0.0, 1.0)))
                                            .rounded_full()
                                            .bg(pal.jade_ok),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(7.0))
                                    .child(Self::render_kpi_cell(
                                        "总行数",
                                        format_cn_rows(profile.total_rows),
                                        pal,
                                        ts,
                                    ))
                                    .child(Self::render_kpi_cell(
                                        "唯一值",
                                        format_cn_rows(profile.distinct_count),
                                        pal,
                                        ts,
                                    ))
                                    .child(Self::render_kpi_cell(
                                        "空值率",
                                        format!("{:.1}%", null_pct),
                                        pal,
                                        ts,
                                    )),
                            )
                            // 一键空值定位与 Tukey 1.5×IQR 异常极值筛选胶囊
                            .when(!quick_filter_chips.is_empty(), |d| {
                                d.child(
                                    div()
                                        .pt(px(2.0))
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(5.0))
                                        .children(quick_filter_chips.into_iter().enumerate().map(
                                            |(qi, (lbl, expr, is_warn))| {
                                                let col_n = quick_col_name.clone();
                                                div()
                                                    .id(("prof-qflt", qi))
                                                    .cursor_pointer()
                                                    .px(px(7.5))
                                                    .py(px(2.5))
                                                    .rounded(px(5.5))
                                                    .bg(if is_warn {
                                                        pal.amber_soft
                                                    } else {
                                                        pal.surface
                                                    })
                                                    .border_1()
                                                    .border_color(if is_warn {
                                                        pal.amber_warn.opacity(0.5)
                                                    } else {
                                                        pal.border
                                                    })
                                                    .hover(|s| {
                                                        s.border_color(pal.accent_border)
                                                            .bg(pal.accent_soft)
                                                    })
                                                    .text_size(px(10.0))
                                                    .font_weight(if is_warn {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if is_warn {
                                                        pal.amber_warn
                                                    } else {
                                                        pal.ink_secondary
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.apply_action(
                                                                WorkbenchAction::SetColumnFilter {
                                                                    column: col_n.clone(),
                                                                    expression: Some(expr.clone()),
                                                                },
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(lbl)
                                            },
                                        )),
                                )
                            }),
                    )
                    // 按字段类型呈现交互式图表 + 精密分布矩阵
                    .child(self.render_profile_distribution_section(&profile, pal, ts, cx)),
            )
            .into_any_element()
    }

    fn render_profile_distribution_section(
        &self,
        profile: &ColumnProfile,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match profile.kind {
            ColumnProfileKind::Numeric => {
                let buckets = profile.buckets.clone();
                let accent = pal.accent;
                let chart_key = format!("num-{}-{}", profile.column_name, profile.total_rows);
                let chart_el: AnyElement = if !buckets.is_empty() {
                    div()
                        .w_full()
                        .h(px(184.0))
                        .p(px(12.0))
                        .rounded(px(12.0))
                        .bg(pal.glass_panel_soft)
                        .border_1()
                        .border_color(pal.glass_border)
                        .child(
                            BarChart::new(buckets)
                                .id("num-hist-chart")
                                .appear_key(chart_key)
                                .band(|b| SharedString::from(b.label.clone()))
                                .value(|b| b.count as f64)
                                .fill_gradient(move |_, _, _| {
                                    [
                                        linear_color_stop(accent.opacity(0.24), 0.0),
                                        linear_color_stop(accent, 1.0),
                                    ]
                                })
                                .corner_radii(Corners {
                                    top_left: px(5.0),
                                    top_right: px(5.0),
                                    bottom_left: px(0.0),
                                    bottom_right: px(0.0),
                                })
                                .band_tick_count(4)
                                .value_axis(true)
                                .value_tick_count(4)
                                .value_tick_format(|v| Self::fmt_stat(v))
                                .grid(true)
                                .grid_dashed(true)
                                .tooltip_title(|b| SharedString::from(b.detail.clone()))
                                .tooltip_value(|b, _| {
                                    SharedString::from(format!(
                                        "{} 行（占比 {:.1}%）",
                                        b.count,
                                        b.share * 100.0
                                    ))
                                }),
                        )
                        .into_any_element()
                } else {
                    div().into_any_element()
                };

                // 精密箱线分位区间可视化图（最小值 — [ P25 ┃ 中位数 ┃ P75 ] — 最大值）
                let box_plot_el = profile.numeric.as_ref().map(|m| {
                    let span = (m.max - m.min).abs().max(1e-9);
                    let p25_r = (((m.p25 - m.min) / span) as f32).clamp(0.0, 1.0);
                    let med_r = (((m.median - m.min) / span) as f32).clamp(0.0, 1.0);
                    let p75_r = (((m.p75 - m.min) / span) as f32).clamp(p25_r, 1.0);
                    let iqr_w = (p75_r - p25_r).max(0.03);

                    div()
                        .p(px(12.0))
                        .rounded(px(10.0))
                        .bg(pal.surface_subtle)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .flex_col()
                        .gap(px(9.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.micro)
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_secondary)
                                        .child("分位箱线区间"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_color(pal.accent)
                                        .child(format!("中位 {}", Self::fmt_stat(m.median))),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(22.0))
                                .relative()
                                .flex()
                                .items_center()
                                // 须线全轴
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(2.0))
                                        .rounded_full()
                                        .bg(pal.border_strong),
                                )
                                // 左端最小值刻度
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .w(px(2.0))
                                        .h(px(10.0))
                                        .rounded_full()
                                        .bg(pal.ink_muted),
                                )
                                // 右端最大值刻度
                                .child(
                                    div()
                                        .absolute()
                                        .right_0()
                                        .w(px(2.0))
                                        .h(px(10.0))
                                        .rounded_full()
                                        .bg(pal.ink_muted),
                                )
                                // 四分位 IQR 箱体
                                .child(
                                    div()
                                        .absolute()
                                        .left(relative(p25_r))
                                        .w(relative(iqr_w.min(1.0 - p25_r)))
                                        .h(px(14.0))
                                        .rounded(px(3.5))
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent),
                                )
                                // 中位数高亮标尺
                                .child(
                                    div()
                                        .absolute()
                                        .left(relative(med_r.min(0.985)))
                                        .w(px(2.5))
                                        .h(px(18.0))
                                        .rounded_full()
                                        .bg(pal.accent),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .font_family(mono_font_family())
                                .font_features(tabular_nums())
                                .text_size(px(10.0))
                                .text_color(pal.ink_muted)
                                .child(format!("最小 {}", Self::fmt_stat(m.min)))
                                .child(format!("P25 {}", Self::fmt_stat(m.p25)))
                                .child(format!("P75 {}", Self::fmt_stat(m.p75)))
                                .child(format!("最大 {}", Self::fmt_stat(m.max))),
                        )
                });

                let metrics_grid = profile.numeric.as_ref().map(|m| {
                    let rows = [
                        ("最小值", Self::fmt_stat(m.min), "最大值", Self::fmt_stat(m.max)),
                        ("25% 分位", Self::fmt_stat(m.p25), "75% 分位", Self::fmt_stat(m.p75)),
                        ("中位数", Self::fmt_stat(m.median), "均值", Self::fmt_stat(m.mean)),
                        ("总计", Self::fmt_stat(m.sum), "标准差", Self::fmt_stat(m.std_dev)),
                    ];
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .children(rows.into_iter().map(|(l1, v1, l2, v2)| {
                            div()
                                .flex()
                                .gap(px(7.0))
                                .child(Self::render_stat_box(l1, v1, pal, ts))
                                .child(Self::render_stat_box(l2, v2, pal, ts))
                        }))
                });

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_muted)
                                    .child("数值分布直方图（12 区间）"),
                            )
                            .child(chart_el),
                    )
                    .when_some(box_plot_el, |d, bp| d.child(bp))
                    .when_some(metrics_grid, |d, grid| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_muted)
                                        .child("分位与聚合统计"),
                                )
                                .child(grid),
                        )
                    })
                    .into_any_element()
            }
            ColumnProfileKind::Temporal => {
                let buckets = profile.buckets.clone();
                let pulse = pal.pulse;
                let col_for_gran = profile.column_name.clone();
                let col_for_filter = profile.column_name.clone();
                let active_req = profile
                    .temporal
                    .as_ref()
                    .map(|t| t.requested_granularity)
                    .unwrap_or(TemporalGranularity::Auto);
                let active_resolved = profile
                    .temporal
                    .as_ref()
                    .map(|t| t.active_granularity)
                    .unwrap_or(TemporalGranularity::Month);

                let chart_key = format!(
                    "ts-{}-{}-{:?}",
                    profile.column_name, profile.total_rows, active_resolved
                );
                let chart_el: AnyElement = if !buckets.is_empty() {
                    div()
                        .w_full()
                        .h(px(184.0))
                        .p(px(12.0))
                        .rounded(px(12.0))
                        .bg(pal.glass_panel_soft)
                        .border_1()
                        .border_color(pal.glass_border)
                        .child(
                            BarChart::new(buckets.clone())
                                .id("temporal-dist-chart")
                                .appear_key(chart_key)
                                .band(|b| SharedString::from(b.label.clone()))
                                .value(|b| b.count as f64)
                                .fill_gradient(move |_, _, _| {
                                    [
                                        linear_color_stop(pulse.opacity(0.24), 0.0),
                                        linear_color_stop(pulse, 1.0),
                                    ]
                                })
                                .corner_radii(Corners {
                                    top_left: px(5.0),
                                    top_right: px(5.0),
                                    bottom_left: px(0.0),
                                    bottom_right: px(0.0),
                                })
                                .band_tick_count(4)
                                .value_axis(true)
                                .value_tick_count(4)
                                .value_tick_format(|v| Self::fmt_stat(v))
                                .grid(true)
                                .grid_dashed(true)
                                .tooltip_title(|b| SharedString::from(b.detail.clone()))
                                .tooltip_value(|b, _| {
                                    SharedString::from(format!(
                                        "{} 行（占比 {:.1}%）",
                                        b.count,
                                        b.share * 100.0
                                    ))
                                }),
                        )
                        .into_any_element()
                } else {
                    div().into_any_element()
                };

                // 分段粒度切换胶囊条（自动 / 年 / 季 / 月 / 周 / 日 / 时）
                let gran_strip = div()
                    .p(px(3.0))
                    .rounded_full()
                    .bg(pal.surface_subtle)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(2.0))
                    .children(
                        TemporalGranularity::ALL_CHOICES
                            .into_iter()
                            .enumerate()
                            .map(|(i, gran)| {
                                let selected = active_req == gran;
                                let cname = col_for_gran.clone();
                                div()
                                    .id(("tm-gran-btn", i))
                                    .cursor_pointer()
                                    .flex_1()
                                    .py(px(4.0))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(10.5))
                                    .when(selected, |d| {
                                        d.bg(pal.pulse)
                                            .text_color(pal.accent_fg)
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!selected, |d| {
                                        d.text_color(pal.ink_muted)
                                            .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_column_profile_with_granularity(
                                            cname.clone(),
                                            gran,
                                            cx,
                                        );
                                    }))
                                    .child(gran.short_label_cn())
                            }),
                    );

                // 周内节律迷你热力条（周一 ~ 周日）
                let weekday_card = profile.temporal.as_ref().and_then(|tm| {
                    let max_d = tm.weekday_counts.iter().copied().max().unwrap_or(0);
                    if max_d == 0 {
                        return None;
                    }
                    let day_labels = ["一", "二", "三", "四", "五", "六", "日"];
                    Some(
                        div()
                            .p(px(11.0))
                            .rounded(px(10.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(9.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(ts.micro)
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_secondary)
                                            .child("周内分布节律"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child("周一至周日"),
                                    ),
                            )
                            .child(
                                div()
                                    .h(px(62.0))
                                    .flex()
                                    .items_end()
                                    .gap(px(6.0))
                                    .children((0..7).map(|idx| {
                                        let cnt = tm.weekday_counts[idx];
                                        let h_px = ((cnt as f32 / max_d as f32) * 38.0).max(4.0);
                                        let is_weekend = idx >= 5;
                                        let bar_col = if is_weekend {
                                            pal.pulse
                                        } else {
                                            pal.accent
                                        };
                                        let tip = format!("周{}：{} 行", day_labels[idx], cnt);
                                        div()
                                            .id(("tm-dow-bar", idx))
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .justify_end()
                                            .gap(px(4.0))
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(tip.clone()).build(window, cx)
                                            })
                                            .child(
                                                div()
                                                    .w(px(14.0))
                                                    .h(px(h_px))
                                                    .rounded_t(px(4.0))
                                                    .bg(bar_col.opacity(if cnt == max_d {
                                                        0.95
                                                    } else {
                                                        0.55
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.0))
                                                    .text_color(if is_weekend {
                                                        pal.pulse
                                                    } else {
                                                        pal.ink_muted
                                                    })
                                                    .child(day_labels[idx]),
                                            )
                                    })),
                            ),
                    )
                });

                // 可点击时间段明细（最多展示前 10 个核心时段，轻点直接筛选该时段）
                let max_b_cnt = buckets.iter().map(|b| b.count).max().unwrap_or(1).max(1);
                let period_list_el: Option<Div> = if !buckets.is_empty() {
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_muted)
                                    .child("按时段快速筛选（点击直滤）"),
                            )
                            .children(buckets.iter().take(10).enumerate().map(|(i, b)| {
                                let ratio = (b.count as f32 / max_b_cnt as f32).clamp(0.03, 1.0);
                                let flt = b.filter_expr.clone();
                                let cname = col_for_filter.clone();
                                div()
                                    .id(("tm-period-row", i))
                                    .when(flt.is_some(), |d| {
                                        d.cursor_pointer().hover(|s| {
                                            s.bg(pal.surface_hover)
                                                .border_color(pal.pulse_border)
                                        })
                                    })
                                    .p(px(7.5))
                                    .rounded(px(7.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.5))
                                    .when_some(flt, |d, expr| {
                                        d.on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetColumnFilter {
                                                    column: cname.clone(),
                                                    expression: Some(expr.clone()),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.ink_primary)
                                                    .child(b.detail.clone()),
                                            )
                                            .child(
                                                div()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .child(format!(
                                                        "{}（{:.1}%）",
                                                        b.count,
                                                        b.share * 100.0
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(4.0))
                                            .rounded_full()
                                            .bg(pal.surface)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(ratio))
                                                    .rounded_full()
                                                    .bg(pal.pulse),
                                            ),
                                    )
                            })),
                    )
                } else {
                    None
                };

                div()
                    .flex()
                    .flex_col()
                    .gap(px(13.0))
                    // 粒度切换分段胶囊条
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_muted)
                                            .child("时间分布粒度"),
                                    )
                                    .when(active_req == TemporalGranularity::Auto, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.pulse)
                                                .child(format!(
                                                    "已自动按{}聚合",
                                                    active_resolved.short_label_cn()
                                                )),
                                        )
                                    }),
                            )
                            .child(gran_strip),
                    )
                    // 时间趋势柱图
                    .child(chart_el)
                    // 跨度、周期数、峰值与边界
                    .when_some(profile.temporal.clone(), |d, tm| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(7.0))
                                .child(Self::render_stat_box(
                                    "时间跨度",
                                    tm.span_human,
                                    pal,
                                    ts,
                                ))
                                .child(Self::render_stat_box(
                                    "覆盖周期",
                                    format!("{} {}", tm.period_count, active_resolved.unit_cn()),
                                    pal,
                                    ts,
                                )),
                        )
                        .when(!tm.peak_label.is_empty(), |d2| {
                            d2.child(Self::render_stat_box(
                                "峰值时段",
                                format!("{} · {} 行", tm.peak_label, tm.peak_count),
                                pal,
                                ts,
                            ))
                        })
                        .when_some(weekday_card, |d2, wc| d2.child(wc))
                        .when_some(period_list_el, |d2, pl| d2.child(pl))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_muted)
                                        .child("起止时间边界"),
                                )
                                .child(Self::render_stat_box("最早时间", tm.min_val, pal, ts))
                                .child(Self::render_stat_box("最晚时间", tm.max_val, pal, ts)),
                        )
                    })
                    .into_any_element()
            }
            ColumnProfileKind::Categorical => {
                let col_for_filter = profile.column_name.clone();
                let is_secret = profile.sensitivity == SensitivityLevel::Secret;
                let max_cnt = profile
                    .buckets
                    .iter()
                    .map(|b| b.count)
                    .max()
                    .unwrap_or(1)
                    .max(1);

                // 组装环形占比图数据（前 5 项 + 其余合并为「其他」）
                let slice_colors: [Hsla; 6] = pal.chart_series();
                let mut pie_slices: Vec<CategoryPieSlice> = profile
                    .buckets
                    .iter()
                    .take(5)
                    .enumerate()
                    .map(|(i, b)| CategoryPieSlice {
                        label: b.detail.clone(),
                        count: b.count,
                        share: b.share,
                        color: slice_colors[i % 5],
                    })
                    .collect();
                let top_sum: u64 = pie_slices.iter().map(|s| s.count).sum();
                if profile.non_null_count > top_sum {
                    let other_cnt = profile.non_null_count - top_sum;
                    let other_share = (other_cnt as f64) / (profile.non_null_count.max(1) as f64);
                    pie_slices.push(CategoryPieSlice {
                        label: "其他值".to_string(),
                        count: other_cnt,
                        share: other_share,
                        color: slice_colors[5],
                    });
                }

                let donut_key = format!("pie-{}-{}", profile.column_name, profile.total_rows);
                let legend_slices = pie_slices.clone();
                let donut_card: Option<Div> = if !pie_slices.is_empty() {
                    Some(
                        div()
                            .p(px(14.0))
                            .rounded(px(12.0))
                            .bg(pal.glass_panel_soft)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .child(
                                div().size(px(132.0)).flex_shrink_0().child(
                                    PieChart::new(pie_slices)
                                        .id("cat-donut-chart")
                                        .appear_key(donut_key)
                                        .inner_radius_ratio(0.64)
                                        .pad_angle(0.04)
                                        .value(|s| s.count as f32)
                                        .color(|s| s.color)
                                        .tooltip_name(|s| SharedString::from(s.label.clone()))
                                        .tooltip_value(|s, _, _| {
                                            SharedString::from(format!(
                                                "{} 行（{:.1}%）",
                                                s.count,
                                                s.share * 100.0
                                            ))
                                        }),
                                ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.5))
                                    .children(legend_slices.into_iter().map(|s| {
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.5))
                                                    .child(
                                                        div()
                                                            .size(px(7.0))
                                                            .flex_shrink_0()
                                                            .rounded_full()
                                                            .bg(s.color),
                                                    )
                                                    .child(
                                                        div()
                                                            .overflow_hidden()
                                                            .text_size(ts.micro)
                                                            .text_color(pal.ink_primary)
                                                            .child(s.label),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .child(format!("{:.1}%", s.share * 100.0)),
                                            )
                                    })),
                            ),
                    )
                } else {
                    None
                };

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .when_some(donut_card, |d, card| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_muted)
                                        .child("高频占比环形图"),
                                )
                                .child(card),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_muted)
                                    .child(if is_secret {
                                        format!(
                                            "高频值排行 · 共 {} 种唯一值",
                                            profile.distinct_count
                                        )
                                    } else {
                                        format!(
                                            "高频值排行 · {} 种唯一值（点击可筛选）",
                                            profile.distinct_count
                                        )
                                    }),
                            )
                            .children(profile.buckets.iter().enumerate().map(|(i, b)| {
                                let ratio = (b.count as f32) / (max_cnt as f32);
                                let filter_val = b.detail.clone();
                                let col_target = col_for_filter.clone();
                                let bar_color = slice_colors[i.min(4)];
                                div()
                                    .id(("cat-dist-row", i))
                                    .when(!is_secret, |d| {
                                        d.cursor_pointer().hover(|s| {
                                            s.bg(pal.surface_hover)
                                                .border_color(pal.accent_border)
                                        })
                                    })
                                    .p(px(8.0))
                                    .rounded(px(7.5))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .when(!is_secret, |d| {
                                        d.on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::SetColumnFilter {
                                                    column: col_target.clone(),
                                                    expression: Some(format!("={}", filter_val)),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .w(px(16.0))
                                                            .text_size(px(10.0))
                                                            .font_family(mono_font_family())
                                                            .text_color(pal.ink_faint)
                                                            .child(format!("{}", i + 1)),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .overflow_hidden()
                                                            .text_size(ts.caption)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(pal.ink_primary)
                                                            .child(b.detail.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(mono_font_family())
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_muted)
                                                    .child(format!(
                                                        "{}（{:.1}%）",
                                                        b.count,
                                                        b.share * 100.0
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(4.5))
                                            .rounded_full()
                                            .bg(pal.surface)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(ratio.clamp(0.02, 1.0)))
                                                    .rounded_full()
                                                    .bg(bar_color),
                                            ),
                                    )
                            })),
                    )
                    .when_some(profile.text_len.clone(), |d, tl| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_muted)
                                        .child("文本长度统计"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(7.0))
                                        .child(Self::render_kpi_cell(
                                            "最短",
                                            format!("{} 字", tl.min_chars),
                                            pal,
                                            ts,
                                        ))
                                        .child(Self::render_kpi_cell(
                                            "平均",
                                            format!("{:.1} 字", tl.avg_chars),
                                            pal,
                                            ts,
                                        ))
                                        .child(Self::render_kpi_cell(
                                            "最长",
                                            format!("{} 字", tl.max_chars),
                                            pal,
                                            ts,
                                        )),
                                ),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn render_kpi_cell(label: &'static str, val: String, pal: InkPalette, ts: TypeScale) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .p(px(8.0))
            .rounded(px(7.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.hairline)
            .flex()
            .flex_col()
            .gap(px(2.5))
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(pal.ink_muted)
                    .child(label),
            )
            .child(
                div()
                    .overflow_hidden()
                    .font_family(mono_font_family())
                    .font_features(tabular_nums())
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .child(val),
            )
    }

    fn render_stat_box(label: &'static str, val: String, pal: InkPalette, ts: TypeScale) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.5))
            .bg(pal.surface_subtle)
            .border_1()
            .border_color(pal.hairline)
            .flex()
            .flex_col()
            .gap(px(2.5))
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(pal.ink_muted)
                    .child(label),
            )
            .child(
                div()
                    .overflow_hidden()
                    .font_family(mono_font_family())
                    .font_features(tabular_nums())
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.ink_primary)
                    .child(val),
            )
    }

    fn fmt_stat(v: f64) -> String {
        if v.abs() >= 100_000_000.0 {
            format!("{:.2}亿", v / 100_000_000.0)
        } else if (v - v.round()).abs() < 1e-6 && v.abs() < 1_000_000_000.0 {
            format!("{:.0}", v)
        } else {
            format!("{:.2}", v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::compute_tukey_outlier_fences;

    #[test]
    fn tukey_outlier_fences_flag_only_true_iqr_outliers() {
        // P25=100, P75=200 => IQR=100 => low=-50, high=350
        assert_eq!(
            compute_tukey_outlier_fences(80.0, 100.0, 200.0, 950.0),
            (None, Some(350.0))
        );
        assert_eq!(
            compute_tukey_outlier_fences(-120.0, 100.0, 200.0, 220.0),
            (Some(-50.0), None)
        );
        assert_eq!(
            compute_tukey_outlier_fences(90.0, 100.0, 200.0, 260.0),
            (None, None)
        );
        assert_eq!(
            compute_tukey_outlier_fences(10.0, 10.0, 10.0, 10.0),
            (None, None)
        );
    }
}
