use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use aurry_proto::{CompletionKind, SchemaCompletionItem};
use aurry_storage::cn_format::matches_pinyin_query;
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::{
    CompletionProvider, EditorState, Position, Rope, RopeExt as _, highlight_characters,
};
use gpui_kit::*;
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse,
    CompletionTextEdit, TextEdit,
};
use parking_lot::Mutex;

const BUILTIN_SQL_SNIPPETS: &[(&str, &str, CompletionItemKind, &str)] = &[
    ("SELECT", "SELECT ", CompletionItemKind::KEYWORD, "SQL 查询投影"),
    ("FROM", "FROM ", CompletionItemKind::KEYWORD, "指定数据源表"),
    ("WHERE", "WHERE ", CompletionItemKind::KEYWORD, "行筛选条件"),
    ("GROUP BY", "GROUP BY ", CompletionItemKind::KEYWORD, "分组聚合"),
    ("ORDER BY", "ORDER BY ", CompletionItemKind::KEYWORD, "结果排序"),
    ("HAVING", "HAVING ", CompletionItemKind::KEYWORD, "分组后过滤"),
    ("LEFT JOIN", "LEFT JOIN ", CompletionItemKind::KEYWORD, "左连接关联"),
    ("INNER JOIN", "INNER JOIN ", CompletionItemKind::KEYWORD, "内连接关联"),
    ("LIMIT", "LIMIT 100", CompletionItemKind::KEYWORD, "限制返回行数"),
    ("DISTINCT", "DISTINCT ", CompletionItemKind::KEYWORD, "结果去重"),
    ("SUMMARIZE", "SUMMARIZE SELECT * FROM ", CompletionItemKind::KEYWORD, "DuckDB 全列统计画像"),
    ("UPDATE", "UPDATE ", CompletionItemKind::KEYWORD, "更新数据（自动触发预演）"),
    ("DELETE FROM", "DELETE FROM ", CompletionItemKind::KEYWORD, "删除数据（自动触发预演）"),
    ("COUNT(*)", "COUNT(*)", CompletionItemKind::FUNCTION, "聚合计数"),
    ("SUM()", "SUM()", CompletionItemKind::FUNCTION, "数值求和"),
    ("AVG()", "AVG()", CompletionItemKind::FUNCTION, "数值均值"),
    ("ROUND()", "ROUND(, 2)", CompletionItemKind::FUNCTION, "四舍五入保留小数"),
    ("COALESCE()", "COALESCE(, '')", CompletionItemKind::FUNCTION, "空值兜底替换"),
    ("ROW_NUMBER()", "ROW_NUMBER() OVER ()", CompletionItemKind::FUNCTION, "窗口行号函数"),
];

/// 对接 `gpui-component` 原生 LSP 浮动补全菜单的 SQL + 汉语拼音补全源
pub struct SqlLspCompletionProvider {
    schema_items: Arc<Mutex<Vec<SchemaCompletionItem>>>,
}

impl SqlLspCompletionProvider {
    pub fn new(schema_items: Arc<Mutex<Vec<SchemaCompletionItem>>>) -> Self {
        Self { schema_items }
    }

    pub fn attach(editor: &mut EditorState, schema_items: Arc<Mutex<Vec<SchemaCompletionItem>>>) {
        let lsp = editor.lsp_mut();
        lsp.completion_provider = Some(Rc::new(Self::new(schema_items)));
        lsp.set_completion_highlighter(Rc::new(highlight_characters));
    }
}

impl CompletionProvider for SqlLspCompletionProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let full = text.to_string();
        let end = offset.min(full.len());
        let prefix = &full[..end];

        let mut start = end;
        for (idx, ch) in prefix.char_indices().rev() {
            if ch.is_whitespace()
                || [',', '(', ')', '=', ';', '.', '+', '-', '*', '/'].contains(&ch)
            {
                break;
            }
            start = idx;
        }

        let raw_query = full[start..end].trim_matches('"').trim();
        if raw_query.is_empty() {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        }

        let start_pos = text.offset_to_position(start);
        let end_pos = text.offset_to_position(end);
        let edit_range = lsp_types::Range::new(start_pos, end_pos);

        let mut out = Vec::new();

        // 1. 库表与字段补全（支持中文原文、汉语拼音首字母如 sfje、全拼三路匹配）
        let guard = self.schema_items.lock();
        for (idx, sc_item) in guard.iter().enumerate() {
            if matches_pinyin_query(
                &sc_item.display_name,
                &sc_item.pinyin_initials,
                &sc_item.pinyin_full,
                raw_query,
            ) {
                let kind = match sc_item.kind {
                    CompletionKind::Table => CompletionItemKind::STRUCT,
                    CompletionKind::Column => CompletionItemKind::FIELD,
                    CompletionKind::Schema => CompletionItemKind::MODULE,
                };
                let label = if sc_item.pinyin_initials.is_empty() {
                    sc_item.display_name.clone()
                } else {
                    format!("{} ({})", sc_item.display_name, sc_item.pinyin_initials)
                };
                out.push(CompletionItem {
                    label,
                    kind: Some(kind),
                    detail: Some(sc_item.context_hint.clone()),
                    sort_text: Some(format!("0_{:04}", idx)),
                    filter_text: Some(format!(
                        "{} {} {}",
                        sc_item.display_name, sc_item.pinyin_initials, sc_item.pinyin_full
                    )),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: edit_range,
                        new_text: sc_item.insert_sql.clone(),
                    })),
                    ..Default::default()
                });
            }
            if out.len() >= 18 {
                break;
            }
        }
        drop(guard);

        // 2. DuckDB SQL 关键字与常用分析函数补全
        let q_up = raw_query.to_ascii_uppercase();
        if !q_up.is_empty() {
            for (idx, (label, insert_str, kind, doc)) in BUILTIN_SQL_SNIPPETS.iter().enumerate() {
                if label.starts_with(&q_up) || label.contains(&q_up) {
                    out.push(CompletionItem {
                        label: (*label).to_string(),
                        kind: Some(*kind),
                        detail: Some((*doc).to_string()),
                        sort_text: Some(format!("1_{:04}", idx)),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                            range: edit_range,
                            new_text: (*insert_str).to_string(),
                        })),
                        ..Default::default()
                    });
                }
            }
        }

        Task::ready(Ok(CompletionResponse::Array(out)))
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '"' || !ch.is_ascii())
    }
}

/// 使用标准 `sqlformat` 库对 SQL 脚本做多行缩进与大写关键字排版
pub fn format_sql_standard(raw: &str) -> String {
    sqlformat::format(
        raw,
        &sqlformat::QueryParams::None,
        &sqlformat::FormatOptions {
            indent: sqlformat::Indent::Spaces(2),
            uppercase: Some(true),
            lines_between_queries: 1,
            ignore_case_convert: None,
        },
    )
}

/// 将 DuckDB 执行报错写入编辑器原生 DiagnosticSet（渲染红色波浪线与悬停诊断气泡）
pub fn apply_duckdb_diagnostic(ed: &mut EditorState, err_msg: &str, cx: &mut Context<EditorState>) {
    // 尝试从 DuckDB 错误信息中解析 `LINE <n>:`（1-based 行号）
    let mut line_zero_based = 0u32;
    if let Some(pos) = err_msg.find("LINE ") {
        let digits: String = err_msg[pos + 5..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(n) = digits.parse::<u32>() {
            line_zero_based = n.saturating_sub(1);
        }
    }

    let text = ed.value().to_string();
    let line_text = text.lines().nth(line_zero_based as usize).unwrap_or("");
    let col_end = (line_text.chars().count() as u32).max(1);

    if let Some(diags) = ed.diagnostics_mut() {
        diags.clear();
        diags.push(
            Diagnostic::new(
                Position::new(line_zero_based, 0)..Position::new(line_zero_based, col_end),
                err_msg.to_string(),
            )
            .with_severity(DiagnosticSeverity::Error)
            .with_source("DuckDB"),
        );
    }
    cx.notify();
}

pub fn clear_duckdb_diagnostics(ed: &mut EditorState, cx: &mut Context<EditorState>) {
    if let Some(diags) = ed.diagnostics_mut()
        && !diags.is_empty()
    {
        diags.clear();
        cx.notify();
    }
}
