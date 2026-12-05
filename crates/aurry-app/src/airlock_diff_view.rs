//! 空气锁 · 脱敏对照高性能视图（零每帧 Diff 计算 · 对齐分片双舱 · 防挤压映射词典）
//!
//! 性能不变量：
//! - 所有高亮字节区间在 `AirlockDiffReport` 构造时以 O(N) 一次预计算完成，UI 渲染路径 0ms 零 Diff 抖动；
//! - 分片数量与映射词典渲染条数严格封顶（最多 6 段对照卡 + 最多 24 条映射），杜绝大表下 DOM 节点爆炸卡顿。

use std::ops::Range;

use aurry_agent::airlock::build_diff_segment;
use aurry_proto::{AirlockDiffReport, AirlockDiffSegment, AirlockTokenMapping};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ds::{radius, space};
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};

/// 映射词典单屏最大渲染条目数（防止百行涉密表触发数千 GPUI 节点布局卡顿）
const MAX_VISIBLE_MAPPINGS: usize = 24;
/// 单段文本卡片最大展示片段数
const MAX_VISIBLE_SEGMENTS: usize = 6;

fn build_highlights_from_spans(
    text_len: usize,
    spans: &[(usize, usize)],
    fg: Hsla,
    bg_tint: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let style = HighlightStyle {
        color: Some(fg),
        background_color: Some(bg_tint),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    spans
        .iter()
        .filter_map(|&(s, e)| {
            let start = s.min(text_len);
            let end = e.min(text_len);
            (start < end).then_some((start..end, style))
        })
        .collect()
}

fn short_cipher_label(method: &str) -> &'static str {
    if method.contains("FF1") {
        "FF1"
    } else if method.contains("单元") {
        "单元隔离"
    } else {
        "代号"
    }
}

fn clip_label(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", head)
    } else {
        head
    }
}

/// 空气锁 · 高性能脱敏对照组件（支持右侧窄栏紧凑双段对比与安全中心宽屏并排双栏对比）
pub(crate) fn render_airlock_diff_view(
    report: &AirlockDiffReport,
    side_by_side: bool,
    pal: InkPalette,
    ts: TypeScale,
) -> AnyElement {
    let total_protected = report.fpe_count + report.entity_count;
    let protected = total_protected > 0;
    let accent_status = if protected {
        pal.jade_ok
    } else {
        pal.ink_muted
    };

    // 优先直接使用报告中 O(N) 预计算的对齐分片；兼容历史无 segments 报告时按 O(N) 兜底生成单段
    let fallback_segment: Option<AirlockDiffSegment> =
        if report.segments.is_empty() && !report.before_preview.trim().is_empty() {
            let b = clip_label(&report.before_preview, 420);
            let a = clip_label(&report.after_preview, 420);
            Some(build_diff_segment("出境对照摘要", b, a, &report.mappings))
        } else {
            None
        };
    let segments: Vec<&AirlockDiffSegment> = if !report.segments.is_empty() {
        report.segments.iter().take(MAX_VISIBLE_SEGMENTS).collect()
    } else {
        fallback_segment.iter().collect()
    };

    // 1. 顶部精简状态与指标汇总带
    let (status_bg, status_border) = if protected {
        (pal.jade_soft, pal.jade_ok.opacity(0.32))
    } else {
        (pal.surface_subtle, pal.hairline)
    };
    let verdict_header = div()
        .w_full()
        .relative()
        .overflow_hidden()
        .rounded(px(radius::CARD))
        .bg(pal.glass_panel_soft)
        .border_1()
        .border_color(if protected { status_border } else { pal.glass_border })
        .flex()
        .child(div().w(px(3.0)).flex_shrink_0().bg(accent_status))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(space::L))
                .py(px(space::M + 2.0))
                .flex()
                .flex_col()
                .gap(px(space::S + 1.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(space::M))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(space::S))
                                .min_w_0()
                                .child(vec_icon(IconName::ShieldCheck, 13.5, accent_status))
                                .child(
                                    div()
                                        .text_size(ts.caption)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if protected { pal.ink_primary } else { pal.ink_secondary })
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(if protected {
                                            format!("已拦截置换 {} 处涉密真值", total_protected)
                                        } else {
                                            "本次出境未包含涉密真值".to_string()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(space::M))
                                .py(px(space::XXS))
                                .rounded_full()
                                .bg(status_bg)
                                .border_1()
                                .border_color(status_border)
                                .text_size(px(10.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(accent_status)
                                .child(report.posture.badge_label()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(space::M))
                        .flex_wrap()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(space::S))
                                .font_family(mono_font_family())
                                .font_features(tabular_nums())
                                .text_size(px(10.0))
                                .child(metric_chip("FF1", report.fpe_count, pal.accent, pal))
                                .child(metric_chip("代号", report.entity_count, pal.jade_ok, pal))
                                .child(metric_chip("映射", report.mappings.len(), pal.ink_secondary, pal)),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(pal.ink_faint)
                                .child("零明文落盘 · 会话结束即零化"),
                        ),
                ),
        );

    let visible_mappings = &report.mappings[..report.mappings.len().min(MAX_VISIBLE_MAPPINGS)];
    let hidden_mappings = report.mappings.len().saturating_sub(MAX_VISIBLE_MAPPINGS);

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(space::L))
        .child(verdict_header)
        // 2. 对齐分片对照卡（明文与密文紧邻呈现，一眼核验无需翻屏）
        .children(
            segments
                .into_iter()
                .map(|seg| render_diff_segment_card(seg, side_by_side, pal, ts)),
        )
        // 3. 防挤压响应式双向映射词典（封顶 24 条防 DOM 爆炸）
        .when(!visible_mappings.is_empty(), |el| {
            el.child(render_mapping_ledger(
                visible_mappings,
                report.mappings.len(),
                hidden_mappings,
                side_by_side,
                pal,
                ts,
            ))
        })
        .into_any_element()
}

fn card_shell(pal: InkPalette) -> Div {
    div()
        .w_full()
        .rounded(px(radius::CARD))
        .bg(pal.glass_panel_soft)
        .border_1()
        .border_color(pal.glass_border)
        .overflow_hidden()
        .flex()
        .flex_col()
}

fn metric_chip(label: &'static str, count: usize, tint: Hsla, pal: InkPalette) -> Div {
    div()
        .px(px(space::S + 1.0))
        .py(px(space::XXS))
        .rounded(px(radius::CONTROL))
        .bg(pal.surface_subtle)
        .border_1()
        .border_color(pal.hairline)
        .flex()
        .items_center()
        .gap(px(space::XS))
        .child(div().text_color(pal.ink_faint).child(label))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if count > 0 { tint } else { pal.ink_muted })
                .child(format!("{}", count)),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_diff_half_pane(
    label: &'static str,
    sublabel: &'static str,
    text: &str,
    spans: &[(usize, usize)],
    accent: Hsla,
    body_color: Hsla,
    sublabel_color: Hsla,
    rail_opacity: f32,
    pal: InkPalette,
    ts: TypeScale,
) -> Div {
    let hl_bg = accent.opacity(if pal.is_dark { 0.20 } else { 0.13 });
    let hl = build_highlights_from_spans(text.len(), spans, accent, hl_bg);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .child(div().w(px(2.0)).flex_shrink_0().bg(accent.opacity(rail_opacity)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(space::L))
                .py(px(space::M + 2.0))
                .flex()
                .flex_col()
                .gap(px(space::S))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(space::S))
                                .child(div().size(px(5.5)).rounded_full().bg(accent))
                                .child(div().text_size(px(10.5)).font_weight(FontWeight::SEMIBOLD).text_color(accent).child(label)),
                        )
                        .child(div().text_size(px(9.5)).text_color(sublabel_color).child(sublabel)),
                )
                .child(
                    div()
                        .text_size(ts.caption)
                        .line_height(relative(1.64))
                        .text_color(body_color)
                        .child(StyledText::new(text.to_string()).with_highlights(hl)),
                ),
        )
}

fn render_diff_segment_card(
    seg: &AirlockDiffSegment,
    side_by_side: bool,
    pal: InkPalette,
    ts: TypeScale,
) -> Div {
    let before_pane = render_diff_half_pane(
        "本地明文",
        "仅驻留本机",
        &seg.before_text,
        &seg.before_spans,
        pal.cinnabar_danger,
        pal.ink_secondary,
        pal.ink_faint,
        if seg.hit_count > 0 { 0.72 } else { 0.28 },
        pal,
        ts,
    );
    let after_pane = render_diff_half_pane(
        "出境密文",
        "网卡实际发送",
        &seg.after_text,
        &seg.after_spans,
        pal.jade_ok,
        pal.ink_primary,
        pal.jade_ok.opacity(0.85),
        if seg.hit_count > 0 { 0.78 } else { 0.28 },
        pal,
        ts,
    );

    card_shell(pal)
        // 卡片顶带：来源标签 + 本段命中数
        .child(
            div()
                .px(px(space::L))
                .py(px(space::S + 1.0))
                .bg(pal.surface_subtle)
                .border_b_1()
                .border_color(pal.hairline)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(space::M))
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.ink_primary)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(seg.source_tag.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(space::S + 1.0))
                        .py(px(1.5))
                        .rounded_full()
                        .bg(if seg.hit_count > 0 { pal.jade_soft } else { pal.surface })
                        .font_features(tabular_nums())
                        .text_size(px(9.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if seg.hit_count > 0 { pal.jade_ok } else { pal.ink_faint })
                        .child(if seg.hit_count > 0 { format!("脱敏 {} 处", seg.hit_count) } else { "无涉密项".to_string() }),
                ),
        )
        // 对齐内容区：宽屏左右分栏，窄栏上下紧邻配对
        .child(if side_by_side {
            div()
                .w_full()
                .flex()
                .items_stretch()
                .child(before_pane)
                .child(div().w(px(1.0)).flex_shrink_0().bg(pal.hairline))
                .child(after_pane)
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(before_pane)
                .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                .child(after_pane)
        })
}

fn render_token_pill(text: String, bg: Hsla, fg: Hsla, mono: bool, bold: bool, ts: TypeScale) -> Div {
    let mut pill = div()
        .min_w_0()
        .px(px(space::S + 1.0))
        .py(px(space::XXS))
        .rounded(px(radius::CONTROL))
        .bg(bg)
        .text_size(ts.micro)
        .font_weight(if bold { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .text_color(fg)
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis();
    if mono {
        pill = pill.font_family(mono_font_family());
    }
    pill.child(text)
}

fn render_mapping_ledger(
    visible_mappings: &[AirlockTokenMapping],
    total_count: usize,
    hidden_count: usize,
    wide: bool,
    pal: InkPalette,
    ts: TypeScale,
) -> Div {
    card_shell(pal)
        .child(
            div()
                .px(px(space::L))
                .py(px(space::M))
                .bg(pal.surface_subtle)
                .border_b_1()
                .border_color(pal.hairline)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(space::S))
                        .child(div().size(px(5.0)).rounded_full().bg(pal.accent))
                        .child(div().text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.ink_primary).child("双向可逆映射词典")),
                )
                .child(
                    div()
                        .font_family(mono_font_family())
                        .font_features(tabular_nums())
                        .text_size(px(10.0))
                        .text_color(pal.ink_faint)
                        .child(format!("共 {} 项 · 退出清零", total_count)),
                ),
        )
        .children(visible_mappings.iter().enumerate().map(|(idx, m)| {
            let orig_display = clip_label(&m.original, if wide { 34 } else { 18 });
            let masked_display = clip_label(&m.masked, if wide { 28 } else { 20 });
            let meta_badges = div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(space::XS))
                .child(
                    div()
                        .px(px(space::S))
                        .py(px(1.5))
                        .rounded(px(radius::CONTROL - 1.0))
                        .bg(pal.surface_subtle)
                        .border_1()
                        .border_color(pal.hairline)
                        .text_size(px(9.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.ink_muted)
                        .child(m.category.clone()),
                )
                .child(
                    div()
                        .px(px(space::XS + 1.0))
                        .py(px(1.5))
                        .rounded(px(radius::CONTROL - 1.0))
                        .bg(pal.surface)
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .text_color(pal.ink_faint)
                        .child(short_cipher_label(&m.method)),
                );
            let pair_flow = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(space::S))
                .child(render_token_pill(orig_display, pal.cinnabar_soft, pal.cinnabar_danger, false, false, ts))
                .child(div().flex_shrink_0().text_size(px(10.0)).text_color(pal.ink_faint).child("→"))
                .child(render_token_pill(masked_display, pal.jade_soft, pal.jade_ok, true, true, ts));

            let row = div()
                .px(px(space::L))
                .py(px(space::M))
                .when(idx > 0, |d| d.border_t_1().border_color(pal.hairline))
                .flex();
            if wide {
                row.items_center().justify_between().gap(px(space::L)).child(pair_flow).child(meta_badges)
            } else {
                // 窄栏双行呼吸排布：彻底告别原文与代号被挤成省略号
                row.flex_col().gap(px(space::S)).child(meta_badges).child(pair_flow)
            }
        }))
        .when(hidden_count > 0, |el| {
            el.child(
                div()
                    .px(px(space::L))
                    .py(px(space::M))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .bg(pal.surface_subtle)
                    .text_size(px(10.0))
                    .text_color(pal.ink_muted)
                    .child(format!("其余 {} 项涉密映射已同步生效保护（仅驻留本机内存，会话结束自动清零）", hidden_count)),
            )
        })
}
