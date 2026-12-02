use std::ops::Range;
use std::time::Duration;

use aurry_agent::build_context_lens_snapshot;
use aurry_proto::{
    AgentChartSpec, AgentContextLensSnapshot, AirlockDiffReport, ChartDataPoint, InlineTweakSpan,
    ReasoningEffort, SecurityPosture, SpatialStage, ToolRiskLevel, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, matches_pinyin_query};
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{BarChart, LineChart};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use similar::{ChangeTag, TextDiff};

use crate::ascii_pond::render_ambient_pond_layer;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{
    mono_font_family, render_precision_search_box, resolve_editor_font_family,
    security_posture_visual, tabular_nums, vec_icon,
};
use crate::workspace::{AurryWorkspace, ControlSection};

/// 右侧全息视界舱三大透视维度
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AgentRightTab {
    #[default]
    ContextLens,
    Artifacts,
    AirlockDiff,
}

/// 产物面板原生 GPU 图表视图模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ArtifactChartMode {
    #[default]
    Bar,
    Line,
    TableOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TraceStatus {
    Running,
    Done,
    Info,
    Error,
}

#[derive(Debug, Clone)]
pub(crate) struct AgentStepTrace {
    pub(crate) code: String,
    pub(crate) detail: String,
    pub(crate) status: TraceStatus,
    pub(crate) risk: Option<ToolRiskLevel>,
    pub(crate) elapsed_ms: Option<u64>,
}

impl AgentStepTrace {
    pub(crate) fn running(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
            status: TraceStatus::Running,
            risk: None,
            elapsed_ms: None,
        }
    }

    pub(crate) fn done(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
            status: TraceStatus::Done,
            risk: None,
            elapsed_ms: None,
        }
    }

    pub(crate) fn done_tool(
        code: impl Into<String>,
        detail: impl Into<String>,
        risk: ToolRiskLevel,
        elapsed_ms: u64,
    ) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
            status: TraceStatus::Done,
            risk: Some(risk),
            elapsed_ms: Some(elapsed_ms),
        }
    }

    pub(crate) fn info(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
            status: TraceStatus::Info,
            risk: None,
            elapsed_ms: None,
        }
    }

    pub(crate) fn error(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
            status: TraceStatus::Error,
            risk: None,
            elapsed_ms: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum AgentArtifact {
    SqlResult {
        sql: String,
        headers: Vec<String>,
        sample_rows: Vec<Vec<String>>,
        total_rows: u64,
        elapsed_ms: u64,
    },
    PythonCleanResult {
        table_name: String,
        script: String,
        headers: Vec<String>,
        sample_rows: Vec<Vec<String>>,
        total_rows: u64,
        stdout_log: String,
        elapsed_ms: u64,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct AgentTurnRecord {
    pub(crate) id: usize,
    pub(crate) prompt: String,
    pub(crate) timestamp_label: String,
    pub(crate) focused_table_label: Option<String>,
    pub(crate) thinking: String,
    pub(crate) response: String,
    pub(crate) is_streaming: bool,
    pub(crate) error: Option<String>,
    pub(crate) traces: Vec<AgentStepTrace>,
    pub(crate) artifact: Option<AgentArtifact>,
    pub(crate) chart: Option<AgentChartSpec>,
    pub(crate) context_lens: Option<AgentContextLensSnapshot>,
    pub(crate) airlock_diff: Option<AirlockDiffReport>,
    pub(crate) tweaks: Vec<InlineTweakSpan>,
    pub(crate) pending_l2: Option<(String, String, u64)>,
    pub(crate) airlock_badge: Option<(usize, usize, SecurityPosture)>,
}

/// 轻量悬浮多会话星轨线程记录（按需呼出切换，不占任何常驻侧边栏空间）
#[derive(Debug, Clone)]
pub(crate) struct AgentSessionRecord {
    pub(crate) id: usize,
    pub(crate) title: String,
    pub(crate) updated_label: String,
    pub(crate) turns: Vec<AgentTurnRecord>,
}

/// 基于 `similar::TextDiff::from_chars` 计算精确 UTF-8 字节区间高亮（柔和光晕底色 + 锐利文字）
pub(crate) fn compute_airlock_diff_highlights(
    before: &str,
    after: &str,
    pal: InkPalette,
) -> (
    Vec<(Range<usize>, HighlightStyle)>,
    Vec<(Range<usize>, HighlightStyle)>,
) {
    let diff = TextDiff::from_chars(before, after);
    let mut del_ranges: Vec<Range<usize>> = Vec::new();
    let mut ins_ranges: Vec<Range<usize>> = Vec::new();
    let mut before_pos = 0usize;
    let mut after_pos = 0usize;

    for change in diff.iter_all_changes() {
        let len = change.value().len();
        match change.tag() {
            ChangeTag::Equal => {
                before_pos += len;
                after_pos += len;
            }
            ChangeTag::Delete => {
                let end = (before_pos + len).min(before.len());
                if let Some(last) = del_ranges.last_mut()
                    && last.end == before_pos
                {
                    last.end = end;
                } else if before_pos < end {
                    del_ranges.push(before_pos..end);
                }
                before_pos = end;
            }
            ChangeTag::Insert => {
                let end = (after_pos + len).min(after.len());
                if let Some(last) = ins_ranges.last_mut()
                    && last.end == after_pos
                {
                    last.end = end;
                } else if after_pos < end {
                    ins_ranges.push(after_pos..end);
                }
                after_pos = end;
            }
        }
    }

    let del_style = HighlightStyle {
        color: Some(pal.cinnabar_danger),
        background_color: Some(pal.cinnabar_danger.opacity(if pal.is_dark { 0.16 } else { 0.11 })),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let ins_style = HighlightStyle {
        color: Some(pal.jade_ok),
        background_color: Some(pal.jade_ok.opacity(if pal.is_dark { 0.16 } else { 0.11 })),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };

    (
        del_ranges.into_iter().map(|r| (r, del_style)).collect(),
        ins_ranges.into_iter().map(|r| (r, ins_style)).collect(),
    )
}

/// 量子空气锁 · 脱敏透视视觉组件（极简悬浮双舱玻璃 + 顶部 1.5px 光谱微缘 + 雕塑感代号转换流）
pub(crate) fn render_airlock_diff_view(
    report: &AirlockDiffReport,
    side_by_side: bool,
    pal: InkPalette,
    ts: TypeScale,
) -> AnyElement {
    let (before_hl, after_hl) =
        compute_airlock_diff_highlights(&report.before_preview, &report.after_preview, pal);
    let total_protected = report.fpe_count + report.entity_count;

    let before_chamber = div()
        .flex_1()
        .min_w_0()
        .relative()
        .overflow_hidden()
        .rounded(px(14.0))
        .bg(pal.glass_panel_soft)
        .border_1()
        .border_color(pal.glass_border)
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        // 顶部 1.5px 朱红微光缘（克制、精密，拒绝刺眼色块横幅）
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(18.0))
                .right(px(18.0))
                .h(px(1.5))
                .rounded_full()
                .bg(pal.cinnabar_danger.opacity(if total_protected > 0 { 0.65 } else { 0.25 })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(
                            div()
                                .size(px(6.0))
                                .rounded_full()
                                .bg(pal.cinnabar_danger),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.ink_primary)
                                .child("本地明文"),
                        ),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(pal.ink_faint)
                        .child("仅驻留本机内存"),
                ),
        )
        .child(
            div()
                .text_size(ts.body)
                .line_height(relative(1.72))
                .text_color(pal.ink_secondary)
                .child(StyledText::new(report.before_preview.clone()).with_highlights(before_hl)),
        );

    let after_chamber = div()
        .flex_1()
        .min_w_0()
        .relative()
        .overflow_hidden()
        .rounded(px(14.0))
        .bg(pal.glass_panel_soft)
        .border_1()
        .border_color(if total_protected > 0 {
            pal.jade_ok.opacity(0.32)
        } else {
            pal.glass_border
        })
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        // 顶部 1.5px 翠玉微光缘
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(18.0))
                .right(px(18.0))
                .h(px(1.5))
                .rounded_full()
                .bg(pal.jade_ok.opacity(if total_protected > 0 { 0.72 } else { 0.28 })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(div().size(px(6.0)).rounded_full().bg(pal.jade_ok))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.ink_primary)
                                .child("出境密文"),
                        ),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(pal.jade_ok)
                        .child("网卡实际发送"),
                ),
        )
        .child(
            div()
                .text_size(ts.body)
                .line_height(relative(1.72))
                .text_color(pal.ink_primary)
                .child(StyledText::new(report.after_preview.clone()).with_highlights(after_hl)),
        );

    // 中央量子空气锁封签光带
    let airlock_seal_strip = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(div().flex_1().h(px(1.0)).bg(pal.hairline))
        .child(
            div()
                .px(px(12.0))
                .py(px(4.5))
                .rounded_full()
                .bg(pal.glass_pill)
                .border_1()
                .border_color(if total_protected > 0 {
                    pal.jade_ok.opacity(0.42)
                } else {
                    pal.glass_border
                })
                .flex()
                .items_center()
                .gap(px(7.0))
                .font_features(tabular_nums())
                .text_size(px(10.5))
                .child(vec_icon(
                    IconName::ShieldCheck,
                    12.0,
                    if total_protected > 0 {
                        pal.jade_ok
                    } else {
                        pal.ink_muted
                    },
                ))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if total_protected > 0 {
                            pal.jade_ok
                        } else {
                            pal.ink_muted
                        })
                        .child(if total_protected > 0 {
                            format!(
                                "量子空气锁已置换 {} 处（FF1×{} · 代号×{}）",
                                total_protected, report.fpe_count, report.entity_count
                            )
                        } else {
                            format!("{} · 本次未命中敏感真值", report.posture.badge_label())
                        }),
                ),
        )
        .child(div().flex_1().h(px(1.0)).bg(pal.hairline));

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(14.0))
        // 双舱对比布局
        .child(if side_by_side {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(airlock_seal_strip)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_stretch()
                        .gap(px(14.0))
                        .child(before_chamber)
                        .child(after_chamber),
                )
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(before_chamber)
                .child(airlock_seal_strip)
                .child(after_chamber)
        })
        // 雕塑感双向映射流（无斑马条纹、高呼吸感、一目了然）
        .when(!report.mappings.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .rounded(px(14.0))
                    .bg(pal.glass_panel_soft)
                    .border_1()
                    .border_color(pal.glass_border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(16.0))
                            .py(px(10.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .child(div().size(px(5.0)).rounded_full().bg(pal.accent))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("双向可逆映射词典"),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_faint)
                                    .child(format!("{} 项 · 退出即清零", report.mappings.len())),
                            ),
                    )
                    .children(report.mappings.iter().enumerate().map(|(idx, m)| {
                        div()
                            .px(px(16.0))
                            .py(px(9.5))
                            .when(idx > 0, |d| d.border_t_1().border_color(pal.hairline))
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
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(6.5))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .bg(pal.surface_subtle)
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_muted)
                                            .child(m.category.clone()),
                                    )
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.cinnabar_danger)
                                            .child(m.original.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_faint)
                                            .child("→"),
                                    )
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .font_family(mono_font_family())
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.jade_ok)
                                            .child(m.masked.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(mono_font_family())
                                    .text_size(px(9.5))
                                    .text_color(pal.ink_faint)
                                    .child(m.method.clone()),
                            )
                    })),
            )
        })
        .into_any_element()
}

fn reasoning_effort_color(effort: ReasoningEffort, pal: InkPalette) -> Hsla {
    match effort {
        ReasoningEffort::Off => pal.ink_muted,
        ReasoningEffort::Low => pal.accent,
        ReasoningEffort::Medium => pal.pulse,
        ReasoningEffort::High => pal.jade_ok,
    }
}

impl AurryWorkspace {
    /// 全屏星轨沉浸对话顶栏（轻量悬浮多会话切换 · 思考深度切档 · 模型遥测 · 视界舱开关 · 唯一设置入口）
    pub(crate) fn render_agent_titlebar_row(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let return_target = self.safe_base_stage();
        let return_label = match return_target {
            SpatialStage::ImportStaging => "返回导入预览",
            SpatialStage::ExportStaging => "返回批量导出",
            SpatialStage::Sheet => "返回数据表",
            _ => "返回工作台",
        };
        let llm_cfg = &self.snapshot.settings.llm_config;
        let effort = llm_cfg.reasoning_effort;
        let effort_col = reasoning_effort_color(effort, pal);
        let model_badge = format!("{} · {}", llm_cfg.provider.label_cn(), llm_cfg.model);
        let is_streaming = self.agent_streaming_cancel.is_some();
        let right_open = self.agent_right_pane_open;
        let sess_open = self.agent_session_menu_open;
        let total_sessions = self.agent_sessions.len() + if self.agent_turns.is_empty() { 0 } else { 1 };
        let current_session_label = self
            .agent_turns
            .first()
            .map(|t| {
                let s: String = t.prompt.chars().take(14).collect();
                if t.prompt.chars().count() > 14 {
                    format!("{}…", s)
                } else {
                    s
                }
            })
            .unwrap_or_else(|| "新星轨对话".to_string());

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.5))
                    .child(
                        div()
                            .id("agent-exit-crumb")
                            .cursor_pointer()
                            .px(px(9.5))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| {
                                s.border_color(pal.accent_border).bg(pal.surface_hover)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .text_size(ts.caption)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.agent_session_menu_open = false;
                                this.apply_action(
                                    WorkbenchAction::SwitchStage(return_target.clone()),
                                    "用户",
                                    window,
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::ArrowLeft, 12.5, pal.accent))
                            .child(return_label),
                    )
                    .child(
                        div()
                            .text_size(ts.caption)
                            .text_color(pal.ink_faint)
                            .child("/"),
                    )
                    // 轻量悬浮会话线程切换胶囊（按需呼出历史星轨，零侧边栏占位）
                    .child(
                        div()
                            .id("agent-session-switcher")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(if sess_open {
                                pal.pulse_soft
                            } else {
                                pal.surface_subtle
                            })
                            .border_1()
                            .border_color(if sess_open {
                                pal.pulse_border
                            } else {
                                pal.border_strong
                            })
                            .hover(|s| s.border_color(pal.pulse_border))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .tooltip(|window, cx| {
                                Tooltip::new("切换或管理本次工作台的多条星轨会话").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.agent_session_menu_open = !this.agent_session_menu_open;
                                cx.notify();
                            }))
                            .child(div().size(px(5.0)).rounded_full().bg(pal.pulse))
                            .child(current_session_label)
                            .when(total_sessions > 1, |d| {
                                d.child(
                                    div()
                                        .px(px(5.0))
                                        .py(px(0.5))
                                        .rounded_full()
                                        .bg(pal.pulse_soft)
                                        .font_features(tabular_nums())
                                        .text_size(px(9.5))
                                        .text_color(pal.pulse)
                                        .child(format!("{}", total_sessions)),
                                )
                            })
                            .child(vec_icon(
                                if sess_open {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                },
                                11.0,
                                pal.ink_muted,
                            )),
                    )
                    // 极简「+」开启全新星轨线程按钮（自动归档当前对话不丢失）
                    .child(
                        div()
                            .id("agent-new-session-btn")
                            .cursor_pointer()
                            .size(px(26.0))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border_strong)
                            .hover(|s| {
                                s.border_color(pal.accent_border).bg(pal.accent_soft)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|window, cx| {
                                Tooltip::new("开启新对话（当前记录自动归档保留）").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_new_agent_session(cx);
                            }))
                            .child(vec_icon(IconName::Plus, 12.5, pal.ink_primary)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    // 思考深度实时切档胶囊
                    .child(
                        div()
                            .id("agent-reasoning-pill")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(if effort == ReasoningEffort::Off {
                                pal.surface_subtle
                            } else {
                                effort_col.opacity(0.14)
                            })
                            .border_1()
                            .border_color(if effort == ReasoningEffort::Off {
                                pal.border_strong
                            } else {
                                effort_col.opacity(0.45)
                            })
                            .hover(|s| s.border_color(effort_col))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(effort_col)
                            .tooltip(move |window, cx| {
                                Tooltip::new(format!(
                                    "当前思考深度：{} · 点击快捷切档（关闭 → 轻量 → 均衡 → 深度）",
                                    effort.label_cn()
                                ))
                                .build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let mut cfg = this.snapshot.settings.llm_config.clone();
                                let next = cfg.reasoning_effort.cycle_next();
                                cfg.reasoning_effort = next;
                                this.apply_action(
                                    WorkbenchAction::UpdateLlmConfig {
                                        config: cfg,
                                        api_key: None,
                                    },
                                    "用户",
                                    window,
                                    cx,
                                );
                                this.show_ephemeral_toast(
                                    format!("思考深度已切换为「{}」", next.label_cn()),
                                    cx,
                                );
                            }))
                            .child(vec_icon(IconName::Sparkles, 11.5, effort_col))
                            .child(format!("思考·{}", effort.label_cn())),
                    )
                    // 当前活跃模型引擎快捷徽标
                    .child(
                        div()
                            .id("agent-model-pill")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(if is_streaming {
                                pal.pulse_border
                            } else {
                                pal.border_strong
                            })
                            .hover(|s| s.border_color(pal.accent_border))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(ts.micro)
                            .text_color(pal.ink_secondary)
                            .tooltip(|window, cx| {
                                Tooltip::new("前往「设置 → 智能助手」配置模型与能力").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.open_preferences_section(ControlSection::Assistant, win, cx);
                            }))
                            .child(
                                div()
                                    .size(px(5.5))
                                    .rounded_full()
                                    .bg(if is_streaming { pal.pulse } else { pal.jade_ok }),
                            )
                            .child(model_badge),
                    )
                    // 右侧全息视界舱开关
                    .child(
                        div()
                            .id("agent-toggle-right-pane")
                            .cursor_pointer()
                            .h(px(26.0))
                            .px(px(9.5))
                            .rounded_full()
                            .bg(if right_open {
                                pal.accent_soft
                            } else {
                                pal.surface_subtle
                            })
                            .border_1()
                            .border_color(if right_open {
                                pal.accent_border
                            } else {
                                pal.border_strong
                            })
                            .hover(|s| s.border_color(pal.accent_border))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(ts.micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if right_open {
                                pal.accent
                            } else {
                                pal.ink_secondary
                            })
                            .tooltip(|window, cx| {
                                Tooltip::new("展开/收起右侧全息视界舱").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.agent_right_pane_open = !this.agent_right_pane_open;
                                cx.notify();
                            }))
                            .child(vec_icon(
                                IconName::PanelRight,
                                12.0,
                                if right_open {
                                    pal.accent
                                } else {
                                    pal.ink_secondary
                                },
                            ))
                            .child("视界舱"),
                    )
                    .child(self.render_top_utility_cluster(pal, ts, cx)),
            )
    }

    /// 全屏「星轨协同 · Stellar Neural Observatory」舞台
    /// 中央无框开放画布（左缘悬浮 DeepSeek 风格极简无框微刻点）｜右侧悬浮毛玻璃全息视界舱
    pub(crate) fn render_agent_space_stage(
        &mut self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let turns = self.agent_turns.clone();
        let active_idx = self
            .selected_agent_turn
            .filter(|&i| i < turns.len())
            .or_else(|| turns.len().checked_sub(1));
        let selected_turn = active_idx.and_then(|i| turns.get(i).cloned());
        let pond_on = self.snapshot.settings.ambient_pond_enabled;
        let right_open = self.agent_right_pane_open;
        let sess_menu_open = self.agent_session_menu_open;

        let center_stage: AnyElement = if turns.is_empty() {
            self.render_agent_standby_canvas(pal, ts, cx)
                .into_any_element()
        } else {
            let active_i = active_idx.unwrap_or(0);
            div()
                .size_full()
                .relative()
                .child(self.render_editorial_stream(turns.clone(), active_i, pal, ts, cx))
                // DeepSeek 风格无框浮游微刻导航点（纯负空间悬浮：零背景、零边框、零竖线）
                .child(self.render_deepseek_floating_scrubber(&turns, active_i, pal, cx))
                .into_any_element()
        };

        let right_stage = self
            .render_holographic_right_stage(selected_turn, pal, ts, cx)
            .into_any_element();

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .flex()
            .when(pond_on, |el| {
                el.child(render_ambient_pond_layer(
                    self.pond.clone(),
                    pal.is_dark,
                    if turns.is_empty() { 0.42 } else { 0.16 },
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        h_resizable("agent-stellar-split")
                            .with_state(&self.agent_resizable_state)
                            .child(
                                resizable_panel()
                                    .size_range(px(460.0)..Pixels::MAX)
                                    .child(center_stage),
                            )
                            .child(
                                resizable_panel()
                                    .visible(right_open)
                                    .size(px(468.0))
                                    .size_range(px(360.0)..px(780.0))
                                    .fixed()
                                    .child(right_stage),
                            ),
                    ),
            )
            // 按需呼出的悬浮毛玻璃会话线程抽屉
            .when(sess_menu_open, |el| {
                el.child(self.render_agent_session_popover(pal, ts, cx))
            })
            .into_any_element()
    }

    /// 悬浮毛玻璃轻量会话切换浮窗（零常驻占位，按需优雅呼出）
    fn render_agent_session_popover(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let archived = self.agent_sessions.clone();
        let active_has_turns = !self.agent_turns.is_empty();
        let active_title = self
            .agent_turns
            .first()
            .map(|t| t.prompt.clone())
            .unwrap_or_else(|| "当前空白星轨".to_string());
        let active_turns_n = self.agent_turns.len();

        div()
            .id("agent-session-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.agent_session_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("agent-session-popover")
                    .occlude()
                    .absolute()
                    .top(px(10.0))
                    .left(px(148.0))
                    .w(px(328.0))
                    .max_h(px(420.0))
                    .rounded(px(15.0))
                    .bg(pal.glass_panel)
                    .border_1()
                    .border_color(pal.glass_border)
                    .shadow(pal.glass_panel_shadow(Some(pal.pulse)))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(14.0))
                            .py(px(11.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .child(div().size(px(5.5)).rounded_full().bg(pal.pulse))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("星轨会话线程"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("sess-pop-new-btn")
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.agent_session_menu_open = false;
                                        this.start_new_agent_session(cx);
                                    }))
                                    .child(vec_icon(IconName::Plus, 10.5, pal.accent))
                                    .child("新建"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .p(px(8.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            // 当前活跃会话行
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(8.5))
                                    .rounded(px(10.0))
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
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
                                                    .child(active_title),
                                            )
                                            .child(
                                                div()
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.pulse)
                                                    .child(if active_has_turns {
                                                        format!("当前进行中 · {} 轮对话", active_turns_n)
                                                    } else {
                                                        "当前进行中 · 待命".to_string()
                                                    }),
                                            ),
                                    )
                                    .child(vec_icon(IconName::Check, 13.0, pal.pulse)),
                            )
                            // 已归档的历史会话清单
                            .when(!archived.is_empty(), |col| {
                                col.child(
                                    div()
                                        .px(px(6.0))
                                        .pt(px(6.0))
                                        .pb(px(2.0))
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child("已保留的历史星轨"),
                                )
                                .children(archived.into_iter().rev().map(|sess| {
                                    let sid = sess.id;
                                    let del_id = sess.id;
                                    let art_n = sess
                                        .turns
                                        .iter()
                                        .filter(|t| t.artifact.is_some() || t.chart.is_some())
                                        .count();
                                    div()
                                        .id(("sess-hist-item", sid))
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .rounded(px(9.5))
                                        .hover(|s| s.bg(pal.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.switch_to_agent_session(sid, cx);
                                        }))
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
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.ink_primary)
                                                        .child(sess.title),
                                                )
                                                .child(
                                                    div()
                                                        .font_features(tabular_nums())
                                                        .text_size(px(10.0))
                                                        .text_color(pal.ink_faint)
                                                        .child(format!(
                                                            "{} 轮{}{} ",
                                                            sess.turns.len(),
                                                            if art_n > 0 {
                                                                format!(" · {} 产物", art_n)
                                                            } else {
                                                                String::new()
                                                            },
                                                            if sess.updated_label.is_empty() {
                                                                String::new()
                                                            } else {
                                                                format!(" · {}", sess.updated_label)
                                                            }
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id(("sess-del-item", del_id))
                                                .cursor_pointer()
                                                .p(px(4.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(pal.cinnabar_soft))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.agent_sessions
                                                        .retain(|s| s.id != del_id);
                                                    cx.notify();
                                                }))
                                                .child(vec_icon(
                                                    IconName::X,
                                                    11.0,
                                                    pal.ink_muted,
                                                )),
                                        )
                                }))
                            }),
                    ),
            )
    }

    /// DeepSeek 风格无框浮游微刻导航点（彻底无底框、无竖线、无编号，纯负空间呼吸感）
    fn render_deepseek_floating_scrubber(
        &self,
        turns: &[AgentTurnRecord],
        active_idx: usize,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dim_tick: Hsla = if pal.is_dark {
            rgba(0xFFFFFF2E).into()
        } else {
            rgba(0x0F172A24).into()
        };
        let hover_tick: Hsla = if pal.is_dark {
            rgba(0xFFFFFF78).into()
        } else {
            rgba(0x0F172A66).into()
        };

        div()
            .absolute()
            .left(px(16.0))
            .top(px(64.0))
            .bottom(px(136.0))
            .w(px(20.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.5))
            .children(turns.iter().enumerate().map(|(i, t)| {
                let is_active = i == active_idx;
                let is_rich = t.artifact.is_some()
                    || t.chart.is_some()
                    || t.response.chars().count() >= 180;
                let preview: String = t.prompt.chars().take(32).collect();
                let ellipsis = if t.prompt.chars().count() > 32 {
                    "…"
                } else {
                    ""
                };
                let tip_text = format!("#{:02}  {}{}", t.id, preview, ellipsis);
                let fill_col = if t.is_streaming {
                    pal.accent
                } else if is_active {
                    pal.ink_primary
                } else {
                    dim_tick
                };

                div()
                    .id(("ds-tick", i))
                    .cursor_pointer()
                    .w(px(18.0))
                    .py(px(1.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_agent_turn = Some(i);
                        this.agent_scroll_handle.scroll_to_item(i);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(if is_rich { px(3.5) } else { px(6.5) })
                            .h(if is_rich { px(14.5) } else { px(6.5) })
                            .rounded_full()
                            .bg(fill_col)
                            .when(is_active || t.is_streaming, |d| {
                                d.shadow(vec![BoxShadow {
                                    color: if t.is_streaming {
                                        pal.accent.opacity(0.65)
                                    } else {
                                        pal.ink_primary.opacity(0.35)
                                    },
                                    offset: point(px(0.0), px(0.0)),
                                    blur_radius: px(8.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                            })
                            .hover(move |s| {
                                if is_active {
                                    s
                                } else {
                                    s.bg(hover_tick)
                                }
                            }),
                    )
            }))
    }

    /// 中央「无框编辑流」：彻底剥离传统气泡与卡片，采用星际科研日志排版 + 原生 GFM Markdown
    fn render_editorial_stream(
        &self,
        turns: Vec<AgentTurnRecord>,
        active_idx: usize,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_pending_mut = self.snapshot.pending_mutation.is_some();
        let total = turns.len();

        div()
            .id("agent-editorial-stream")
            .size_full()
            .track_scroll(&self.agent_scroll_handle)
            .overflow_y_scrollbar()
            .pl(px(54.0))
            .pr(px(36.0))
            .pt(px(28.0))
            .pb(px(186.0))
            .child(
                div()
                    .w_full()
                    .max_w(px(820.0))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(32.0))
                    .children(turns.into_iter().enumerate().map(|(i, turn)| {
                        let is_selected = i == active_idx;
                        let turn_id = turn.id;
                        let has_thinking = !turn.thinking.trim().is_empty();
                        let think_chars = turn.thinking.chars().count();
                        let has_traces = !turn.traces.is_empty();
                        let has_artifact = turn.artifact.is_some() || turn.chart.is_some();
                        let has_diff = turn.airlock_diff.is_some();
                        let think_open = self.agent_thinking_expanded.contains(&turn_id)
                            || (turn.is_streaming && turn.response.trim().is_empty());
                        let show_l2_card = turn.pending_l2.is_some() && has_pending_mut;
                        let prompt_rerun = turn.prompt.clone();
                        let response_copy = turn.response.clone();

                        div()
                            .id(("agent-chapter", i))
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.selected_agent_turn != Some(i) {
                                    this.selected_agent_turn = Some(i);
                                    cx.notify();
                                }
                            }))
                            // 1. 章节人类发问标题行（无框、发光信标 + 醒目编辑体）
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_start()
                                    .justify_between()
                                    .gap(px(14.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_start()
                                            .gap(px(11.0))
                                            .child(
                                                div()
                                                    .mt(px(4.5))
                                                    .flex_shrink_0()
                                                    .size(px(15.0))
                                                    .rounded_full()
                                                    .bg(if is_selected {
                                                        pal.accent_soft
                                                    } else {
                                                        pal.surface_subtle
                                                    })
                                                    .border_1()
                                                    .border_color(if is_selected {
                                                        pal.accent_border
                                                    } else {
                                                        pal.border
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        div()
                                                            .size(px(5.0))
                                                            .rounded_full()
                                                            .bg(if is_selected {
                                                                pal.accent
                                                            } else {
                                                                pal.ink_faint
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(4.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(16.0))
                                                            .line_height(relative(1.44))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.ink_primary)
                                                            .child(turn.prompt.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .font_features(tabular_nums())
                                                            .text_size(px(10.5))
                                                            .text_color(pal.ink_faint)
                                                            .child(format!("#{:02}", turn.id))
                                                            .when(
                                                                !turn.timestamp_label.is_empty(),
                                                                |d| {
                                                                    d.child("·").child(
                                                                        turn.timestamp_label.clone(),
                                                                    )
                                                                },
                                                            )
                                                            .when_some(
                                                                turn.focused_table_label.clone(),
                                                                |d, tbl| {
                                                                    d.child("·")
                                                                        .child(format!("@{}", tbl))
                                                                },
                                                            ),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .when_some(turn.airlock_badge, |d, (fpe_n, ent_n, pos)| {
                                                if pos == SecurityPosture::PublicAirlock
                                                    && (fpe_n > 0 || ent_n > 0)
                                                {
                                                    d.child(
                                                        div()
                                                            .id(("turn-airlock-jump", turn_id))
                                                            .cursor_pointer()
                                                            .px(px(8.5))
                                                            .py(px(3.0))
                                                            .rounded_full()
                                                            .bg(pal.jade_soft)
                                                            .border_1()
                                                            .border_color(pal.jade_ok.opacity(0.38))
                                                            .hover(|s| {
                                                                s.border_color(pal.jade_ok)
                                                            })
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                |_, _, cx| cx.stop_propagation(),
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.selected_agent_turn =
                                                                        Some(i);
                                                                    this.agent_right_pane_open =
                                                                        true;
                                                                    this.agent_right_tab =
                                                                        AgentRightTab::AirlockDiff;
                                                                    cx.notify();
                                                                },
                                                            ))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(4.5))
                                                            .text_size(px(10.0))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(pal.jade_ok)
                                                            .child(vec_icon(
                                                                IconName::ShieldCheck,
                                                                10.5,
                                                                pal.jade_ok,
                                                            ))
                                                            .child(format!(
                                                                "脱敏 FF1×{} · 代号×{}",
                                                                fpe_n, ent_n
                                                            )),
                                                    )
                                                } else {
                                                    d
                                                }
                                            }),
                                    ),
                            )
                            // 2. 神经思考链与工具轨迹微折叠丝带
                            .when(has_thinking || has_traces || turn.is_streaming, |el| {
                                let trace_n = turn.traces.len();
                                let summary_label = if turn.is_streaming {
                                    if has_thinking {
                                        format!("神经深度推演中 · {} 字", think_chars)
                                    } else if trace_n > 0 {
                                        format!("正在调度本地引擎 · 第 {} 步", trace_n)
                                    } else {
                                        "正在建立星轨语义映射…".to_string()
                                    }
                                } else {
                                    let mut parts = Vec::new();
                                    if has_thinking {
                                        parts.push(format!("深度思考 {} 字", think_chars));
                                    }
                                    if trace_n > 0 {
                                        parts.push(format!("{} 项引擎执行", trace_n));
                                    }
                                    if parts.is_empty() {
                                        "推演完成".to_string()
                                    } else {
                                        parts.join(" · ")
                                    }
                                };

                                el.child(
                                    div()
                                        .pl(px(26.0))
                                        .flex()
                                        .flex_col()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id(("neural-ribbon-toggle", turn_id))
                                                .cursor_pointer()
                                                .self_start()
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded_full()
                                                .bg(if turn.is_streaming {
                                                    pal.pulse_soft
                                                } else {
                                                    pal.glass_pill
                                                })
                                                .border_1()
                                                .border_color(if turn.is_streaming {
                                                    pal.pulse_border
                                                } else {
                                                    pal.glass_border
                                                })
                                                .hover(|s| {
                                                    s.border_color(pal.pulse_border)
                                                        .bg(pal.pulse_soft.opacity(0.75))
                                                })
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if !this.agent_thinking_expanded.remove(&turn_id)
                                                    {
                                                        this.agent_thinking_expanded
                                                            .insert(turn_id);
                                                    }
                                                    cx.notify();
                                                }))
                                                .flex()
                                                .items_center()
                                                .gap(px(6.5))
                                                .child(vec_icon(
                                                    IconName::Sparkles,
                                                    11.0,
                                                    if turn.is_streaming {
                                                        pal.pulse
                                                    } else {
                                                        pal.ink_muted
                                                    },
                                                ))
                                                .child(if turn.is_streaming {
                                                    ShimmerText::new(summary_label)
                                                        .id(("turn-shimmer", turn_id))
                                                        .duration(Duration::from_millis(1600))
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.pulse)
                                                        .into_any_element()
                                                } else {
                                                    div()
                                                        .text_size(px(11.0))
                                                        .text_color(pal.ink_muted)
                                                        .child(summary_label)
                                                        .into_any_element()
                                                })
                                                .child(vec_icon(
                                                    if think_open {
                                                        IconName::ChevronUp
                                                    } else {
                                                        IconName::ChevronDown
                                                    },
                                                    11.0,
                                                    pal.ink_faint,
                                                )),
                                        )
                                        .when(think_open && (has_thinking || has_traces), |d| {
                                            d.child(
                                                div()
                                                    .ml(px(8.0))
                                                    .pl(px(14.0))
                                                    .border_l_2()
                                                    .border_color(pal.pulse.opacity(0.45))
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(10.0))
                                                    .when(has_thinking, |b| {
                                                        b.child(
                                                            div()
                                                                .text_size(ts.caption)
                                                                .line_height(relative(1.65))
                                                                .text_color(pal.ink_muted)
                                                                .child(turn.thinking.clone()),
                                                        )
                                                    })
                                                    .when(has_traces, |b| {
                                                        b.child(
                                                            div()
                                                                .flex()
                                                                .flex_col()
                                                                .gap(px(5.5))
                                                                .children(
                                                                    turn.traces
                                                                        .iter()
                                                                        .enumerate()
                                                                        .map(|(ti, tr)| {
                                                                            let dot_col =
                                                                                match tr.status {
                                                                                    TraceStatus::Running => {
                                                                                        pal.accent
                                                                                    }
                                                                                    TraceStatus::Done => {
                                                                                        pal.jade_ok
                                                                                    }
                                                                                    TraceStatus::Info => {
                                                                                        pal.pulse
                                                                                    }
                                                                                    TraceStatus::Error => {
                                                                                        pal.cinnabar_danger
                                                                                    }
                                                                                };
                                                                            div()
                                                                                .id((
                                                                                    SharedString::from(
                                                                                        format!(
                                                                                            "trace-node-{}",
                                                                                            turn_id
                                                                                        ),
                                                                                    ),
                                                                                    ti,
                                                                                ))
                                                                                .cursor_pointer()
                                                                                .py(px(2.0))
                                                                                .flex()
                                                                                .items_center()
                                                                                .gap(px(7.0))
                                                                                .text_size(px(11.0))
                                                                                .on_mouse_down(
                                                                                    MouseButton::Left,
                                                                                    |_, _, cx| {
                                                                                        cx.stop_propagation()
                                                                                    },
                                                                                )
                                                                                .on_click(
                                                                                    cx.listener(
                                                                                        move |this, _, _, cx| {
                                                                                            this.selected_agent_turn = Some(i);
                                                                                            if has_artifact {
                                                                                                this.agent_right_pane_open = true;
                                                                                                this.agent_right_tab = AgentRightTab::Artifacts;
                                                                                            }
                                                                                            cx.notify();
                                                                                        },
                                                                                    ),
                                                                                )
                                                                                .child(
                                                                                    div()
                                                                                        .size(px(5.5))
                                                                                        .rounded_full()
                                                                                        .bg(dot_col),
                                                                                )
                                                                                .when_some(
                                                                                    tr.risk,
                                                                                    |n, rk| {
                                                                                        n.child(
                                                                                            div()
                                                                                                .px(px(4.5))
                                                                                                .py(px(0.5))
                                                                                                .rounded(px(3.5))
                                                                                                .bg(dot_col.opacity(0.14))
                                                                                                .text_size(px(9.0))
                                                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                                                .text_color(dot_col)
                                                                                                .child(rk.tag_cn()),
                                                                                        )
                                                                                    },
                                                                                )
                                                                                .child(
                                                                                    div()
                                                                                        .font_weight(FontWeight::MEDIUM)
                                                                                        .text_color(pal.ink_primary)
                                                                                        .child(tr.code.clone()),
                                                                                )
                                                                                .child(
                                                                                    div()
                                                                                        .flex_1()
                                                                                        .min_w_0()
                                                                                        .overflow_hidden()
                                                                                        .text_color(pal.ink_muted)
                                                                                        .child(tr.detail.clone()),
                                                                                )
                                                                                .when_some(
                                                                                    tr.elapsed_ms,
                                                                                    |n, ms| {
                                                                                        n.child(
                                                                                            div()
                                                                                                .font_family(mono_font_family())
                                                                                                .text_size(px(9.5))
                                                                                                .text_color(pal.ink_faint)
                                                                                                .child(format!("{}ms", ms)),
                                                                                        )
                                                                                    },
                                                                                )
                                                                        }),
                                                                ),
                                                        )
                                                    }),
                                            )
                                        }),
                                )
                            })
                            // 3. 原生 GFM 富文本 Markdown 正文
                            .when(!turn.response.trim().is_empty(), |el| {
                                el.child(
                                    div()
                                        .pl(px(26.0))
                                        .w_full()
                                        .text_size(ts.body)
                                        .line_height(relative(1.70))
                                        .text_color(pal.ink_primary)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .child(
                                            TextView::markdown(
                                                ("agent-md", turn_id),
                                                turn.response.clone(),
                                            )
                                            .selectable(true)
                                            .stream_fade(turn.is_streaming),
                                        ),
                                )
                            })
                            // 4. 异常/拦截温和提示区
                            .when_some(turn.error.clone(), |el, err_msg| {
                                el.child(
                                    div()
                                        .ml(px(26.0))
                                        .px(px(14.0))
                                        .py(px(11.0))
                                        .rounded(px(11.0))
                                        .bg(pal.amber_soft)
                                        .border_1()
                                        .border_color(pal.amber_warn.opacity(0.55))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_size(ts.caption)
                                                .text_color(pal.ink_primary)
                                                .child(err_msg),
                                        )
                                        .child(
                                            div()
                                                .id(("turn-goto-prefs", turn_id))
                                                .cursor_pointer()
                                                .px(px(10.5))
                                                .py(px(4.5))
                                                .rounded_full()
                                                .bg(pal.glass_pill)
                                                .border_1()
                                                .border_color(pal.glass_border)
                                                .hover(|s| s.border_color(pal.accent_border))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.open_preferences_section(
                                                        ControlSection::Assistant,
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("前往智能助手设置"),
                                        ),
                                )
                            })
                            // 5. L2 高危原地修改挂起审批带
                            .when(show_l2_card, |el| {
                                let (tbl_nm, desc, affected) =
                                    turn.pending_l2.clone().unwrap_or_default();
                                let new_tbl_name = format!("{}_修改版", tbl_nm);
                                el.child(
                                    div()
                                        .ml(px(26.0))
                                        .p(px(14.0))
                                        .rounded(px(12.0))
                                        .bg(pal.amber_soft)
                                        .border_1()
                                        .border_color(pal.amber_warn)
                                        .flex()
                                        .flex_col()
                                        .gap(px(9.0))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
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
                                                        .text_size(ts.caption)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.ink_primary)
                                                        .child(vec_icon(
                                                            IconName::TriangleAlert,
                                                            13.5,
                                                            pal.amber_warn,
                                                        ))
                                                        .child(format!(
                                                            "L2 变更审阅 · {}（预计影响 {} 行）",
                                                            tbl_nm, affected
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(10.5))
                                                        .text_color(pal.ink_muted)
                                                        .child(desc),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .id(("l2-commit-btn", turn_id))
                                                        .cursor_pointer()
                                                        .h(px(27.0))
                                                        .px(px(12.5))
                                                        .rounded_full()
                                                        .bg(pal.jade_ok)
                                                        .hover(|s| s.opacity(0.9))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(4.5))
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.jade_fg)
                                                        .on_click(cx.listener(
                                                            |this, _, win, cx| {
                                                                this.apply_action(
                                                                    WorkbenchAction::CommitPendingMutation,
                                                                    "用户",
                                                                    win,
                                                                    cx,
                                                                );
                                                                this.show_ephemeral_toast(
                                                                    "变更已确认生效（随时可撤回）",
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(vec_icon(
                                                            IconName::Check,
                                                            11.5,
                                                            pal.jade_fg,
                                                        ))
                                                        .child("确认生效"),
                                                )
                                                .child(
                                                    div()
                                                        .id(("l2-fork-btn", turn_id))
                                                        .cursor_pointer()
                                                        .h(px(27.0))
                                                        .px(px(12.5))
                                                        .rounded_full()
                                                        .bg(pal.glass_pill)
                                                        .border_1()
                                                        .border_color(pal.accent_border)
                                                        .hover(|s| s.bg(pal.accent_soft))
                                                        .flex()
                                                        .items_center()
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.accent)
                                                        .on_click(cx.listener(
                                                            move |this, _, win, cx| {
                                                                this.apply_action(
                                                                    WorkbenchAction::MaterializePendingMutationAsTable {
                                                                        new_name: new_tbl_name
                                                                            .clone(),
                                                                    },
                                                                    "用户",
                                                                    win,
                                                                    cx,
                                                                );
                                                                this.show_ephemeral_toast(
                                                                    "已另存为新表，原表丝毫无损",
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("另存为新表"),
                                                )
                                                .child(
                                                    div()
                                                        .id(("l2-cancel-btn", turn_id))
                                                        .cursor_pointer()
                                                        .h(px(27.0))
                                                        .px(px(11.0))
                                                        .rounded_full()
                                                        .bg(pal.glass_pill)
                                                        .border_1()
                                                        .border_color(pal.glass_border)
                                                        .hover(|s| s.bg(pal.surface_hover))
                                                        .flex()
                                                        .items_center()
                                                        .text_size(px(11.0))
                                                        .text_color(pal.ink_muted)
                                                        .on_click(cx.listener(
                                                            |this, _, win, cx| {
                                                                this.apply_action(
                                                                    WorkbenchAction::CancelPendingMutation,
                                                                    "用户",
                                                                    win,
                                                                    cx,
                                                                );
                                                                this.show_ephemeral_toast(
                                                                    "已放弃本次预演变更",
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("放弃"),
                                                ),
                                        ),
                                )
                            })
                            // 6. 活体可调参数胶囊
                            .when(!turn.tweaks.is_empty(), |el| {
                                el.child(
                                    div()
                                        .pl(px(26.0))
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(6.5))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .children(turn.tweaks.iter().enumerate().map(|(ti, tw)| {
                                            let rerun = tw.rerun_prompt.clone();
                                            div()
                                                .id((
                                                    SharedString::from(format!(
                                                        "turn-tweak-{}",
                                                        turn_id
                                                    )),
                                                    ti,
                                                ))
                                                .cursor_pointer()
                                                .px(px(10.0))
                                                .py(px(3.5))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(px(10.5))
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.handle_omni_submit(&rerun, win, cx);
                                                }))
                                                .child(
                                                    div()
                                                        .text_color(pal.ink_muted)
                                                        .child(tw.label.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.accent)
                                                        .child(format!(
                                                            "{} ⇄ {}",
                                                            tw.current_value, tw.next_label
                                                        )),
                                                )
                                        })),
                                )
                            })
                            // 7. 极简静默工具操作行
                            .when(!turn.is_streaming, |el| {
                                el.child(
                                    div()
                                        .pl(px(26.0))
                                        .pt(px(2.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(14.0))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .when(!response_copy.trim().is_empty(), |row| {
                                            let copy_str = response_copy.clone();
                                            row.child(
                                                div()
                                                    .id(("turn-copy-md", turn_id))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.5))
                                                    .text_size(px(10.5))
                                                    .text_color(pal.ink_faint)
                                                    .hover(|s| s.text_color(pal.ink_primary))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                copy_str.clone(),
                                                            ),
                                                        );
                                                        this.show_ephemeral_toast(
                                                            "已复制 Markdown 全文",
                                                            cx,
                                                        );
                                                    }))
                                                    .child(vec_icon(
                                                        IconName::Copy,
                                                        11.0,
                                                        pal.ink_faint,
                                                    ))
                                                    .child("复制全文"),
                                            )
                                        })
                                        .when(has_artifact, |row| {
                                            row.child(
                                                div()
                                                    .id(("turn-inspect-art", turn_id))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.5))
                                                    .text_size(px(10.5))
                                                    .text_color(pal.accent)
                                                    .hover(|s| s.opacity(0.8))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.selected_agent_turn = Some(i);
                                                        this.agent_right_pane_open = true;
                                                        this.agent_right_tab =
                                                            AgentRightTab::Artifacts;
                                                        cx.notify();
                                                    }))
                                                    .child(vec_icon(
                                                        IconName::ChartColumn,
                                                        11.0,
                                                        pal.accent,
                                                    ))
                                                    .child("检视产物与图表"),
                                            )
                                        })
                                        .when(has_diff, |row| {
                                            row.child(
                                                div()
                                                    .id(("turn-inspect-diff", turn_id))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.5))
                                                    .text_size(px(10.5))
                                                    .text_color(pal.jade_ok)
                                                    .hover(|s| s.opacity(0.8))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.selected_agent_turn = Some(i);
                                                        this.agent_right_pane_open = true;
                                                        this.agent_right_tab =
                                                            AgentRightTab::AirlockDiff;
                                                        cx.notify();
                                                    }))
                                                    .child(vec_icon(
                                                        IconName::ShieldCheck,
                                                        11.0,
                                                        pal.jade_ok,
                                                    ))
                                                    .child("量子脱敏对照"),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id(("turn-rerun-btn", turn_id))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.5))
                                                .text_size(px(10.5))
                                                .text_color(pal.ink_faint)
                                                .hover(|s| s.text_color(pal.ink_primary))
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.handle_omni_submit(&prompt_rerun, win, cx);
                                                }))
                                                .child(vec_icon(
                                                    IconName::RefreshCw,
                                                    10.5,
                                                    pal.ink_faint,
                                                ))
                                                .child("重新推演"),
                                        ),
                                )
                            })
                            .when(i + 1 < total, |el| {
                                el.child(div().mt(px(10.0)).w_full().h(px(1.0)).bg(pal.hairline))
                            })
                    })),
            )
    }

    /// 右侧悬浮毛玻璃「全息视界舱」（独立圆角玻璃舱体 · 顶部光谱高光 · 极简发光下划线导航）
    fn render_holographic_right_stage(
        &self,
        selected_turn: Option<AgentTurnRecord>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_tab = self.agent_right_tab;
        let has_artifact = selected_turn
            .as_ref()
            .is_some_and(|t| t.artifact.is_some() || t.chart.is_some());
        let has_airlock_hits = selected_turn.as_ref().is_some_and(|t| {
            t.airlock_diff
                .as_ref()
                .is_some_and(|d| d.fpe_count + d.entity_count > 0)
        });

        let active_glow = match active_tab {
            AgentRightTab::ContextLens => pal.accent,
            AgentRightTab::Artifacts => pal.pulse,
            AgentRightTab::AirlockDiff => pal.jade_ok,
        };

        let tabs = [
            (AgentRightTab::ContextLens, "AI 视界", IconName::Eye, false, pal.accent),
            (
                AgentRightTab::Artifacts,
                "产物与图表",
                IconName::ChartColumn,
                has_artifact,
                pal.pulse,
            ),
            (
                AgentRightTab::AirlockDiff,
                "脱敏对照",
                IconName::ShieldCheck,
                has_airlock_hits,
                pal.jade_ok,
            ),
        ];

        div()
            .size_full()
            .pt(px(12.0))
            .pr(px(14.0))
            .pb(px(14.0))
            .pl(px(6.0))
            .child(
                div()
                    .size_full()
                    .relative()
                    .rounded(px(16.0))
                    .bg(pal.glass_panel)
                    .border_1()
                    .border_color(pal.glass_border)
                    .shadow(pal.glass_panel_shadow(Some(active_glow)))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    // 顶部 1.5px 光谱微光高光丝
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(24.0))
                            .right(px(24.0))
                            .h(px(1.5))
                            .rounded_full()
                            .bg(active_glow.opacity(0.60)),
                    )
                    // 顶部大气无框发光下划线三段导航
                    .child(
                        div()
                            .h(px(46.0))
                            .px(px(18.0))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_stretch()
                            .gap(px(22.0))
                            .children(tabs.into_iter().map(
                                |(tab, label, icon, has_dot, tab_col)| {
                                    let is_on = tab == active_tab;
                                    div()
                                        .id(("holo-tab", tab as usize))
                                        .cursor_pointer()
                                        .relative()
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.5))
                                        .text_size(ts.caption)
                                        .font_weight(if is_on {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if is_on {
                                            pal.ink_primary
                                        } else {
                                            pal.ink_muted
                                        })
                                        .hover(|s| s.text_color(pal.ink_primary))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.agent_right_tab = tab;
                                            cx.notify();
                                        }))
                                        .child(vec_icon(
                                            icon,
                                            13.0,
                                            if is_on { tab_col } else { pal.ink_muted },
                                        ))
                                        .child(label)
                                        .when(has_dot, |d| {
                                            d.child(
                                                div()
                                                    .size(px(5.0))
                                                    .rounded_full()
                                                    .bg(tab_col),
                                            )
                                        })
                                        // 激活态底部 2px 光谱下划线
                                        .when(is_on, |d| {
                                            d.child(
                                                div()
                                                    .absolute()
                                                    .bottom_0()
                                                    .left_0()
                                                    .right_0()
                                                    .h(px(2.0))
                                                    .rounded_full()
                                                    .bg(tab_col),
                                            )
                                        })
                                },
                            )),
                    )
                    // 宽敞通透滚动体
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .px(px(20.0))
                            .pt(px(18.0))
                            .pb(px(136.0))
                            .child(match active_tab {
                                AgentRightTab::ContextLens => self
                                    .render_context_lens_tab(selected_turn.as_ref(), pal, ts, cx)
                                    .into_any_element(),
                                AgentRightTab::Artifacts => self
                                    .render_artifacts_and_charts_tab(
                                        selected_turn.as_ref(),
                                        pal,
                                        ts,
                                        cx,
                                    )
                                    .into_any_element(),
                                AgentRightTab::AirlockDiff => self
                                    .render_turn_airlock_diff_tab(
                                        selected_turn.as_ref(),
                                        pal,
                                        ts,
                                        cx,
                                    )
                                    .into_any_element(),
                            }),
                    ),
            )
    }

    /// 视界舱 Tab 1：「AI 视界」— 大气开放式遥测仪表 + 精工搜索仪 + 无框表视野微拨片清单
    fn render_context_lens_tab(
        &self,
        selected_turn: Option<&AgentTurnRecord>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focus = self.build_focus_context();
        let live_lens = build_context_lens_snapshot(&self.snapshot, &focus);
        let token_budget = live_lens.token_budget.max(1);
        let ratio = (live_lens.estimated_prompt_tokens as f32 / token_budget as f32).clamp(0.0, 1.0);
        let pct = (ratio * 100.0).round() as usize;
        let bar_col = if ratio > 0.85 {
            pal.cinnabar_danger
        } else if ratio > 0.60 {
            pal.amber_warn
        } else {
            pal.accent
        };

        let search_q = self.agent_lens_search_input.read(cx).value().to_string();
        let total_cards = self.snapshot.folio_cards.len();
        let filtered_cards: Vec<_> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| {
                if search_q.trim().is_empty() {
                    true
                } else {
                    matches_pinyin_query(&c.table_ref.name, "", "", search_q.trim())
                        || c.table_ref
                            .schema
                            .to_lowercase()
                            .contains(&search_q.trim().to_lowercase())
                }
            })
            .collect();
        let filtered_len = filtered_cards.len();

        let focused_tbl_key = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.qualified_sql());
        let llm_cfg = &self.snapshot.settings.llm_config;

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(20.0))
            // 1. 极简太空遥测仪（零层叠灰框，直接用留白与细丝呈现核心指标）
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    // 上行：Token 占用主遥测
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.5))
                                            .child(div().size(px(5.5)).rounded_full().bg(bar_col))
                                            .child(
                                                div()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.ink_primary)
                                                    .child("上下文感知负载"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .font_features(tabular_nums())
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(bar_col)
                                            .child(format!(
                                                "{} / {} tok ({}%)",
                                                live_lens.estimated_prompt_tokens,
                                                token_budget,
                                                pct
                                            )),
                                    ),
                            )
                            // 3.5px 发光细丝光束条
                            .child(
                                div()
                                    .w_full()
                                    .h(px(3.5))
                                    .rounded_full()
                                    .bg(pal.hairline)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(ratio.max(0.03)))
                                            .rounded_full()
                                            .bg(bar_col),
                                    ),
                            ),
                    )
                    // 中行：无框三列开放遥测数字（仅用 1px 细丝分隔）
                    .child(
                        div()
                            .w_full()
                            .py(px(10.0))
                            .border_t_1()
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .child(self.render_lens_open_stat(
                                "已授权可见表",
                                format!("{} / {}", live_lens.visible_tables.len(), total_cards),
                                pal.accent,
                                true,
                                pal,
                            ))
                            .child(self.render_lens_open_stat(
                                "业务口径记忆",
                                format!("{} 条", live_lens.injected_memories.len()),
                                pal.pulse,
                                true,
                                pal,
                            ))
                            .child(self.render_lens_open_stat(
                                "涉密武装防线",
                                format!(
                                    "{} 列 · {} 词",
                                    live_lens.armed_secret_columns, live_lens.armed_secret_terms
                                ),
                                pal.jade_ok,
                                false,
                                pal,
                            )),
                    )
                    // 下行：当前策略与焦点行
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(px(11.0))
                            .text_color(pal.ink_muted)
                            .when_some(live_lens.focused_table.clone(), |d, t| {
                                d.child(
                                    div()
                                        .px(px(8.5))
                                        .py(px(3.0))
                                        .rounded_full()
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .child(match &live_lens.focused_column {
                                            Some(c) => format!("焦点：{} · [{}]", t, c),
                                            None => format!("焦点：{}", t),
                                        }),
                                )
                            })
                            .child(format!(
                                "{} · {} · 上限 {} 步",
                                llm_cfg.tool_approval_mode.label_cn(),
                                llm_cfg.assistant_style.label_cn(),
                                llm_cfg.max_steps
                            )),
                    ),
            )
            // 2. 交互式开放数据表清单（精工毛玻璃搜索仪 + 宽敞优雅微拨片行）
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("视野表范围"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .id("lens-select-all")
                                            .cursor_pointer()
                                            .px(px(8.5))
                                            .py(px(3.0))
                                            .rounded_full()
                                            .bg(pal.glass_pill)
                                            .border_1()
                                            .border_color(pal.glass_border)
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .text_size(px(10.5))
                                            .text_color(pal.ink_secondary)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.ai_excluded_tables.clear();
                                                cx.notify();
                                            }))
                                            .child("全部开放"),
                                    )
                                    .when_some(focused_tbl_key.clone(), |bar, fkey| {
                                        bar.child(
                                            div()
                                                .id("lens-only-focused")
                                                .cursor_pointer()
                                                .px(px(8.5))
                                                .py(px(3.0))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .hover(|s| s.opacity(0.85))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.ai_excluded_tables = this
                                                        .snapshot
                                                        .folio_cards
                                                        .iter()
                                                        .map(|c| c.table_ref.qualified_sql())
                                                        .filter(|q| q != &fkey)
                                                        .collect();
                                                    cx.notify();
                                                }))
                                                .child("仅看当前表"),
                                        )
                                    }),
                            ),
                    )
                    .when(total_cards >= 4, |el| {
                        el.child(render_precision_search_box(
                            "lens-search",
                            &self.agent_lens_search_input,
                            pal.accent,
                            if search_q.trim().is_empty() {
                                None
                            } else {
                                Some(format!("{}/{}", filtered_len, total_cards))
                            },
                            pal,
                            ts,
                            cx,
                        ))
                    })
                    .child(
                        div()
                            .max_h(px(320.0))
                            .overflow_y_scrollbar()
                            .rounded(px(12.0))
                            .bg(pal.glass_panel_soft)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .flex_col()
                            .when(filtered_cards.is_empty(), |d| {
                                d.p(px(20.0))
                                    .items_center()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_faint)
                                    .child("当前工作台尚无匹配的数据表")
                            })
                            .children(filtered_cards.into_iter().enumerate().map(|(i, card)| {
                                let qual = card.table_ref.qualified_sql();
                                let is_visible = !self.ai_excluded_tables.contains(&qual);
                                let is_focused = focused_tbl_key.as_deref() == Some(qual.as_str());
                                let secret_n = card.preview_secret.iter().filter(|&&b| b).count();
                                let has_secret = card.has_secret_columns;
                                let toggle_qual = qual.clone();

                                div()
                                    .id(("lens-tbl-row", i))
                                    .cursor_pointer()
                                    .px(px(13.0))
                                    .py(px(9.5))
                                    .when(i > 0, |d| d.border_t_1().border_color(pal.hairline))
                                    .when(is_focused, |d| d.bg(pal.accent_soft.opacity(0.42)))
                                    .hover(|s| s.bg(pal.surface_hover.opacity(0.65)))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.ai_excluded_tables.remove(&toggle_qual) {
                                            this.ai_excluded_tables.insert(toggle_qual.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(9.0))
                                            // 精密 22×13 微光拨片（优雅替代传统复选框）
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .w(px(22.0))
                                                    .h(px(13.0))
                                                    .p(px(1.5))
                                                    .rounded_full()
                                                    .bg(if is_visible {
                                                        pal.accent
                                                    } else {
                                                        pal.border_strong
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .when(is_visible, |sw| sw.justify_end())
                                                    .when(!is_visible, |sw| sw.justify_start())
                                                    .child(
                                                        div()
                                                            .size(px(10.0))
                                                            .rounded_full()
                                                            .bg(if is_visible {
                                                                pal.accent_fg
                                                            } else {
                                                                pal.surface
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(ts.caption)
                                                    .font_weight(if is_focused {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if is_visible {
                                                        pal.ink_primary
                                                    } else {
                                                        pal.ink_faint
                                                    })
                                                    .child(card.table_ref.name.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .when(has_secret, |d| {
                                                d.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.5))
                                                        .rounded_full()
                                                        .bg(pal.cinnabar_soft)
                                                        .text_size(px(9.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.cinnabar_danger)
                                                        .child(if secret_n > 0 {
                                                            format!("涉密{}列", secret_n)
                                                        } else {
                                                            "涉密".to_string()
                                                        }),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.5))
                                                    .text_color(pal.ink_faint)
                                                    .child(format_cn_rows(card.row_count)),
                                            ),
                                    )
                            })),
                    ),
            )
            // 3. 业务口径与涉密护栏直达锚点
            .child(
                div()
                    .pt(px(14.0))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("已挂载业务口径"),
                            )
                            .child(
                                div()
                                    .id("lens-goto-sec")
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(pal.accent)
                                    .hover(|s| s.opacity(0.8))
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.open_preferences_section(
                                            ControlSection::Security,
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child("涉密护栏治理 →"),
                            ),
                    )
                    .when(live_lens.injected_memories.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(pal.ink_faint)
                                .child("尚未沉淀业务口径，可在「设置 → 智能助手」中添加团队指标定义。"),
                        )
                    })
                    .when(!live_lens.injected_memories.is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.5))
                                .children(live_lens.injected_memories.iter().map(|(title, content)| {
                                    div()
                                        .px(px(9.0))
                                        .py(px(3.5))
                                        .rounded_full()
                                        .bg(pal.pulse_soft)
                                        .border_1()
                                        .border_color(pal.pulse_border)
                                        .text_size(px(10.5))
                                        .text_color(pal.pulse)
                                        .child(if title.trim().is_empty() {
                                            content.clone()
                                        } else {
                                            format!("{}：{}", title, content)
                                        })
                                })),
                        )
                    })
                    .when_some(
                        selected_turn.and_then(|t| t.context_lens.as_ref()),
                        |el, captured| {
                            el.child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(format!(
                                        "本轮实录：注入 {} 表 · 屏蔽 {} 表 · 约 {} Tokens",
                                        captured.visible_tables.len(),
                                        captured.excluded_count,
                                        captured.estimated_prompt_tokens
                                    )),
                            )
                        },
                    ),
            )
    }

    fn render_lens_open_stat(
        &self,
        label: &'static str,
        value: String,
        col: Hsla,
        right_sep: bool,
        pal: InkPalette,
    ) -> impl IntoElement {
        div()
            .flex_1()
            .min_w_0()
            .when(right_sep, |d| {
                d.pr(px(10.0)).mr(px(10.0)).border_r_1().border_color(pal.hairline)
            })
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(pal.ink_faint)
                    .child(label),
            )
            .child(
                div()
                    .font_features(tabular_nums())
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(col)
                    .child(value),
            )
    }

    /// 视界舱 Tab 2：「产物与图表」— 原生 GPU 柱状/折线图 + 高亮 SQL/Python + 宽敞预览网格
    fn render_artifacts_and_charts_tab(
        &self,
        selected_turn: Option<&AgentTurnRecord>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(turn) = selected_turn else {
            return self.render_artifact_standby_card(pal, ts).into_any_element();
        };
        if turn.artifact.is_none() && turn.chart.is_none() {
            return self.render_artifact_standby_card(pal, ts).into_any_element();
        }

        let code_font = resolve_editor_font_family(&self.snapshot.settings.editor_font_family);
        let chart_mode = self.agent_chart_mode;
        let turn_id = turn.id;

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .when_some(turn.chart.clone(), |el, spec| {
                el.child(self.render_native_gpu_chart_card(turn_id, spec, chart_mode, pal, ts, cx))
            })
            .when_some(turn.artifact.clone(), |el, artifact| match artifact {
                AgentArtifact::SqlResult {
                    sql,
                    headers,
                    sample_rows,
                    total_rows,
                    elapsed_ms,
                } => el.child(self.render_code_and_grid_artifact(
                    "DuckDB SQL 产物",
                    sql,
                    headers,
                    sample_rows,
                    total_rows,
                    elapsed_ms,
                    None,
                    code_font,
                    pal,
                    ts,
                    cx,
                )),
                AgentArtifact::PythonCleanResult {
                    table_name,
                    script,
                    headers,
                    sample_rows,
                    total_rows,
                    stdout_log,
                    elapsed_ms,
                } => el.child(self.render_code_and_grid_artifact(
                    &format!("RustPython 离线清洗 → {}", table_name),
                    script,
                    headers,
                    sample_rows,
                    total_rows,
                    elapsed_ms,
                    if stdout_log.trim().is_empty() {
                        None
                    } else {
                        Some(stdout_log)
                    },
                    code_font,
                    pal,
                    ts,
                    cx,
                )),
            })
            .into_any_element()
    }

    fn render_native_gpu_chart_card(
        &self,
        turn_id: usize,
        spec: AgentChartSpec,
        mode: ArtifactChartMode,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let points: Vec<ChartDataPoint> = spec.points.clone();
        let accent = pal.accent;
        let pulse = pal.pulse;
        let mode_items = [
            (ArtifactChartMode::Bar, "柱状"),
            (ArtifactChartMode::Line, "折线"),
            (ArtifactChartMode::TableOnly, "收起"),
        ];

        div()
            .w_full()
            .rounded(px(14.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(15.0))
                    .py(px(11.0))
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
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(spec.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_faint)
                                    .child(format!(
                                        "{} × {}（{} 组数据）",
                                        spec.x_label,
                                        spec.y_label,
                                        points.len()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .p(px(2.5))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .children(mode_items.into_iter().map(|(m, lbl)| {
                                let on = m == mode;
                                div()
                                    .id(("chart-mode-btn", m as usize))
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(if on {
                                        pal.accent_soft
                                    } else {
                                        rgba(0x00000000).into()
                                    })
                                    .text_size(px(10.5))
                                    .font_weight(if on {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if on { pal.accent } else { pal.ink_muted })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.agent_chart_mode = m;
                                        cx.notify();
                                    }))
                                    .child(lbl)
                            })),
                    ),
            )
            .when(mode != ArtifactChartMode::TableOnly && !points.is_empty(), |el| {
                let y_name = spec.y_label.clone();
                let chart_body: AnyElement = match mode {
                    ArtifactChartMode::Bar => BarChart::new(points)
                        .id(("agent-gpu-bar", turn_id))
                        .name(y_name)
                        .band(|d: &ChartDataPoint| d.label.clone())
                        .value(|d: &ChartDataPoint| d.value)
                        .value_axis(true)
                        .grid(true)
                        .corner_radii(Corners {
                            top_left: px(5.0),
                            top_right: px(5.0),
                            bottom_left: px(0.0),
                            bottom_right: px(0.0),
                        })
                        .fill_gradient(move |_, _, _| {
                            [
                                linear_color_stop(accent.opacity(0.30), 0.0),
                                linear_color_stop(accent, 1.0),
                            ]
                        })
                        .into_any_element(),
                    ArtifactChartMode::Line => LineChart::new(points)
                        .id(("agent-gpu-line", turn_id))
                        .name(y_name)
                        .x(|d: &ChartDataPoint| d.label.clone())
                        .y(|d: &ChartDataPoint| d.value)
                        .natural()
                        .dot()
                        .stroke(pulse)
                        .y_axis(true)
                        .grid(true)
                        .into_any_element(),
                    ArtifactChartMode::TableOnly => div().into_any_element(),
                };
                el.child(div().w_full().h(px(244.0)).p(px(16.0)).child(chart_body))
            })
    }

    fn render_artifact_standby_card(&self, pal: InkPalette, ts: TypeScale) -> impl IntoElement {
        let table_count = self.snapshot.folio_cards.len();
        let mem_count = self.snapshot.workspace_memories.len();
        let skill_count = self.snapshot.procedural_skills.len();
        div()
            .p(px(22.0))
            .rounded(px(14.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(vec_icon(IconName::Cpu, 15.0, pal.pulse))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child("产物与原生 GPU 图表舱就绪"),
                    ),
            )
            .child(
                div()
                    .text_size(ts.caption)
                    .line_height(relative(1.65))
                    .text_color(pal.ink_muted)
                    .child("当智能助手执行 DuckDB SQL 聚合或 RustPython 清洗后，这里将自动呈现可交互柱状/折线图、完整执行脚本与高密度结果网格。"),
            )
            .child(
                div()
                    .pt(px(10.0))
                    .border_t_1()
                    .border_color(pal.hairline)
                    .font_features(tabular_nums())
                    .text_size(px(10.5))
                    .text_color(pal.ink_faint)
                    .child(format!(
                        "已挂载：{} 张数据表 · {} 条业务口径 · {} 枚个人口令",
                        table_count, mem_count, skill_count
                    )),
            )
    }

    /// 视界舱 Tab 3：「脱敏对照」— 量子空气锁红绿对照视图
    fn render_turn_airlock_diff_tab(
        &self,
        selected_turn: Option<&AgentTurnRecord>,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if let Some(report) = selected_turn.and_then(|t| t.airlock_diff.as_ref()) {
            return render_airlock_diff_view(report, false, pal, ts);
        }

        let posture = self.snapshot.settings.security_posture;
        let (_, pos_col) = security_posture_visual(posture, pal);
        div()
            .p(px(22.0))
            .rounded(px(14.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(vec_icon(IconName::ShieldCheck, 15.0, pos_col))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(format!("当前量子护栏：{}", posture.badge_label())),
                    ),
            )
            .child(
                div()
                    .text_size(ts.caption)
                    .line_height(relative(1.65))
                    .text_color(pal.ink_muted)
                    .child(match posture {
                        SecurityPosture::PublicAirlock => {
                            "本轮尚未触发云端出境请求。发送包含姓名、身份证、手机或专有涉密词的问题后，这里将即时呈现「本地明文 ⇄ 网卡实发密文」量子对照与可逆映射词典。"
                        }
                        SecurityPosture::TrustedIntranet => {
                            "当前处于「内网直连」态，请求仅发往白名单局域网模型，无需外部脱敏重写。"
                        }
                        SecurityPosture::OfflineAirgap => {
                            "当前处于「纯离线熔断」态，一切外部网络出境均被物理阻断。"
                        }
                    }),
            )
            .child(
                div()
                    .id("diff-tab-open-sim")
                    .cursor_pointer()
                    .self_start()
                    .px(px(12.0))
                    .py(px(6.5))
                    .rounded_full()
                    .bg(pal.glass_pill)
                    .border_1()
                    .border_color(pal.glass_border)
                    .hover(|s| s.border_color(pal.accent_border))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.accent)
                    .on_click(cx.listener(|this, _, win, cx| {
                        this.security_subtab = crate::control_view::SecuritySubTab::Simulator;
                        this.open_preferences_section(ControlSection::Security, win, cx);
                    }))
                    .child(vec_icon(IconName::Sparkles, 12.0, pal.accent))
                    .child("前往设置体验零消耗脱敏沙盘"),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_code_and_grid_artifact(
        &self,
        header_title: &str,
        code: String,
        headers: Vec<String>,
        sample_rows: Vec<Vec<String>>,
        total_rows: u64,
        elapsed_ms: u64,
        stdout_log: Option<String>,
        code_font: SharedString,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let col_n = headers.len().max(1);
        let code_copy = code.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .rounded(px(13.0))
                    .bg(pal.glass_panel_soft)
                    .border_1()
                    .border_color(pal.glass_border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(14.0))
                            .py(px(8.5))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(header_title.to_string()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .font_features(tabular_nums())
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child(format!(
                                                "{} · {}ms",
                                                format_cn_rows(total_rows),
                                                elapsed_ms
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("artifact-copy-code")
                                            .cursor_pointer()
                                            .px(px(8.0))
                                            .py(px(2.0))
                                            .rounded_full()
                                            .bg(pal.glass_pill)
                                            .border_1()
                                            .border_color(pal.glass_border)
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_secondary)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    code_copy.clone(),
                                                ));
                                                this.show_ephemeral_toast("已复制执行代码", cx);
                                            }))
                                            .child("复制"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .p(px(14.0))
                            .font_family(code_font.clone())
                            .text_size(ts.caption)
                            .line_height(relative(1.58))
                            .text_color(pal.accent)
                            .child(code),
                    ),
            )
            .when_some(stdout_log, |el, log| {
                el.child(
                    div()
                        .px(px(13.0))
                        .py(px(9.0))
                        .rounded(px(10.0))
                        .bg(pal.glass_panel_soft)
                        .border_1()
                        .border_color(pal.glass_border)
                        .font_family(code_font)
                        .text_size(px(10.5))
                        .text_color(pal.ink_secondary)
                        .child(log),
                )
            })
            .when(!sample_rows.is_empty(), |el| {
                let min_grid_w = px((col_n as f32 * 114.0).max(380.0));
                el.child(
                    div()
                        .rounded(px(13.0))
                        .bg(pal.glass_panel_soft)
                        .border_1()
                        .border_color(pal.glass_border)
                        .overflow_hidden()
                        .child(
                            div()
                                .w_full()
                                .overflow_x_scrollbar()
                                .child(
                                    div()
                                        .min_w(min_grid_w)
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .h(px(32.0))
                                                .w_full()
                                                .border_b_1()
                                                .border_color(pal.border)
                                                .flex()
                                                .children(headers.iter().enumerate().map(
                                                    |(i, h)| {
                                                        div()
                                                            .flex_1()
                                                            .min_w(px(104.0))
                                                            .px(px(10.0))
                                                            .when(i + 1 < col_n, |d| {
                                                                d.border_r_1()
                                                                    .border_color(pal.hairline)
                                                            })
                                                            .overflow_hidden()
                                                            .flex()
                                                            .items_center()
                                                            .text_size(ts.micro)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.ink_primary)
                                                            .child(h.clone())
                                                    },
                                                )),
                                        )
                                        .children(sample_rows.iter().enumerate().map(|(ri, r)| {
                                            div()
                                                .h(px(29.0))
                                                .w_full()
                                                .when(ri > 0, |d| {
                                                    d.border_t_1().border_color(pal.hairline)
                                                })
                                                .flex()
                                                .children(r.iter().enumerate().map(|(ci, c)| {
                                                    div()
                                                        .flex_1()
                                                        .min_w(px(104.0))
                                                        .px(px(10.0))
                                                        .when(ci + 1 < col_n, |d| {
                                                            d.border_r_1()
                                                                .border_color(pal.hairline)
                                                        })
                                                        .overflow_hidden()
                                                        .flex()
                                                        .items_center()
                                                        .font_features(tabular_nums())
                                                        .text_size(ts.micro)
                                                        .text_color(pal.ink_secondary)
                                                        .child(c.clone())
                                                }))
                                        })),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .id("agent-open-in-sheet")
                    .cursor_pointer()
                    .h(px(36.0))
                    .rounded(px(10.0))
                    .bg(pal.accent)
                    .hover(|s| s.opacity(0.9))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(7.0))
                    .text_size(ts.caption)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent_fg)
                    .on_click(cx.listener(|this, _, win, cx| {
                        this.apply_action(
                            WorkbenchAction::SwitchStage(SpatialStage::Sheet),
                            "用户",
                            win,
                            cx,
                        );
                    }))
                    .child(vec_icon(IconName::Table2, 13.5, pal.accent_fg))
                    .child("在全屏数据表中打开"),
            )
    }

    /// 星轨待命天文台（保留右侧悬浮毛玻璃 AI 视界舱可即时调整表范围）
    fn render_agent_standby_canvas(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total_tbl = self.snapshot.folio_cards.len();
        let visible_tbl = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| !self.ai_excluded_tables.contains(&c.table_ref.qualified_sql()))
            .count();
        let llm_cfg = &self.snapshot.settings.llm_config;

        let sample_prompts: Vec<(&'static str, String, &'static str)> =
            if let Some(first) = self
                .snapshot
                .focused_table
                .as_ref()
                .and_then(|ft| {
                    self.snapshot
                        .folio_cards
                        .iter()
                        .find(|c| &c.table_ref == ft)
                })
                .or_else(|| self.snapshot.folio_cards.first())
            {
                vec![
                    (
                        "异常体检",
                        format!(
                            "深度体检「{}」各字段的极值分布、空值率与潜在重复记录，给出可视化汇总",
                            first.table_ref.name
                        ),
                        "自动诊断 + 图表",
                    ),
                    (
                        "多维洞察",
                        format!(
                            "分析「{}」核心指标排行前 10 的分布特征，并用表格和结论简报总结",
                            first.table_ref.name
                        ),
                        "SQL 聚合 + 简报",
                    ),
                    (
                        "全库统计",
                        format!("SUMMARIZE SELECT * FROM {}", first.table_ref.qualified_sql()),
                        "DuckDB 零延迟",
                    ),
                ]
            } else {
                vec![
                    ("载入示例", "载入示例数据".to_string(), "一键体验中文审计数据集"),
                    ("导入表格", "/import".to_string(), "拖拽或选择 Excel / CSV / Parquet"),
                ]
            };

        div()
            .size_full()
            .relative()
            .overflow_y_scrollbar()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if this.snapshot.settings.ambient_pond_enabled {
                        let x = f32::from(ev.position.x);
                        let y = (f32::from(ev.position.y) - 42.0).max(0.0);
                        this.pond.lock().feed_at(x, y);
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .size_full()
                    .min_h(px(460.0))
                    .px(px(44.0))
                    .pb(px(140.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(28.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .size(px(58.0))
                                    .rounded_full()
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .shadow(pal.hud_glow_shadow(false))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .size(px(36.0))
                                            .rounded_full()
                                            .bg(pal.accent_soft)
                                            .border_1()
                                            .border_color(pal.accent_border)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(vec_icon(IconName::Orbit, 18.0, pal.accent)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(ts.hero_xl)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("星轨协同天文台"),
                            )
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_muted)
                                    .child(format!(
                                        "{} · {} · 思考 {} ｜ 视野 {}/{} 张表 ｜ {}",
                                        llm_cfg.provider.label_cn(),
                                        llm_cfg.model,
                                        llm_cfg.reasoning_effort.label_cn(),
                                        visible_tbl,
                                        total_tbl,
                                        self.snapshot.settings.security_posture.badge_label()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .max_w(px(620.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .children(sample_prompts.into_iter().enumerate().map(
                                |(i, (tag, cmd, subtitle))| {
                                    let exec_cmd = cmd.clone();
                                    div()
                                        .id(("agent-starter-cmd", i))
                                        .cursor_pointer()
                                        .px(px(16.0))
                                        .py(px(12.0))
                                        .rounded(px(12.0))
                                        .bg(pal.glass_panel)
                                        .border_1()
                                        .border_color(pal.glass_border)
                                        .hover(|s| {
                                            s.border_color(pal.accent_border)
                                                .bg(pal.surface_hover)
                                                .shadow(pal.card_hover_shadow())
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(12.0))
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.handle_omni_submit(&exec_cmd, win, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(10.0))
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px(px(7.5))
                                                        .py(px(2.5))
                                                        .rounded(px(5.5))
                                                        .bg(pal.accent_soft)
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.accent)
                                                        .child(tag),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(ts.caption)
                                                        .text_color(pal.ink_primary)
                                                        .child(cmd),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(10.5))
                                                .text_color(pal.ink_faint)
                                                .child(subtitle),
                                        )
                                },
                            )),
                    ),
            )
    }
}
