use std::ops::Range;
use std::time::Duration;

use aurry_agent::build_context_lens_snapshot;
use aurry_proto::{
    AgentChartKind, AgentChartSpec, AgentContextLensSnapshot, AirlockDiffReport, ChartDataPoint,
    InlineTweakSpan, LlmProviderPreset, ReasoningEffort, SecurityPosture, SpatialStage,
    ToolRiskLevel, WorkbenchAction, format_token_count_short,
};
use aurry_storage::cn_format::{format_cn_rows, format_cn_table_rows, matches_pinyin_query};
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{AreaChart, BarChart};
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::{ScrollableElement as _, Scrollbar};
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

use crate::ascii_pond::render_ambient_pond_entity;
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
}

/// 标准化流式/成品 Markdown 文本：
/// 1. 统一换行符与清理异常零宽控制符，防止中文标点与标题折行异常
/// 2. 流式输出遇到尚未闭合的代码围栏（奇数个 ``` 行）时自动补全临时闭环，杜绝流式渲染错乱
pub(crate) fn normalize_markdown_for_display(raw: &str, is_streaming: bool) -> String {
    let mut cleaned = raw.replace("\r\n", "\n").replace('\r', "\n");
    if cleaned.contains('\u{200B}') || cleaned.contains('\u{FEFF}') {
        cleaned = cleaned.replace(['\u{200B}', '\u{FEFF}'], "");
    }
    if is_streaming {
        let fence_count = cleaned
            .lines()
            .filter(|line| line.trim_start().starts_with("```"))
            .count();
        if fence_count % 2 == 1 {
            if !cleaned.ends_with('\n') {
                cleaned.push('\n');
            }
            cleaned.push_str("```");
        }
    }
    cleaned
}

/// 构建博物馆级编辑感 GFM Markdown 排版样式（双主题原生代码高亮 + 独立对话字号 + 自适应横向滚动表格）
pub(crate) fn build_editorial_markdown_style(
    chat_px: f32,
    pal: InkPalette,
    code_font: SharedString,
) -> TextViewStyle {
    let base_px = chat_px.clamp(12.0, 20.0);
    let code_px = (base_px - 1.5).clamp(11.0, 17.5);

    let mut code_block = StyleRefinement::default()
        .bg(pal.glass_panel_soft)
        .border_1()
        .border_color(pal.glass_border)
        .rounded(px(11.0))
        .px(px(14.0))
        .py(px(12.0))
        .font_family(code_font.clone())
        .text_size(px(code_px))
        .line_height(relative(1.62));
    code_block.overflow.x = Some(Overflow::Scroll);

    let mut table = StyleRefinement::default()
        .rounded(px(10.0))
        .border_1()
        .border_color(pal.glass_border)
        .bg(pal.glass_panel_soft);
    table.overflow.x = Some(Overflow::Scroll);

    let table_head = StyleRefinement::default()
        .bg(pal.surface_subtle)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(pal.ink_primary);

    let table_cell = StyleRefinement::default()
        .px(px(11.0))
        .py(px(6.5))
        .text_size(px((base_px - 1.0).max(11.5)));

    let inline_code = HighlightStyle {
        color: Some(if pal.is_dark {
            rgba(0x93C5FDFF).into()
        } else {
            pal.accent
        }),
        background_color: Some(pal.accent_soft),
        ..Default::default()
    };

    let mut style = TextViewStyle::default()
        .paragraph_gap(rems(0.76))
        .heading_font_size(move |level, _base| {
            let mult = match level {
                1 => 1.42,
                2 => 1.24,
                3 => 1.12,
                4 => 1.04,
                _ => 1.0,
            };
            px((base_px * mult).round())
        })
        .code_block(code_block)
        .inline_code(inline_code)
        .table(table)
        .table_head(table_head)
        .table_cell(table_cell);

    style.heading_base_font_size = px(base_px);
    style.is_dark = pal.is_dark;
    style.highlight_theme = if pal.is_dark {
        HighlightTheme::default_dark()
    } else {
        HighlightTheme::default_light()
    };
    style
}

/// 构建具备顶级质感、全选复制、代码块一键复制与表格 TSV 一键复制的富文本 Markdown 视图
pub(crate) fn render_editorial_markdown(
    id: impl Into<ElementId>,
    raw_md: &str,
    is_streaming: bool,
    chat_px: f32,
    pal: InkPalette,
    code_font: SharedString,
    workspace_entity: Entity<AurryWorkspace>,
) -> impl IntoElement {
    let base_px = chat_px.clamp(12.0, 20.0);
    let md_clean = normalize_markdown_for_display(raw_md, is_streaming);
    let tv_style = build_editorial_markdown_style(base_px, pal, code_font.clone());

    let inline_code_ref = StyleRefinement::default()
        .font_family(code_font)
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(5.0))
        .bg(pal.accent_soft)
        .border_1()
        .border_color(pal.accent_border.opacity(0.45));

    let blockquote_ref = StyleRefinement::default()
        .pl(px(14.0))
        .pr(px(12.0))
        .py(px(8.0))
        .rounded_r(px(9.0))
        .bg(pal.glass_panel_soft)
        .border_l_3()
        .border_color(pal.pulse.opacity(0.68))
        .text_color(pal.ink_secondary);

    let list_ref = StyleRefinement::default().text_color(pal.accent);

    let ws_code = workspace_entity.clone();
    let ws_tbl = workspace_entity;

    div()
        .w_full()
        .text_size(px(base_px))
        .line_height(relative(1.74))
        .text_color(pal.ink_primary)
        .child(
            TextView::markdown(id, md_clean)
                .style(tv_style)
                .inline_code_style(inline_code_ref)
                .blockquote_style(blockquote_ref)
                .list_style(list_ref)
                .selectable(true)
                .stream_fade(false)
                .code_block_actions(move |block, _window, _cx| {
                    let lang_raw = block.lang().map(|s| s.to_string()).unwrap_or_default();
                    let lang_label = if lang_raw.trim().is_empty() {
                        "CODE".to_string()
                    } else {
                        lang_raw.trim().to_ascii_uppercase()
                    };
                    let is_sql = matches!(
                        lang_raw.trim().to_ascii_lowercase().as_str(),
                        "sql" | "duckdb" | "sqlite" | "postgresql" | "postgres"
                    );
                    let is_py = matches!(
                        lang_raw.trim().to_ascii_lowercase().as_str(),
                        "python" | "py" | "python3"
                    );
                    let code_for_copy = block.code().to_string();
                    let code_for_sql = code_for_copy.clone();
                    let code_for_py = code_for_copy.clone();
                    let ws_copy = ws_code.clone();
                    let ws_run = ws_code.clone();
                    let ws_run_py = ws_code.clone();

                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .px(px(6.5))
                                .py(px(1.5))
                                .rounded_full()
                                .bg(pal.glass_pill)
                                .border_1()
                                .border_color(pal.glass_border)
                                .font_family(mono_font_family())
                                .text_size(px(9.5))
                                .text_color(pal.ink_faint)
                                .child(lang_label),
                        )
                        .when(is_sql, |row| {
                            row.child(
                                div()
                                    .id("md-code-load-sql")
                                    .cursor_pointer()
                                    .px(px(7.5))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(3.5))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .on_click(move |_, win, cx| {
                                        let sql = code_for_sql.clone();
                                        ws_run.update(cx, |this, cx| {
                                            this.load_sql_into_editor_and_open(sql, win, cx);
                                        });
                                    })
                                    .child(vec_icon(IconName::Play, 9.5, pal.accent))
                                    .child("载入 SQL"),
                            )
                        })
                        .when(is_py, |row| {
                            row.child(
                                div()
                                    .id("md-code-load-py")
                                    .cursor_pointer()
                                    .px(px(7.5))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse.opacity(0.6))
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(3.5))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.pulse)
                                    .on_click(move |_, win, cx| {
                                        let py = code_for_py.clone();
                                        ws_run_py.update(cx, |this, cx| {
                                            this.load_python_into_editor_and_open(py, win, cx);
                                        });
                                    })
                                    .child(vec_icon(IconName::Play, 9.5, pal.pulse))
                                    .child("载入 Python"),
                            )
                        })
                        .child(
                            div()
                                .id("md-code-copy")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(pal.glass_pill)
                                .border_1()
                                .border_color(pal.glass_border)
                                .hover(|s| {
                                    s.border_color(pal.accent_border)
                                        .text_color(pal.ink_primary)
                                })
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(10.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_secondary)
                                .on_click(move |_, _win, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        code_for_copy.clone(),
                                    ));
                                    ws_copy.update(cx, |this, cx| {
                                        this.show_ephemeral_toast("已复制代码块", cx);
                                    });
                                })
                                .child(vec_icon(IconName::Copy, 10.0, pal.ink_muted))
                                .child("复制代码"),
                        )
                })
                .table_actions(move |tbl, _window, _cx| {
                    let tsv = format_table_tsv(&tbl.headers, &tbl.rows);
                    let ws_copy = ws_tbl.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .id("md-table-copy-tsv")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(pal.glass_pill)
                                .border_1()
                                .border_color(pal.glass_border)
                                .hover(|s| {
                                    s.border_color(pal.accent_border)
                                        .text_color(pal.ink_primary)
                                })
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(10.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_secondary)
                                .on_click(move |_, _win, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(tsv.clone()));
                                    ws_copy.update(cx, |this, cx| {
                                        this.show_ephemeral_toast("已复制表格 (可直接粘贴至 Excel)", cx);
                                    });
                                })
                                .child(vec_icon(IconName::Copy, 10.0, pal.ink_muted))
                                .child("复制表格"),
                        )
                }),
        )
}

pub(crate) fn format_table_tsv(headers: &[String], rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    if !headers.is_empty() {
        out.push_str(&headers.join("\t"));
        out.push('\n');
    }
    for row in rows {
        out.push_str(&row.join("\t"));
        out.push('\n');
    }
    out
}

/// 将某轮所有工具执行步骤拼接为完整可复刻脚本（按步骤编号有序输出 SQL / Python / 参数）
fn build_turn_repro_script(turn: &AgentTurnRecord) -> String {
    let mut out = format!("-- Aurry 星轨复刻脚本 · 对话 #{:02}\n-- 提问：{}\n\n", turn.id, turn.prompt.replace('\n', " "));
    if turn.execution_steps.is_empty() {
        if let Some(ref art) = turn.artifact {
            match art {
                AgentArtifact::SqlResult { sql, .. } => {
                    out.push_str("-- SQL 产物\n");
                    out.push_str(sql.trim());
                    out.push_str(";\n");
                }
                AgentArtifact::PythonCleanResult {
                    table_name, script, ..
                } => {
                    out.push_str(&format!("# Python 清洗脚本 -> {}\n", table_name));
                    out.push_str(script.trim());
                    out.push('\n');
                }
                AgentArtifact::PythonWorkbenchResult {
                    title,
                    script,
                    action_summaries,
                    ..
                } => {
                    out.push_str(&format!("# Python Workbench 剧本 · {}\n", title));
                    if !action_summaries.is_empty() {
                        out.push_str(&format!("# 执行动作：{}\n", action_summaries.join("；")));
                    }
                    out.push_str(script.trim());
                    out.push('\n');
                }
            }
        }
        return out;
    }

    for step in &turn.execution_steps {
        let elapsed_str = step
            .elapsed_ms
            .map(|ms| format!(" ({}ms)", ms))
            .unwrap_or_default();
        out.push_str(&format!(
            "-- ══════════════════════════════════════════════\n-- 步骤 {} · {} [{}]{}\n-- 说明：{}\n",
            step.step_no,
            step.label,
            step.tool_name,
            elapsed_str,
            step.detail.replace('\n', " ")
        ));
        if let Some(ref art) = step.artifact {
            match art {
                AgentArtifact::SqlResult { sql, .. } => {
                    out.push_str(sql.trim());
                    if !sql.trim().ends_with(';') {
                        out.push(';');
                    }
                    out.push_str("\n\n");
                }
                AgentArtifact::PythonCleanResult {
                    table_name, script, ..
                } => {
                    out.push_str(&format!("# 目标产物表：{}\n{}\n\n", table_name, script.trim()));
                }
                AgentArtifact::PythonWorkbenchResult {
                    title,
                    script,
                    action_summaries,
                    ..
                } => {
                    out.push_str(&format!("# Python 剧本：{}\n", title));
                    if !action_summaries.is_empty() {
                        out.push_str(&format!("# 桥接轨迹：{}\n", action_summaries.join("；")));
                    }
                    out.push_str(script.trim());
                    out.push_str("\n\n");
                }
            }
        } else if let Some(ref code) = step.input_code {
            out.push_str(code.trim());
            out.push_str("\n\n");
        } else {
            out.push('\n');
        }
    }
    out
}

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
        let ctx_tag = format_token_count_short(llm_cfg.effective_context_window());
        let model_badge = format!("{} · {} · {}", llm_cfg.active_display_name(), llm_cfg.model, ctx_tag);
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
                                Tooltip::new("快捷切换大模型引擎 / 探测模型清单").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.agent_model_menu_open = !this.agent_model_menu_open;
                                this.agent_session_menu_open = false;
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
                                        this.chat_font_slider.update(cx, |s, cx| s.set_value(next, win, cx));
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
                                        this.chat_font_slider.update(cx, |s, cx| s.set_value(next, win, cx));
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
            let show_bottom_pill = self.agent_scroll_show_bottom_pill;
            let is_streaming_now = self.agent_streaming_cancel.is_some();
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
            // 按需呼出的悬浮毛玻璃快捷切模型浮窗
            .when(self.agent_model_menu_open, |el| {
                el.child(self.render_agent_model_switcher_popover(pal, ts, cx))
            })
            .into_any_element()
    }

    /// 沉浸式对话顶栏「快捷切模型」悬浮毛玻璃浮窗（支持一键切换预设、自定义接口与探测出的可用模型）
    fn render_agent_model_switcher_popover(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cfg = self.snapshot.settings.llm_config.clone();
        let active_custom_id = cfg.active_custom_endpoint_id.clone();
        let cur_preset = cfg.provider;
        let cur_model = cfg.model.clone();
        let probed_models = self
            .llm_probe_report
            .as_ref()
            .map(|r| r.available_models.clone())
            .unwrap_or_default();
        let custom_eps = cfg.custom_endpoints.clone();
        let testing = self.llm_testing;

        div()
            .id("agent-model-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.agent_model_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("agent-model-popover")
                    .occlude()
                    .absolute()
                    .top(px(8.0))
                    .right(px(140.0))
                    .w(px(336.0))
                    .max_h(px(460.0))
                    .rounded(px(14.0))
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
                                    .gap(px(6.0))
                                    .child(vec_icon(IconName::Sparkles, 12.5, pal.pulse))
                                    .child(
                                        div()
                                            .text_size(ts.caption)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("切换推理模型"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("agent-quick-probe-btn")
                                    .cursor_pointer()
                                    .px(px(8.5))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(pal.pulse_soft)
                                    .hover(|s| s.opacity(0.85))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.pulse)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !this.llm_testing {
                                            this.run_llm_connectivity_test(win, cx);
                                        }
                                    }))
                                    .child(if testing { "探测中…" } else { "探测模型" }),
                            ),
                    )
                    .child(
                        div()
                            .id("agent-model-popover-scroll")
                            .flex_1()
                            .min_h_0()
                            .max_h(px(356.0))
                            .overflow_y_scrollbar()
                            .p(px(10.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .when(!probed_models.is_empty(), |col| {
                                col.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .px(px(4.0))
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .child(format!(
                                                    "当前接口探测模型 ({})",
                                                    probed_models.len()
                                                )),
                                        )
                                        .children(probed_models.into_iter().take(24).enumerate().map(
                                            |(mi, info)| {
                                                let active =
                                                    info.id.eq_ignore_ascii_case(&cur_model);
                                                let ctx_s = info.context_window.map(|c| {
                                                    format_token_count_short(c as usize)
                                                });
                                                let info_c = info.clone();
                                                div()
                                                    .id(("quick-probed-m", mi))
                                                    .cursor_pointer()
                                                    .px(px(9.0))
                                                    .py(px(6.0))
                                                    .rounded(px(8.0))
                                                    .bg(if active {
                                                        pal.pulse_soft
                                                    } else {
                                                        Hsla::transparent_black()
                                                    })
                                                    .hover(|s| s.bg(pal.surface_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(8.0))
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.select_probed_llm_model(
                                                                info_c.clone(),
                                                                win,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .font_family(mono_font_family())
                                                            .text_size(px(11.0))
                                                            .font_weight(if active {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(if active {
                                                                pal.pulse
                                                            } else {
                                                                pal.ink_primary
                                                            })
                                                            .child(info.id),
                                                    )
                                                    .when_some(ctx_s, |d, cs| {
                                                        d.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .font_family(mono_font_family())
                                                                .text_size(px(9.5))
                                                                .text_color(pal.ink_faint)
                                                                .child(cs),
                                                        )
                                                    })
                                            },
                                        )),
                                )
                            })
                            .when(!custom_eps.is_empty(), |col| {
                                col.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .px(px(4.0))
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .child("自定义接口"),
                                        )
                                        .children(custom_eps.into_iter().enumerate().map(|(ci, ep)| {
                                            let is_on = active_custom_id.as_deref() == Some(&ep.id);
                                            let ep_id = ep.id.clone();
                                            div()
                                                .id(("quick-custom-ep", ci))
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(if is_on {
                                                    pal.accent_soft
                                                } else {
                                                    Hsla::transparent_black()
                                                })
                                                .hover(|s| s.bg(pal.surface_hover))
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.agent_model_menu_open = false;
                                                    this.select_custom_llm_endpoint(
                                                        ep_id.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(
                                                    div()
                                                        .text_size(ts.caption)
                                                        .font_weight(if is_on {
                                                            FontWeight::SEMIBOLD
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(if is_on {
                                                            pal.accent
                                                        } else {
                                                            pal.ink_primary
                                                        })
                                                        .child(ep.name),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(mono_font_family())
                                                        .text_size(px(9.5))
                                                        .text_color(pal.ink_faint)
                                                        .child(ep.model),
                                                )
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .px(px(4.0))
                                            .text_size(px(10.0))
                                            .text_color(pal.ink_faint)
                                            .child("内置引擎预设"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(5.0))
                                            .children(LlmProviderPreset::ALL.into_iter().enumerate().map(
                                                |(pi, p)| {
                                                    let is_on = active_custom_id.is_none()
                                                        && cur_preset == p;
                                                    div()
                                                        .id(("quick-preset-m", pi))
                                                        .cursor_pointer()
                                                        .px(px(9.0))
                                                        .py(px(4.5))
                                                        .rounded_full()
                                                        .border_1()
                                                        .border_color(if is_on {
                                                            pal.pulse
                                                        } else {
                                                            pal.border
                                                        })
                                                        .bg(if is_on {
                                                            pal.pulse_soft
                                                        } else {
                                                            pal.surface_subtle
                                                        })
                                                        .hover(|s| s.border_color(pal.accent_border))
                                                        .text_size(px(10.5))
                                                        .text_color(if is_on {
                                                            pal.pulse
                                                        } else {
                                                            pal.ink_secondary
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, win, cx| {
                                                                this.agent_model_menu_open = false;
                                                                this.select_llm_preset(p, win, cx);
                                                            },
                                                        ))
                                                        .child(p.label_cn())
                                                },
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("agent-open-full-llm-prefs")
                            .cursor_pointer()
                            .h(px(34.0))
                            .px(px(14.0))
                            .bg(pal.surface_subtle)
                            .border_t_1()
                            .border_color(pal.hairline)
                            .hover(|s| s.bg(pal.surface_hover))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.0))
                            .text_color(pal.accent)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.agent_model_menu_open = false;
                                this.open_preferences_section(ControlSection::Assistant, win, cx);
                            }))
                            .child("完整接口、密钥与上下文设置")
                            .child(vec_icon(IconName::ArrowRight, 11.5, pal.accent)),
                    ),
            )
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
                                                            "{}{} 轮{}{}",
                                                            if sess.workspace_label.is_empty() {
                                                                String::new()
                                                            } else {
                                                                format!("{} · ", sess.workspace_label)
                                                            },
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
                                                    this.delete_archived_agent_session(del_id, cx);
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

    /// DeepSeek 风格无框浮游微刻导航点（点击精准直达任意对话章节，上下微键快速切换）
    fn render_deepseek_floating_scrubber(
        &self,
        turns: &[AgentTurnRecord],
        active_idx: usize,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dim_tick: Hsla = if pal.is_dark {
            rgba(0xFFFFFF36).into()
        } else {
            rgba(0x0F172A2B).into()
        };
        let hover_tick: Hsla = if pal.is_dark {
            rgba(0xFFFFFF94).into()
        } else {
            rgba(0x0F172A78).into()
        };
        let total = turns.len();

        div()
            .absolute()
            .left(px(14.0))
            .top(px(56.0))
            .bottom(px(132.0))
            .w(px(26.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(total > 1, |col| {
                let can_prev = active_idx > 0;
                col.child(
                    div()
                        .id("ds-tick-prev")
                        .cursor(if can_prev {
                            CursorStyle::PointingHand
                        } else {
                            CursorStyle::Arrow
                        })
                        .size(px(20.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_prev, |d| {
                            d.hover(|s| s.bg(pal.glass_pill))
                                .tooltip(|window, cx| Tooltip::new("跳至上一轮对话").build(window, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.jump_agent_to_turn(active_idx.saturating_sub(1), cx);
                                }))
                        })
                        .child(vec_icon(
                            IconName::ChevronUp,
                            11.5,
                            if can_prev { pal.ink_muted } else { dim_tick },
                        )),
                )
            })
            .children(turns.iter().enumerate().map(|(i, t)| {
                let is_active = i == active_idx;
                let step_n = t.execution_steps.len();
                let is_rich = step_n > 0
                    || t.artifact.is_some()
                    || t.chart.is_some()
                    || t.response.chars().count() >= 180;
                let preview: String = t.prompt.chars().take(34).collect();
                let ellipsis = if t.prompt.chars().count() > 34 {
                    "…"
                } else {
                    ""
                };
                let tip_text = if step_n > 0 {
                    format!("#{:02}  {}{}  ({} 步执行)", t.id, preview, ellipsis, step_n)
                } else {
                    format!("#{:02}  {}{}", t.id, preview, ellipsis)
                };
                let fill_col = if t.is_streaming {
                    pal.pulse
                } else if is_active {
                    pal.accent
                } else {
                    dim_tick
                };

                div()
                    .id(("ds-tick", i))
                    .cursor_pointer()
                    .w(px(22.0))
                    .py(px(2.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.jump_agent_to_turn(i, cx);
                    }))
                    .child(
                        div()
                            .w(if is_active {
                                px(5.0)
                            } else if is_rich {
                                px(3.5)
                            } else {
                                px(6.5)
                            })
                            .h(if is_active {
                                px(20.0)
                            } else if is_rich {
                                px(14.0)
                            } else {
                                px(6.5)
                            })
                            .rounded_full()
                            .bg(fill_col)
                            .when(is_active || t.is_streaming, |d| {
                                d.shadow(vec![BoxShadow {
                                    color: if t.is_streaming {
                                        pal.pulse.opacity(0.68)
                                    } else {
                                        pal.accent.opacity(0.55)
                                    },
                                    offset: point(px(0.0), px(0.0)),
                                    blur_radius: px(9.0),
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
            .when(total > 1, |col| {
                let can_next = active_idx + 1 < total;
                col.child(
                    div()
                        .id("ds-tick-next")
                        .cursor(if can_next {
                            CursorStyle::PointingHand
                        } else {
                            CursorStyle::Arrow
                        })
                        .size(px(20.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_next, |d| {
                            d.hover(|s| s.bg(pal.glass_pill))
                                .tooltip(|window, cx| Tooltip::new("跳至下一轮对话").build(window, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.jump_agent_to_turn((active_idx + 1).min(total - 1), cx);
                                }))
                        })
                        .child(vec_icon(
                            IconName::ChevronDown,
                            11.5,
                            if can_next { pal.ink_muted } else { dim_tick },
                        )),
                )
            })
    }

    /// 中央「无框编辑流」：
    /// - 直接绑定持久化 `self.agent_scroll_handle`，切屏永不回顶，支持流式智能跟随与滚轮接管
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
                    .track_scroll(&self.agent_scroll_handle)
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
                        let think_open = self.agent_thinking_expanded.contains(&turn_id)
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
                                if this.selected_agent_turn != Some(i) {
                                    this.selected_agent_turn = Some(i);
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
                                let elapsed_suffix = if turn.is_streaming
                                    && let Some(started) = self.agent_turn_started_at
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
                                        format!("正在等待模型响应…{}", elapsed_suffix)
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
                                                                                            this.selected_agent_turn = Some(i);
                                                                                            this.agent_right_pane_open = true;
                                                                                            this.agent_right_tab = AgentRightTab::Artifacts;
                                                                                            if ti < step_count {
                                                                                                this.selected_artifact_step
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
            .child(Scrollbar::vertical(&self.agent_scroll_handle))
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
        let has_artifact = selected_turn.as_ref().is_some_and(|t| {
            !t.execution_steps.is_empty() || t.artifact.is_some() || t.chart.is_some()
        });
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
                "过程与产物",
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
                                                "{} / {} ({}%)",
                                                format_token_count_short(
                                                    live_lens.estimated_prompt_tokens
                                                ),
                                                format_token_count_short(token_budget),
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
                                "{} · {} · {}",
                                llm_cfg.tool_approval_mode.label_cn(),
                                llm_cfg.assistant_style.label_cn(),
                                if llm_cfg.max_steps == 0 {
                                    "不限步数".to_string()
                                } else {
                                    format!("上限 {} 步", llm_cfg.max_steps)
                                }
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
                                                    .child(format_cn_table_rows(
                                                        card.row_count,
                                                        card.table_ref.is_view,
                                                    )),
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

    /// 视界舱 Tab 2：「过程与产物」— 完整可复刻执行轨迹（全部中间步骤 + 单步精看）+ 原生 GPU 图表 + 高亮可复制代码与数据网格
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
        if turn.execution_steps.is_empty() && turn.artifact.is_none() && turn.chart.is_none() {
            return self.render_artifact_standby_card(pal, ts).into_any_element();
        }

        let code_font = resolve_editor_font_family(&self.snapshot.settings.editor_font_family);
        let chart_mode = self.agent_chart_mode;
        let turn_id = turn.id;
        let steps = &turn.execution_steps;
        let selected_step_opt = self
            .selected_artifact_step
            .get(&turn_id)
            .copied()
            .flatten()
            .filter(|&idx| idx < steps.len());

        let artifact_n = steps.iter().filter(|s| s.artifact.is_some()).count();
        let chart_n: usize = steps.iter().map(|s| s.charts.len()).sum();
        let full_repro_script = build_turn_repro_script(turn);

        // 若无 execution_steps（兼容极简旧记录），直接回退渲染最新产物与图表
        if steps.is_empty() {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(18.0))
                .when_some(turn.chart.clone(), |el, spec| {
                    el.child(self.render_native_gpu_chart_card(
                        turn_id * 100,
                        spec,
                        chart_mode,
                        pal,
                        ts,
                        cx,
                    ))
                })
                .when_some(turn.artifact.clone(), |el, artifact| {
                    el.child(self.render_single_artifact_block(
                        turn_id * 100,
                        artifact,
                        code_font.clone(),
                        pal,
                        ts,
                        cx,
                    ))
                })
                .into_any_element();
        }

        let mut root = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .when_some(self.render_shadow_stage_review_bar("agent", pal, ts, cx), |el, bar| {
                el.child(bar)
            })
            // 1. 顶部可复刻过程总览条 + 一键复制完整复刻脚本
            .child(
                div()
                    .p(px(13.0))
                    .rounded(px(13.0))
                    .bg(pal.glass_panel_soft)
                    .border_1()
                    .border_color(pal.glass_border)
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
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
                                    .child(vec_icon(IconName::GitCommitHorizontal, 13.0, pal.pulse))
                                    .child(
                                        div()
                                            .font_features(tabular_nums())
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(format!(
                                                "共 {} 步执行 · {} 份产物 · {} 张图表",
                                                steps.len(),
                                                artifact_n,
                                                chart_n
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("copy-full-repro", turn_id))
                                    .cursor_pointer()
                                    .px(px(9.5))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            full_repro_script.clone(),
                                        ));
                                        this.show_ephemeral_toast(
                                            "已复制本轮完整可复刻脚本（含全部步骤）",
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(IconName::Copy, 10.0, pal.accent))
                                    .child("复制全流程脚本"),
                            ),
                    )
                    // 步骤切换胶囊轨（全部过程 | #1 ... | #2 ...）
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(5.5))
                            .child({
                                let all_on = selected_step_opt.is_none();
                                div()
                                    .id(("step-tab-all", turn_id))
                                    .cursor_pointer()
                                    .px(px(9.5))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .border_1()
                                    .when(all_on, |d| {
                                        d.bg(pal.pulse_soft)
                                            .border_color(pal.pulse)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.pulse)
                                    })
                                    .when(!all_on, |d| {
                                        d.bg(pal.glass_pill)
                                            .border_color(pal.glass_border)
                                            .text_color(pal.ink_muted)
                                            .hover(|s| s.text_color(pal.ink_primary))
                                    })
                                    .text_size(px(10.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.selected_artifact_step.insert(turn_id, None);
                                        cx.notify();
                                    }))
                                    .child(format!("全部过程 ({})", steps.len()))
                            })
                            .children(steps.iter().enumerate().map(|(si, st)| {
                                let is_on = selected_step_opt == Some(si);
                                let dot_col = if st.is_running {
                                    pal.accent
                                } else if !st.ok {
                                    pal.cinnabar_danger
                                } else if !st.charts.is_empty() {
                                    pal.pulse
                                } else {
                                    pal.jade_ok
                                };
                                div()
                                    .id((
                                        SharedString::from(format!("step-pill-{}", turn_id)),
                                        si,
                                    ))
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.5))
                                    .rounded_full()
                                    .border_1()
                                    .when(is_on, |d| {
                                        d.bg(pal.accent_soft)
                                            .border_color(pal.accent)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent)
                                    })
                                    .when(!is_on, |d| {
                                        d.bg(pal.glass_pill)
                                            .border_color(pal.glass_border)
                                            .text_color(pal.ink_secondary)
                                            .hover(|s| {
                                                s.border_color(pal.accent_border)
                                                    .text_color(pal.ink_primary)
                                            })
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(px(10.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.selected_artifact_step.insert(turn_id, Some(si));
                                        cx.notify();
                                    }))
                                    .child(div().size(px(5.0)).rounded_full().bg(dot_col))
                                    .child(format!("#{} {}", st.step_no, st.label))
                            })),
                    ),
            );

        if let Some(si) = selected_step_opt {
            if let Some(step) = steps.get(si) {
                root = root.child(self.render_execution_step_detail(
                    turn_id,
                    si,
                    step,
                    chart_mode,
                    code_font,
                    pal,
                    ts,
                    cx,
                ));
            }
        } else {
            // 「全部过程」完整时间线模式：按执行顺序完整展示每一步的输入脚本、中间图表与结果产物，完全可复刻
            for (si, step) in steps.iter().enumerate() {
                root = root.child(self.render_execution_step_card(
                    turn_id,
                    si,
                    step,
                    chart_mode,
                    code_font.clone(),
                    pal,
                    ts,
                    cx,
                ));
            }
        }

        root.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_execution_step_card(
        &self,
        turn_id: usize,
        step_idx: usize,
        step: &AgentExecutionStep,
        chart_mode: ArtifactChartMode,
        code_font: SharedString,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let uid = turn_id * 1000 + step_idx + 1;
        let status_col = if step.is_running {
            pal.accent
        } else if step.ok {
            pal.jade_ok
        } else {
            pal.cinnabar_danger
        };
        let is_sql = step.tool_name == "execute_sql"
            || matches!(step.artifact, Some(AgentArtifact::SqlResult { .. }));
        let is_py = matches!(
            step.tool_name.as_str(),
            "run_python_cleaning" | "run_python_workbench"
        ) || matches!(
            step.artifact,
            Some(
                AgentArtifact::PythonCleanResult { .. }
                    | AgentArtifact::PythonWorkbenchResult { .. }
            )
        );

        let step_code: Option<String> = match &step.artifact {
            Some(AgentArtifact::SqlResult { sql, .. }) => Some(sql.clone()),
            Some(AgentArtifact::PythonCleanResult { script, .. }) => Some(script.clone()),
            Some(AgentArtifact::PythonWorkbenchResult { script, .. }) => Some(script.clone()),
            None => step.input_code.clone(),
        };
        let code_lang = if is_sql {
            "sql"
        } else if is_py {
            "python"
        } else {
            "json"
        };

        let step_chart_els: Vec<AnyElement> = step
            .charts
            .iter()
            .enumerate()
            .map(|(ci, spec)| {
                self.render_native_gpu_chart_card(
                    uid * 100 + ci + 1,
                    spec.clone(),
                    chart_mode,
                    pal,
                    ts,
                    cx,
                )
                .into_any_element()
            })
            .collect();

        div()
            .w_full()
            .rounded(px(14.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .overflow_hidden()
            .flex()
            .flex_col()
            // 步骤头部：编号 + 工具名 + 风险徽章 + 耗时 + 「精看此步」
            .child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(pal.hairline)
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
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(6.5))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(status_col.opacity(0.16))
                                    .font_family(mono_font_family())
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(status_col)
                                    .child(format!("#{:02}", step.step_no)),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(step.label.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(pal.glass_pill)
                                    .text_size(px(9.0))
                                    .text_color(pal.ink_faint)
                                    .child(step.risk.tag_cn()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when_some(step.elapsed_ms, |d, ms| {
                                d.child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child(format!("{}ms", ms)),
                                )
                            })
                            .child(
                                div()
                                    .id(("step-focus-btn", uid))
                                    .cursor_pointer()
                                    .px(px(7.5))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(pal.glass_pill)
                                    .border_1()
                                    .border_color(pal.glass_border)
                                    .hover(|s| s.border_color(pal.accent_border))
                                    .text_size(px(10.0))
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.selected_artifact_step
                                            .insert(turn_id, Some(step_idx));
                                        cx.notify();
                                    }))
                                    .child("精看此步"),
                            ),
                    ),
            )
            // 步骤说明与可复刻输入脚本
            .child(
                div()
                    .p(px(13.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(ts.micro)
                            .line_height(relative(1.55))
                            .text_color(pal.ink_secondary)
                            .child(step.detail.clone()),
                    )
                    .when_some(step_code, |el, code_str| {
                        let code_cp = code_str.clone();
                        let sql_load = code_str.clone();
                        let md_fenced = format!("```{}\n{}\n```", code_lang, code_str);
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_family(mono_font_family())
                                                .text_size(px(10.0))
                                                .text_color(pal.ink_faint)
                                                .child(format!("执行载荷 · {}", step.tool_name)),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .when(is_sql, |r| {
                                                    r.child(
                                                        div()
                                                            .id(("step-load-sql", uid))
                                                            .cursor_pointer()
                                                            .px(px(8.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .bg(pal.accent_soft)
                                                            .border_1()
                                                            .border_color(pal.accent_border)
                                                            .hover(|s| s.opacity(0.88))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(3.5))
                                                            .text_size(px(10.0))
                                                            .text_color(pal.accent)
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    this.load_sql_into_editor_and_open(
                                                                        sql_load.clone(),
                                                                        win,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(vec_icon(
                                                                IconName::Play,
                                                                9.5,
                                                                pal.accent,
                                                            ))
                                                            .child("载入复现"),
                                                    )
                                                })
                                                .when(is_py, |r| {
                                                    let py_load = code_cp.clone();
                                                    let py_save = code_cp.clone();
                                                    let py_title = step.label.clone();
                                                    r.child(
                                                        div()
                                                            .id(("step-load-py", uid))
                                                            .cursor_pointer()
                                                            .px(px(8.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .bg(pal.pulse_soft)
                                                            .border_1()
                                                            .border_color(pal.pulse.opacity(0.6))
                                                            .hover(|s| s.opacity(0.88))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(3.5))
                                                            .text_size(px(10.0))
                                                            .text_color(pal.pulse)
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    this.load_python_into_editor_and_open(
                                                                        py_load.clone(),
                                                                        win,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(vec_icon(
                                                                IconName::Play,
                                                                9.5,
                                                                pal.pulse,
                                                            ))
                                                            .child("载入 Python"),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("step-save-recipe", uid))
                                                            .cursor_pointer()
                                                            .px(px(8.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .bg(pal.jade_soft)
                                                            .border_1()
                                                            .border_color(pal.jade_ok.opacity(0.55))
                                                            .hover(|s| s.opacity(0.88))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(3.5))
                                                            .text_size(px(10.0))
                                                            .text_color(pal.jade_ok)
                                                            .on_click(cx.listener(
                                                                move |this, _, win, cx| {
                                                                    this.save_python_script_as_recipe(
                                                                        &py_title,
                                                                        py_save.clone(),
                                                                        win,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child("存为配方"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .id(("step-copy-code", uid))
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
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.write_to_clipboard(
                                                                    ClipboardItem::new_string(
                                                                        code_cp.clone(),
                                                                    ),
                                                                );
                                                                this.show_ephemeral_toast(
                                                                    "已复制该步执行代码",
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("复制"),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .child(render_editorial_markdown(
                                            ("step-code-md", uid),
                                            &md_fenced,
                                            false,
                                            13.0,
                                            pal,
                                            code_font.clone(),
                                            cx.entity(),
                                        )),
                                ),
                        )
                    })
                    .children(step_chart_els)
                    .when_some(step.artifact.clone(), |el, art| {
                        let extra_meta: Option<(Vec<String>, Vec<(String, u64)>, Vec<String>, Vec<String>)> =
                            match &art {
                                AgentArtifact::PythonWorkbenchResult {
                                    action_summaries,
                                    created_tables,
                                    exported_files,
                                    tainted_secret_columns,
                                    ..
                                } => Some((
                                    action_summaries.clone(),
                                    created_tables.clone(),
                                    exported_files.clone(),
                                    tainted_secret_columns.clone(),
                                )),
                                _ => None,
                            };
                        let (headers, rows, total_rows) = match art {
                            AgentArtifact::SqlResult {
                                headers,
                                sample_rows,
                                total_rows,
                                ..
                            }
                            | AgentArtifact::PythonCleanResult {
                                headers,
                                sample_rows,
                                total_rows,
                                ..
                            }
                            | AgentArtifact::PythonWorkbenchResult {
                                headers,
                                sample_rows,
                                total_rows,
                                ..
                            } => (headers, sample_rows, total_rows),
                        };
                        let el = el.when_some(extra_meta, |d, (acts, tbls, exps, taints)| {
                            if acts.is_empty() && tbls.is_empty() && exps.is_empty() && taints.is_empty() {
                                return d;
                            }
                            d.child(
                                div()
                                    .w_full()
                                    .p(px(10.0))
                                    .rounded(px(10.0))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .when(!acts.is_empty(), |box_el| {
                                        box_el.child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap(px(4.5))
                                                .children(acts.into_iter().take(8).map(|a| {
                                                    div()
                                                        .px(px(7.0))
                                                        .py(px(2.0))
                                                        .rounded(px(6.0))
                                                        .bg(pal.glass_pill)
                                                        .border_1()
                                                        .border_color(pal.glass_border)
                                                        .text_size(px(9.5))
                                                        .text_color(pal.ink_secondary)
                                                        .child(a)
                                                })),
                                        )
                                    })
                                    .when(!tbls.is_empty(), |box_el| {
                                        let txt = tbls
                                            .iter()
                                            .map(|(n, r)| format!("{} ({})", n, format_cn_rows(*r)))
                                            .collect::<Vec<_>>()
                                            .join(" · ");
                                        box_el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.jade_ok)
                                                .child(format!("物化新表：{}", txt)),
                                        )
                                    })
                                    .when(!exps.is_empty(), |box_el| {
                                        box_el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.accent)
                                                .child(format!("导出交付：{}", exps.join(" · "))),
                                        )
                                    })
                                    .when(!taints.is_empty(), |box_el| {
                                        box_el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(pal.amber_warn)
                                                .child(format!(
                                                    "涉密污点护栏已护航：[{}]",
                                                    taints.join(", ")
                                                )),
                                        )
                                    }),
                            )
                        });
                        if rows.is_empty() {
                            el
                        } else {
                            let preview_rows: Vec<Vec<String>> = rows.iter().take(6).cloned().collect();
                            el.child(self.render_artifact_grid_box(
                                uid,
                                headers,
                                preview_rows,
                                total_rows,
                                pal,
                                ts,
                                cx,
                            ))
                        }
                    }),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_execution_step_detail(
        &self,
        turn_id: usize,
        step_idx: usize,
        step: &AgentExecutionStep,
        chart_mode: ArtifactChartMode,
        code_font: SharedString,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let uid = turn_id * 1000 + step_idx + 500;
        let detail_charts: Vec<AnyElement> = step
            .charts
            .iter()
            .enumerate()
            .map(|(ci, spec)| {
                self.render_native_gpu_chart_card(
                    uid * 100 + ci + 1,
                    spec.clone(),
                    chart_mode,
                    pal,
                    ts,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .children(detail_charts)
            .child(if let Some(ref art) = step.artifact {
                self.render_single_artifact_block(uid, art.clone(), code_font, pal, ts, cx)
                    .into_any_element()
            } else {
                self.render_execution_step_card(
                    turn_id, step_idx, step, chart_mode, code_font, pal, ts, cx,
                )
                .into_any_element()
            })
    }

    fn render_single_artifact_block(
        &self,
        uid: usize,
        artifact: AgentArtifact,
        code_font: SharedString,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        match artifact {
            AgentArtifact::SqlResult {
                sql,
                headers,
                sample_rows,
                total_rows,
                elapsed_ms,
            } => self.render_code_and_grid_artifact(
                uid,
                "DuckDB SQL 产物".to_string(),
                "sql",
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
            ),
            AgentArtifact::PythonCleanResult {
                table_name,
                script,
                headers,
                sample_rows,
                total_rows,
                stdout_log,
                elapsed_ms,
            } => self.render_code_and_grid_artifact(
                uid,
                format!("RustPython 离线清洗 → {}", table_name),
                "python",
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
            ),
            AgentArtifact::PythonWorkbenchResult {
                title,
                script,
                action_summaries,
                created_tables,
                exported_files,
                headers,
                sample_rows,
                total_rows,
                stdout_log,
                tainted_secret_columns,
                elapsed_ms,
            } => {
                let mut log_sections = Vec::new();
                if !action_summaries.is_empty() {
                    log_sections.push(format!("桥接动作：{}", action_summaries.join("；")));
                }
                if !created_tables.is_empty() {
                    let tbl_str = created_tables
                        .iter()
                        .map(|(n, r)| format!("{}({})", n, format_cn_rows(*r)))
                        .collect::<Vec<_>>()
                        .join("、");
                    log_sections.push(format!("产出新表：{}", tbl_str));
                }
                if !exported_files.is_empty() {
                    log_sections.push(format!("导出交付：{}", exported_files.join("、")));
                }
                if !tainted_secret_columns.is_empty() {
                    log_sections.push(format!(
                        "涉密护栏列：[{}]",
                        tainted_secret_columns.join(", ")
                    ));
                }
                if !stdout_log.trim().is_empty() {
                    log_sections.push(stdout_log);
                }
                let combined_log = if log_sections.is_empty() {
                    None
                } else {
                    Some(log_sections.join("\n"))
                };
                self.render_code_and_grid_artifact(
                    uid,
                    format!("Python Workbench · {}", title),
                    "python",
                    script,
                    headers,
                    sample_rows,
                    total_rows,
                    elapsed_ms,
                    combined_log,
                    code_font,
                    pal,
                    ts,
                    cx,
                )
            }
        }
    }

    fn fmt_chart_metric(v: f64) -> String {
        if !v.is_finite() {
            return "—".to_string();
        }
        let abs = v.abs();
        if abs >= 1e8 {
            format!("{:.2}亿", v / 1e8)
        } else if abs >= 1e4 {
            format!("{:.2}万", v / 1e4)
        } else if (v - v.round()).abs() < 1e-6 && abs < 1e9 {
            format!("{}", v.round() as i64)
        } else if abs >= 100.0 {
            format!("{:.1}", v)
        } else {
            format!("{:.2}", v)
        }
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
        let resolved_mode = match mode {
            ArtifactChartMode::Auto => match spec.kind {
                AgentChartKind::Line => ArtifactChartMode::Line,
                AgentChartKind::Bar => ArtifactChartMode::Bar,
            },
            other => other,
        };
        let mode_items = [
            (ArtifactChartMode::Auto, "智能"),
            (ArtifactChartMode::Bar, "柱状"),
            (ArtifactChartMode::Line, "趋势"),
            (ArtifactChartMode::TableOnly, "收起"),
        ];

        // 计算三联 KPI 摘要指标（峰值 / 均值 / 合计），供图表顶部一瞥洞察
        let count_f = points.len().max(1) as f64;
        let sum_val: f64 = points
            .iter()
            .map(|p| if p.value.is_finite() { p.value } else { 0.0 })
            .sum();
        let avg_val = sum_val / count_f;
        let peak_pt = points
            .iter()
            .filter(|p| p.value.is_finite())
            .max_by(|a, b| a.value.partial_cmp(&b.value).unwrap_or(std::cmp::Ordering::Equal))
            .cloned();
        let positive_sum: f64 = points
            .iter()
            .filter(|p| p.value.is_finite() && p.value > 0.0)
            .map(|p| p.value)
            .sum();

        div()
            .w_full()
            .rounded(px(16.0))
            .bg(pal.glass_panel_soft)
            .border_1()
            .border_color(pal.glass_border)
            .shadow(pal.glass_panel_shadow(None))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(16.0))
                    .py(px(12.0))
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
                            .gap(px(2.5))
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
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(match &spec.subtitle {
                                        Some(sub) => format!(
                                            "{} · {} × {} · {} 组",
                                            sub,
                                            spec.x_label,
                                            spec.y_label,
                                            points.len()
                                        ),
                                        None => format!(
                                            "{} × {} · {} 组",
                                            spec.x_label,
                                            spec.y_label,
                                            points.len()
                                        ),
                                    }),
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
                                    .id(("chart-mode-btn", turn_id * 10 + m as usize))
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(if on {
                                        pal.accent
                                    } else {
                                        rgba(0x00000000).into()
                                    })
                                    .hover(|s| {
                                        if on {
                                            s
                                        } else {
                                            s.bg(pal.surface_hover)
                                        }
                                    })
                                    .text_size(px(10.5))
                                    .font_weight(if on {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if on {
                                        pal.accent_fg
                                    } else {
                                        pal.ink_muted
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.agent_chart_mode = m;
                                        cx.notify();
                                    }))
                                    .child(lbl)
                            })),
                    ),
            )
            // 三联 KPI 摘要条（峰值 / 均值 / 合计）
            .when(resolved_mode != ArtifactChartMode::TableOnly && !points.is_empty(), |el| {
                let peak_val_text = peak_pt
                    .as_ref()
                    .map(|p| Self::fmt_chart_metric(p.value))
                    .unwrap_or_else(|| "—".to_string());
                let peak_label_short: Option<String> = peak_pt.as_ref().map(|p| {
                    let s: String = p.label.chars().take(10).collect();
                    if p.label.chars().count() > 10 {
                        format!("{}…", s)
                    } else {
                        s
                    }
                });
                el.child(
                    div()
                        .px(px(16.0))
                        .py(px(9.0))
                        .bg(pal.surface_subtle)
                        .border_b_1()
                        .border_color(pal.hairline)
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child("峰值")
                                        .when_some(peak_label_short, |d, lbl| {
                                            d.child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_color(pal.ink_muted)
                                                    .child(format!("· {}", lbl)),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent)
                                        .child(peak_val_text),
                                ),
                        )
                        .child(div().w(px(1.0)).h(px(24.0)).bg(pal.hairline))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child("均值"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(Self::fmt_chart_metric(avg_val)),
                                ),
                        )
                        .child(div().w(px(1.0)).h(px(24.0)).bg(pal.hairline))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(pal.ink_faint)
                                        .child("合计"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .font_features(tabular_nums())
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(Self::fmt_chart_metric(sum_val)),
                                ),
                        ),
                )
            })
            .when(resolved_mode != ArtifactChartMode::TableOnly && !points.is_empty(), |el| {
                let y_name = spec.y_label.clone();
                let chart_body: AnyElement = match resolved_mode {
                    ArtifactChartMode::Auto | ArtifactChartMode::Bar => BarChart::new(points)
                        .id(("agent-gpu-bar", turn_id))
                        .name(y_name)
                        .band(|d: &ChartDataPoint| d.label.clone())
                        .value(|d: &ChartDataPoint| d.value)
                        .value_axis(true)
                        .value_tick_count(4)
                        .value_tick_format(Self::fmt_chart_metric)
                        .band_tick_count(6)
                        .grid(true)
                        .grid_dashed(true)
                        .corner_radii(Corners {
                            top_left: px(6.0),
                            top_right: px(6.0),
                            bottom_left: px(0.0),
                            bottom_right: px(0.0),
                        })
                        .fill_gradient(move |_, _, _| {
                            [
                                linear_color_stop(accent.opacity(0.24), 0.0),
                                linear_color_stop(accent, 1.0),
                            ]
                        })
                        .tooltip_title(|d: &ChartDataPoint| SharedString::from(d.label.clone()))
                        .tooltip_value(move |_, v| {
                            if positive_sum > 0.0 && v >= 0.0 {
                                SharedString::from(format!(
                                    "{}（占比 {:.1}%）",
                                    Self::fmt_chart_metric(v),
                                    (v / positive_sum) * 100.0
                                ))
                            } else {
                                SharedString::from(Self::fmt_chart_metric(v))
                            }
                        })
                        .into_any_element(),
                    ArtifactChartMode::Line => AreaChart::new(points)
                        .id(("agent-gpu-area", turn_id))
                        .x(|d: &ChartDataPoint| d.label.clone())
                        .y(|d: &ChartDataPoint| d.value)
                        .natural()
                        .stroke(pulse)
                        .fill(linear_gradient(
                            180.0,
                            linear_color_stop(pulse.opacity(0.32), 0.0),
                            linear_color_stop(pulse.opacity(0.02), 1.0),
                        ))
                        .name(y_name)
                        .y_axis(true)
                        .y_tick_count(4)
                        .y_tick_format(Self::fmt_chart_metric)
                        .grid(true)
                        .grid_dashed(true)
                        .tooltip_title(|d: &ChartDataPoint| SharedString::from(d.label.clone()))
                        .tooltip_value(move |_, _, v| {
                            if positive_sum > 0.0 && v >= 0.0 {
                                SharedString::from(format!(
                                    "{}（占比 {:.1}%）",
                                    Self::fmt_chart_metric(v),
                                    (v / positive_sum) * 100.0
                                ))
                            } else {
                                SharedString::from(Self::fmt_chart_metric(v))
                            }
                        })
                        .into_any_element(),
                    ArtifactChartMode::TableOnly => div().into_any_element(),
                };
                el.child(
                    div()
                        .w_full()
                        .h(px(248.0))
                        .px(px(18.0))
                        .py(px(16.0))
                        .child(chart_body),
                )
            })
    }

    /// 影子草稿分区 (`__aurry_stage`) 一键转正 / 清空审核条（无影子表时返回 None，零像素占空）
    pub(crate) fn render_shadow_stage_review_bar(
        &self,
        scope_tag: &'static str,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shadow_cards: Vec<aurry_proto::FolioTableCard> = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| c.table_ref.schema == "__aurry_stage")
            .cloned()
            .collect();
        if shadow_cards.is_empty() {
            return None;
        }
        let count = shadow_cards.len();
        Some(
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(pal.amber_soft)
                .border_1()
                .border_color(pal.amber_warn.opacity(0.45))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.5))
                                .child(vec_icon(IconName::Shield, 13.0, pal.amber_warn))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(format!(
                                            "影子草稿区待审核（{} 张表 · 原正式区未受影响）",
                                            count
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .id(("discard-shadow-all", scope_tag.len()))
                                .cursor_pointer()
                                .px(px(9.0))
                                .py(px(2.5))
                                .rounded_full()
                                .bg(pal.glass_pill)
                                .border_1()
                                .border_color(pal.cinnabar_danger.opacity(0.45))
                                .hover(|s| s.opacity(0.85))
                                .text_size(px(10.0))
                                .text_color(pal.cinnabar_danger)
                                .on_click(cx.listener(|this, _, win, cx| {
                                    this.apply_action(
                                        WorkbenchAction::DiscardShadowSchema,
                                        "用户",
                                        win,
                                        cx,
                                    );
                                    this.show_ephemeral_toast("已清空影子草稿区（零残留）", cx);
                                }))
                                .child("清空草稿"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .children(shadow_cards.into_iter().enumerate().map(|(i, card)| {
                            let tref_open = card.table_ref.clone();
                            let tref_promote = card.table_ref.clone();
                            let tname = card.table_ref.name.clone();
                            let tname_toast = tname.clone();
                            div()
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded(px(8.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id(("shadow-preview-tbl", scope_tag.len() * 100 + i))
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(pal.accent))
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_primary)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::FocusTable {
                                                    table: tref_open.clone(),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                        }))
                                        .child(format!(
                                            "{} ({})",
                                            tname,
                                            format_cn_table_rows(
                                                card.row_count,
                                                card.table_ref.is_view
                                            )
                                        )),
                                )
                                .child(
                                    div()
                                        .id(("shadow-promote-tbl", scope_tag.len() * 100 + i))
                                        .cursor_pointer()
                                        .px(px(7.5))
                                        .py(px(2.0))
                                        .rounded_full()
                                        .bg(pal.jade_soft)
                                        .border_1()
                                        .border_color(pal.jade_ok.opacity(0.55))
                                        .hover(|s| s.opacity(0.86))
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.jade_ok)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::PromoteShadowTable {
                                                    table: tref_promote.clone(),
                                                    target_schema: "main".into(),
                                                    overwrite: false,
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.show_ephemeral_toast(
                                                format!("已将影子表「{}」转正至默认分区", tname_toast),
                                                cx,
                                            );
                                        }))
                                        .child("转正入库"),
                                )
                        })),
                )
                .into_any_element(),
        )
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
        uid: usize,
        header_title: String,
        lang: &str,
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
        let is_sql = lang == "sql";
        let is_py = lang == "python";
        let code_copy = code.clone();
        let sql_load = code.clone();
        let py_load = code.clone();
        let recipe_title = header_title.clone();
        let fenced_code = format!("```{}\n{}\n```", lang, code);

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
                                    .child(header_title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.5))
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
                                    .when(is_sql, |r| {
                                        r.child(
                                            div()
                                                .id(("artifact-load-sql", uid))
                                                .cursor_pointer()
                                                .px(px(8.5))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .hover(|s| s.opacity(0.88))
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.load_sql_into_editor_and_open(
                                                        sql_load.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(IconName::Play, 9.5, pal.accent))
                                                .child("载入 SQL 复现"),
                                        )
                                    })
                                    .when(is_py, |r| {
                                        let py_save = py_load.clone();
                                        let py_title = recipe_title.clone();
                                        r.child(
                                            div()
                                                .id(("artifact-load-py", uid))
                                                .cursor_pointer()
                                                .px(px(8.5))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(pal.pulse_soft)
                                                .border_1()
                                                .border_color(pal.pulse.opacity(0.6))
                                                .hover(|s| s.opacity(0.88))
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.pulse)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.load_python_into_editor_and_open(
                                                        py_load.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child(vec_icon(IconName::Play, 9.5, pal.pulse))
                                                .child("载入 Python 复跑"),
                                        )
                                        .child(
                                            div()
                                                .id(("artifact-save-recipe", uid))
                                                .cursor_pointer()
                                                .px(px(8.5))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(pal.jade_soft)
                                                .border_1()
                                                .border_color(pal.jade_ok.opacity(0.55))
                                                .hover(|s| s.opacity(0.88))
                                                .flex()
                                                .items_center()
                                                .gap(px(3.5))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.jade_ok)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.save_python_script_as_recipe(
                                                        &py_title,
                                                        py_save.clone(),
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("存为 0 Token 配方"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(("artifact-copy-code", uid))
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
                            .p(px(10.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(render_editorial_markdown(
                                ("artifact-code-md", uid),
                                &fenced_code,
                                false,
                                13.0,
                                pal,
                                code_font.clone(),
                                cx.entity(),
                            )),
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
                el.child(self.render_artifact_grid_box(
                    uid,
                    headers,
                    sample_rows,
                    total_rows,
                    pal,
                    ts,
                    cx,
                ))
            })
            .child(
                div()
                    .id(("agent-open-in-sheet", uid))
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

    #[allow(clippy::too_many_arguments)]
    fn render_artifact_grid_box(
        &self,
        uid: usize,
        headers: Vec<String>,
        sample_rows: Vec<Vec<String>>,
        total_rows: u64,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let col_n = headers.len().max(1);
        let min_grid_w = px((col_n as f32 * 114.0).max(380.0));
        let tsv_copy = format_table_tsv(&headers, &sample_rows);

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
                    .px(px(12.0))
                    .py(px(6.5))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_features(tabular_nums())
                            .text_size(px(10.0))
                            .text_color(pal.ink_faint)
                            .child(format!(
                                "结果预览 · 展示前 {} 行 / 共 {}",
                                sample_rows.len(),
                                format_cn_rows(total_rows)
                            )),
                    )
                    .child(
                        div()
                            .id(("artifact-copy-tsv", uid))
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .hover(|s| s.border_color(pal.accent_border))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(10.0))
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(tsv_copy.clone()));
                                this.show_ephemeral_toast("已复制结果预览 (TSV)", cx);
                            }))
                            .child(vec_icon(IconName::Copy, 9.5, pal.ink_muted))
                            .child("复制表格"),
                    ),
            )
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
                                    .children(headers.iter().enumerate().map(|(i, h)| {
                                        div()
                                            .flex_1()
                                            .min_w(px(104.0))
                                            .px(px(10.0))
                                            .when(i + 1 < col_n, |d| {
                                                d.border_r_1().border_color(pal.hairline)
                                            })
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child(h.clone())
                                    })),
                            )
                            .children(sample_rows.iter().enumerate().map(|(ri, r)| {
                                div()
                                    .h(px(29.0))
                                    .w_full()
                                    .when(ri > 0, |d| d.border_t_1().border_color(pal.hairline))
                                    .flex()
                                    .children(r.iter().enumerate().map(|(ci, c)| {
                                        div()
                                            .flex_1()
                                            .min_w(px(104.0))
                                            .px(px(10.0))
                                            .when(ci + 1 < col_n, |d| {
                                                d.border_r_1().border_color(pal.hairline)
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
