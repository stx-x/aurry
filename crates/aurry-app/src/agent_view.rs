use std::time::Duration;

use aurry_proto::{
    AgentChartSpec, AgentContextLensSnapshot, AirlockDiffReport, InlineTweakSpan,
    ReasoningEffort, SecurityPosture, SpatialStage, ToolRiskLevel, WorkbenchAction,
    format_token_count_short,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::{ScrollableElement as _, Scrollbar};
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::ascii_pond::render_ambient_pond_entity;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, resolve_editor_font_family, tabular_nums, vec_icon};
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
    Auto,
    Bar,
    Line,
    TableOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum TraceStatus {
    Running,
    Done,
    Info,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    PythonWorkbenchResult {
        title: String,
        script: String,
        action_summaries: Vec<String>,
        created_tables: Vec<(String, u64)>,
        exported_files: Vec<String>,
        headers: Vec<String>,
        sample_rows: Vec<Vec<String>>,
        total_rows: u64,
        stdout_log: String,
        tainted_secret_columns: Vec<String>,
        elapsed_ms: u64,
    },
}

/// 单步可复刻执行轨迹节点（完整保留多步工具调用的每一步输入脚本、结果集预览与多张图表，永不丢失中间过程）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AgentExecutionStep {
    pub(crate) step_no: usize,
    pub(crate) tool_name: String,
    pub(crate) label: String,
    pub(crate) risk: ToolRiskLevel,
    pub(crate) ok: bool,
    #[serde(skip)]
    pub(crate) is_running: bool,
    pub(crate) detail: String,
    pub(crate) elapsed_ms: Option<u64>,
    pub(crate) input_code: Option<String>,
    pub(crate) artifact: Option<AgentArtifact>,
    pub(crate) charts: Vec<AgentChartSpec>,
}

/// v4.5 交互式意图澄清挂起卡片状态（点选后经 oneshot 频道原地唤醒 Agent）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PendingUserDecision {
    pub(crate) request: aurry_agent::UserDecisionRequest,
    #[serde(skip)]
    pub(crate) reply_tx:
        std::sync::Arc<parking_lot::Mutex<Option<tokio::sync::oneshot::Sender<String>>>>,
    pub(crate) answered_choice: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AgentTurnRecord {
    pub(crate) id: usize,
    pub(crate) prompt: String,
    pub(crate) timestamp_label: String,
    pub(crate) focused_table_label: Option<String>,
    pub(crate) thinking: String,
    pub(crate) response: String,
    #[serde(skip)]
    pub(crate) is_streaming: bool,
    pub(crate) error: Option<String>,
    pub(crate) traces: Vec<AgentStepTrace>,
    pub(crate) execution_steps: Vec<AgentExecutionStep>,
    pub(crate) artifact: Option<AgentArtifact>,
    pub(crate) chart: Option<AgentChartSpec>,
    pub(crate) context_lens: Option<AgentContextLensSnapshot>,
    pub(crate) airlock_diff: Option<AirlockDiffReport>,
    pub(crate) tweaks: Vec<InlineTweakSpan>,
    #[serde(skip)]
    pub(crate) pending_l2: Option<(String, String, u64)>,
    pub(crate) pending_decision: Option<PendingUserDecision>,
    pub(crate) airlock_badge: Option<(usize, usize, SecurityPosture)>,
    pub(crate) current_phase: aurry_agent::HarnessPhase,
}

pub(crate) use crate::agent_markdown::{
    build_turn_repro_script, format_table_tsv, render_editorial_markdown,
};

/// 轻量悬浮多会话星轨线程记录（按需呼出切换，跨关闭/重启完整保留多轮大脑状态、图表产物与所属工作区标签）
#[derive(Clone)]
pub(crate) struct AgentSessionRecord {
    pub(crate) id: usize,
    pub(crate) session_uid: String,
    pub(crate) workspace_key: String,
    pub(crate) workspace_label: String,
    pub(crate) title: String,
    pub(crate) updated_label: String,
    pub(crate) turns: Vec<AgentTurnRecord>,
    pub(crate) session_state: std::sync::Arc<parking_lot::Mutex<aurry_agent::AgentSessionState>>,
}

pub(crate) fn reasoning_effort_color(effort: ReasoningEffort, pal: InkPalette) -> Hsla {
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
        let ctx_tag = format_token_count_short(llm_cfg.effective_context_window());
        let model_badge = format!("{} · {} · {}", llm_cfg.active_display_name(), llm_cfg.model, ctx_tag);
        let is_streaming = self.agent.agent_streaming_cancel.is_some();
        let right_open = self.agent.agent_right_pane_open;
        let sess_open = self.agent.agent_session_menu_open;
        let total_sessions = self.agent.agent_sessions.len() + if self.agent.agent_turns.is_empty() { 0 } else { 1 };
        let current_session_label = self
            .agent.agent_turns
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
                                this.agent.agent_session_menu_open = false;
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
                                this.agent.agent_session_menu_open = !this.agent.agent_session_menu_open;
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
                                Tooltip::new("快捷切换大模型引擎 / 探测模型清单").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.agent.agent_model_menu_open = !this.agent.agent_model_menu_open;
                                this.agent.agent_session_menu_open = false;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .size(px(5.5))
                                    .rounded_full()
                                    .bg(if is_streaming { pal.pulse } else { pal.jade_ok }),
                            )
                            .child(model_badge)
                            .child(vec_icon(IconName::ChevronDown, 10.5, pal.ink_faint)),
                    )
                    // 对话正文字号即时微调胶囊（A- / 当前字号 / A+，与设置项双向持久化同步）
                    .child({
                        let chat_sz = self.snapshot.settings.chat_font_size;
                        div()
                            .h(px(26.0))
                            .px(px(4.0))
                            .rounded_full()
                            .bg(pal.surface_subtle)
                            .border_1()
                            .border_color(pal.border_strong)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("agent-chat-font-dec")
                                    .cursor_pointer()
                                    .h(px(20.0))
                                    .px(px(6.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_muted)
                                    .tooltip(|window, cx| Tooltip::new("减小对话与 Markdown 字号").build(window, cx))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let next = (this.snapshot.settings.chat_font_size - 0.5).clamp(12.0, 20.0);
                                        this.control.chat_font_slider.update(cx, |s, cx| s.set_value(next, win, cx));
                                        this.apply_action(WorkbenchAction::SetChatFontSize(next), "用户", win, cx);
                                    }))
                                    .child("A-"),
                            )
                            .child(
                                div()
                                    .px(px(3.5))
                                    .font_family(mono_font_family())
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .text_color(pal.ink_secondary)
                                    .child(format!("{:.1}", chat_sz)),
                            )
                            .child(
                                div()
                                    .id("agent-chat-font-inc")
                                    .cursor_pointer()
                                    .h(px(20.0))
                                    .px(px(6.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_muted)
                                    .tooltip(|window, cx| Tooltip::new("增大对话与 Markdown 字号").build(window, cx))
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let next = (this.snapshot.settings.chat_font_size + 0.5).clamp(12.0, 20.0);
                                        this.control.chat_font_slider.update(cx, |s, cx| s.set_value(next, win, cx));
                                        this.apply_action(WorkbenchAction::SetChatFontSize(next), "用户", win, cx);
                                    }))
                                    .child("A+"),
                            )
                    })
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
                                this.agent.agent_right_pane_open = !this.agent.agent_right_pane_open;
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
        let turns = self.agent.agent_turns.clone();
        let active_idx = self
            .agent.selected_agent_turn
            .filter(|&i| i < turns.len())
            .or_else(|| turns.len().checked_sub(1));
        let selected_turn = active_idx.and_then(|i| turns.get(i).cloned());
        let pond_on = self.snapshot.settings.ambient_pond_enabled;
        let right_open = self.agent.agent_right_pane_open;
        let sess_menu_open = self.agent.agent_session_menu_open;

        let center_stage: AnyElement = if turns.is_empty() {
            self.render_agent_standby_canvas(pal, ts, cx)
                .into_any_element()
        } else {
            let active_i = active_idx.unwrap_or(0);
            let show_bottom_pill = self.agent.agent_scroll_show_bottom_pill;
            let is_streaming_now = self.agent.agent_streaming_cancel.is_some();
            div()
                .size_full()
                .relative()
                .child(self.render_editorial_stream(turns.clone(), active_i, pal, ts, cx))
                // DeepSeek 风格无框浮游微刻导航点（点击精准直达任意历史对话章节）
                .child(self.render_deepseek_floating_scrubber(&turns, active_i, pal, cx))
                // 向上翻阅历史时浮现的毛玻璃「回到最新对话」智能吸底胶囊
                .when(show_bottom_pill, |el| {
                    el.child(
                        div()
                            .absolute()
                            .bottom(px(114.0))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .id("agent-jump-bottom-pill")
                                    .occlude()
                                    .cursor_pointer()
                                    .px(px(13.0))
                                    .py(px(6.0))
                                    .rounded_full()
                                    .bg(pal.glass_panel)
                                    .border_1()
                                    .border_color(if is_streaming_now {
                                        pal.pulse_border
                                    } else {
                                        pal.glass_border
                                    })
                                    .shadow(pal.glass_panel_shadow(if is_streaming_now {
                                        Some(pal.pulse)
                                    } else {
                                        Some(pal.accent)
                                    }))
                                    .hover(|s| {
                                        s.border_color(pal.accent_border)
                                            .bg(pal.surface_hover)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.jump_agent_to_bottom(cx);
                                    }))
                                    .when(is_streaming_now, |d| {
                                        d.child(div().size(px(6.0)).rounded_full().bg(pal.pulse))
                                    })
                                    .child(vec_icon(
                                        IconName::ArrowDown,
                                        12.0,
                                        if is_streaming_now {
                                            pal.pulse
                                        } else {
                                            pal.accent
                                        },
                                    ))
                                    .child(if is_streaming_now {
                                        "正在生成 · 跟随最新输出"
                                    } else {
                                        "回到最新对话"
                                    }),
                            ),
                    )
                })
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
                el.child(render_ambient_pond_entity(
                    &self.pond_view,
                    pal.is_dark,
                    if turns.is_empty() { 0.42 } else { 0.16 },
                    cx,
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        h_resizable("agent-stellar-split")
                            .with_state(&self.agent.agent_resizable_state)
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
            // 按需呼出的悬浮毛玻璃快捷切模型浮窗
            .when(self.agent.agent_model_menu_open, |el| {
                el.child(self.render_agent_model_switcher_popover(pal, ts, cx))
            })
            .into_any_element()
    }

    /// 中央「无框编辑流」：
    /// - 直接绑定持久化 `self.agent.agent_scroll_handle`，切屏永不回顶，支持流式智能跟随与滚轮接管
    /// - 每轮对话章节作为直接子项，确保左侧微刻点 `scroll_to_top_of_item(i)` 像素级精准跳转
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
        let chat_px = self.snapshot.settings.chat_font_size;
        let code_font = resolve_editor_font_family(&self.snapshot.settings.editor_font_family);
        let ws_entity = cx.entity();

        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("agent-editorial-stream")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.agent.agent_scroll_handle)
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                        this.on_agent_stream_wheel(ev, cx);
                    }))
                    .pl(px(58.0))
                    .pr(px(36.0))
                    .pt(px(28.0))
                    .pb(px(196.0))
                    .flex()
                    .flex_col()
                    .gap(px(34.0))
                    .children(turns.into_iter().enumerate().map(|(i, turn)| {
                        let is_selected = i == active_idx;
                        let turn_id = turn.id;
                        let has_thinking = !turn.thinking.trim().is_empty();
                        let think_chars = turn.thinking.chars().count();
                        let has_traces = !turn.traces.is_empty();
                        let step_count = turn.execution_steps.len();
                        let has_artifact =
                            step_count > 0 || turn.artifact.is_some() || turn.chart.is_some();
                        let has_diff = turn.airlock_diff.is_some();
                        let think_open = self.agent.agent_thinking_expanded.contains(&turn_id)
                            || (turn.is_streaming && turn.response.trim().is_empty());
                        let show_l2_card = turn.pending_l2.is_some() && has_pending_mut;
                        let prompt_copy = turn.prompt.clone();
                        let prompt_rerun = turn.prompt.clone();
                        let thinking_copy = turn.thinking.clone();
                        let response_copy = turn.response.clone();
                        let ws_for_md = ws_entity.clone();
                        let code_font_turn = code_font.clone();

                        div()
                            .id(("agent-chapter", i))
                            .w_full()
                            .max_w(px(820.0))
                            .mx_auto()
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.agent.selected_agent_turn != Some(i) {
                                    this.agent.selected_agent_turn = Some(i);
                                    cx.notify();
                                }
                            }))
                            // 1. 章节人类发问标题行（可选中、可一键复制提问 + 发光信标）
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
                                                    .mt(px(5.0))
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
                                                    .gap(px(4.5))
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .text_size(px((chat_px + 2.0).clamp(14.5, 21.5)))
                                                            .line_height(relative(1.46))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.ink_primary)
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                |_, _, cx| cx.stop_propagation(),
                                                            )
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
                                                            )
                                                            .child(
                                                                div()
                                                                    .id(("turn-copy-prompt", turn_id))
                                                                    .cursor_pointer()
                                                                    .px(px(5.5))
                                                                    .py(px(1.0))
                                                                    .rounded_full()
                                                                    .hover(|s| {
                                                                        s.bg(pal.glass_pill)
                                                                            .text_color(pal.ink_primary)
                                                                    })
                                                                    .on_mouse_down(
                                                                        MouseButton::Left,
                                                                        |_, _, cx| cx.stop_propagation(),
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.write_to_clipboard(
                                                                                ClipboardItem::new_string(
                                                                                    prompt_copy.clone(),
                                                                                ),
                                                                            );
                                                                            this.show_ephemeral_toast(
                                                                                "已复制提问文本",
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ))
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(3.0))
                                                                    .child(vec_icon(
                                                                        IconName::Copy,
                                                                        9.5,
                                                                        pal.ink_faint,
                                                                    ))
                                                                    .child("复制"),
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
                                                                    this.agent.selected_agent_turn =
                                                                        Some(i);
                                                                    this.agent.agent_right_pane_open =
                                                                        true;
                                                                    this.agent.agent_right_tab =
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
                                let elapsed_suffix = if turn.is_streaming
                                    && let Some(started) = self.agent.agent_turn_started_at
                                {
                                    let secs = started.elapsed().as_secs();
                                    if secs > 0 {
                                        format!(" · {}s", secs)
                                    } else {
                                        String::new()
                                    }
                                } else {
                                    String::new()
                                };
                                let summary_label = if turn.is_streaming {
                                    if has_thinking {
                                        format!(
                                            "神经深度推演中 · {} 字{}",
                                            think_chars, elapsed_suffix
                                        )
                                    } else if trace_n > 0 {
                                        format!(
                                            "正在调度本地引擎 · 第 {} 步{}",
                                            trace_n, elapsed_suffix
                                        )
                                    } else {
                                        format!(
                                            "{}…{}",
                                            turn.current_phase.label_cn(),
                                            elapsed_suffix
                                        )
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
                                                    if !this.agent.agent_thinking_expanded.remove(&turn_id)
                                                    {
                                                        this.agent.agent_thinking_expanded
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
                                                        let think_cp = thinking_copy.clone();
                                                        b.child(
                                                            div()
                                                                .flex()
                                                                .flex_col()
                                                                .gap(px(5.0))
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    |_, _, cx| cx.stop_propagation(),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_between()
                                                                        .child(
                                                                            div()
                                                                                .text_size(px(10.0))
                                                                                .font_weight(FontWeight::MEDIUM)
                                                                                .text_color(pal.pulse)
                                                                                .child("内部推演思考链"),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .id(("copy-think-btn", turn_id))
                                                                                .cursor_pointer()
                                                                                .px(px(6.5))
                                                                                .py(px(1.5))
                                                                                .rounded_full()
                                                                                .hover(|s| {
                                                                                    s.bg(pal.glass_pill)
                                                                                        .text_color(pal.ink_primary)
                                                                                })
                                                                                .flex()
                                                                                .items_center()
                                                                                .gap(px(3.5))
                                                                                .text_size(px(10.0))
                                                                                .text_color(pal.ink_faint)
                                                                                .on_click(cx.listener(
                                                                                    move |this, _, _, cx| {
                                                                                        cx.write_to_clipboard(
                                                                                            ClipboardItem::new_string(
                                                                                                think_cp.clone(),
                                                                                            ),
                                                                                        );
                                                                                        this.show_ephemeral_toast(
                                                                                            "已复制思考链",
                                                                                            cx,
                                                                                        );
                                                                                    },
                                                                                ))
                                                                                .child(vec_icon(
                                                                                    IconName::Copy,
                                                                                    9.5,
                                                                                    pal.ink_faint,
                                                                                ))
                                                                                .child("复制思考"),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .id(("agent-think-scroll", turn_id))
                                                                        .w_full()
                                                                        .max_h(px(200.0))
                                                                        .overflow_y_scroll()
                                                                        .text_size(px((chat_px - 1.5).clamp(11.5, 16.5)))
                                                                        .line_height(relative(1.62))
                                                                        .text_color(pal.ink_muted)
                                                                        .child(turn.thinking.clone()),
                                                                ),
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
                                                                                .px(px(6.0))
                                                                                .py(px(3.5))
                                                                                .rounded(px(7.0))
                                                                                .hover(|s| s.bg(pal.surface_hover.opacity(0.65)))
                                                                                .flex()
                                                                                .items_start()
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
                                                                                            this.agent.selected_agent_turn = Some(i);
                                                                                            this.agent.agent_right_pane_open = true;
                                                                                            this.agent.agent_right_tab = AgentRightTab::Artifacts;
                                                                                            if ti < step_count {
                                                                                                this.agent.selected_artifact_step
                                                                                                    .insert(turn_id, Some(ti));
                                                                                            }
                                                                                            cx.notify();
                                                                                        },
                                                                                    ),
                                                                                )
                                                                                .child(
                                                                                    div()
                                                                                        .mt(px(5.0))
                                                                                        .flex_shrink_0()
                                                                                        .size(px(5.5))
                                                                                        .rounded_full()
                                                                                        .bg(dot_col),
                                                                                )
                                                                                .when_some(
                                                                                    tr.risk,
                                                                                    |n, rk| {
                                                                                        n.child(
                                                                                            div()
                                                                                                .flex_shrink_0()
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
                                                                                        .flex_shrink_0()
                                                                                        .font_weight(FontWeight::MEDIUM)
                                                                                        .text_color(pal.ink_primary)
                                                                                        .child(format!("#{} {}", ti + 1, tr.code)),
                                                                                )
                                                                                .child(
                                                                                    div()
                                                                                        .flex_1()
                                                                                        .min_w_0()
                                                                                        .text_color(pal.ink_muted)
                                                                                        .child(tr.detail.clone()),
                                                                                )
                                                                                .when_some(
                                                                                    tr.elapsed_ms,
                                                                                    |n, ms| {
                                                                                        n.child(
                                                                                            div()
                                                                                                .flex_shrink_0()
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
                            // 3. 博物馆级 GFM 富文本 Markdown 正文（独立字号 · 双主题代码高亮 · 代码块与表格一键复制）
                            .when(!turn.response.trim().is_empty(), |el| {
                                el.child(
                                    div()
                                        .pl(px(26.0))
                                        .w_full()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .child(render_editorial_markdown(
                                            ("agent-md", turn_id),
                                            &turn.response,
                                            turn.is_streaming,
                                            chat_px,
                                            pal,
                                            code_font_turn,
                                            ws_for_md,
                                        )),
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
                            // 4b. 已确认意图回执微标（待确认卡片已上浮至智能对话框正上方，对话流内仅保留克制的已确认回执）
                            .when_some(
                                turn.pending_decision
                                    .as_ref()
                                    .and_then(|d| d.answered_choice.clone()),
                                |el, chosen| {
                                    el.child(
                                        div()
                                            .ml(px(26.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .px(px(10.0))
                                            .py(px(4.5))
                                            .rounded(px(8.0))
                                            .bg(pal.accent_soft)
                                            .border_1()
                                            .border_color(pal.accent_border)
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.accent)
                                            .child(vec_icon(IconName::Check, 11.5, pal.accent))
                                            .child(format!("已确认方案：{}", chosen)),
                                    )
                                },
                            )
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
                                                        this.agent.selected_agent_turn = Some(i);
                                                        this.agent.agent_right_pane_open = true;
                                                        this.agent.agent_right_tab =
                                                            AgentRightTab::Artifacts;
                                                        cx.notify();
                                                    }))
                                                    .child(vec_icon(
                                                        IconName::ChartColumn,
                                                        11.0,
                                                        pal.accent,
                                                    ))
                                                    .child(if step_count > 1 {
                                                        format!("过程与产物 ({} 步)", step_count)
                                                    } else {
                                                        "检视过程与产物".to_string()
                                                    }),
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
                                                        this.agent.selected_agent_turn = Some(i);
                                                        this.agent.agent_right_pane_open = true;
                                                        this.agent.agent_right_tab =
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
            .child(Scrollbar::vertical(&self.agent.agent_scroll_handle))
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
            .filter(|c| !self.agent.ai_excluded_tables.contains(&c.table_ref.qualified_sql()))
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
