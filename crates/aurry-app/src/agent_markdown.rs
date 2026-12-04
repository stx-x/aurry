//! 智能助手 · 编辑流 Markdown 渲染器、TSV 序列化与可复现脚本生成器

use gpui_kit::assets::IconName;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agent_view::{AgentArtifact, AgentTurnRecord};
use crate::palette::InkPalette;
use crate::ui_kit::{mono_font_family, vec_icon};
use crate::workspace::AurryWorkspace;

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
        color: Some(pal.code_inline()),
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
pub(crate) fn build_turn_repro_script(turn: &AgentTurnRecord) -> String {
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
