use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use aurry_agent::check_python_syntax_with_ruff;
use aurry_proto::{CompletionKind, SchemaCompletionItem};
use aurry_storage::cn_format::matches_pinyin_query;
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::{
    CompletionProvider, EditorState, HoverProvider, Position, Rope, RopeExt as _,
    highlight_characters,
};
use gpui_kit::*;
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse,
    CompletionTextEdit, Hover, HoverContents, MarkupContent, MarkupKind, TextEdit,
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

/// 使用 Astral 官方 `ruff_python_formatter`（工业级 Black 兼容 AST 格式化引擎，纯 Rust 内嵌，亚毫秒响应）
/// 若脚本当前存在语法错误导致无法构建 AST，则安全保留原代码交由实时红波浪线提示，绝不破坏用户输入。
pub fn format_python_code(raw: &str) -> String {
    if raw.trim().is_empty() {
        return raw.to_string();
    }
    let options = ruff_python_formatter::PyFormatOptions::default();
    match ruff_python_formatter::format_module_source(raw, options) {
        Ok(printed) => printed.into_code(),
        Err(_) => raw.to_string(),
    }
}

/// `aurry.*` 原生工作台 Python SDK 完整补全与悬停文档目录（对接 gpui-kit 原生 Zed LSP 补全与 Hover）
const AURRY_PY_SDK_METHODS: &[(&str, &str, &str, &str)] = &[
    (
        "sql",
        "sql(\"SELECT * FROM ...\", limit=1000)",
        "执行 DuckDB 只读 SQL（百万行重算下推）",
        "```python\naurry.sql(query: str, limit: int = 1000) -> dict\n```\n走独立只读通道执行 DuckDB 向量化查询，返回 `{columns, rows, total_rows, elapsed_ms}`。",
    ),
    (
        "tables",
        "tables()",
        "列出当前库全部可见数据表摘要",
        "```python\naurry.tables() -> list[dict]\n```\n返回当前库全部可见表与视图的分区、表名、估算行数与列数。",
    ),
    (
        "search_tables",
        "search_tables(\"关键词或拼音\")",
        "按中文关键词或汉语拼音首字母快速搜表",
        "```python\naurry.search_tables(query: str) -> list[dict]\n```\n支持表名与列名的中文/拼音首字母/全拼三路检索。",
    ),
    (
        "schema",
        "schema(\"表名\")",
        "获取指定表的完整字段结构与密级标记",
        "```python\naurry.schema(table: str) -> list[dict]\n```\n返回该表全部列的列名、DuckDB 类型与密级（Public/Sensitive/Secret）。",
    ),
    (
        "read_table",
        "read_table(\"表名\", limit=5000)",
        "读取指定表或导入暂存表的原始二维矩阵",
        "```python\naurry.read_table(table: str, limit: int = 5000) -> dict\n```\n返回 `{headers, rows}`；超大表请改用 `aurry.sql(...)` 做聚合过滤。",
    ),
    (
        "profile",
        "profile(\"表名\", \"字段名\")",
        "对指定列执行全景统计画像与分布分析",
        "```python\naurry.profile(table_or_sql: str, column: str, granularity: str = \"auto\") -> dict\n```\n计算非空率、去重基数、均值/分位数与高频分布直方图。",
    ),
    (
        "diff_tables",
        "diff_tables(\"左表\", \"右表\", keys=[\"主键\"])",
        "双表主键级全量对账差异核查",
        "```python\naurry.diff_tables(left: str, right: str, keys: list[str], compare_cols=None, sample_limit=20) -> dict\n```\n一键统计仅左表/仅右表/指标差异/完全一致行数并抽取差异样本。",
    ),
    (
        "save_table",
        "save_table(\"新表名\", headers, rows)",
        "将 Python 清洗产出的二维数据零损物化为正式表",
        "```python\naurry.save_table(name: str, headers: list[str], rows: list[list], schema: str = \"main\", note: str = \"\") -> dict\n```\n严格模式下自动重定向至影子草稿分区 `__aurry_stage` 待审阅转正。",
    ),
    (
        "save_sql_table",
        "save_sql_table(\"新表名\", \"SELECT ...\")",
        "百万行级纯 DuckDB CTAS 零拷贝物化派生表",
        "```python\naurry.save_sql_table(name: str, select_sql: str, schema: str = \"main\", note: str = \"\") -> dict\n```\n不经过 Python 内存搬运，直接由 DuckDB 原生向量化落表。",
    ),
    (
        "stage_table",
        "stage_table(\"草稿表名\", headers, rows)",
        "显式写入影子草稿分区 `__aurry_stage` 待人确认",
        "```python\naurry.stage_table(name: str, headers: list[str], rows: list[list], note: str = \"\") -> dict\n```\n安全写入隔离影子分区，不触碰正式表，用户可预览后一键转正或清空。",
    ),
    (
        "chart",
        "chart(\"图表标题\", points, kind=\"bar\")",
        "在界面直接渲染原生 GPU 交互图表",
        "```python\naurry.chart(title: str, points: list[dict], kind: str = \"bar\", x_label=\"\", y_label=\"\") -> dict\n```\n`kind` 支持 `bar` / `line` / `pie`，`points` 每项为 `{\"label\": ..., \"value\": ...}`。",
    ),
    (
        "view",
        "view(\"表名或 SELECT SQL\")",
        "将指定表或查询同步展示到主表格画布",
        "```python\naurry.view(sql_or_table: str, tag: str = \"\") -> dict\n```\n把分析结果直接交付到前端数据浏览视图。",
    ),
    (
        "export",
        "export(\"表名或 SQL\", \"导出文件名\", fmt=\"xlsx\")",
        "无损导出为 XLSX / CSV / Parquet / JSON",
        "```python\naurry.export(sql_or_table: str, file_name: str, fmt: str = \"xlsx\", mask_secret: bool = False) -> dict\n```\n自动防科学计数法与中文列宽自适应，默认导出至桌面。",
    ),
    (
        "export_workbook",
        "export_workbook(\"工作簿名\", [{\"name\": \"Sheet1\", \"sql\": \"...\"}])",
        "打包多 Sheet 精美 Excel 工作簿",
        "```python\naurry.export_workbook(file_name: str, sheets: list[dict], mask_secret: bool = False) -> dict\n```\n将多条查询结果合并导出为同一份 `.xlsx` 多页报告。",
    ),
    (
        "mark_sensitivity",
        "mark_sensitivity(\"表名\", \"字段名\", \"secret\")",
        "标定指定字段的安全密级（public / sensitive / secret）",
        "```python\naurry.mark_sensitivity(table: str, column: str, level: str) -> dict\n```\n即时生效并联动空气锁脱敏护栏。",
    ),
    (
        "propose_mutation",
        "propose_mutation(\"UPDATE ... WHERE ...\")",
        "提交原地改删差异预演（需用户确认生效）",
        "```python\naurry.propose_mutation(sql: str) -> dict\n```\n触发 L2 安全铁闸生成原地差异对比，绝不绕过人工审批。",
    ),
    (
        "staged_imports",
        "staged_imports()",
        "查看当前导入预演区待导表清单",
        "```python\naurry.staged_imports() -> list[dict]\n```\n列出当前暂存待导文件的表头行、行数与列结构。",
    ),
    (
        "import_files",
        "import_files([\"/path/to/file.xlsx\"])",
        "将本地文件载入零向导导入预演区",
        "```python\naurry.import_files(paths: list[str]) -> dict\n```\n支持 Excel / CSV / Parquet / JSON / ZIP。",
    ),
    (
        "configure_import",
        "configure_import(table_id, header_row=1)",
        "调整导入暂存表的表头行或目标表名",
        "```python\naurry.configure_import(table_id: str, header_row=None, target_name=None, target_schema=None) -> dict\n```",
    ),
    (
        "commit_import",
        "commit_import()",
        "将预演区已配置好的暂存表正式入库",
        "```python\naurry.commit_import() -> dict\n```",
    ),
    (
        "memories",
        "memories()",
        "读取当前工作台已沉淀的业务口径记忆",
        "```python\naurry.memories() -> list[dict]\n```",
    ),
    (
        "telemetry",
        "telemetry(limit=20)",
        "检索工作台内部执行遥测与报错现场",
        "```python\naurry.telemetry(limit: int = 20) -> list[dict]\n```",
    ),
];

const BUILTIN_PYTHON_SNIPPETS: &[(&str, &str, CompletionItemKind, &str)] = &[
    ("aurry", "aurry.", CompletionItemKind::MODULE, "Aurry 原生工作台 SDK"),
    ("def", "def ", CompletionItemKind::KEYWORD, "定义函数"),
    ("for", "for ", CompletionItemKind::KEYWORD, "循环遍历"),
    ("if", "if ", CompletionItemKind::KEYWORD, "条件分支"),
    ("elif", "elif ", CompletionItemKind::KEYWORD, "否则如果"),
    ("else", "else:", CompletionItemKind::KEYWORD, "否则分支"),
    ("import", "import ", CompletionItemKind::KEYWORD, "导入标准库模块"),
    ("from", "from ", CompletionItemKind::KEYWORD, "从模块导入"),
    ("return", "return ", CompletionItemKind::KEYWORD, "返回结果"),
    ("try", "try:", CompletionItemKind::KEYWORD, "异常捕获块"),
    ("except", "except Exception as e:", CompletionItemKind::KEYWORD, "异常处理"),
    ("print()", "print()", CompletionItemKind::FUNCTION, "输出运行日志"),
    ("len()", "len()", CompletionItemKind::FUNCTION, "获取序列长度"),
    ("sum()", "sum()", CompletionItemKind::FUNCTION, "数值求和"),
    ("sorted()", "sorted()", CompletionItemKind::FUNCTION, "排序返回新列表"),
    ("enumerate()", "enumerate()", CompletionItemKind::FUNCTION, "带下标遍历"),
    ("round()", "round(, 2)", CompletionItemKind::FUNCTION, "四舍五入"),
    ("collections", "collections", CompletionItemKind::MODULE, "Counter / defaultdict 等集合工具"),
    ("datetime", "datetime", CompletionItemKind::MODULE, "日期时间处理模块"),
    ("statistics", "statistics", CompletionItemKind::MODULE, "均值/中位数/标准差统计模块"),
    ("json", "json", CompletionItemKind::MODULE, "JSON 序列化与解析"),
    ("math", "math", CompletionItemKind::MODULE, "数学计算标准库"),
    ("re", "re", CompletionItemKind::MODULE, "正则表达式模块"),
];

/// 对接 `gpui-component` 原生 Zed 级 LSP 补全与 Hover 提示的 Python Workbench 提供器
/// - `aurry.` 触发全部 22 个原生工作台方法签名补全与悬停中文文档；
/// - 字符串引号内支持当前库真实表名/列名 + 汉语拼音三路补全；
/// - 联动 RustPython 内置 Ruff 解析器驱动实时红波浪线语法诊断。
pub struct PythonLspProvider {
    schema_items: Arc<Mutex<Vec<SchemaCompletionItem>>>,
}

impl PythonLspProvider {
    pub fn new(schema_items: Arc<Mutex<Vec<SchemaCompletionItem>>>) -> Self {
        Self { schema_items }
    }

    pub fn attach(editor: &mut EditorState, schema_items: Arc<Mutex<Vec<SchemaCompletionItem>>>) {
        let provider = Rc::new(Self::new(schema_items));
        let lsp = editor.lsp_mut();
        lsp.completion_provider = Some(provider.clone());
        lsp.hover_provider = Some(provider);
        lsp.set_completion_highlighter(Rc::new(highlight_characters));
    }
}

impl CompletionProvider for PythonLspProvider {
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
                || [',', '(', ')', '[', ']', '{', '}', '=', ';', ':', '+', '-', '*', '/', '"', '\'']
                    .contains(&ch)
            {
                break;
            }
            start = idx;
        }

        let token = &full[start..end];
        let mut out = Vec::new();

        // 1. 专属 `aurry.<method>` 成员补全（输入 `aurry.` 立即弹出全部 22 个原生能力）
        if let Some(dot_pos) = token.rfind('.') {
            let obj = &token[..dot_pos];
            if obj == "aurry" {
                let member_start = start + dot_pos + 1;
                let member_q = token[dot_pos + 1..].to_ascii_lowercase();
                let edit_range = lsp_types::Range::new(
                    text.offset_to_position(member_start),
                    text.offset_to_position(end),
                );
                for (idx, (name, snippet, doc, _hover_md)) in
                    AURRY_PY_SDK_METHODS.iter().enumerate()
                {
                    if member_q.is_empty()
                        || name.starts_with(&member_q)
                        || name.contains(&member_q)
                    {
                        out.push(CompletionItem {
                            label: format!("{}  — {}", name, doc),
                            kind: Some(CompletionItemKind::METHOD),
                            detail: Some(format!("aurry.{}", snippet)),
                            sort_text: Some(format!("0_{:02}", idx)),
                            filter_text: Some((*name).to_string()),
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: edit_range,
                                new_text: (*snippet).to_string(),
                            })),
                            ..Default::default()
                        });
                    }
                }
                return Task::ready(Ok(CompletionResponse::Array(out)));
            }
        }

        let raw_query = token.trim();
        if raw_query.is_empty() {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        }

        let edit_range = lsp_types::Range::new(
            text.offset_to_position(start),
            text.offset_to_position(end),
        );

        // 2. Python 关键字、常用标准库与 `aurry` 根对象补全
        let q_low = raw_query.to_ascii_lowercase();
        for (idx, (label, insert_str, kind, doc)) in BUILTIN_PYTHON_SNIPPETS.iter().enumerate() {
            let l_low = label.to_ascii_lowercase();
            if l_low.starts_with(&q_low) || l_low.contains(&q_low) {
                out.push(CompletionItem {
                    label: (*label).to_string(),
                    kind: Some(*kind),
                    detail: Some((*doc).to_string()),
                    sort_text: Some(format!("0_{:02}", idx)),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: edit_range,
                        new_text: (*insert_str).to_string(),
                    })),
                    ..Default::default()
                });
            }
        }

        // 3. 当前库真实表名/列名（含汉语拼音三路匹配，方便在 `aurry.read_table("...")` / `aurry.sql("...")` 中秒选表与字段）
        let guard = self.schema_items.lock();
        let mut schema_hits = 0usize;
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
                    sort_text: Some(format!("1_{:04}", idx)),
                    filter_text: Some(format!(
                        "{} {} {}",
                        sc_item.display_name, sc_item.pinyin_initials, sc_item.pinyin_full
                    )),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: edit_range,
                        new_text: sc_item.display_name.clone(),
                    })),
                    ..Default::default()
                });
                schema_hits += 1;
                if schema_hits >= 14 {
                    break;
                }
            }
        }

        Task::ready(Ok(CompletionResponse::Array(out)))
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text.chars().next().is_some_and(|ch| {
            ch == '.' || ch.is_alphanumeric() || ch == '_' || !ch.is_ascii()
        })
    }
}

impl HoverProvider for PythonLspProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        let full = text.to_string();
        if full.is_empty() || offset > full.len() {
            return Task::ready(Ok(None));
        }
        // 提取光标所在的 `aurry.xxx` 标识符范围
        let mut start = offset;
        while start > 0 {
            let prev = full[..start].chars().next_back().unwrap_or(' ');
            if prev.is_alphanumeric() || prev == '_' || prev == '.' {
                start -= prev.len_utf8();
            } else {
                break;
            }
        }
        let mut end = offset;
        while end < full.len() {
            let next = full[end..].chars().next().unwrap_or(' ');
            if next.is_alphanumeric() || next == '_' {
                end += next.len_utf8();
            } else {
                break;
            }
        }
        let ident = &full[start..end];
        let method = ident.strip_prefix("aurry.").unwrap_or(ident);
        if let Some((_, _, _, hover_md)) =
            AURRY_PY_SDK_METHODS.iter().find(|(name, _, _, _)| *name == method)
        {
            let range = lsp_types::Range::new(
                text.offset_to_position(start),
                text.offset_to_position(end),
            );
            return Task::ready(Ok(Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: (*hover_md).to_string(),
                }),
                range: Some(range),
            })));
        }
        Task::ready(Ok(None))
    }
}

/// 利用 RustPython 内置的 Ruff Python 3.13 解析器实时驱动 Python 编辑器原生红波浪线诊断
pub fn apply_ruff_python_diagnostics(ed: &mut EditorState, cx: &mut Context<EditorState>) {
    let source = ed.value().to_string();
    let diags = check_python_syntax_with_ruff(&source);
    let rope = Rope::from(source.as_str());
    let entries: Vec<Diagnostic> = diags
        .into_iter()
        .map(|d| {
            let start_pos = rope.offset_to_position(d.start_byte);
            let mut end_pos = rope.offset_to_position(d.end_byte);
            if end_pos == start_pos {
                end_pos.character = end_pos.character.saturating_add(1);
            }
            Diagnostic::new(
                Position::new(start_pos.line, start_pos.character)
                    ..Position::new(end_pos.line, end_pos.character),
                d.message,
            )
            .with_severity(DiagnosticSeverity::Error)
        })
        .collect();

    if let Some(diag_set) = ed.diagnostics_mut() {
        diag_set.clear();
        for entry in entries {
            diag_set.push(entry);
        }
    }
    cx.notify();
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

#[cfg(test)]
mod tests {
    use super::format_python_code;

    #[test]
    fn ruff_python_formatter_formats_messy_python_to_standard_style() {
        let messy = "import aurry\ndef   calc( x,y=1 ):\n  res=aurry.sql( 'SELECT 1' ,limit=10 )\n  if x>0:return {'a':x+y,'b':[1,2,3]}\n  return None\n";
        let formatted = format_python_code(messy);
        assert!(formatted.contains("def calc(x, y=1):"), "got:\n{}", formatted);
        assert!(
            formatted.contains("res = aurry.sql(\"SELECT 1\", limit=10)"),
            "got:\n{}",
            formatted
        );
        assert!(
            formatted.contains("if x > 0:\n        return {\"a\": x + y, \"b\": [1, 2, 3]}"),
            "got:\n{}",
            formatted
        );
    }

    #[test]
    fn ruff_python_formatter_preserves_invalid_syntax_safely() {
        let broken = "def broken(:\n  pass\n";
        assert_eq!(format_python_code(broken), broken);
    }
}
