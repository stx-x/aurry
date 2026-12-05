use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use aurry_core::KernelHandle;
use aurry_proto::{
    AgentChartKind, AgentChartSpec, ChartDataPoint, ExportFormat, ExportOptions, FocusContext,
    InlineTweakSpan, SecurityPosture, SensitivityLevel, TemporalGranularity, ThemePreference,
    ToolApprovalMode, ToolRiskLevel, WorkbenchAction,
};
use aurry_storage::cn_format::{format_cn_rows, matches_pinyin_text};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// 交互式意图澄清单个可选项（通过 `schemars` 自动派生严格 JSON Schema）
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AskUserOption {
    /// 选项主标签（简洁明确，建议 4~18 字）
    pub label: String,
    /// 可选补充说明（如该方案的影响或适用场景）
    #[serde(default)]
    pub description: Option<String>,
    /// 是否作为推荐默认项高亮显示
    #[serde(default)]
    pub recommended: bool,
}

/// `ask_user` 工具入参（仅在存在真正业务口径歧义或高风险分支时调用）
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AskUserArgs {
    /// 向用户提出的核心澄清问题（一句直白中文）
    pub question: String,
    /// 可选背景提示（如发现的两张表名或口径冲突点）
    #[serde(default)]
    pub context_hint: Option<String>,
    /// 2~4 个互斥、清晰可点选的方案
    pub options: Vec<AskUserOption>,
    /// 是否允许用户在选项之外自定义补充说明（默认 true）
    #[serde(default = "default_allow_custom")]
    pub allow_custom: bool,
}

fn default_allow_custom() -> bool {
    true
}

/// 将 `schemars` 派生的 RootSchema 归一化为 OpenAI / DeepSeek / Anthropic / Ollama 通用严格参数 Schema
pub fn json_schema_for_tool<T: JsonSchema>() -> Value {
    let settings = schemars::r#gen::SchemaSettings::draft07().with(|s| {
        s.inline_subschemas = true;
    });
    let generator = settings.into_generator();
    let root = generator.into_root_schema_for::<T>();
    let mut val = serde_json::to_value(&root).unwrap_or_else(|_| json!({ "type": "object" }));
    if let Some(obj) = val.as_object_mut() {
        obj.remove("$schema");
        obj.remove("title");
    }
    val
}

use crate::airlock::AirlockSession;
use crate::js_bridge::{
    JsWorkbenchConfig, ensure_sql_respects_ai_scope, is_table_ref_excluded,
    run_js_workbench_script_with_airlock,
};
use crate::js_sandbox::run_js_cleaning_script_with_limits;
use crate::llm::ToolDefinition;
use crate::sql_guard::{
    classify_sql_ast, harden_secret_sql_for_airlock, propagate_secret_taint_to_columns_ext,
    rewrite_sql_tables_to_schema,
};
use crate::structural_dna::{compute_blinded_join_overlap, compute_table_structural_dna};
use crate::synthetic_shadow::{SYNTH_SHADOW_SCHEMA, ensure_synthetic_shadow_tables};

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
    JsCleanResult {
        table_name: String,
        script: String,
        headers: Vec<String>,
        sample_rows: Vec<Vec<String>>,
        total_rows: u64,
        stdout_log: String,
        elapsed_ms: u64,
    },
    /// AI 专用 QuickJS Workbench 复合剧本产物（完整保留执行轨迹、产出表、导出文件、日志与污点护栏信息）
    JsWorkbenchResult {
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

/// 工具执行回执（同时反馈给大模型与 UI 轨迹流）
pub struct ToolExecutionOutcome {
    pub risk: ToolRiskLevel,
    pub ok: bool,
    pub label_cn: String,
    pub detail_cn: String,
    pub llm_result_text: String,
    pub elapsed_ms: u64,
    pub artifact: Option<AgentArtifactPayload>,
    /// 本步工具显式产出的原生 GPU 交互图表列表（可多图并列交付）
    pub charts: Vec<AgentChartSpec>,
    pub pending_l2_approval: Option<(String, String, u64)>,
    pub tweaks: Vec<InlineTweakSpan>,
    pub snapshot_mutated: bool,
}

/// 生成全覆盖人机同权工具定义（快慢双通道：日常简单查询 1 步直达；按需查全列结构；复杂工程编排交给 Python Workbench）
pub fn build_unified_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "execute_sql".into(),
            description: "【日常查询首选·快通道】直接执行单条 DuckDB SQL。简单汇总、TopN 排名、筛选、去重、单表核查或跨表 JOIN 查询优先一步用本工具完成，无需绕弯写脚本！只读查询(L0)直接运行；建表/视图(L1)可逆执行；UPDATE/DELETE/DROP(L2)自动进入安全预演待确认。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "sql": { "type": "string", "description": "合法的 DuckDB SQL 语句，含中文标识符请用双引号包裹" },
                    "summary_tag": { "type": "string", "description": "简短中文结果标签（4~12字）" },
                    "show_in_sheet": { "type": "boolean", "description": "是否将该查询结果切出展示在用户全屏表格主画布中（默认 false；仅当用户明确要求打开表格展示且偏好已允许时生效）" }
                },
                "required": ["sql"]
            }),
        },
        ToolDefinition {
            name: "inspect_tables".into(),
            description: "【按需读取完整表结构 + 零真值结构基因 DNA】当你要操作尚未展开全部列的宽表、诊断脏数据形态、评估跨表 JOIN 主键重合度或在大库中定位某张表时调用。支持按精确表名数组或中文/拼音关键词检索，返回完整列定义、类型、敏感分级、行数、血缘来源，自动附带零真值结构基因（模式骨架/空值率/脏格式雷达/$k$-匿名分位，0明文泄露），还支持 `join_check` 计算加盐盲化哈希跨表关联重合度！绝不盲猜列名！".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tables": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "精确表名或 schema.表名 列表（如 [\"补贴明细\", \"员工台账\"]）"
                    },
                    "query": { "type": "string", "description": "按表名、分区或列名的中文/拼音首字母模糊搜索（如 \"butie\"、\"报销\"）" },
                    "include_sample": { "type": "boolean", "description": "是否附带前 3 行数据样本（公网空气锁模式自动脱敏），默认 false" },
                    "include_dna": { "type": "boolean", "description": "是否计算零真值结构基因（模式骨架与脏数据诊断）；公网模式对含涉密列的表默认自动开启" },
                    "join_check": {
                        "type": "object",
                        "description": "可选：在不泄露任何涉密明文的前提下，用加盐盲化哈希检测两张表指定关联键的精确与去空白后重合度",
                        "properties": {
                            "left_table": { "type": "string" },
                            "left_col": { "type": "string" },
                            "right_table": { "type": "string" },
                            "right_col": { "type": "string" }
                        },
                        "required": ["left_table", "left_col", "right_table", "right_col"]
                    }
                }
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
            name: "profile_column".into(),
            description: "计算当前视图或指定表中指定列的精确统计分布（空值率、唯一值、数值五数分位与均值、分类 Top 分布、日期按年/季/月/周/日趋势）。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "table_name": { "type": "string", "description": "可选目标表名；留空则剖析当前主视图" },
                    "column": { "type": "string", "description": "字段列名" },
                    "granularity": { "type": "string", "enum": ["auto", "year", "quarter", "month", "week", "day", "hour"], "description": "日期列时间粒度，默认 auto" }
                },
                "required": ["column"]
            }),
        },
        ToolDefinition {
            name: "generate_chart".into(),
            description: "在右侧「过程与产物」舞台直接渲染一张原生 GPU 交互图表（柱状图或折线图），用于精准展示排名对比、趋势走势或结构分布。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "图表主标题" },
                    "subtitle": { "type": "string", "description": "可选副标题或口径说明" },
                    "kind": { "type": "string", "enum": ["bar", "line"], "description": "图表形态：bar 柱状对比图，line 趋势折线图" },
                    "x_label": { "type": "string", "description": "横轴维度名称" },
                    "y_label": { "type": "string", "description": "纵轴数值指标名称" },
                    "points": {
                        "type": "array",
                        "description": "数据点数组（2~24个点）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": { "type": "string" },
                                "value": { "type": "number" }
                            },
                            "required": ["label", "value"]
                        }
                    }
                },
                "required": ["title", "x_label", "y_label", "points"]
            }),
        },
        ToolDefinition {
            name: "run_js_workbench".into(),
            description: "【AI 专用 QuickJS (ES2023) 复合工程编排引擎】用于多表对账 Diff、复杂中文文本/金额正则清洗、仿真测试大表生成、跨多表批量校验、一次生成多张定制图表、或打包多 Sheet Excel 报告；简单单步查数请直接用 `execute_sql`。内置零逃逸 QuickJS 沙箱（128MB 内存硬限、亚毫秒可制止中断；无 fs/os/net/fetch），通过全局对象 `aurry` 编排执行（支持 camelCase 与 snake_case）：\n\
                - `aurry.tables()` / `aurry.searchTables(query)` / `aurry.schema(table)` / `aurry.profile(table, col)`\n\
                - `aurry.sql(query, limit=5000)` -> QueryResult(`.headers`, `.rows`, `.total_rows`, `.toObjects()`, `.col(name)`, `.nums(name)`, `.scalar()`, `.summary()`)\n\
                - `aurry.readTable(source, limit=20000)` / `aurry.diffTables(left, right, keys, compareCols)`\n\
                - `aurry.saveTable(name, headers, rows)` / `aurry.saveSqlTable(name, selectSql)` / `const w = aurry.writer(name, columns); w.writeRows(...); w.finish()` / `aurry.stageTable(...)`\n\
                - `aurry.uuid()` / `aurry.stats(nums)` / `aurry.help()` / `aurry.capabilities()`\n\
                - `aurry.chart(title, xLabel, yLabel, points, kind='bar'|'line', subtitle=null)`\n\
                - `aurry.view(...)` / `aurry.export(...)` / `aurry.exportWorkbook(sheets, fileName, maskSecret=false)`\n\
                - `aurry.markSensitivity(...)` / `aurry.proposeMutation(sql, reason)` / `aurry.stagedImports()` / `aurry.importFiles(paths)`".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "简短中文任务标题（4~16字）" },
                    "code": { "type": "string", "description": "完整 ES2023 JavaScript 剧本代码，调用全局对象 `aurry`，用 console.log() 输出关键结论或赋值给 summary_markdown" },
                    "timeout_secs": { "type": "integer", "description": "可选超时秒数（默认 0 表示不限时，随时可由用户手动制止）" }
                },
                "required": ["code"]
            }),
        },
        ToolDefinition {
            name: "workspace_overview".into(),
            description: "读取当前工作台的数据库、分区、表目录概览与用户当前屏幕聚焦状态。".into(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        ToolDefinition {
            name: "ask_user".into(),
            description: "向用户弹出简洁的可点选决策卡片并挂起等待确认，用户点击后无缝恢复本轮继续执行。克制使用：仅在存在真正影响业务口径的歧义（如多张候选表、互斥统计口径、覆写原表 vs 新建表）时调用；明确需求请直接执行！".into(),
            parameters: json_schema_for_tool::<AskUserArgs>(),
        },
        ToolDefinition {
            name: "manage_assets".into(),
            description: "管理数据库分区、影子草稿区、外部只读参考库与数据表资产：新建分区、重命名/迁移/软删除/还原表、撤回上次修改、将影子草稿分区(__aurry_stage)表转正或清空、挂载/卸载外部 .duckdb/.sqlite 只读参考库。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["create_schema", "rename_table", "move_table", "soft_delete_table", "restore_deleted", "undo_mutation", "promote_shadow_table", "discard_shadow_schema", "attach_external_db", "detach_external_db"] },
                    "schema_name": { "type": "string", "description": "目标分区名（转正影子表默认 main）" },
                    "table_name": { "type": "string" },
                    "new_name": { "type": "string" },
                    "overwrite": { "type": "boolean", "description": "promote_shadow_table 时是否覆盖同名正式表（默认 false；覆盖前自动留存撤回快照）" },
                    "file_path": { "type": "string", "description": "attach_external_db 时外部数据库文件的本机绝对路径" },
                    "alias": { "type": "string", "description": "外部参考库挂载别名" }
                },
                "required": ["op"]
            }),
        },
        ToolDefinition {
            name: "export_data".into(),
            description: "将单条 SQL 查询/单表无损导出为本地文件（xlsx/csv/parquet/json），支持通过 `split_by_column` 按维度列一键拆分为多 Sheet 工作簿或每组独立文件，或通过 `tables` 数组将多张表批量导出至桌面子目录。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "sql_or_table": { "type": "string", "description": "单表导出时传表名或 SELECT SQL" },
                    "tables": { "type": "array", "items": { "type": "string" }, "description": "批量分文件导出多张表时传入表名数组（将导出至桌面子目录）" },
                    "file_name": { "type": "string", "description": "建议文件名或批量/拆分导出子目录名（不含扩展名）" },
                    "format": { "type": "string", "enum": ["xlsx", "csv", "parquet", "json"] },
                    "mask_secret": { "type": "boolean", "description": "是否对涉密列柔化脱敏外发，默认 false" },
                    "split_by_column": { "type": "string", "description": "可选：按该维度列自动分组拆分导出（如部门/区域/月份）" },
                    "split_mode": { "type": "string", "enum": ["workbook", "files"], "description": "拆分形态：workbook=单份多Sheet工作簿(.xlsx)，files=每组独立文件目录，默认 workbook" }
                },
                "required": ["file_name"]
            }),
        },
        ToolDefinition {
            name: "export_workbook".into(),
            description: "将多条 SELECT 查询或数据表打包导出为同一份多 Sheet 精美 Excel 工作簿（.xlsx），自带表头样式、长数字防科学计数法、中文自适应列宽与可选涉密脱敏。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_name": { "type": "string", "description": "工作簿文件名（不含 .xlsx 扩展名）" },
                    "mask_secret": { "type": "boolean", "description": "是否对涉密列柔化脱敏，默认 false" },
                    "sheets": {
                        "type": "array",
                        "description": "工作表数组，每项包含 name（Sheet名）与 sql_or_table（表名或 SELECT SQL）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "sql_or_table": { "type": "string" }
                            },
                            "required": ["name", "sql_or_table"]
                        }
                    }
                },
                "required": ["file_name", "sheets"]
            }),
        },
        ToolDefinition {
            name: "run_js_cleaning".into(),
            description: "（轻量单表清洗快捷入口；多表分析/画图/导出请优先用 `run_js_workbench`）在内置 QuickJS 零逃逸沙箱中清洗单张异形表格并物化为新表。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "source_table": { "type": "string", "description": "源表名、暂存导入表名或 SELECT SQL" },
                    "output_table": { "type": "string", "description": "清洗后生成的新表名" },
                    "target_schema": { "type": "string", "description": "目标分区，默认 main" },
                    "js_script": { "type": "string", "description": "完整 ES2023 JavaScript 清洗脚本（读取 headers/rows，写入 result_headers/result_rows）" },
                    "max_input_rows": { "type": "integer", "description": "最大读取输入行数，默认 5000" }
                },
                "required": ["source_table", "output_table", "js_script"]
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
            description: "持久化或管理业务口径记忆（例如部门对有效订单/异常补贴的定义）、个人 `/口令` AI 工作流模板，或将已验证的 QuickJS 剧本固化为 0 Token 本地自动化配方（`save_script_recipe`）。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["save_memory", "list_memories", "save_skill", "save_script_recipe", "list_skills"] },
                    "scope": { "type": "string", "enum": ["current", "global"], "description": "记忆生效范围，默认 current" },
                    "title": { "type": "string" },
                    "content": { "type": "string" },
                    "trigger": { "type": "string", "description": "口令触发词，如 /洗月报" },
                    "prompt_template": { "type": "string", "description": "AI 口令模板（save_skill）或完整 QuickJS 剧本源码（save_script_recipe）" }
                },
                "required": ["op"]
            }),
        },
        ToolDefinition {
            name: "execute_on_real_data".into(),
            description: "【绝密零知识·本机真表交付通道】当工作台处于「绝密零知识（ZeroKnowledgeShadow）」档位且你已在仿真影子表上验证通过 SQL 或 QuickJS 剧本后调用。本工具会强制弹出人工审批卡片；用户点击批准后，本机内核直接在真实表上全速运行并将真实表格/图表/文件呈现给用户，严禁向云端回传任何真实数据行或数值！".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "简短中文任务标题（如「清洗全量薪酬表并按部门汇总」）" },
                    "mode": { "type": "string", "enum": ["sql", "js"], "description": "本机真跑模式：sql 执行 DuckDB SQL，js 执行 QuickJS Workbench 剧本" },
                    "code": { "type": "string", "description": "已在仿真影子表上验证通过的完整 SQL 或 JS 剧本代码" },
                    "show_in_sheet": { "type": "boolean", "description": "mode=sql 时是否将真实结果切入主表格展示给本机用户，默认 true" }
                },
                "required": ["title", "mode", "code"]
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

/// 通过 Unified Action Bus 执行指定工具调用（严守四道铁闸：公网零真值出境，本地/内网可信态势按需放开上下文）
#[allow(clippy::too_many_arguments)]
pub fn execute_tool_call(
    tool_name: &str,
    raw_args: &str,
    posture: SecurityPosture,
    approval_mode: ToolApprovalMode,
    local_trusted_context: bool,
    focus: &FocusContext,
    kernel: &KernelHandle,
    airlock: &mut AirlockSession,
) -> ToolExecutionOutcome {
    execute_tool_call_cancellable(
        tool_name,
        raw_args,
        posture,
        approval_mode,
        local_trusted_context,
        focus,
        kernel,
        airlock,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn execute_tool_call_cancellable(
    tool_name: &str,
    raw_args: &str,
    posture: SecurityPosture,
    approval_mode: ToolApprovalMode,
    local_trusted_context: bool,
    focus: &FocusContext,
    kernel: &KernelHandle,
    airlock: &mut AirlockSession,
    cancel: Option<Arc<AtomicBool>>,
) -> ToolExecutionOutcome {
    let started = Instant::now();
    let args: Value = serde_json::from_str(raw_args).unwrap_or_else(|_| json!({}));

    match tool_name {
        "inspect_tables" => {
            let requested_tables: Vec<String> = args
                .get("tables")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let include_sample = args
                .get("include_sample")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let explicit_dna = args.get("include_dna").and_then(|v| v.as_bool());
            let latest_snap = kernel.latest_snapshot();
            let k_floor = latest_snap.settings.airlock_k_floor as usize;
            let airlock_tier = latest_snap.settings.airlock_tier;

            let focus_excluded = focus.excluded_tables.clone();
            let req_tables_owned = requested_tables.clone();
            let query_owned = query.clone();
            let suppress_real_sample = posture == SecurityPosture::PublicAirlock
                && airlock_tier == aurry_proto::AirlockComplianceTier::ZeroKnowledgeShadow;
            let inspect_res = kernel.call_blocking(move |guard| {
                let snap = guard.snapshot()?;
                let mut matched_cards: Vec<aurry_proto::FolioTableCard> = Vec::new();
                let mut seen_keys = std::collections::HashSet::new();

                if !req_tables_owned.is_empty() {
                    for req in &req_tables_owned {
                        let clean_req = req.trim().trim_matches('"');
                        if let Some(card) = snap.folio_cards.iter().find(|c| {
                            let plain = format!("{}.{}", c.table_ref.schema, c.table_ref.name);
                            c.table_ref.name == clean_req
                                || plain == clean_req
                                || c.table_ref.qualified_sql() == req.trim()
                        }) {
                            if is_table_ref_excluded(&card.table_ref, &focus_excluded) {
                                continue;
                            }
                            let key = format!("{}.{}", card.table_ref.schema, card.table_ref.name);
                            if seen_keys.insert(key) {
                                matched_cards.push(card.clone());
                            }
                        }
                    }
                }

                if !query_owned.is_empty() || req_tables_owned.is_empty() {
                    for card in &snap.folio_cards {
                        let key = format!("{}.{}", card.table_ref.schema, card.table_ref.name);
                        if seen_keys.contains(&key) {
                            continue;
                        }
                        let is_excluded = focus_excluded
                            .iter()
                            .any(|ex| ex == &key || ex == &card.table_ref.qualified_sql());
                        if is_excluded {
                            continue;
                        }
                        let hit = query_owned.is_empty()
                            || matches_pinyin_text(&card.table_ref.name, &query_owned)
                            || matches_pinyin_text(&card.table_ref.schema, &query_owned)
                            || card
                                .preview_headers
                                .iter()
                                .any(|h| matches_pinyin_text(h, &query_owned));
                        if hit {
                            seen_keys.insert(key);
                            matched_cards.push(card.clone());
                            if matched_cards.len() >= 12 {
                                break;
                            }
                        }
                    }
                }

                let mut blocks: Vec<(Vec<String>, Option<aurry_proto::SheetPage>, Option<String>)> =
                    Vec::new();
                if matched_cards.is_empty() {
                    blocks.push((
                        vec![format!(
                            "未找到匹配的表（请求表名={:?}，搜索词='{}'）。当前库共有 {} 张表。",
                            req_tables_owned,
                            query_owned,
                            snap.folio_cards.len()
                        )],
                        None,
                        None,
                    ));
                } else {
                    blocks.push((
                        vec![format!("按需检出 {} 张表的完整结构：", matched_cards.len())],
                        None,
                        None,
                    ));
                    for card in matched_cards.iter().take(12) {
                        let mut card_lines = Vec::new();
                        let qual = card.table_ref.qualified_sql();
                        let table_key = format!("{}.{}", card.table_ref.schema, card.table_ref.name);
                        let full_cols = guard
                            .list_table_columns_full(&table_key)
                            .map(|(_, cols)| cols)
                            .unwrap_or_default();
                        let prov = card
                            .provenance
                            .as_deref()
                            .map(|p| format!(" | 来源:{}", p))
                            .unwrap_or_default();
                        card_lines.push(format!(
                            "\n### {}（SQL引用: {} | {} 行 | {} 列{}）",
                            card.table_ref.name,
                            qual,
                            card.row_count,
                            full_cols.len().max(card.column_count),
                            prov
                        ));
                        let col_list: Vec<String> = full_cols
                            .iter()
                            .map(|c| {
                                let sec = match c.sensitivity {
                                    SensitivityLevel::Secret => "·涉密",
                                    SensitivityLevel::Sensitive => "·敏感",
                                    SensitivityLevel::Public => "",
                                };
                                format!("`{}`({}{})", c.name, c.data_type, sec)
                            })
                            .collect();
                        card_lines.push(format!("全部列：{}", col_list.join(", ")));

                        let sample_page = if include_sample && !suppress_real_sample && card.row_count > 0 {
                            let sql = format!("SELECT * FROM {} LIMIT 3", qual);
                            guard.execute_readonly_sql_for_bridge(&sql, 3).ok().map(|mut p| {
                                // 优先继承本表精确列密级（含人工标密与人工降级）
                                for col in &mut p.columns {
                                    if let Some(fc) = full_cols.iter().find(|c| c.name == col.name) {
                                        col.sensitivity = fc.sensitivity;
                                    }
                                }
                                p
                            })
                        } else {
                            None
                        };
                        let want_dna = card.row_count > 0
                            && explicit_dna.unwrap_or(
                                posture == SecurityPosture::PublicAirlock
                                    && (card.has_secret_columns
                                        || airlock_tier
                                            == aurry_proto::AirlockComplianceTier::ZeroKnowledgeShadow),
                            );
                        let dna_target = want_dna.then_some(table_key);
                        blocks.push((card_lines, sample_page, dna_target));
                    }
                }
                Ok::<_, anyhow::Error>((matched_cards.len(), blocks))
            });

            let (matched_count, blocks) = match inspect_res.and_then(|r| r) {
                Ok(v) => v,
                Err(e) => {
                    return fail_outcome(
                        ToolRiskLevel::L0ReadOnly,
                        "读取目录失败",
                        e,
                        started.elapsed().as_millis() as u64,
                    );
                }
            };
            let lim_dna_rows = latest_snap.settings.runtime_limits.dna_sample_rows;
            let mut lines = Vec::new();
            let mut dna_emitted = 0usize;
            for (mut card_lines, sample_page, dna_target) in blocks {
                lines.append(&mut card_lines);
                if let Some(ref tbl_key) = dna_target
                    && dna_emitted < 4
                    && let Ok(dna) =
                        compute_table_structural_dna(kernel, tbl_key, lim_dna_rows, k_floor)
                {
                    lines.push(dna.to_llm_markdown());
                    dna_emitted += 1;
                }
                if let Some(page) = sample_page {
                    lines.push("前 3 行样本：".to_string());
                    for (ri, row) in page.rows.iter().take(3).enumerate() {
                        let cells: Vec<String> = page
                            .columns
                            .iter()
                            .enumerate()
                            .map(|(ci, col)| {
                                let raw = row.get(ci).and_then(|v| v.as_deref()).unwrap_or("NULL");
                                if posture == SecurityPosture::PublicAirlock
                                    && col.sensitivity == SensitivityLevel::Secret
                                {
                                    airlock.mask_secret_cell(&col.name, raw)
                                } else {
                                    raw.chars().take(48).collect()
                                }
                            })
                            .collect();
                        lines.push(format!("  {}. {}", ri + 1, cells.join(" | ")));
                    }
                }
            }
            // 可选盲化哈希跨表关联重合度诊断（0 明文暴露）
            if let Some(jc) = args.get("join_check").and_then(|v| v.as_object()) {
                let lt = jc.get("left_table").and_then(|v| v.as_str()).unwrap_or("").trim();
                let lc = jc.get("left_col").and_then(|v| v.as_str()).unwrap_or("").trim();
                let rt = jc.get("right_table").and_then(|v| v.as_str()).unwrap_or("").trim();
                let rc = jc.get("right_col").and_then(|v| v.as_str()).unwrap_or("").trim();
                if !lt.is_empty() && !lc.is_empty() && !rt.is_empty() && !rc.is_empty() {
                    match compute_blinded_join_overlap(
                        kernel,
                        lt,
                        lc,
                        rt,
                        rc,
                        airlock.session_salt(),
                        20_000,
                    ) {
                        Ok(rep) => {
                            lines.push(format!(
                                "\n【盲化哈希跨表关联诊断】`{}.{}` ⇄ `{}.{}`：左采样 {} 去重键 / 右采样 {} 去重键 | 精确重合 {}（Jaccard {:.1}%）| 去空白大写重合 {}（Jaccard {:.1}%）\n建议：{}",
                                rep.left_table,
                                rep.left_col,
                                rep.right_table,
                                rep.right_col,
                                rep.left_distinct_sampled,
                                rep.right_distinct_sampled,
                                rep.exact_overlap_count,
                                rep.exact_jaccard_pct,
                                rep.normalized_overlap_count,
                                rep.normalized_jaccard_pct,
                                rep.recommendation_cn
                            ));
                        }
                        Err(e) => {
                            lines.push(format!("\n【盲化哈希跨表关联诊断失败】{}", e));
                        }
                    }
                }
            }
            let ms = started.elapsed().as_millis() as u64;
            ToolExecutionOutcome {
                risk: ToolRiskLevel::L0ReadOnly,
                ok: true,
                label_cn: "按需查表结构".into(),
                detail_cn: if dna_emitted > 0 {
                    format!("已获取 {} 张表结构与 {} 份零真值 DNA", matched_count, dna_emitted)
                } else {
                    format!("已获取 {} 张表完整列定义", matched_count)
                },
                llm_result_text: lines.join("\n"),
                elapsed_ms: ms,
                artifact: None,
                charts: Vec::new(),
                pending_l2_approval: None,
                tweaks: Vec::new(),
                snapshot_mutated: false,
            }
        }

        "run_js_workbench" | "run_python_workbench" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("QuickJS 工作台剧本")
                .to_string();
            let code = args
                .get("code")
                .or_else(|| args.get("js_script"))
                .or_else(|| args.get("script"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let latest_snap = kernel.latest_snapshot();
            let lim = &latest_snap.settings.runtime_limits;
            let arg_timeout = args
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let timeout_secs = if arg_timeout > 0 {
                arg_timeout
            } else {
                lim.js_workbench_timeout_secs
            };
            let wb_cfg = JsWorkbenchConfig {
                posture,
                approval_mode,
                local_trusted_context,
                timeout_secs,
                max_bridge_calls: lim.js_max_bridge_calls,
                airlock_tier: latest_snap.settings.airlock_tier,
                k_floor: latest_snap.settings.airlock_k_floor as usize,
                excluded_tables: focus.excluded_tables.clone(),
                memory_limit_mb: lim.js_memory_limit_mb,
                stack_limit_mb: lim.js_stack_limit_mb,
                max_sql_rows: lim.js_max_sql_rows,
                stdout_max_chars: lim.llm_stdout_max_chars,
                stdout_max_lines: lim.llm_stdout_max_lines,
                synth_shadow_rows: lim.synth_shadow_rows,
                dna_sample_rows: lim.dna_sample_rows,
            };

            let res = run_js_workbench_script_with_airlock(
                code,
                kernel.clone(),
                wb_cfg,
                Some(airlock),
                cancel,
            );
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(out) => {
                    // Python 出口铁闸：公网空气锁模式下对全部触及涉密列的摘要/日志/轨迹做全量脱敏，
                    // 彻底阻断涉密数值、短码、超长文本借 print() / summary_markdown 泄露至公网大模型。
                    let (llm_summary_md, llm_stdout, llm_action_summaries) =
                        if posture == SecurityPosture::PublicAirlock {
                            let sm = out.summary_markdown.as_deref().map(|s| {
                                airlock.mask_tainted_python_text(s, &out.discovered_secret_entities)
                            });
                            let so = airlock.mask_tainted_python_text(
                                &out.stdout_log,
                                &out.discovered_secret_entities,
                            );
                            let acts: Vec<String> = out
                                .actions
                                .iter()
                                .map(|a| {
                                    let line = format!("[{}] {}", a.op, a.summary);
                                    airlock.mask_tainted_python_text(
                                        &line,
                                        &out.discovered_secret_entities,
                                    )
                                })
                                .collect();
                            (sm, so, acts)
                        } else {
                            let acts: Vec<String> = out
                                .actions
                                .iter()
                                .map(|a| format!("[{}] {}", a.op, a.summary))
                                .collect();
                            (out.summary_markdown.clone(), out.stdout_log.clone(), acts)
                        };

                    let risk = if out.pending_l2_approval.is_some() {
                        ToolRiskLevel::L2Destructive
                    } else if !out.created_tables.is_empty()
                        || !out.exported_files.is_empty()
                        || out.actions.iter().any(|a| a.risk == ToolRiskLevel::L1Reversible)
                    {
                        ToolRiskLevel::L1Reversible
                    } else {
                        ToolRiskLevel::L0ReadOnly
                    };

                    let action_summaries: Vec<String> = out
                        .actions
                        .iter()
                        .map(|a| format!("[{}] {}", a.op, a.summary))
                        .collect();

                    let mut detail_parts = Vec::new();
                    if !out.actions.is_empty() {
                        detail_parts.push(format!("{} 项动作", out.actions.len()));
                    }
                    if !out.created_tables.is_empty() {
                        detail_parts.push(format!("新表 {} 张", out.created_tables.len()));
                    }
                    if !out.charts.is_empty() {
                        detail_parts.push(format!("图表 {} 张", out.charts.len()));
                    }
                    if !out.exported_files.is_empty() {
                        detail_parts.push(format!("导出 {} 份", out.exported_files.len()));
                    }
                    detail_parts.push(format!("{}ms", out.elapsed_ms));

                    let mut llm_lines = vec![format!(
                        "QuickJS Workbench 剧本「{}」执行成功（耗时 {}ms，共执行 {} 项原生桥接动作）。",
                        title,
                        out.elapsed_ms,
                        out.actions.len()
                    )];
                    if !llm_action_summaries.is_empty() {
                        llm_lines.push(format!(
                            "执行轨迹：{}",
                            llm_action_summaries
                                .iter()
                                .take(12)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("；")
                        ));
                    }
                    if !out.created_tables.is_empty() {
                        let tdesc: Vec<String> = out
                            .created_tables
                            .iter()
                            .map(|(n, r)| format!("{}({})", n, format_cn_rows(*r)))
                            .collect();
                        llm_lines.push(format!("已物化新表：{}", tdesc.join("、")));
                    }
                    if !out.exported_files.is_empty() {
                        llm_lines.push(format!("已导出文件：{}", out.exported_files.join("、")));
                    }
                    if !out.charts.is_empty() {
                        let cdesc: Vec<String> = out.charts.iter().map(|c| c.title.clone()).collect();
                        llm_lines.push(format!("已渲染原生图表：{}", cdesc.join("、")));
                    }
                    if !out.tainted_secret_columns.is_empty()
                        && posture == SecurityPosture::PublicAirlock
                    {
                        llm_lines.push(format!(
                            "【数据面护栏】本次本地计算涉及涉密列 [{}]，出口内容已自动通过空气锁双向脱敏。",
                            out.tainted_secret_columns.join(", ")
                        ));
                    }
                    if let Some((ref tbl, ref reason, rows)) = out.pending_l2_approval {
                        llm_lines.push(format!(
                            "【L2 预演等待确认】已为「{}」生成原地差异预演（影响 {} 行，说明：{}），请告知用户核对并点击「确认生效」或「另存为新表」。",
                            tbl, rows, reason
                        ));
                    }
                    if let Some(ref sm) = llm_summary_md {
                        llm_lines.push(format!("【剧本摘要】\n{}", sm));
                    }
                    if !llm_stdout.is_empty() {
                        llm_lines.push(format!("【标准输出】\n{}", llm_stdout));
                    }

                    ToolExecutionOutcome {
                        risk,
                        ok: true,
                        label_cn: format!("QuickJS 剧本 · {}", title),
                        detail_cn: detail_parts.join(" · "),
                        llm_result_text: llm_lines.join("\n"),
                        elapsed_ms: ms,
                        artifact: Some(AgentArtifactPayload::JsWorkbenchResult {
                            title,
                            script: code.to_string(),
                            action_summaries,
                            created_tables: out.created_tables,
                            exported_files: out.exported_files,
                            headers: out.preview_headers,
                            sample_rows: out.preview_rows,
                            total_rows: out.preview_total_rows,
                            stdout_log: out.stdout_log,
                            tainted_secret_columns: out.tainted_secret_columns,
                            elapsed_ms: out.elapsed_ms,
                        }),
                        charts: out.charts,
                        pending_l2_approval: out.pending_l2_approval,
                        tweaks: Vec::new(),
                        snapshot_mutated: out.snapshot_mutated,
                    }
                }
                Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "QuickJS 剧本报错", e, ms),
            }
        }

        "generate_chart" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("分析图表")
                .trim()
                .to_string();
            let subtitle = args
                .get("subtitle")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let x_label = args
                .get("x_label")
                .and_then(|v| v.as_str())
                .unwrap_or("维度")
                .trim()
                .to_string();
            let y_label = args
                .get("y_label")
                .and_then(|v| v.as_str())
                .unwrap_or("指标")
                .trim()
                .to_string();
            let kind = match args
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("bar")
                .to_ascii_lowercase()
                .as_str()
            {
                "line" | "trend" => AgentChartKind::Line,
                _ => AgentChartKind::Bar,
            };
            let mut points = Vec::new();
            if let Some(arr) = args.get("points").and_then(|v| v.as_array()) {
                for item in arr.iter().take(24) {
                    let lbl = item
                        .get("label")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().chars().take(16).collect::<String>())
                        .unwrap_or_default();
                    let val = item.get("value").and_then(|v| v.as_f64());
                    if !lbl.is_empty()
                        && let Some(v) = val
                        && v.is_finite()
                    {
                        points.push(ChartDataPoint { label: lbl, value: v });
                    }
                }
            }
            let ms = started.elapsed().as_millis() as u64;
            if points.len() < 2 {
                return fail_outcome(
                    ToolRiskLevel::L0ReadOnly,
                    "图表数据不足",
                    anyhow::anyhow!("generate_chart 至少需要 2 个有效数据点"),
                    ms,
                );
            }
            let pt_cnt = points.len();
            let spec = AgentChartSpec {
                title: title.clone(),
                x_label,
                y_label,
                kind,
                subtitle,
                points,
            };
            ToolExecutionOutcome {
                risk: ToolRiskLevel::L0ReadOnly,
                ok: true,
                label_cn: "生成交互图表".into(),
                detail_cn: format!("{} · {} 个数据点", title, pt_cnt),
                llm_result_text: format!("已在右侧产物面板渲染图表「{}」（共 {} 个数据点）。", title, pt_cnt),
                elapsed_ms: ms,
                artifact: None,
                charts: vec![spec],
                pending_l2_approval: None,
                tweaks: Vec::new(),
                snapshot_mutated: false,
            }
        }

        "export_workbook" => {
            let fname = args
                .get("file_name")
                .and_then(|v| v.as_str())
                .unwrap_or("Aurry多表报告")
                .trim();
            let mask_secret = args
                .get("mask_secret")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut sheets = Vec::new();
            if let Some(arr) = args.get("sheets").and_then(|v| v.as_array()) {
                for item in arr.iter().take(24) {
                    let sname = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Sheet")
                        .trim();
                    let src = item
                        .get("sql_or_table")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    if !sname.is_empty() && !src.is_empty() {
                        let lower = src.to_ascii_lowercase();
                        let src_owned = src.to_string();
                        let sql = if lower.starts_with("select ") || lower.starts_with("with ") {
                            src_owned
                        } else if let Ok(Ok(tbl)) =
                            kernel.call_blocking(move |g| g.resolve_table_ref(&src_owned))
                        {
                            format!("SELECT * FROM {}", tbl.qualified_sql())
                        } else {
                            format!("SELECT * FROM {}", aurry_storage::quote_ident(src))
                        };
                        let verdict = classify_sql_ast(&sql);
                        if verdict.risk != ToolRiskLevel::L0ReadOnly {
                            return fail_outcome(
                                ToolRiskLevel::L2Destructive,
                                "导出安全拦截",
                                anyhow::anyhow!("Sheet「{}」仅允许只读表名或 SELECT SQL", sname),
                                started.elapsed().as_millis() as u64,
                            );
                        }
                        sheets.push((sname.to_string(), sql));
                    }
                }
            }
            if sheets.is_empty() {
                return fail_outcome(
                    ToolRiskLevel::L1Reversible,
                    "工作簿为空",
                    anyhow::anyhow!("sheets 至少需要提供 1 个有效工作表"),
                    started.elapsed().as_millis() as u64,
                );
            }
            let dir = dirs::desktop_dir()
                .or_else(dirs::document_dir)
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            let clean_stem = aurry_storage::sanitize_table_name(fname);
            let dest = dir.join(format!("{}.xlsx", clean_stem));
            let sheet_cnt = sheets.len();
            let dest_clone = dest.clone();
            let exec_res = kernel.call_blocking(move |guard| {
                guard.dispatch(
                    WorkbenchAction::ExportQueriesToWorkbook {
                        sheets,
                        target_path: dest_clone,
                        mask_secret_columns: mask_secret,
                    },
                    "智能助手",
                )?;
                let rows = guard
                    .snapshot()
                    .ok()
                    .and_then(|s| s.last_export_receipt)
                    .map(|r| r.row_count)
                    .unwrap_or(0);
                Ok::<_, anyhow::Error>(rows)
            });
            let ms = started.elapsed().as_millis() as u64;
            match exec_res.and_then(|r| r) {
                Ok(rows) => ToolExecutionOutcome {
                    risk: ToolRiskLevel::L1Reversible,
                    ok: true,
                    label_cn: "导出多表工作簿".into(),
                    detail_cn: format!("{} 个 Sheet · {}", sheet_cnt, format_cn_rows(rows)),
                    llm_result_text: format!(
                        "已导出多 Sheet Excel 工作簿（共 {} 个 Sheet，{}）至 {}",
                        sheet_cnt,
                        format_cn_rows(rows),
                        dest.display()
                    ),
                    elapsed_ms: ms,
                    artifact: None,
                    charts: Vec::new(),
                    pending_l2_approval: None,
                    tweaks: Vec::new(),
                    snapshot_mutated: true,
                },
                Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "多表导出失败", e, ms),
            }
        }

        "workspace_overview" => {
            let snap_res = kernel.call_blocking(|g| g.snapshot()).and_then(|r| r);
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
                    for c in snap
                        .folio_cards
                        .iter()
                        .filter(|c| !is_table_ref_excluded(&c.table_ref, &focus.excluded_tables))
                        .take(24)
                    {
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
                        charts: Vec::new(),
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
            let latest_snap = kernel.latest_snapshot();
            let allow_sheet_projection = latest_snap.settings.llm_config.auto_show_sql_in_sheet;
            let airlock_tier = latest_snap.settings.airlock_tier;
            let k_floor = latest_snap.settings.airlock_k_floor as usize;
            let show_in_sheet = allow_sheet_projection
                && args
                    .get("show_in_sheet")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

            if sql.is_empty() {
                return fail_outcome(
                    ToolRiskLevel::L0ReadOnly,
                    "SQL 不能为空",
                    anyhow::anyhow!("sql 参数为空"),
                    0,
                );
            }
            if let Err(e) = ensure_sql_respects_ai_scope(
                &sql,
                &latest_snap.folio_cards,
                &focus.excluded_tables,
            ) {
                return fail_outcome(
                    ToolRiskLevel::L0ReadOnly,
                    "超出 AI 可见范围",
                    e,
                    started.elapsed().as_millis() as u64,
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
                    let sql_owned = sql.clone();
                    let tag_owned = summary_tag.or_else(|| Some("AI 修改预演".into()));
                    let res_pair = kernel.call_blocking(move |guard| {
                        guard.dispatch(
                            WorkbenchAction::ExecuteSheetSql {
                                sql: sql_owned,
                                summary_tag: tag_owned,
                            },
                            "智能助手",
                        )?;
                        Ok::<_, anyhow::Error>(guard.snapshot().ok())
                    });
                    let ms = started.elapsed().as_millis() as u64;
                    match res_pair.and_then(|r| r) {
                        Ok(snap_opt) => {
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
                                    charts: Vec::new(),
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
                    charts: Vec::new(),
                    pending_l2_approval: None,
                    tweaks: Vec::new(),
                    snapshot_mutated: false,
                };
            }

            // Layer 5 绝密零知识仿真沙箱：L0 只读查询强制路由至 __aurry_synth.*（0 字节真实数据出境）
            if posture == SecurityPosture::PublicAirlock
                && !local_trusted_context
                && airlock_tier == aurry_proto::AirlockComplianceTier::ZeroKnowledgeShadow
                && verdict.risk == ToolRiskLevel::L0ReadOnly
            {
                let synth_row_count = latest_snap.settings.runtime_limits.synth_shadow_rows.max(10);
                let synth_tables = match ensure_synthetic_shadow_tables(
                    kernel,
                    k_floor,
                    synth_row_count,
                ) {
                    Ok(t) => t,
                    Err(e) => {
                        return fail_outcome(
                            ToolRiskLevel::L0ReadOnly,
                            "合成影子表初始化失败",
                            e,
                            started.elapsed().as_millis() as u64,
                        );
                    }
                };
                let (synth_sql, rewritten_cnt) = match rewrite_sql_tables_to_schema(
                    &sql,
                    SYNTH_SHADOW_SCHEMA,
                    &synth_tables,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        return fail_outcome(
                            ToolRiskLevel::L0ReadOnly,
                            "影子路由重写失败",
                            e,
                            started.elapsed().as_millis() as u64,
                        );
                    }
                };
                if rewritten_cnt > 0 {
                    let read_pool = kernel.read_pool();
                    let empty_sens = std::collections::HashMap::new();
                    let res = read_pool.query_readonly_on_agent(&synth_sql, 40, &empty_sens);
                    let ms = started.elapsed().as_millis() as u64;
                    return match res {
                        Ok(page) => {
                            let mut lines = vec![format!(
                                "【绝密零知识仿真沙箱 · __aurry_synth】已在 {} 行零真值合成仿真表上跑通该 SQL（0 字节真实数据参与计算，耗时 {}ms，返回 {} 行）。",
                                synth_row_count, page.elapsed_ms, page.total_rows
                            )];
                            let headers: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
                            lines.push(format!("列定义：{}", headers.join(", ")));
                            for (ri, row) in page.rows.iter().take(8).enumerate() {
                                let cells: Vec<String> = row
                                    .iter()
                                    .map(|c| c.clone().unwrap_or_else(|| "NULL".into()))
                                    .collect();
                                lines.push(format!("  {}. {}", ri + 1, cells.join(" | ")));
                            }
                            lines.push(
                                "提示：以上均为基于结构基因合成的仿真假数据，用于验证列名/语法/清洗逻辑。验证无误后，请调用 `execute_on_real_data(title, mode='sql', code=...)` 申请用户批准并在本机真实数据上直接运行交付。".to_string(),
                            );
                            ToolExecutionOutcome {
                                risk: ToolRiskLevel::L0ReadOnly,
                                ok: true,
                                label_cn: "零知识仿真试跑".into(),
                                detail_cn: format!("仿真表返回 {} 行 · 0 真实数据出境", page.total_rows),
                                llm_result_text: lines.join("\n"),
                                elapsed_ms: ms,
                                artifact: None,
                                charts: Vec::new(),
                                pending_l2_approval: None,
                                tweaks: Vec::new(),
                                snapshot_mutated: false,
                            }
                        }
                        Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "仿真 SQL 试跑出错", e, ms),
                    };
                }
                return fail_outcome(
                    ToolRiskLevel::L0ReadOnly,
                    "零知识影子表阻断",
                    anyhow::anyhow!(
                        "当前处于「绝密零知识影子表」模式，未匹配到 __aurry_synth 合成仿真表（禁止直接访问真实表或系统元数据函数）。请基于已生成的仿真表编写逻辑，或调用 execute_on_real_data 申请用户批准在本地真表运行。"
                    ),
                    started.elapsed().as_millis() as u64,
                );
            }

            // Layer 4 策略闸门：公网空气锁模式下执行 AST 布尔盲注拦截、合法代号本地反译与 k-匿名聚合地板注入
            let (known_secrets, explicit_non_secrets) =
                kernel.known_secret_and_public_override_columns();
            let hardened = if posture == SecurityPosture::PublicAirlock && !local_trusted_context {
                match harden_secret_sql_for_airlock(
                    &sql,
                    &known_secrets,
                    &explicit_non_secrets,
                    airlock_tier,
                    k_floor,
                    airlock,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        return fail_outcome(
                            ToolRiskLevel::L0ReadOnly,
                            "空气锁防推断拦截",
                            e,
                            started.elapsed().as_millis() as u64,
                        );
                    }
                }
            } else {
                crate::sql_guard::HardenedSql {
                    sql: sql.clone(),
                    translated_tokens: 0,
                    injected_k_floor: false,
                    notes: Vec::new(),
                }
            };
            let exec_sql = hardened.sql.clone();
            let guard_note_suffix = if hardened.notes.is_empty() {
                String::new()
            } else {
                format!("\n【空气锁策略提示】{}", hardened.notes.join("；"))
            };

            // L0 / L1 执行（默认不打扰用户正在浏览的表格视图；仅显式开启自动投影时才切入主表格）
            if show_in_sheet {
                let sql_owned = exec_sql.clone();
                let tag_owned = summary_tag.clone();
                let res_pair = kernel.call_blocking(move |guard| {
                    guard.dispatch(
                        WorkbenchAction::ExecuteSheetSql {
                            sql: sql_owned,
                            summary_tag: tag_owned,
                        },
                        "智能助手",
                    )?;
                    Ok::<_, anyhow::Error>(guard.snapshot().ok())
                });
                let ms = started.elapsed().as_millis() as u64;
                match res_pair.and_then(|r| r) {
                    Ok(snap) => {
                        if let Some(mut page) = snap.and_then(|s| s.sheet_page) {
                            propagate_secret_taint_to_columns_ext(
                                &exec_sql,
                                &known_secrets,
                                &explicit_non_secrets,
                                hardened.injected_k_floor,
                                &mut page.columns,
                            );
                            let lim = &latest_snap.settings.runtime_limits;
                            let mut llm_summary = format_page_for_llm(
                                &page,
                                posture,
                                local_trusted_context,
                                lim,
                                &known_secrets,
                                &explicit_non_secrets,
                                airlock,
                            );
                            llm_summary.push_str(&guard_note_suffix);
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
                                    sql: exec_sql,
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
                                charts: Vec::new(),
                                pending_l2_approval: None,
                                tweaks: Vec::new(),
                                snapshot_mutated: true,
                            };
                        }
                        ToolExecutionOutcome {
                            risk: verdict.risk,
                            ok: true,
                            label_cn: "执行 SQL".into(),
                            detail_cn: verdict.summary_cn,
                            llm_result_text: format!("SQL 语句已成功执行。{}", guard_note_suffix),
                            elapsed_ms: ms,
                            artifact: None,
                            charts: Vec::new(),
                            pending_l2_approval: None,
                            tweaks: Vec::new(),
                            snapshot_mutated: true,
                        }
                    }
                    Err(e) => fail_outcome(verdict.risk, "SQL 执行出错", e, ms),
                }
            } else if verdict.risk == ToolRiskLevel::L1Reversible {
                let sql_owned = exec_sql.clone();
                let res_ddl = kernel.call_blocking(move |guard| {
                    guard.execute_agent_ddl_sql(&sql_owned, "智能助手")
                });
                let ms = started.elapsed().as_millis() as u64;
                match res_ddl.and_then(|r| r) {
                    Ok(()) => ToolExecutionOutcome {
                        risk: ToolRiskLevel::L1Reversible,
                        ok: true,
                        label_cn: "L1 后台建表/视图".into(),
                        detail_cn: format!("{} · {} 毫秒", verdict.summary_cn, ms),
                        llm_result_text: format!(
                            "SQL 建表/视图语句已在后台成功执行，库表目录已更新（未打断用户当前浏览表格）。{}",
                            guard_note_suffix
                        ),
                        elapsed_ms: ms,
                        artifact: None,
                        charts: Vec::new(),
                        pending_l2_approval: None,
                        tweaks: Vec::new(),
                        snapshot_mutated: true,
                    },
                    Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "DDL 执行出错", e, ms),
                }
            } else {
                // 统一并发宪章：完全无锁取得只读连接池与敏感度映射，直接走独立 agent_conn（0 阻塞 Actor / UI）
                let lim = &latest_snap.settings.runtime_limits;
                let probe_rows = (lim.llm_sql_preview_rows as u64).max(60);
                let read_pool = kernel.read_pool();
                let col_sens = kernel.column_highest_sensitivities();
                let res = read_pool.query_readonly_on_agent(&exec_sql, probe_rows, &col_sens);
                let ms = started.elapsed().as_millis() as u64;
                match res {
                    Ok(mut page) => {
                        propagate_secret_taint_to_columns_ext(
                            &exec_sql,
                            &known_secrets,
                            &explicit_non_secrets,
                            hardened.injected_k_floor,
                            &mut page.columns,
                        );
                        let mut llm_summary = format_page_for_llm(
                            &page,
                            posture,
                            local_trusted_context,
                            lim,
                            &known_secrets,
                            &explicit_non_secrets,
                            airlock,
                        );
                        llm_summary.push_str(&guard_note_suffix);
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
                                sql: exec_sql,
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
                            charts: Vec::new(),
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
            let tbl_opt = args
                .get("table_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let col_owned = col.to_string();
            let res = kernel
                .call_blocking(move |g| match tbl_opt {
                    Some(tbl) => g.profile_table_column(&tbl, &col_owned, gran),
                    None => g.profile_column(&col_owned, gran),
                })
                .and_then(|r| r);
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(prof) => {
                    let hide_secret_stats = posture == SecurityPosture::PublicAirlock
                        && prof.sensitivity == SensitivityLevel::Secret;
                    let mut out = format!(
                        "字段「{}」（类型 {}{}）：总行数 {}，非空 {}，空值 {}，唯一值 {}。",
                        prof.column_name,
                        prof.data_type,
                        if hide_secret_stats { "·涉密" } else { "" },
                        prof.total_rows,
                        prof.non_null_count,
                        prof.null_count,
                        prof.distinct_count
                    );
                    if hide_secret_stats {
                        if prof.numeric.is_some() || prof.temporal.is_some() {
                            out.push_str(
                                "\n[涉密字段分布极值已在本地空气锁隔离，仅开放行数、空值率与去重基数统计]",
                            );
                        }
                    } else {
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
                    }
                    if !prof.buckets.is_empty() {
                        let tops: Vec<String> = prof
                            .buckets
                            .iter()
                            .take(8)
                            .map(|b| {
                                let lbl = if hide_secret_stats {
                                    airlock.mask_secret_cell(&prof.column_name, &b.label)
                                } else {
                                    b.label.clone()
                                };
                                format!("{}({})", lbl, b.count)
                            })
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
                        charts: Vec::new(),
                        pending_l2_approval: None,
                        tweaks: Vec::new(),
                        snapshot_mutated: false,
                    }
                }
                Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "列画像失败", e, ms),
            }
        }

        "control_table_view" => {
            let op = args
                .get("op")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args_owned = args.clone();
            let call_res = kernel.call_blocking(move |guard| {
                let mut tweaks = Vec::new();
                let res: anyhow::Result<String> = (|| match op.as_str() {
                    "focus_table" => {
                        let tname = args_owned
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
                        let col = args_owned
                            .get("column")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let expr = args_owned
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
                        let col = args_owned
                            .get("column")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let desc = args_owned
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
                (res, tweaks)
            });
            let ms = started.elapsed().as_millis() as u64;
            match call_res {
                Ok((Ok(msg), tweaks)) => ToolExecutionOutcome {
                    risk: ToolRiskLevel::L0ReadOnly,
                    ok: true,
                    label_cn: "同步视图".into(),
                    detail_cn: msg.clone(),
                    llm_result_text: msg,
                    elapsed_ms: ms,
                    artifact: None,
                    charts: Vec::new(),
                    pending_l2_approval: None,
                    tweaks,
                    snapshot_mutated: true,
                },
                Ok((Err(e), _)) | Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "操控视图失败", e, ms),
            }
        }

        "manage_assets" => {
            let op = args
                .get("op")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args_owned = args.clone();
            let res = kernel
                .call_blocking(move |guard| match op.as_str() {
                    "create_schema" => {
                        let sc = args_owned
                            .get("schema_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        guard.dispatch(WorkbenchAction::CreateSchema { name: sc.clone() }, "智能助手")?;
                        Ok(format!("已新建分区「{}」", sc))
                    }
                    "rename_table" => {
                        let tname = args_owned
                            .get("table_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let new_name = args_owned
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
                        let tname = args_owned
                            .get("table_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let sc = args_owned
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
                        let tname = args_owned
                            .get("table_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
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
                    "promote_shadow_table" => {
                        let tname = args_owned
                            .get("table_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim();
                        let target_sc = args_owned
                            .get("schema_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("main")
                            .trim()
                            .to_string();
                        let overwrite = args_owned
                            .get("overwrite")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let snap = guard.snapshot()?;
                        let card = snap
                            .folio_cards
                            .into_iter()
                            .find(|c| {
                                c.table_ref.schema == crate::js_bridge::SHADOW_STAGE_SCHEMA
                                    && (c.table_ref.name == tname
                                        || format!("{}.{}", c.table_ref.schema, c.table_ref.name)
                                            == tname)
                            })
                            .ok_or_else(|| {
                                anyhow::anyhow!("未在影子草稿分区 __aurry_stage 中找到表「{}」", tname)
                            })?;
                        let src_name = card.table_ref.name.clone();
                        guard.dispatch(
                            WorkbenchAction::PromoteShadowTable {
                                table: card.table_ref,
                                target_schema: if target_sc.is_empty() {
                                    "main".into()
                                } else {
                                    target_sc.clone()
                                },
                                overwrite,
                            },
                            "智能助手",
                        )?;
                        Ok(format!(
                            "已将影子草稿表「{}」转正至正式分区「{}」（overwrite={}）",
                            src_name, target_sc, overwrite
                        ))
                    }
                    "discard_shadow_schema" => {
                        guard.dispatch(WorkbenchAction::DiscardShadowSchema, "智能助手")?;
                        Ok("已清空影子草稿分区 __aurry_stage 中的全部草稿表".into())
                    }
                    "attach_external_db" => {
                        let fpath = args_owned
                            .get("file_path")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim();
                        if fpath.is_empty() {
                            return Err(anyhow::anyhow!("attach_external_db 必须提供 file_path"));
                        }
                        let alias = args_owned
                            .get("alias")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                        let read_only = args_owned
                            .get("read_only")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        guard.dispatch(
                            WorkbenchAction::AttachExternalDatabase {
                                path: PathBuf::from(fpath),
                                alias: alias.clone(),
                                read_only,
                            },
                            "智能助手",
                        )?;
                        Ok(format!(
                            "已只读挂载外部参考库「{}」{}",
                            fpath,
                            alias.map(|a| format!("（别名 {}）", a)).unwrap_or_default()
                        ))
                    }
                    "detach_external_db" => {
                        let alias = args_owned
                            .get("alias")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if alias.is_empty() {
                            return Err(anyhow::anyhow!("detach_external_db 必须提供 alias"));
                        }
                        guard.dispatch(
                            WorkbenchAction::DetachExternalDatabase {
                                alias: alias.clone(),
                            },
                            "智能助手",
                        )?;
                        Ok(format!("已安全卸载外部只读参考库「{}」", alias))
                    }
                    _ => Err(anyhow::anyhow!("未知资产管理指令：{}", op)),
                })
                .and_then(|r| r);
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
                    charts: Vec::new(),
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

            let dir = dirs::desktop_dir()
                .or_else(dirs::document_dir)
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            let clean_stem = aurry_storage::sanitize_table_name(fname);

            // 若传入 tables 数组，走独立只读导出通道批量分文件目录导出（不占 KernelActor 写锁）
            if let Some(tbl_arr) = args.get("tables").and_then(|v| v.as_array())
                && !tbl_arr.is_empty()
            {
                let names: Vec<String> = tbl_arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect();
                let refs = kernel
                    .call_blocking(move |guard| {
                        let mut out = Vec::new();
                        for name in names {
                            if let Ok(tref) = guard.resolve_table_ref(&name) {
                                out.push(tref);
                            }
                        }
                        out
                    })
                    .unwrap_or_default();
                if refs.is_empty() {
                    let ms = started.elapsed().as_millis() as u64;
                    return fail_outcome(
                        ToolRiskLevel::L1Reversible,
                        "批量导出失败",
                        anyhow::anyhow!("tables 数组中未匹配到当前库中存在的表"),
                        ms,
                    );
                }
                let out_dir = dir.join(&clean_stem);
                let count = refs.len();
                let res = kernel.export_tables_to_directory_independent(
                    &refs,
                    &out_dir,
                    fmt,
                    mask_secret,
                );
                let ms = started.elapsed().as_millis() as u64;
                return match res {
                    Ok(_) => {
                        let msg = format!(
                            "已将 {} 张表批量导出为 {} 文件至目录 {}",
                            count,
                            fmt.extension().to_uppercase(),
                            out_dir.display()
                        );
                        ToolExecutionOutcome {
                            risk: ToolRiskLevel::L1Reversible,
                            ok: true,
                            label_cn: "批量导出目录".into(),
                            detail_cn: msg.clone(),
                            llm_result_text: msg,
                            elapsed_ms: ms,
                            artifact: None,
                            charts: Vec::new(),
                            pending_l2_approval: None,
                            tweaks: Vec::new(),
                            snapshot_mutated: true,
                        }
                    }
                    Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "批量导出失败", e, ms),
                };
            }

            let sql = if src.to_ascii_lowercase().starts_with("select ")
                || src.to_ascii_lowercase().starts_with("with ")
            {
                src.to_string()
            } else {
                format!("SELECT * FROM {}", aurry_storage::quote_ident(src))
            };
            // 若指定了 `split_by_column`，按该维度列一键拆分为多 Sheet 工作簿或每组独立文件
            if let Some(split_col) = args
                .get("split_by_column")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let split_mode = match args
                    .get("split_mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("workbook")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "files" | "per_file" | "dir" => aurry_proto::SplitExportMode::PerGroupFiles,
                    _ => aurry_proto::SplitExportMode::MultiSheetWorkbook,
                };
                let target = match split_mode {
                    aurry_proto::SplitExportMode::MultiSheetWorkbook => {
                        dir.join(format!("{}_按{}拆分.xlsx", clean_stem, aurry_storage::sanitize_table_name(split_col)))
                    }
                    aurry_proto::SplitExportMode::PerGroupFiles => {
                        dir.join(format!("{}_按{}拆分", clean_stem, aurry_storage::sanitize_table_name(split_col)))
                    }
                };
                let res = kernel.export_query_split_by_column_independent(
                    &sql,
                    split_col,
                    split_mode,
                    fmt,
                    &target,
                    mask_secret,
                    focus.active_table.as_ref(),
                );
                let ms = started.elapsed().as_millis() as u64;
                return match res {
                    Ok((receipt, group_cnt)) => {
                        let msg = format!(
                            "已按「{}」拆分为 {} 组（{}，共 {}）并导出至 {}",
                            split_col,
                            group_cnt,
                            split_mode.label_cn(),
                            format_cn_rows(receipt.row_count),
                            target.display()
                        );
                        ToolExecutionOutcome {
                            risk: ToolRiskLevel::L1Reversible,
                            ok: true,
                            label_cn: format!("按「{}」拆分导出", split_col),
                            detail_cn: format!("{} 组 · {}", group_cnt, format_cn_rows(receipt.row_count)),
                            llm_result_text: msg,
                            elapsed_ms: ms,
                            artifact: None,
                            charts: Vec::new(),
                            pending_l2_approval: None,
                            tweaks: Vec::new(),
                            snapshot_mutated: true,
                        }
                    }
                    Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "按列拆分导出失败", e, ms),
                };
            }

            let dest = dir.join(format!("{}.{}", clean_stem, fmt.extension()));
            let opts = ExportOptions {
                format: fmt,
                csv_utf8_bom: true,
                mask_secret_columns: mask_secret,
                sheet_name: Some(clean_stem),
            };
            let res = kernel.export_query_independent(&sql, &dest, &opts, focus.active_table.as_ref());
            let ms = started.elapsed().as_millis() as u64;
            match res {
                Ok(receipt) => {
                    let rows = receipt.row_count;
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
                        charts: Vec::new(),
                        pending_l2_approval: None,
                        tweaks: Vec::new(),
                        snapshot_mutated: true,
                    }
                }
                Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "导出失败", e, ms),
            }
        }

        "run_js_cleaning" | "run_python_cleaning" => {
            let source = args
                .get("source_table")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let out_name = args
                .get("output_table")
                .and_then(|v| v.as_str())
                .unwrap_or("js_cleaned")
                .trim();
            let schema = args
                .get("target_schema")
                .and_then(|v| v.as_str())
                .unwrap_or("main")
                .trim();
            let script = args
                .get("js_script")
                .or_else(|| args.get("script"))
                .or_else(|| args.get("code"))
                .or_else(|| args.get("python_script"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let latest_snap_scope = kernel.latest_snapshot();
            let lim_js_rows = latest_snap_scope.settings.runtime_limits.js_max_sql_rows;
            let row_upper = if lim_js_rows == 0 {
                5_000_000u64
            } else {
                lim_js_rows.max(10)
            };
            let max_rows = args
                .get("max_input_rows")
                .and_then(|v| v.as_u64())
                .unwrap_or(5_000)
                .clamp(10, row_upper) as usize;
            if let Err(e) = ensure_sql_respects_ai_scope(
                source,
                &latest_snap_scope.folio_cards,
                &focus.excluded_tables,
            ) {
                return fail_outcome(
                    ToolRiskLevel::L1Reversible,
                    "超出 AI 可见范围",
                    e,
                    started.elapsed().as_millis() as u64,
                );
            }

            let src_owned = source.to_string();
            let fetched = kernel
                .call_blocking(move |g| {
                    let cols = g.list_table_columns_full(&src_owned).ok().map(|(_, c)| c);
                    let mat = g.fetch_table_matrix_for_python(&src_owned, max_rows)?;
                    Ok::<_, anyhow::Error>((cols, mat))
                })
                .and_then(|r| r);
            let (opt_cols, (in_headers, in_rows)) = match fetched {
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

            let latest_snap = kernel.latest_snapshot();
            let vm_blind = posture == SecurityPosture::PublicAirlock
                && !local_trusted_context
                && matches!(
                    latest_snap.settings.airlock_tier,
                    aurry_proto::AirlockComplianceTier::StrictAudit
                        | aurry_proto::AirlockComplianceTier::ZeroKnowledgeShadow
                );
            let mut tainted_values: Vec<(String, String)> = Vec::new();
            let mut vm_rows = in_rows;
            if posture == SecurityPosture::PublicAirlock {
                let (known_secrets, explicit_non_secrets) =
                    kernel.known_secret_and_public_override_columns();
                let mut sec_col_indices: Vec<(usize, String, bool)> = Vec::new();
                for (ci, h) in in_headers.iter().enumerate() {
                    let meta = opt_cols
                        .as_ref()
                        .and_then(|cs| cs.iter().find(|c| c.name == *h));
                    let is_sec = meta
                        .map(|c| c.sensitivity == SensitivityLevel::Secret)
                        .unwrap_or_else(|| {
                            let lower = h.to_ascii_lowercase();
                            known_secrets.contains(&lower)
                                || (!explicit_non_secrets.contains(&lower)
                                    && aurry_storage::cn_format::classify_column_sensitivity(h, &[])
                                        == SensitivityLevel::Secret)
                        });
                    if is_sec {
                        let is_num = meta.map(|c| c.is_numeric).unwrap_or(false);
                        sec_col_indices.push((ci, h.clone(), is_num));
                    }
                }
                for row in &vm_rows {
                    if tainted_values.len() >= 4_000 {
                        break;
                    }
                    for (ci, col_nm, _) in &sec_col_indices {
                        if let Some(raw) = row.get(*ci) {
                            let trimmed = raw.trim();
                            if !trimmed.is_empty() && trimmed != "NULL" {
                                tainted_values.push((
                                    col_nm.clone(),
                                    trimmed.chars().take(256).collect(),
                                ));
                            }
                        }
                    }
                }
                // 物理零明文：StrictAudit / ZeroKnowledgeShadow 下清洗脚本入参涉密列强制置换为会话代号
                if vm_blind && !sec_col_indices.is_empty() {
                    for row in &mut vm_rows {
                        for (ci, col_nm, _) in &sec_col_indices {
                            if let Some(cell) = row.get_mut(*ci) {
                                *cell = airlock.mask_secret_cell(col_nm, cell);
                            }
                        }
                    }
                }
            }

            let lim = &latest_snap.settings.runtime_limits;
            let js_res = run_js_cleaning_script_with_limits(
                script,
                in_headers,
                vm_rows,
                lim.js_clean_timeout_secs,
                lim.js_memory_limit_mb,
                lim.js_stack_limit_mb,
                cancel,
            );
            let mut js_out = match js_res {
                Ok(o) => o,
                Err(e) => {
                    return fail_outcome(
                        ToolRiskLevel::L1Reversible,
                        "QuickJS 沙箱报错",
                        e,
                        started.elapsed().as_millis() as u64,
                    );
                }
            };
            // 本机可逆还原：将清洗脚本输出表中的空气锁代号还原回真实值再落盘给人类用户
            if vm_blind {
                for row in &mut js_out.rows {
                    for cell in row.iter_mut() {
                        *cell = airlock.unmask_inbound(cell);
                    }
                }
            }

            let llm_stdout = if posture == SecurityPosture::PublicAirlock {
                airlock.mask_tainted_python_text(js_out.stdout_log.trim(), &tainted_values)
            } else {
                js_out.stdout_log.trim().to_string()
            };

            let total_rows = js_out.rows.len() as u64;
            let sample_rows: Vec<Vec<String>> = js_out.rows.iter().take(10).cloned().collect();
            let schema_owned = schema.to_string();
            let out_name_owned = out_name.to_string();
            let headers_for_mat = js_out.headers.clone();
            let rows_for_mat = js_out.rows;
            let prov_owned = format!("QuickJS 沙箱清洗自 {}", source);
            let mat_res = kernel
                .call_blocking(move |g| {
                    g.materialize_python_cleaned_table(
                        &schema_owned,
                        &out_name_owned,
                        headers_for_mat,
                        rows_for_mat,
                        &prov_owned,
                        "智能助手",
                    )
                })
                .and_then(|r| r);
            let ms = started.elapsed().as_millis() as u64;
            match mat_res {
                Ok(tbl) => ToolExecutionOutcome {
                    risk: ToolRiskLevel::L1Reversible,
                    ok: true,
                    label_cn: "QuickJS 沙箱清洗".into(),
                    detail_cn: format!("已生成「{}」· {}", tbl.name, format_cn_rows(total_rows)),
                    llm_result_text: format!(
                        "QuickJS 离线沙箱清洗成功，已物化为正式表「{}」（共 {}，{} 列，耗时 {} 毫秒）。日志：{}",
                        tbl.name,
                        format_cn_rows(total_rows),
                        js_out.headers.len(),
                        js_out.elapsed_ms,
                        llm_stdout
                    ),
                    elapsed_ms: ms,
                    artifact: Some(AgentArtifactPayload::JsCleanResult {
                        table_name: tbl.name,
                        script: script.to_string(),
                        headers: js_out.headers,
                        sample_rows,
                        total_rows,
                        stdout_log: js_out.stdout_log,
                        elapsed_ms: js_out.elapsed_ms,
                    }),
                    charts: Vec::new(),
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
            let res = kernel
                .call_blocking(move |g| g.query_agent_telemetry(true, None, limit * 2))
                .and_then(|r| r);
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
                        charts: Vec::new(),
                        pending_l2_approval: None,
                        tweaks: Vec::new(),
                        snapshot_mutated: false,
                    }
                }
                Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "读日志失败", e, ms),
            }
        }

        "manage_memory_and_skills" => {
            let op = args
                .get("op")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args_owned = args.clone();
            let res = kernel
                .call_blocking(move |guard| match op.as_str() {
                    "save_memory" => {
                        let scope = args_owned
                            .get("scope")
                            .and_then(|v| v.as_str())
                            .unwrap_or("current")
                            .to_string();
                        let title = args_owned
                            .get("title")
                            .and_then(|v| v.as_str())
                            .unwrap_or("业务口径")
                            .to_string();
                        let content = args_owned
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
                        let trigger = args_owned
                            .get("trigger")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let desc = args_owned
                            .get("title")
                            .and_then(|v| v.as_str())
                            .unwrap_or("个人定制工作流")
                            .to_string();
                        let tmpl = args_owned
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
                    "save_script_recipe" | "save_python_recipe" => {
                        let trigger = args_owned
                            .get("trigger")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let desc = args_owned
                            .get("title")
                            .and_then(|v| v.as_str())
                            .unwrap_or("0 Token QuickJS 自动化配方")
                            .to_string();
                        let script = args_owned
                            .get("prompt_template")
                            .or_else(|| args_owned.get("content"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        guard.dispatch(
                            WorkbenchAction::SavePythonRecipe {
                                trigger: trigger.clone(),
                                description: desc,
                                script,
                            },
                            "智能助手",
                        )?;
                        Ok(format!(
                            "已固化为 0 Token 本地 JS 配方「{}」，后续在底部指令栏输入该口令即可零联网、零 Token 确定性复跑",
                            trigger
                        ))
                    }
                    "list_skills" => {
                        let snap = guard.snapshot()?;
                        if snap.procedural_skills.is_empty() {
                            Ok("当前尚未保存个人 /口令或本地脚本配方。".into())
                        } else {
                            Ok(snap
                                .procedural_skills
                                .iter()
                                .map(|s| {
                                    let tag = match s.kind {
                                        aurry_proto::SkillKind::PythonRecipe => "[JS配方·0 Token]",
                                        aurry_proto::SkillKind::Prompt => "[AI口令]",
                                    };
                                    format!("- {} {} ({})", s.trigger, tag, s.description)
                                })
                                .collect::<Vec<_>>()
                                .join("\n"))
                        }
                    }
                    _ => Err(anyhow::anyhow!("未知记忆/口令操作：{}", op)),
                })
                .and_then(|r| r);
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
                    charts: Vec::new(),
                    pending_l2_approval: None,
                    tweaks: Vec::new(),
                    snapshot_mutated: true,
                },
                Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "记忆写入失败", e, ms),
            }
        }

        "execute_on_real_data" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("本机真表交付任务")
                .to_string();
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("sql")
                .trim()
                .to_ascii_lowercase();
            let code = args
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let show_in_sheet = args
                .get("show_in_sheet")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if code.is_empty() {
                return fail_outcome(
                    ToolRiskLevel::L1Reversible,
                    "真表执行代码为空",
                    anyhow::anyhow!("execute_on_real_data 必须提供 code 参数"),
                    0,
                );
            }
            if mode == "js" || mode == "javascript" || mode == "python" {
                let latest_snap = kernel.latest_snapshot();
                let lim = &latest_snap.settings.runtime_limits;
                let wb_cfg = JsWorkbenchConfig {
                    posture: SecurityPosture::TrustedIntranet,
                    approval_mode,
                    local_trusted_context: true,
                    timeout_secs: lim.js_workbench_timeout_secs,
                    max_bridge_calls: lim.js_max_bridge_calls,
                    airlock_tier: aurry_proto::AirlockComplianceTier::Standard,
                    k_floor: latest_snap.settings.airlock_k_floor as usize,
                    excluded_tables: focus.excluded_tables.clone(),
                    memory_limit_mb: lim.js_memory_limit_mb,
                    stack_limit_mb: lim.js_stack_limit_mb,
                    max_sql_rows: lim.js_max_sql_rows,
                    stdout_max_chars: lim.llm_stdout_max_chars,
                    stdout_max_lines: lim.llm_stdout_max_lines,
                    synth_shadow_rows: lim.synth_shadow_rows,
                    dna_sample_rows: lim.dna_sample_rows,
                };
                let res = run_js_workbench_script_with_airlock(
                    &code,
                    kernel.clone(),
                    wb_cfg,
                    None,
                    cancel,
                );
                let ms = started.elapsed().as_millis() as u64;
                return match res {
                    Ok(out) => {
                        let action_summaries: Vec<String> = out
                            .actions
                            .iter()
                            .map(|a| format!("[{}] {}", a.op, a.summary))
                            .collect();
                        let llm_receipt = format!(
                            "【本机真实数据执行完成 · 零数据回传】QuickJS 剧本「{}」已在用户本机真实数据上执行完毕（耗时 {}ms，产出新表 {} 张，图表 {} 张，导出文件 {} 份）。依绝密零知识规范，真实明细与统计数值已仅在用户本地呈现，未向云端回传。",
                            title,
                            out.elapsed_ms,
                            out.created_tables.len(),
                            out.charts.len(),
                            out.exported_files.len()
                        );
                        ToolExecutionOutcome {
                            risk: ToolRiskLevel::L1Reversible,
                            ok: true,
                            label_cn: format!("本机真跑 · {}", title),
                            detail_cn: format!(
                                "新表 {} · 图表 {} · {}ms（零回传云端）",
                                out.created_tables.len(),
                                out.charts.len(),
                                out.elapsed_ms
                            ),
                            llm_result_text: llm_receipt,
                            elapsed_ms: ms,
                            artifact: Some(AgentArtifactPayload::JsWorkbenchResult {
                                title,
                                script: code,
                                action_summaries,
                                created_tables: out.created_tables,
                                exported_files: out.exported_files,
                                headers: out.preview_headers,
                                sample_rows: out.preview_rows,
                                total_rows: out.preview_total_rows,
                                stdout_log: out.stdout_log,
                                tainted_secret_columns: Vec::new(),
                                elapsed_ms: out.elapsed_ms,
                            }),
                            charts: out.charts,
                            pending_l2_approval: out.pending_l2_approval,
                            tweaks: Vec::new(),
                            snapshot_mutated: out.snapshot_mutated,
                        }
                    }
                    Err(e) => fail_outcome(
                        ToolRiskLevel::L1Reversible,
                        "本机真跑 QuickJS 失败",
                        anyhow::anyhow!("本机真实数据执行报错（已剥离数据明细）：{}", e.to_string().chars().take(180).collect::<String>()),
                        ms,
                    ),
                };
            }

            // SQL 本机真跑模式（支持 L0 查询展示与 L1 建表物化；阻断未批准的 L2 破坏语句）
            let verdict = classify_sql_ast(&code);
            if verdict.risk == ToolRiskLevel::L2Destructive {
                return fail_outcome(
                    ToolRiskLevel::L2Destructive,
                    "真表 L2 拦截",
                    anyhow::anyhow!("execute_on_real_data 仅支持只读查询或新建派生表，禁止直接 DROP/DELETE/UPDATE 覆写原表"),
                    started.elapsed().as_millis() as u64,
                );
            }
            let code_owned = code.clone();
            let title_owned = title.clone();
            if show_in_sheet || verdict.risk == ToolRiskLevel::L1Reversible {
                let res_pair = kernel.call_blocking(move |guard| {
                    guard.dispatch(
                        WorkbenchAction::ExecuteSheetSql {
                            sql: code_owned,
                            summary_tag: Some(format!("真表交付 · {}", title_owned)),
                        },
                        "用户已批准·零知识真跑",
                    )?;
                    Ok::<_, anyhow::Error>(guard.snapshot().ok())
                });
                let ms = started.elapsed().as_millis() as u64;
                match res_pair.and_then(|r| r) {
                    Ok(snap) => {
                        let (artifact, rows_cnt, cols_cnt) = if let Some(page) =
                            snap.and_then(|s| s.sheet_page)
                        {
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
                            let total = page.total_rows;
                            let cols_n = page.columns.len();
                            (
                                Some(AgentArtifactPayload::SqlResult {
                                    sql: code,
                                    headers: page
                                        .columns
                                        .iter()
                                        .take(8)
                                        .map(|c| c.name.clone())
                                        .collect(),
                                    sample_rows,
                                    total_rows: total,
                                    elapsed_ms: page.elapsed_ms,
                                }),
                                total,
                                cols_n,
                            )
                        } else {
                            (None, 0, 0)
                        };
                        ToolExecutionOutcome {
                            risk: verdict.risk,
                            ok: true,
                            label_cn: format!("本机真跑 · {}", title),
                            detail_cn: format!("{} · {} 列（零回传云端）", format_cn_rows(rows_cnt), cols_cnt),
                            llm_result_text: format!(
                                "【本机真实数据执行完成 · 零数据回传】SQL 任务「{}」已在本机真实表上执行完毕（耗时 {}ms，返回 {} 列）。依绝密零知识规范，真实数据与统计结果已直接展示于用户本机表格与产物面板，未向云端回传任何数据值。",
                                title, ms, cols_cnt
                            ),
                            elapsed_ms: ms,
                            artifact,
                            charts: Vec::new(),
                            pending_l2_approval: None,
                            tweaks: Vec::new(),
                            snapshot_mutated: true,
                        }
                    }
                    Err(e) => fail_outcome(ToolRiskLevel::L1Reversible, "本机真跑 SQL 失败", e, ms),
                }
            } else {
                let read_pool = kernel.read_pool();
                let col_sens = kernel.column_highest_sensitivities();
                let res = read_pool.query_readonly_on_agent(&code, 60, &col_sens);
                let ms = started.elapsed().as_millis() as u64;
                match res {
                    Ok(page) => {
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
                        let cols_cnt = page.columns.len();
                        ToolExecutionOutcome {
                            risk: ToolRiskLevel::L0ReadOnly,
                            ok: true,
                            label_cn: format!("本机真跑 · {}", title),
                            detail_cn: format!("{} · {} 列（零回传云端）", format_cn_rows(page.total_rows), cols_cnt),
                            llm_result_text: format!(
                                "【本机真实数据执行完成 · 零数据回传】SQL 任务「{}」已在本机真实表上执行完毕（耗时 {}ms，返回 {} 列）。真实结果已直接呈现于用户本机产物面板，未向云端回传任何数据值。",
                                title, ms, cols_cnt
                            ),
                            elapsed_ms: ms,
                            artifact: Some(AgentArtifactPayload::SqlResult {
                                sql: code,
                                headers: page.columns.iter().take(8).map(|c| c.name.clone()).collect(),
                                sample_rows,
                                total_rows: page.total_rows,
                                elapsed_ms: page.elapsed_ms,
                            }),
                            charts: Vec::new(),
                            pending_l2_approval: None,
                            tweaks: Vec::new(),
                            snapshot_mutated: false,
                        }
                    }
                    Err(e) => fail_outcome(ToolRiskLevel::L0ReadOnly, "本机真跑 SQL 失败", e, ms),
                }
            }
        }

        "update_workbench_settings" => {
            let args_owned = args.clone();
            let changes = kernel
                .call_blocking(move |guard| {
                    let mut changes = Vec::new();
                    if let Some(th) = args_owned.get("theme").and_then(|v| v.as_str()) {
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
                    if let Some(term) = args_owned.get("add_secret_term").and_then(|v| v.as_str())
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
                    if let Some(pwd) = args_owned.get("add_vault_password").and_then(|v| v.as_str())
                        && !pwd.trim().is_empty()
                    {
                        let lbl = args_owned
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
                    changes
                })
                .unwrap_or_default();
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
                charts: Vec::new(),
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

/// 严格执行「涉密单元边界零真值出境」：
/// - 公网空气锁模式下，凡标记为 `Secret` 的列（含人工标密与 AST 别名/函数污点传播），每个单元格直接经
///   `airlock.mask_secret_cell` 替换为可逆会话代号或 FF1 密文，绝不把原始明文写入 LLM 上下文；
/// - 若结果为 DuckDB `SUMMARIZE` 统计表，自动隔离涉密列对应行的 `min/max/avg/std/q25/q50/q75` 极值。
fn format_page_for_llm(
    page: &aurry_proto::SheetPage,
    posture: SecurityPosture,
    local_trusted_context: bool,
    limits: &aurry_proto::RuntimeLimits,
    known_secret_cols: &std::collections::HashSet<String>,
    explicit_non_secret_cols: &std::collections::HashSet<String>,
    airlock: &mut AirlockSession,
) -> String {
    let airlock_strict = posture == SecurityPosture::PublicAirlock;
    let trusted_wide = !airlock_strict && (local_trusted_context || posture == SecurityPosture::TrustedIntranet);

    let mut lines = vec![format!(
        "查询执行成功：共 {}（耗时 {} 毫秒），{} 列。",
        format_cn_rows(page.total_rows),
        page.elapsed_ms,
        page.columns.len()
    )];
    let col_desc: Vec<String> = page
        .columns
        .iter()
        .map(|c| {
            if airlock_strict && c.sensitivity == SensitivityLevel::Secret {
                format!("{}({}·涉密·已代号化)", c.name, c.short_type_badge())
            } else {
                format!("{}({})", c.name, c.short_type_badge())
            }
        })
        .collect();
    lines.push(format!("列定义：{}", col_desc.join(", ")));

    let has_secret_col = page
        .columns
        .iter()
        .any(|c| c.sensitivity == SensitivityLevel::Secret);
    let auto_sample_rows = if trusted_wide {
        60
    } else if has_secret_col {
        12
    } else {
        20
    };
    let max_sample_rows = if limits.llm_sql_preview_rows > 0 {
        limits.llm_sql_preview_rows
    } else {
        auto_sample_rows
    };
    let auto_cell_chars = if trusted_wide {
        160
    } else if has_secret_col {
        64
    } else {
        80
    };
    let max_cell_chars = if limits.llm_cell_max_chars > 0 {
        limits.llm_cell_max_chars
    } else {
        auto_cell_chars
    };
    let is_summarize_table = airlock_strict
        && page
            .columns
            .first()
            .is_some_and(|c| c.name.eq_ignore_ascii_case("column_name"))
        && page
            .columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case("min"));

    let sample_limit = page.rows.len().min(max_sample_rows);
    if sample_limit > 0 {
        lines.push(format!("前 {} 行预览：", sample_limit));
        for (ri, row) in page.rows.iter().take(sample_limit).enumerate() {
            let row_is_secret_summary = is_summarize_table
                && row.first().and_then(|v| v.as_deref()).is_some_and(|col_nm| {
                    let lower = col_nm.trim().to_ascii_lowercase();
                    known_secret_cols.contains(&lower)
                        || (!explicit_non_secret_cols.contains(&lower)
                            && aurry_storage::cn_format::classify_column_sensitivity(col_nm, &[])
                                == SensitivityLevel::Secret)
                });
            let cells: Vec<String> = page
                .columns
                .iter()
                .enumerate()
                .map(|(ci, col)| {
                    let raw = row.get(ci).and_then(|v| v.as_deref()).unwrap_or("NULL");
                    if row_is_secret_summary
                        && matches!(
                            col.name.to_ascii_lowercase().as_str(),
                            "min" | "max" | "avg" | "std" | "q25" | "q50" | "q75"
                        )
                    {
                        return "[涉密已隔离]".to_string();
                    }
                    if airlock_strict && col.sensitivity == SensitivityLevel::Secret {
                        // 直接在单元边界对完整原值脱敏（无 48 字符截断尾部泄露、覆盖纯数字/单字/邮箱/长备注）
                        airlock.mask_secret_cell(&col.name, raw)
                    } else {
                        raw.chars().take(max_cell_chars).collect()
                    }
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
        charts: Vec::new(),
        pending_l2_approval: None,
        tweaks: Vec::new(),
        snapshot_mutated: false,
    }
}
