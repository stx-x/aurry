use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use aurry_core::WorkbenchKernel;
use aurry_proto::{
    ExportFormat, ExportOptions, FocusContext, InlineTweakSpan, SecurityPosture, SensitivityLevel,
    TemporalGranularity, ThemePreference, ToolRiskLevel, WorkbenchAction,
};
use aurry_storage::cn_format::format_cn_rows;
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::airlock::AirlockSession;
use crate::llm::ToolDefinition;
use crate::python_sandbox::run_cleaning_script;
use crate::sql_guard::classify_sql_ast;

/// 产出给右侧结果预览舱的结构化产物
#[derive(Debug, Clone)]
pub enum AgentArtifactPayload {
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

/// 工具执行回执（同时反馈给大模型与 UI 轨迹流）
pub struct ToolExecutionOutcome {
    pub risk: ToolRiskLevel,
    pub ok: bool,
    pub label_cn: String,
    pub detail_cn: String,
    pub llm_result_text: String,
    pub elapsed_ms: u64,
    pub artifact: Option<AgentArtifactPayload>,
    pub pending_l2_approval: Option<(String, String, u64)>,
    pub tweaks: Vec<InlineTweakSpan>,
    pub snapshot_mutated: bool,
}

/// 生成 10 项全覆盖人机同权工具定义
pub fn build_unified_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "workspace_overview".into(),
            description: "读取当前工作台的数据库、分区、全部表结构、字段类型与敏感分级、以及用户此刻屏幕聚焦状态。".into(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        ToolDefinition {
            name: "execute_sql".into(),
            description: "执行 DuckDB SQL。只读查询(L0)直接运行；建表/视图(L1)可逆执行；UPDATE/DELETE/DROP(L2)会自动进入安全预演挂起待用户审阅确认。可将重要分析结果同步投射到主表格画面(show_in_sheet=true)。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "sql": { "type": "string", "description": "合法的 DuckDB SQL 语句，含中文标识符请用双引号包裹" },
                    "summary_tag": { "type": "string", "description": "简短中文结果标签（4~12字）" },
                    "show_in_sheet": { "type": "boolean", "description": "是否将该查询结果直接切出展示在用户全屏表格主画布中，默认 true" }
                },
                "required": ["sql"]
            }),
        },
        ToolDefinition {
            name: "profile_column".into(),
            description: "计算当前数据视图中指定列的精确统计分布（空值率、唯一值、数值五数分位与均值、分类 Top 分布、日期按年/季/月/周/日趋势）。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "column": { "type": "string", "description": "字段列名" },
                    "granularity": { "type": "string", "enum": ["auto", "year", "quarter", "month", "week", "day", "hour"], "description": "日期列时间粒度，默认 auto" }
                },
                "required": ["column"]
            }),
        },
        ToolDefinition {
            name: "control_table_view".into(),
            description: "直接操控用户界面的表格视图：打开某张表、给列设置漏斗筛选条件（如 '>5000'、'杭州'、'10..50'）、清空筛选、按列排序（自动中文拼音序）或重置原表视图。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["focus_table", "set_filter", "clear_filters", "sort", "reset_table"] },
                    "table_name": { "type": "string", "description": "目标表名（focus_table 时必填）" },
                    "column": { "type": "string", "description": "目标列名（set_filter / sort 时必填）" },
                    "expression": { "type": "string", "description": "筛选表达式（set_filter 时使用，留空表示清除该列筛选）" },
                    "descending": { "type": "boolean", "description": "是否降序（sort 时使用）" }
                },
                "required": ["op"]
            }),
        },
        ToolDefinition {
            name: "manage_assets".into(),
            description: "管理数据库分区与数据表资产：新建 Schema 分区、重命名表、移动表到指定分区、软删除表（可随时找回）、还原刚删除的表、撤回最近一次数据修改。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["create_schema", "rename_table", "move_table", "soft_delete_table", "restore_deleted", "undo_mutation"] },
                    "schema_name": { "type": "string" },
                    "table_name": { "type": "string" },
                    "new_name": { "type": "string" }
                },
                "required": ["op"]
            }),
        },
        ToolDefinition {
            name: "export_data".into(),
            description: "将指定 SQL 查询结果或数据表无损导出为本地文件（xlsx / csv / parquet / json），自动防科学计数法与中文列宽自适应；未指定路径时默认导出至用户桌面。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "sql_or_table": { "type": "string", "description": "表名或 SELECT SQL" },
                    "file_name": { "type": "string", "description": "建议文件名（不含扩展名）" },
                    "format": { "type": "string", "enum": ["xlsx", "csv", "parquet", "json"] },
                    "mask_secret": { "type": "boolean", "description": "是否对涉密列柔化脱敏外发，默认 false" }
                },
                "required": ["sql_or_table", "file_name"]
            }),
        },
        ToolDefinition {
            name: "run_python_cleaning".into(),
            description: "在内置纯 Rust 离线 Python 沙箱（含完整 re/datetime/decimal/unicodedata/json/csv 标准库，无文件与网络权限）中清洗奇葩异形表格或复杂中文文本字段，并将结果直接物化为正式 DuckDB 新表。脚本输入变量为 headers(list[str]) 与 rows(list[list[str]])，请将清洗结果写入 result_headers 与 result_rows（二维列表或字典列表）。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "source_table": { "type": "string", "description": "源表名、暂存导入表名或 SELECT SQL" },
                    "output_table": { "type": "string", "description": "清洗后生成的新表名" },
                    "target_schema": { "type": "string", "description": "目标分区，默认 main" },
                    "python_script": { "type": "string", "description": "完整 Python 清洗脚本" },
                    "max_input_rows": { "type": "integer", "description": "最大读取输入行数，默认 5000" }
                },
                "required": ["source_table", "output_table", "python_script"]
            }),
        },
        ToolDefinition {
            name: "query_telemetry_logs".into(),
            description: "检索 Aurry 内部黑匣子运行遥测日志（最近 SQL 执行记录、报错详情、导入导出轨迹），用于主动诊断异常原因。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "only_errors": { "type": "boolean", "description": "是否只看报错日志，默认 false" },
                    "limit": { "type": "integer", "description": "返回条数，默认 15" }
                }
            }),
        },
        ToolDefinition {
            name: "manage_memory_and_skills".into(),
            description: "持久化或管理业务口径记忆（例如部门对有效订单/异常补贴的定义）以及个人 `/口令` 工作流模板。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["save_memory", "list_memories", "save_skill", "list_skills"] },
                    "scope": { "type": "string", "enum": ["current", "global"], "description": "记忆生效范围，默认 current" },
                    "title": { "type": "string" },
                    "content": { "type": "string" },
                    "trigger": { "type": "string", "description": "口令触发词，如 /洗月报" },
                    "prompt_template": { "type": "string" }
                },
                "required": ["op"]
            }),
        },
        ToolDefinition {
            name: "update_workbench_settings".into(),
            description: "调整工作台偏好：切换深浅主题、添加自定义涉密词或收录常用解密密码本。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "theme": { "type": "string", "enum": ["dark", "light"] },
                    "add_secret_term": { "type": "string" },
                    "add_vault_label": { "type": "string" },
                    "add_vault_password": { "type": "string" }
                }
            }),
        },
    ]
}

/// 通过 Unified Action Bus 执行指定工具调用（严守四道铁闸：涉密列明细直投本地 UI，绝不把未脱敏原表整行塞回公网模型）
pub fn execute_tool_call(
    tool_name: &str,
    raw_args: &str,
    posture: SecurityPosture,
    focus: &FocusContext,
    kernel: &Arc<Mutex<WorkbenchKernel>>,
    airlock: &mut AirlockSession,
) -> ToolExecutionOutcome {
    let started = Instant::now();
    let args: Value = serde_json::from_str(raw_args).unwrap_or_else(|_| json!({}));

    match tool_name {
        "workspace_overview" => {
            let snap_res = kernel.lock().snapshot();
            let ms = started.elapsed().as_millis() as u64;
            match snap_res {
                Ok(snap) => {
                    let mut lines = vec![
                        format!(
                            "当前库：{}（{}），共 {} 张表。",
                            snap.workspace_kind.display_title(),
                            if snap.workspace_kind.is_in_memory() {
                                "纯内存"
                            } else {
                                "本地用户库"
                            },
                            snap.folio_cards.len()
                        ),
                        format!("当前界面位置：{}", focus.stage_label),
                    ];
                    if let Some(ref tbl) = focus.active_table {
                        lines.push(format!("当前聚焦表：{}", tbl.qualified_sql()));
                    }
                    if let Some(ref col) = focus.focused_column {
                        lines.push(format!("当前聚焦列：{}", col));
                    }
                    if !focus.active_filters.is_empty() {
                        lines.push(format!("当前活跃筛选：{}", focus.active_filters.join("；")));
                    }
                    if !focus.active_sorts.is_empty() {
                        lines.push(format!("当前排序：{}", focus.active_sorts.join("，")));
                    }
                    for c in snap.folio_cards.iter().take(24) {
                        let cols_str = c
                            .preview_headers
                            .iter()
                            .zip(c.preview_types.iter())
                            .zip(c.preview_secret.iter())
                            .map(|((h, ty), &sec)| {
                                if sec {
                                    format!("{}[{}·涉密]", h, ty)
                                } else {
                                    format!("{}[{}]", h, ty)
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        lines.push(format!(
                            "- {}（分区 {}, {} 行, {} 列）前排字段: {}",
                            c.table_ref.name,
                            c.table_ref.schema,
                            c.row_count,
                            c.column_count,
                            cols_str
                        ));
                    }
                    if let Some(ref sess) = snap.import_session {
                        lines.push(format!("当前正处于导入预演态，待导入 {} 张表：", sess.tables.len()));
                        for t in &sess.tables {
                            lines.push(format!(
                                "  * 暂存表「{}」(来自 {}，{} 行，{} 列，表头第 {} 行)",
                                t.target_table_name,
                                t.source_file_name,
                                t.row_count,
                                t.column_count,
                                t.header_row_idx + 1
                            ));
                        }
                    }
                    ToolExecutionOutcome {
                        risk: ToolRiskLevel::L0ReadOnly,
                        ok: true,
                        label_cn: "感知工作台态势".into(),
                        detail_cn: format!("{} 张表上下文就绪", snap.folio_cards.len()),
                        llm_result_text: lines.join("\n"),
                        elapsed_ms: ms,
                        artifact: None,
                        pending_l2_approval: None,
                        tweaks: Vec::new(),
                        snapshot_mutated: false,
                    }
                }
                Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "读取态势失败", e, ms),
            }
        }

        "execute_sql" => {
            let sql = args
                .get("sql")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let summary_tag = args
                .get("summary_tag")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let show_in_sheet = args
                .get("show_in_sheet")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            if sql.is_empty() {
                return fail_outcome(
                    ToolRiskLevel::L0ReadOnly,
                    "SQL 不能为空",
                    anyhow::anyhow!("sql 参数为空"),
                    0,
                );
            }

            let verdict = classify_sql_ast(&sql);

            // L2 破坏性语句：绝不静默落地！UPDATE/DELETE 送入内核原地差异预演，DROP/TRUNCATE/ALTER 直接拦停待确认
            if verdict.risk == ToolRiskLevel::L2Destructive {
                let upper_head = sql
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if matches!(upper_head.as_str(), "UPDATE" | "DELETE") {
                    let mut guard = kernel.lock();
                    let dispatch_res = guard.dispatch(
                        WorkbenchAction::ExecuteSheetSql {
                            sql: sql.clone(),
                            summary_tag: summary_tag.or_else(|| Some("AI 修改预演".into())),
                        },
                        "智能助手",
                    );
                    let snap_opt = guard.snapshot().ok();
                    drop(guard);
                    let ms = started.elapsed().as_millis() as u64;
                    match dispatch_res {
                        Ok(()) => {
                            if let Some(mp) = snap_opt.and_then(|s| s.pending_mutation) {
                                let tbl_nm = mp.target_table.name.clone();
                                let affected = mp.affected_rows;
                                return ToolExecutionOutcome {
                                    risk: ToolRiskLevel::L2Destructive,
                                    ok: true,
                                    label_cn: "L2 护栏预演".into(),
                                    detail_cn: format!("{} · 影响 {} 行，等待人工确认", tbl_nm, affected),
                                    llm_result_text: format!(
                                        "安全护栏已自动拦截该写操作并在用户界面生成了原地差异预演：目标表「{}」，预计影响 {} 行。请简明告知用户影响范围，并请用户在卡片上点击「确认生效」或「另存为新表」，不要重复执行此修改语句。",
                                        tbl_nm, affected
                                    ),
                                    elapsed_ms: ms,
                                    artifact: Some(AgentArtifactPayload::SqlResult {
                                        sql,
                                        headers: mp.columns.iter().map(|c| c.name.clone()).collect(),
                                        sample_rows: Vec::new(),
                                        total_rows: affected,
                                        elapsed_ms: mp.elapsed_ms,
                                    }),
                                    pending_l2_approval: Some((tbl_nm, verdict.summary_cn, affected)),
                                    tweaks: Vec::new(),
                                    snapshot_mutated: true,
                                };
                            }
                        }
                        Err(e) => {
                            return fail_outcome(
                                ToolRiskLevel::L2Destructive,
                                "预演拦截失败",
                                e,
                                ms,
                            );
                        }
                    }
                }
                let ms = started.elapsed().as_millis() as u64;
                return ToolExecutionOutcome {
                    risk: ToolRiskLevel::L2Destructive,
                    ok: false,
                    label_cn: "L2 高危拦截".into(),
                    detail_cn: verdict.summary_cn.clone(),
                    llm_result_text: format!(
                        "L2 安全护栏已拦截高危操作（{}）。为防止误删原表，请改用 `CREATE TABLE 新表 AS SELECT ...` 创建派生表，或调用 `manage_assets(op='soft_delete_table')` 执行可恢复软删除。",
                        verdict.summary_cn
                    ),
                    elapsed_ms: ms,
                    artifact: None,
                    pending_l2_approval: None,
                    tweaks: Vec::new(),
                    snapshot_mutated: false,
                };
            }

            // L0 / L1 执行
            if show_in_sheet || verdict.risk == ToolRiskLevel::L1Reversible {
                let mut guard = kernel.lock();
                let res = guard.dispatch(
                    WorkbenchAction::ExecuteSheetSql {
                        sql: sql.clone(),
                        summary_tag: summary_tag.clone(),
                    },
                    "智能助手",
                );
                let snap = guard.snapshot().ok();
                drop(guard);
                let ms = started.elapsed().as_millis() as u64;
                match res {
                    Ok(()) => {
                        if let Some(page) = snap.and_then(|s| s.sheet_page) {
                            let llm_summary = format_page_for_llm(&page, posture, airlock);
                            let sample_rows: Vec<Vec<String>> = page
                                .rows
                                .iter()
                                .take(10)
                                .map(|r| {
                                    r.iter()
                                        .take(8)
                                        .map(|c| c.clone().unwrap_or_else(|| "—".into()))
                                        .collect()
                                })
                                .collect();
                            return ToolExecutionOutcome {
                                risk: verdict.risk,
                                ok: true,
                                label_cn: if verdict.risk == ToolRiskLevel::L1Reversible {
                                    "L1 建表/视图".into()
                                } else {
                                    "执行 SQL".into()
                                },
                                detail_cn: format!(
                                    "{} · {} 列 · {} 毫秒",
                                    format_cn_rows(page.total_rows),
                                    page.columns.len(),
                                    page.elapsed_ms
                                ),
                                llm_result_text: llm_summary,
                                elapsed_ms: ms,
                                artifact: Some(AgentArtifactPayload::SqlResult {
                                    sql,
                                    headers: page
                                        .columns
                                        .iter()
                                        .take(8)
                                        .map(|c| c.name.clone())
                                        .collect(),
                                    sample_rows,
                                    total_rows: page.total_rows,
                                    elapsed_ms: page.elapsed_ms,
                                }),
                                pending_l2_approval: None,
                                tweaks: Vec::new(),
                                snapshot_mutated: true,
                            };
                        }
                        return ToolExecutionOutcome {
                            risk: verdict.risk,
                            ok: true,
                            label_cn: "执行 SQL".into(),
                            detail_cn: verdict.summary_cn,
                            llm_result_text: "SQL 语句已成功执行。".into(),
                            elapsed_ms: ms,
                            artifact: None,
                            pending_l2_approval: None,
                            tweaks: Vec::new(),
                            snapshot_mutated: true,
                        };
                    }
                    Err(e) => return fail_outcome(verdict.risk, "SQL 执行出错", e, ms),
                }
            } else {
                let res = kernel.lock().query_readonly_for_agent(&sql, 60);
                let ms = started.elapsed().as_millis() as u64;
                match res {
                    Ok(page) => {
                        let llm_summary = format_page_for_llm(&page, posture, airlock);
                        let sample_rows: Vec<Vec<String>> = page
                            .rows
                            .iter()
                            .take(10)
                            .map(|r| {
                                r.iter()
                                    .take(8)
                                    .map(|c| c.clone().unwrap_or_else(|| "—".into()))
                                    .collect()
                            })
                            .collect();
                        ToolExecutionOutcome {
                            risk: ToolRiskLevel::L0ReadOnly,
                            ok: true,
                            label_cn: "后台只读探测".into(),
                            detail_cn: format!(
                                "{} · {} 毫秒",
                                format_cn_rows(page.total_rows),
                                page.elapsed_ms
                            ),
                            llm_result_text: llm_summary,
                            elapsed_ms: ms,
                            artifact: Some(AgentArtifactPayload::SqlResult {
                                sql,
                                headers: page
                                    .columns
                                    .iter()
                                    .take(8)
                                    .map(|c| c.name.clone())
                                    .collect(),
                                sample_rows,
                                total_rows: page.total_rows,
                                elapsed_ms: page.elapsed_ms,
                            }),
                            pending_l2_approval: None,
                            tweaks: Vec::new(),
                            snapshot_mutated: false,
                        }
                    }
                    Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "SQL 探测出错", e, ms),
                }
            }
        }

        "profile_column" => {
            let col = args
                .get("column")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let gran = match args
                .get("granularity")
                .and_then(|v| v.as_str())
                .unwrap_or("auto")
            {
                "year" => TemporalGranularity::Year,
                "quarter" => TemporalGranularity::Quarter,
                "month" => TemporalGranularity::Month,
                "week" => TemporalGranularity::Week,
                "day" => TemporalGranularity::Day,
                "hour" => TemporalGranularity::Hour,
                _ => TemporalGranularity::Auto,
            };
            let res = kernel.lock().profile_column(col, gran);
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(prof) => {
                    let mut out = format!(
                        "字段「{}」（类型 {}）：总行数 {}，非空 {}，空值 {}，唯一值 {}。",
                        prof.column_name,
                        prof.data_type,
                        prof.total_rows,
                        prof.non_null_count,
                        prof.null_count,
                        prof.distinct_count
                    );
                    if let Some(m) = prof.numeric {
                        out.push_str(&format!(
                            "\n数值五数：最小 {:.2} / P25 {:.2} / 中位 {:.2} / 均值 {:.2} / P75 {:.2} / 最大 {:.2} / 合计 {:.2}。",
                            m.min, m.p25, m.median, m.mean, m.p75, m.max, m.sum
                        ));
                    }
                    if let Some(tp) = prof.temporal {
                        out.push_str(&format!(
                            "\n时间跨度：{} 至 {}（{}，峰值 {} 共 {} 行）。",
                            tp.min_val, tp.max_val, tp.span_human, tp.peak_label, tp.peak_count
                        ));
                    }
                    if !prof.buckets.is_empty() {
                        if posture == SecurityPosture::PublicAirlock
                            && prof.sensitivity == SensitivityLevel::Secret
                        {
                            let cat = infer_secret_entity_category(&prof.column_name);
                            let reg: Vec<(String, String)> = prof
                                .buckets
                                .iter()
                                .take(8)
                                .map(|b| (cat.to_string(), b.label.clone()))
                                .collect();
                            airlock.register_entities(&reg);
                        }
                        let tops: Vec<String> = prof
                            .buckets
                            .iter()
                            .take(8)
                            .map(|b| format!("{}({})", b.label, b.count))
                            .collect();
                        out.push_str(&format!("\n主要分布：{}", tops.join("，")));
                    }
                    ToolExecutionOutcome {
                        risk: ToolRiskLevel::L0ReadOnly,
                        ok: true,
                        label_cn: "列分布画像".into(),
                        detail_cn: format!("{} · {} 唯一值", prof.column_name, prof.distinct_count),
                        llm_result_text: out,
                        elapsed_ms: ms,
                        artifact: None,
                        pending_l2_approval: None,
                        tweaks: Vec::new(),
                        snapshot_mutated: false,
                    }
                }
                Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "列画像失败", e, ms),
            }
        }

        "control_table_view" => {
            let op = args.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let mut guard = kernel.lock();
            let mut tweaks = Vec::new();
            let res: anyhow::Result<String> = (|| match op {
                "focus_table" => {
                    let tname = args
                        .get("table_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    let snap = guard.snapshot()?;
                    if let Some(card) = snap
                        .folio_cards
                        .into_iter()
                        .find(|c| c.table_ref.name == tname || c.table_ref.name.contains(tname))
                    {
                        let nm = card.table_ref.name.clone();
                        guard.dispatch(
                            WorkbenchAction::FocusTable {
                                table: card.table_ref,
                            },
                            "智能助手",
                        )?;
                        Ok(format!("已在主画布打开数据表「{}」", nm))
                    } else {
                        Err(anyhow::anyhow!("未找到数据表「{}」", tname))
                    }
                }
                "set_filter" => {
                    let col = args
                        .get("column")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let expr = args
                        .get("expression")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    guard.dispatch(
                        WorkbenchAction::SetColumnFilter {
                            column: col.clone(),
                            expression: expr.clone(),
                        },
                        "智能助手",
                    )?;
                    if let Some(ref e) = expr {
                        tweaks.push(InlineTweakSpan {
                            label: format!("筛选 {}", col),
                            current_value: e.clone(),
                            next_label: "清除筛选".into(),
                            rerun_prompt: format!("清除「{}」列的筛选条件", col),
                        });
                    }
                    let rows = guard
                        .snapshot()
                        .ok()
                        .and_then(|s| s.sheet_page.map(|p| p.total_rows))
                        .unwrap_or(0);
                    Ok(format!(
                        "已对「{}」应用筛选，当前命中 {}",
                        col,
                        format_cn_rows(rows)
                    ))
                }
                "clear_filters" => {
                    guard.dispatch(WorkbenchAction::ClearColumnFilters, "智能助手")?;
                    Ok("已清空全部列头筛选条件".into())
                }
                "sort" => {
                    let col = args
                        .get("column")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let desc = args
                        .get("descending")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    guard.dispatch(
                        WorkbenchAction::SortByColumn {
                            column: col.clone(),
                            descending: desc,
                        },
                        "智能助手",
                    )?;
                    tweaks.push(InlineTweakSpan {
                        label: format!("排序 {}", col),
                        current_value: if desc { "降序".into() } else { "升序".into() },
                        next_label: if desc { "改升序".into() } else { "改降序".into() },
                        rerun_prompt: format!(
                            "按「{}」{}",
                            col,
                            if desc { "升序排列" } else { "降序排列" }
                        ),
                    });
                    Ok(format!(
                        "已按「{}」{}",
                        col,
                        if desc { "降序排列" } else { "升序排列" }
                    ))
                }
                "reset_table" => {
                    guard.dispatch(WorkbenchAction::ResetSheetToBaseTable, "智能助手")?;
                    Ok("已还原至原表默认视图".into())
                }
                _ => Err(anyhow::anyhow!("未知视图操控指令：{}", op)),
            })();
            drop(guard);
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(msg) => ToolExecutionOutcome {
                    risk: ToolRiskLevel::L0ReadOnly,
                    ok: true,
                    label_cn: "同步视图".into(),
                    detail_cn: msg.clone(),
                    llm_result_text: msg,
                    elapsed_ms: ms,
                    artifact: None,
                    pending_l2_approval: None,
                    tweaks,
                    snapshot_mutated: true,
                },
                Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "操控视图失败", e, ms),
            }
        }

        "manage_assets" => {
            let op = args.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let mut guard = kernel.lock();
            let res: anyhow::Result<String> = (|| match op {
                "create_schema" => {
                    let sc = args
                        .get("schema_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    guard.dispatch(WorkbenchAction::CreateSchema { name: sc.clone() }, "智能助手")?;
                    Ok(format!("已新建分区「{}」", sc))
                }
                "rename_table" => {
                    let tname = args.get("table_name").and_then(|v| v.as_str()).unwrap_or("");
                    let new_name = args
                        .get("new_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let snap = guard.snapshot()?;
                    let card = snap
                        .folio_cards
                        .into_iter()
                        .find(|c| c.table_ref.name == tname)
                        .ok_or_else(|| anyhow::anyhow!("未找到表「{}」", tname))?;
                    guard.dispatch(
                        WorkbenchAction::RenameTable {
                            table: card.table_ref,
                            new_name: new_name.clone(),
                        },
                        "智能助手",
                    )?;
                    Ok(format!("已将「{}」重命名为「{}」", tname, new_name))
                }
                "move_table" => {
                    let tname = args.get("table_name").and_then(|v| v.as_str()).unwrap_or("");
                    let sc = args
                        .get("schema_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("main")
                        .to_string();
                    let snap = guard.snapshot()?;
                    let card = snap
                        .folio_cards
                        .into_iter()
                        .find(|c| c.table_ref.name == tname)
                        .ok_or_else(|| anyhow::anyhow!("未找到表「{}」", tname))?;
                    guard.dispatch(
                        WorkbenchAction::MoveTableToSchema {
                            table: card.table_ref,
                            target_schema: sc.clone(),
                        },
                        "智能助手",
                    )?;
                    Ok(format!("已将「{}」移入分区「{}」", tname, sc))
                }
                "soft_delete_table" => {
                    let tname = args.get("table_name").and_then(|v| v.as_str()).unwrap_or("");
                    let snap = guard.snapshot()?;
                    let card = snap
                        .folio_cards
                        .into_iter()
                        .find(|c| c.table_ref.name == tname)
                        .ok_or_else(|| anyhow::anyhow!("未找到表「{}」", tname))?;
                    guard.dispatch(
                        WorkbenchAction::SoftDeleteTable {
                            table: card.table_ref,
                        },
                        "智能助手",
                    )?;
                    Ok(format!("已将「{}」移入会话回收站（本会话内可随时一键还原）", tname))
                }
                "restore_deleted" => {
                    guard.dispatch(WorkbenchAction::RestoreLastDeletedTable, "智能助手")?;
                    Ok("已原地还原刚移除的数据表".into())
                }
                "undo_mutation" => {
                    guard.dispatch(WorkbenchAction::UndoLastMutation, "智能助手")?;
                    Ok("已无损撤回最近一次表数据修改".into())
                }
                _ => Err(anyhow::anyhow!("未知资产管理指令：{}", op)),
            })();
            drop(guard);
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(msg) => ToolExecutionOutcome {
                    risk: ToolRiskLevel::L1Reversible,
                    ok: true,
                    label_cn: "资产管理".into(),
                    detail_cn: msg.clone(),
                    llm_result_text: msg,
                    elapsed_ms: ms,
                    artifact: None,
                    pending_l2_approval: None,
                    tweaks: Vec::new(),
                    snapshot_mutated: true,
                },
                Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "资产操作失败", e, ms),
            }
        }

        "export_data" => {
            let src = args
                .get("sql_or_table")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let fname = args
                .get("file_name")
                .and_then(|v| v.as_str())
                .unwrap_or("Aurry导出结果")
                .trim();
            let fmt = match args
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("xlsx")
                .to_ascii_lowercase()
                .as_str()
            {
                "csv" => ExportFormat::Csv,
                "parquet" => ExportFormat::Parquet,
                "json" => ExportFormat::Json,
                _ => ExportFormat::Xlsx,
            };
            let mask_secret = args
                .get("mask_secret")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let sql = if src.to_ascii_lowercase().starts_with("select ")
                || src.to_ascii_lowercase().starts_with("with ")
            {
                src.to_string()
            } else {
                format!("SELECT * FROM {}", aurry_storage::quote_ident(src))
            };
            let dir = dirs::desktop_dir()
                .or_else(dirs::document_dir)
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            let clean_stem = aurry_storage::sanitize_table_name(fname);
            let dest = dir.join(format!("{}.{}", clean_stem, fmt.extension()));

            let mut guard = kernel.lock();
            let res = guard.dispatch(
                WorkbenchAction::ExportQueryResult {
                    sql,
                    target_path: dest.clone(),
                    options: ExportOptions {
                        format: fmt,
                        csv_utf8_bom: true,
                        mask_secret_columns: mask_secret,
                        sheet_name: Some(clean_stem),
                    },
                },
                "智能助手",
            );
            let receipt = guard.snapshot().ok().and_then(|s| s.last_export_receipt);
            drop(guard);
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(()) => {
                    let rows = receipt.map(|r| r.row_count).unwrap_or(0);
                    let msg = format!(
                        "已无损导出 {} 至 {}",
                        format_cn_rows(rows),
                        dest.display()
                    );
                    ToolExecutionOutcome {
                        risk: ToolRiskLevel::L1Reversible,
                        ok: true,
                        label_cn: format!("导出 {}", fmt.short_name()),
                        detail_cn: format_cn_rows(rows),
                        llm_result_text: msg,
                        elapsed_ms: ms,
                        artifact: None,
                        pending_l2_approval: None,
                        tweaks: Vec::new(),
                        snapshot_mutated: true,
                    }
                }
                Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "导出失败", e, ms),
            }
        }

        "run_python_cleaning" => {
            let source = args
                .get("source_table")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let out_name = args
                .get("output_table")
                .and_then(|v| v.as_str())
                .unwrap_or("python_cleaned")
                .trim();
            let schema = args
                .get("target_schema")
                .and_then(|v| v.as_str())
                .unwrap_or("main")
                .trim();
            let script = args
                .get("python_script")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let max_rows = args
                .get("max_input_rows")
                .and_then(|v| v.as_u64())
                .unwrap_or(5_000)
                .clamp(10, 50_000) as usize;

            let fetched = kernel.lock().fetch_table_matrix_for_python(source, max_rows);
            let (in_headers, in_rows) = match fetched {
                Ok(v) => v,
                Err(e) => {
                    return fail_outcome(
                        ToolRiskLevel::L1Reversible,
                        "读取源数据失败",
                        e,
                        started.elapsed().as_millis() as u64,
                    );
                }
            };

            let py_res = run_cleaning_script(script, in_headers, in_rows, 12);
            let py_out = match py_res {
                Ok(o) => o,
                Err(e) => {
                    return fail_outcome(
                        ToolRiskLevel::L1Reversible,
                        "Python 沙箱报错",
                        e,
                        started.elapsed().as_millis() as u64,
                    );
                }
            };

            let total_rows = py_out.rows.len() as u64;
            let sample_rows: Vec<Vec<String>> = py_out.rows.iter().take(10).cloned().collect();
            let mat_res = kernel.lock().materialize_python_cleaned_table(
                schema,
                out_name,
                py_out.headers.clone(),
                py_out.rows,
                &format!("Python 沙箱清洗自 {}", source),
                "智能助手",
            );
            let ms = started.elapsed().as_millis() as u64;
            match mat_res {
                Ok(tbl) => ToolExecutionOutcome {
                    risk: ToolRiskLevel::L1Reversible,
                    ok: true,
                    label_cn: "Python 沙箱清洗".into(),
                    detail_cn: format!("已生成「{}」· {}", tbl.name, format_cn_rows(total_rows)),
                    llm_result_text: format!(
                        "Python 离线沙箱清洗成功，已物化为正式表「{}」（共 {}，{} 列，耗时 {} 毫秒）。日志：{}",
                        tbl.name,
                        format_cn_rows(total_rows),
                        py_out.headers.len(),
                        py_out.elapsed_ms,
                        py_out.stdout_log.trim()
                    ),
                    elapsed_ms: ms,
                    artifact: Some(AgentArtifactPayload::PythonCleanResult {
                        table_name: tbl.name,
                        script: script.to_string(),
                        headers: py_out.headers,
                        sample_rows,
                        total_rows,
                        stdout_log: py_out.stdout_log,
                        elapsed_ms: py_out.elapsed_ms,
                    }),
                    pending_l2_approval: None,
                    tweaks: Vec::new(),
                    snapshot_mutated: true,
                },
                Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "清洗入库失败", e, ms),
            }
        }

        "query_telemetry_logs" => {
            let only_errors = args
                .get("only_errors")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(15)
                .clamp(1, 50) as usize;
            let res = kernel.lock().query_agent_telemetry(true, None, limit * 2);
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(entries) => {
                    let filtered: Vec<_> = entries
                        .into_iter()
                        .filter(|e| !only_errors || e.error_detail.is_some())
                        .take(limit)
                        .collect();
                    let text = if filtered.is_empty() {
                        "最近无匹配遥测日志记录。".to_string()
                    } else {
                        filtered
                            .iter()
                            .map(|e| {
                                format!(
                                    "[{}] {} | 表:{:?} | SQL:{:?} | 错误:{:?}",
                                    e.actor,
                                    e.summary,
                                    e.active_table,
                                    e.sql_or_payload,
                                    e.error_detail
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    ToolExecutionOutcome {
                        risk: ToolRiskLevel::L0ReadOnly,
                        ok: true,
                        label_cn: "检索诊断日志".into(),
                        detail_cn: format!("读取 {} 条遥测记录", filtered.len()),
                        llm_result_text: text,
                        elapsed_ms: ms,
                        artifact: None,
                        pending_l2_approval: None,
                        tweaks: Vec::new(),
                        snapshot_mutated: false,
                    }
                }
                Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "读日志失败", e, ms),
            }
        }

        "manage_memory_and_skills" => {
            let op = args.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let mut guard = kernel.lock();
            let res: anyhow::Result<String> = (|| match op {
                "save_memory" => {
                    let scope = args
                        .get("scope")
                        .and_then(|v| v.as_str())
                        .unwrap_or("current")
                        .to_string();
                    let title = args
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("业务口径")
                        .to_string();
                    let content = args
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    guard.dispatch(
                        WorkbenchAction::AddWorkspaceMemory {
                            scope,
                            title: title.clone(),
                            content,
                        },
                        "智能助手",
                    )?;
                    Ok(format!("已记住业务口径「{}」，后续分析将自动沿用", title))
                }
                "list_memories" => {
                    let snap = guard.snapshot()?;
                    if snap.workspace_memories.is_empty() {
                        Ok("当前尚未沉淀业务口径记忆。".into())
                    } else {
                        Ok(snap
                            .workspace_memories
                            .iter()
                            .map(|m| format!("- [{}] {}: {}", m.id, m.title, m.content))
                            .collect::<Vec<_>>()
                            .join("\n"))
                    }
                }
                "save_skill" => {
                    let trigger = args
                        .get("trigger")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let desc = args
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("个人定制工作流")
                        .to_string();
                    let tmpl = args
                        .get("prompt_template")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    guard.dispatch(
                        WorkbenchAction::SaveProceduralSkill {
                            trigger: trigger.clone(),
                            description: desc,
                            prompt_template: tmpl,
                        },
                        "智能助手",
                    )?;
                    Ok(format!("已结晶为个人口令「{}」，日后直接输入即可一键重放", trigger))
                }
                "list_skills" => {
                    let snap = guard.snapshot()?;
                    if snap.procedural_skills.is_empty() {
                        Ok("当前尚未保存个人 /口令。".into())
                    } else {
                        Ok(snap
                            .procedural_skills
                            .iter()
                            .map(|s| format!("- {} ({}): {}", s.trigger, s.description, s.prompt_template))
                            .collect::<Vec<_>>()
                            .join("\n"))
                    }
                }
                _ => Err(anyhow::anyhow!("未知记忆/口令操作：{}", op)),
            })();
            drop(guard);
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(msg) => ToolExecutionOutcome {
                    risk: ToolRiskLevel::L1Reversible,
                    ok: true,
                    label_cn: "记忆与口令".into(),
                    detail_cn: msg.clone(),
                    llm_result_text: msg,
                    elapsed_ms: ms,
                    artifact: None,
                    pending_l2_approval: None,
                    tweaks: Vec::new(),
                    snapshot_mutated: true,
                },
                Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "记忆写入失败", e, ms),
            }
        }

        "update_workbench_settings" => {
            let mut guard = kernel.lock();
            let mut changes = Vec::new();
            if let Some(th) = args.get("theme").and_then(|v| v.as_str()) {
                let pref = if th == "light" {
                    ThemePreference::PaperLight
                } else {
                    ThemePreference::ObsidianDark
                };
                let _ = guard.dispatch(WorkbenchAction::SetTheme(pref), "智能助手");
                changes.push(if th == "light" {
                    "已切至极地钛白主题".to_string()
                } else {
                    "已切至深空黑曜主题".to_string()
                });
            }
            if let Some(term) = args.get("add_secret_term").and_then(|v| v.as_str())
                && !term.trim().is_empty()
            {
                let _ = guard.dispatch(
                    WorkbenchAction::AddCustomSecretTerm {
                        term: term.trim().to_string(),
                    },
                    "智能助手",
                );
                changes.push(format!("已将「{}」加入自定义涉密词库", term.trim()));
            }
            if let Some(pwd) = args.get("add_vault_password").and_then(|v| v.as_str())
                && !pwd.trim().is_empty()
            {
                let lbl = args
                    .get("add_vault_label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("常用报表密码")
                    .to_string();
                let _ = guard.dispatch(
                    WorkbenchAction::AddVaultPassword {
                        label: lbl.clone(),
                        password: pwd.trim().to_string(),
                    },
                    "智能助手",
                );
                changes.push(format!("已将「{}」安全收录至本机密码本", lbl));
            }
            drop(guard);
            let ms = started.elapsed().as_millis() as u64;
            let msg = if changes.is_empty() {
                "未检测到需要调整的设置项".into()
            } else {
                changes.join("；")
            };
            ToolExecutionOutcome {
                risk: ToolRiskLevel::L1Reversible,
                ok: true,
                label_cn: "更新偏好".into(),
                detail_cn: msg.clone(),
                llm_result_text: msg,
                elapsed_ms: ms,
                artifact: None,
                pending_l2_approval: None,
                tweaks: Vec::new(),
                snapshot_mutated: true,
            }
        }

        unknown => fail_outcome(
            ToolRiskLevel::L0ReadOnly,
            "未知工具",
            anyhow::anyhow!("不存在名为 {} 的工具", unknown),
            started.elapsed().as_millis() as u64,
        ),
    }
}

/// 严格执行「涉密明细直投本地 UI、绝不把原始明文明细回传公网大模型」原则
fn infer_secret_entity_category(col_name: &str) -> &'static str {
    let lower = col_name.to_ascii_lowercase();
    if col_name.contains("姓名")
        || col_name.contains("联系人")
        || col_name.contains("法人")
        || col_name.contains("户主")
        || lower.contains("name")
    {
        "人名"
    } else if col_name.contains("地址") || col_name.contains("住址") || lower.contains("addr") {
        "住址"
    } else if col_name.contains("单位") || col_name.contains("公司") || col_name.contains("企业")
    {
        "单位"
    } else {
        "涉密"
    }
}

fn format_page_for_llm(
    page: &aurry_proto::SheetPage,
    posture: SecurityPosture,
    airlock: &mut AirlockSession,
) -> String {
    let mut lines = vec![format!(
        "查询执行成功：共 {}（耗时 {} 毫秒），{} 列。",
        format_cn_rows(page.total_rows),
        page.elapsed_ms,
        page.columns.len()
    )];
    let col_desc: Vec<String> = page
        .columns
        .iter()
        .map(|c| format!("{}({})", c.name, c.short_type_badge()))
        .collect();
    lines.push(format!("列定义：{}", col_desc.join(", ")));

    let sample_limit = page.rows.len().min(12);
    if sample_limit > 0 {
        // 先将本次查询命中的所有涉密列真值动态注册入会话空气锁（绝不提前用 *** 破坏可逆映射）
        if posture == SecurityPosture::PublicAirlock {
            let mut discovered: Vec<(String, String)> = Vec::new();
            for row in page.rows.iter().take(sample_limit) {
                for (ci, col) in page.columns.iter().enumerate() {
                    if col.sensitivity == SensitivityLevel::Secret
                        && let Some(raw) = row.get(ci).and_then(|v| v.as_deref())
                    {
                        let trimmed = raw.trim();
                        if !trimmed.is_empty() && trimmed != "NULL" {
                            let val: String = trimmed.chars().take(48).collect();
                            discovered.push((
                                infer_secret_entity_category(&col.name).to_string(),
                                val,
                            ));
                        }
                    }
                }
            }
            if !discovered.is_empty() {
                airlock.register_entities(&discovered);
            }
        }

        lines.push(format!("前 {} 行预览：", sample_limit));
        for (ri, row) in page.rows.iter().take(sample_limit).enumerate() {
            let cells: Vec<String> = page
                .columns
                .iter()
                .enumerate()
                .map(|(ci, _col)| {
                    let raw = row.get(ci).and_then(|v| v.as_deref()).unwrap_or("NULL");
                    raw.chars().take(48).collect()
                })
                .collect();
            lines.push(format!("{}. {}", ri + 1, cells.join(" | ")));
        }
    }
    lines.join("\n")
}

fn fail_outcome(
    risk: ToolRiskLevel,
    label: &str,
    err: anyhow::Error,
    elapsed_ms: u64,
) -> ToolExecutionOutcome {
    let msg = format!("{}", err);
    ToolExecutionOutcome {
        risk,
        ok: false,
        label_cn: label.into(),
        detail_cn: msg.chars().take(60).collect(),
        llm_result_text: format!("执行失败：{}。请根据错误信息自我修正参数或语句后重试。", msg),
        elapsed_ms,
        artifact: None,
        pending_l2_approval: None,
        tweaks: Vec::new(),
        snapshot_mutated: false,
    }
}
