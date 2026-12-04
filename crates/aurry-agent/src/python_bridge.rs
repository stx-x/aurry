use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use aurry_core::KernelHandle;
use aurry_proto::{
    AgentChartKind, AgentChartSpec, AirlockComplianceTier, ChartDataPoint, ExportFormat,
    ExportOptions, SecurityPosture, SensitivityLevel, TemporalGranularity, ToolApprovalMode,
    ToolRiskLevel, WorkbenchAction,
};
use aurry_storage::cn_format::matches_pinyin_text;
use aurry_storage::{is_supported_tabular_path, quote_ident, sanitize_table_name};
use parking_lot::Mutex;
use rustpython::{InterpreterBuilder, InterpreterBuilderExt, vm};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::airlock::AirlockSession;
use crate::python_sandbox::SANDBOX_SAFE_STDLIB_SHIMS_PY;
use crate::sql_guard::{
    classify_sql_ast, harden_secret_sql_for_airlock, propagate_secret_taint_to_columns_ext,
    rewrite_sql_tables_to_schema,
};
use crate::structural_dna::{compute_blinded_join_overlap, compute_table_structural_dna};
use crate::synthetic_shadow::{
    DEFAULT_SYNTH_ROW_COUNT, SYNTH_SHADOW_SCHEMA, ensure_synthetic_shadow_tables,
};

/// 由内嵌 RustPython 附带的 Ruff Python 3.13 解析器产出的实时语法诊断条目（零额外依赖，亚毫秒执行）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonSyntaxDiagnostic {
    pub start_byte: usize,
    pub end_byte: usize,
    pub message: String,
}

/// 调用 RustPython 内置的 Ruff (`rustpython::vm::compiler::parser`) 对 Python 代码做实时 AST 语法诊断
/// - 零 Python VM 启动开销，耗时 < 0.1ms，适合随编辑器每次按键实时驱动 GPUI 红波浪线
pub fn check_python_syntax_with_ruff(source: &str) -> Vec<PythonSyntaxDiagnostic> {
    use vm::compiler::parser;

    if source.trim().is_empty() {
        return Vec::new();
    }
    let parsed = parser::parse_unchecked(source, parser::Mode::Module.into());
    parsed
        .errors()
        .iter()
        .map(|err| {
            let start = usize::from(err.location.start()).min(source.len());
            let end = usize::from(err.location.end()).min(source.len()).max(start);
            PythonSyntaxDiagnostic {
                start_byte: start,
                end_byte: end,
                message: format!("Python 语法错误：{}", err.error),
            }
        })
        .collect()
}

/// 影子草稿分区名（严格模式或主动预演时隔离写入，绝不污染用户正式分区）
pub const SHADOW_STAGE_SCHEMA: &str = "__aurry_stage";

/// 单次 Python Workbench 桥接动作审计轨迹
#[derive(Debug, Clone)]
pub struct BridgeActionRecord {
    pub op: String,
    pub risk: ToolRiskLevel,
    pub summary: String,
    pub ok: bool,
}

/// Python Workbench 运行时策略与双域安全配置
#[derive(Debug, Clone)]
pub struct PythonWorkbenchConfig {
    pub posture: SecurityPosture,
    pub approval_mode: ToolApprovalMode,
    /// 本地 Ollama / 内网 vLLM / TrustedIntranet 下可放开上下文出口上限
    pub local_trusted_context: bool,
    pub timeout_secs: u64,
    pub max_bridge_calls: usize,
    /// Airlock v3 合规档位（StrictAudit / ZeroKnowledgeShadow 下 Python VM 物理零明文）
    pub airlock_tier: AirlockComplianceTier,
    /// $k$-匿名聚合地板阈值（默认 5）
    pub k_floor: usize,
}

impl Default for PythonWorkbenchConfig {
    fn default() -> Self {
        Self {
            posture: SecurityPosture::PublicAirlock,
            approval_mode: ToolApprovalMode::Standard,
            local_trusted_context: false,
            // 0 = 不设人为超时与调用次数上限，完全由用户点击「停止」实时物理中断
            timeout_secs: 0,
            max_bridge_calls: 0,
            airlock_tier: AirlockComplianceTier::StrictAudit,
            k_floor: 5,
        }
    }
}

/// Aurry Python Workbench 执行完整回执（供 Agent Harness、出口空气锁与 UI 过程面板共同消费）
#[derive(Debug, Clone)]
pub struct PythonWorkbenchOutput {
    pub stdout_log: String,
    pub stdout_truncated: bool,
    pub summary_markdown: Option<String>,
    pub charts: Vec<AgentChartSpec>,
    pub created_tables: Vec<(String, u64)>,
    pub exported_files: Vec<String>,
    pub actions: Vec<BridgeActionRecord>,
    pub tainted_secret_columns: Vec<String>,
    pub discovered_secret_entities: Vec<(String, String)>,
    pub pending_l2_approval: Option<(String, String, u64)>,
    pub snapshot_mutated: bool,
    pub preview_headers: Vec<String>,
    pub preview_rows: Vec<Vec<String>>,
    pub preview_total_rows: u64,
    pub elapsed_ms: u64,
}

#[derive(Deserialize)]
struct RawWorkbenchPayload {
    ok: bool,
    error: Option<String>,
    stdout: String,
    summary_markdown: Option<String>,
}

struct StreamingWriterSession {
    table: aurry_proto::TableRef,
    headers: Vec<String>,
    col_types: Vec<String>,
    note: String,
    show: bool,
    redirected: bool,
    total_rows: u64,
    preview_rows: Vec<Vec<String>>,
    closed: bool,
}

struct BridgeRuntimeState {
    kernel: KernelHandle,
    cfg: PythonWorkbenchConfig,
    airlock: Option<AirlockSession>,
    cancel: Option<Arc<AtomicBool>>,
    bridge_calls: usize,
    writer_append_calls: usize,
    writers: HashMap<String, StreamingWriterSession>,
    next_writer_id: u64,
    charts: Vec<AgentChartSpec>,
    created_tables: Vec<(String, u64)>,
    exported_files: Vec<String>,
    actions: Vec<BridgeActionRecord>,
    tainted_secret_cols: HashSet<String>,
    discovered_entities: Vec<(String, String)>,
    discovered_seen: HashSet<String>,
    pending_l2: Option<(String, String, u64)>,
    snapshot_mutated: bool,
    last_preview_headers: Vec<String>,
    last_preview_rows: Vec<Vec<String>>,
    last_preview_total_rows: u64,
}

impl BridgeRuntimeState {
    fn new(
        kernel: KernelHandle,
        cfg: PythonWorkbenchConfig,
        airlock: Option<AirlockSession>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Self {
        Self {
            kernel,
            cfg,
            airlock,
            cancel,
            bridge_calls: 0,
            writer_append_calls: 0,
            writers: HashMap::new(),
            next_writer_id: 1,
            charts: Vec::new(),
            created_tables: Vec::new(),
            exported_files: Vec::new(),
            actions: Vec::new(),
            tainted_secret_cols: HashSet::new(),
            discovered_entities: Vec::new(),
            discovered_seen: HashSet::new(),
            pending_l2: None,
            snapshot_mutated: false,
            last_preview_headers: Vec::new(),
            last_preview_rows: Vec::new(),
            last_preview_total_rows: 0,
        }
    }

    fn is_airlock_enforced(&self) -> bool {
        self.cfg.posture == SecurityPosture::PublicAirlock && !self.cfg.local_trusted_context
    }

    fn is_vm_physically_blind(&self) -> bool {
        self.is_airlock_enforced()
            && matches!(
                self.cfg.airlock_tier,
                AirlockComplianceTier::StrictAudit | AirlockComplianceTier::ZeroKnowledgeShadow
            )
    }

    fn detokenize_for_local_user(&self, text: &str) -> String {
        if let Some(ref a) = self.airlock {
            a.unmask_inbound(text)
        } else {
            text.to_string()
        }
    }

    /// 将查询页按当前 Airlock 档位安全投影为 Python VM JSON：
    /// 在 `StrictAudit` / `ZeroKnowledgeShadow` 下，涉密列明文在进入 RustPython 内存前被彻底置换为
    /// 确定性代号或保序比例缩放数值，从物理内存层面消灭 `ord()` / Base64 / 反转 / 分支侧信道！
    fn blind_page_for_python_vm(&mut self, page: &aurry_proto::SheetPage, limit: u64) -> Value {
        if !self.is_vm_physically_blind() {
            return page_to_bridge_json(page, limit);
        }
        let Some(mut airlock) = self.airlock.take() else {
            return page_to_bridge_json(page, limit);
        };
        let (known_secrets, explicit_non_secrets) =
            self.kernel.known_secret_and_public_override_columns();
        let is_summarize_table = page
            .columns
            .first()
            .is_some_and(|c| c.name.eq_ignore_ascii_case("column_name"))
            && page
                .columns
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case("min"));

        let headers: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
        let mut blinded_numeric_cols: Vec<String> = Vec::new();
        let cols: Vec<Value> = page
            .columns
            .iter()
            .map(|c| {
                let is_sec = c.sensitivity == SensitivityLevel::Secret;
                if is_sec && c.is_numeric {
                    blinded_numeric_cols.push(c.name.clone());
                }
                json!({
                    "name": c.name,
                    "data_type": c.data_type,
                    "short_type": c.short_type_badge(),
                    "is_numeric": c.is_numeric,
                    "is_secret": is_sec,
                    "blinded_numeric": is_sec && c.is_numeric,
                })
            })
            .collect();
        let has_secret = page
            .columns
            .iter()
            .any(|c| c.sensitivity == SensitivityLevel::Secret);
        let rows: Vec<Vec<String>> = page
            .rows
            .iter()
            .map(|r| {
                let row_is_secret_summary = is_summarize_table
                    && r.first().and_then(|v| v.as_deref()).is_some_and(|col_nm| {
                        let lower = col_nm.trim().to_ascii_lowercase();
                        known_secrets.contains(&lower)
                            || (!explicit_non_secrets.contains(&lower)
                                && aurry_storage::cn_format::classify_column_sensitivity(col_nm, &[])
                                    == SensitivityLevel::Secret)
                    });
                page.columns
                    .iter()
                    .enumerate()
                    .map(|(ci, col)| {
                        let raw = r.get(ci).and_then(|c| c.as_deref()).unwrap_or("");
                        if row_is_secret_summary
                            && matches!(
                                col.name.to_ascii_lowercase().as_str(),
                                "min" | "max" | "avg" | "std" | "q25" | "q50" | "q75"
                            )
                        {
                            return "[涉密已隔离]".to_string();
                        }
                        if col.sensitivity == SensitivityLevel::Secret {
                            airlock.mask_secret_cell_for_python_vm(&col.name, col.is_numeric, raw)
                        } else {
                            raw.to_string()
                        }
                    })
                    .collect()
            })
            .collect();
        self.airlock = Some(airlock);

        json!({
            "headers": headers,
            "rows": rows,
            "total_rows": page.total_rows,
            "truncated": page.total_rows > limit,
            "elapsed_ms": page.elapsed_ms,
            "columns": cols,
            "has_secret": has_secret,
            "vm_physically_blind": true,
            "blinded_numeric_cols": blinded_numeric_cols,
        })
    }

    fn record_action(&mut self, op: &str, risk: ToolRiskLevel, summary: impl Into<String>, ok: bool) {
        self.actions.push(BridgeActionRecord {
            op: op.to_string(),
            risk,
            summary: summary.into(),
            ok,
        });
    }

    /// 统一并发宪章：完全无锁取得只读连接池与敏感度表，直走独立 `agent_conn`（0 阻塞 UI 与 Actor），
    /// 并经 SQL AST 污点传播防止别名/切片/算术表达式绕过涉密标记。
    fn query_readonly_lockfree(
        &self,
        sql: &str,
        max_rows: u64,
        allow_k_anon_macro_agg: bool,
    ) -> Result<aurry_proto::SheetPage> {
        let read_pool = self.kernel.read_pool();
        let col_sens = self.kernel.column_highest_sensitivities();
        let mut page = read_pool.query_readonly_on_agent(sql, max_rows.clamp(1, 100_000), &col_sens)?;
        let (known_secrets, explicit_non_secrets) =
            self.kernel.known_secret_and_public_override_columns();
        propagate_secret_taint_to_columns_ext(
            sql,
            &known_secrets,
            &explicit_non_secrets,
            allow_k_anon_macro_agg,
            &mut page.columns,
        );
        Ok(page)
    }

    fn record_tainted_value(&mut self, col_name: &str, raw: &str) {
        if self.discovered_entities.len() >= 4_000 {
            return;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NULL") || trimmed == "—" {
            return;
        }
        let clipped: String = trimmed.chars().take(256).collect();
        if self.discovered_seen.insert(clipped.clone()) {
            self.discovered_entities
                .push((col_name.to_string(), clipped));
        }
    }

    fn absorb_secret_page(&mut self, page: &aurry_proto::SheetPage) {
        let mut secret_indices = Vec::new();
        for (ci, col) in page.columns.iter().enumerate() {
            if col.sensitivity == SensitivityLevel::Secret {
                self.tainted_secret_cols.insert(col.name.clone());
                secret_indices.push((ci, col.name.clone()));
            }
        }
        if self.cfg.posture != SecurityPosture::PublicAirlock {
            return;
        }
        // 识别 DuckDB `SUMMARIZE` 结果行：若某行描述涉密列，捕获其 min/max/avg/q25/q50/q75 防止泄露
        if page
            .columns
            .first()
            .is_some_and(|c| c.name.eq_ignore_ascii_case("column_name"))
            && page
                .columns
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case("min"))
        {
            let (known_secrets, explicit_non_secrets) =
                self.kernel.known_secret_and_public_override_columns();
            for row in &page.rows {
                if let Some(Some(col_nm)) = row.first() {
                    let lower = col_nm.trim().to_ascii_lowercase();
                    let is_sec = known_secrets.contains(&lower)
                        || (!explicit_non_secrets.contains(&lower)
                            && aurry_storage::cn_format::classify_column_sensitivity(col_nm, &[])
                                == SensitivityLevel::Secret);
                    if is_sec {
                        self.tainted_secret_cols.insert(col_nm.trim().to_string());
                        for (ci, col) in page.columns.iter().enumerate() {
                            if matches!(
                                col.name.to_ascii_lowercase().as_str(),
                                "min" | "max" | "avg" | "std" | "q25" | "q50" | "q75"
                            ) && let Some(Some(val)) = row.get(ci)
                            {
                                self.record_tainted_value(col_nm, val);
                            }
                        }
                    }
                }
            }
        }
        if secret_indices.is_empty() {
            return;
        }
        // 捕获本次读出的全部涉密单元真值（含数字、短码、邮箱、长文本，供 Python 出口空气锁全量清洗）
        for row in &page.rows {
            if self.discovered_entities.len() >= 4_000 {
                break;
            }
            for (ci, col_nm) in &secret_indices {
                if let Some(Some(raw)) = row.get(*ci) {
                    self.record_tainted_value(col_nm, raw);
                }
            }
        }
    }

    fn capture_preview(&mut self, headers: Vec<String>, rows: Vec<Vec<String>>, total_rows: u64) {
        self.last_preview_headers = headers.into_iter().take(12).collect();
        self.last_preview_rows = rows
            .into_iter()
            .take(12)
            .map(|r| r.into_iter().take(12).collect())
            .collect();
        self.last_preview_total_rows = total_rows;
    }

    fn ensure_write_allowed(&self, op: &str) -> Result<()> {
        if self.cfg.approval_mode == ToolApprovalMode::ReadOnly {
            bail!(
                "当前工作台处于「纯只读」策略，Rust 桥接层已物理拦截写入/导出操作 `{}`",
                op
            );
        }
        Ok(())
    }

    fn handle_bridge_call(&mut self, op: &str, payload: &Value) -> Result<Value> {
        if self
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            bail!("已按用户要求中止 Python 剧本");
        }
        if op != "writer_append" {
            self.bridge_calls += 1;
            if self.cfg.max_bridge_calls > 0 && self.bridge_calls > self.cfg.max_bridge_calls {
                bail!(
                    "单次 Python 脚本桥接调用次数超过设定上限（{} 次）",
                    self.cfg.max_bridge_calls
                );
            }
        }

        match op {
            "tables" => {
                let snap = self.kernel.call_blocking(|g| g.snapshot())??;
                let items: Vec<Value> = snap
                    .folio_cards
                    .iter()
                    .map(|c| {
                        let cols: Vec<Value> = c
                            .preview_headers
                            .iter()
                            .enumerate()
                            .map(|(i, h)| {
                                json!({
                                    "name": h,
                                    "type": c.preview_types.get(i).cloned().unwrap_or_default(),
                                    "is_numeric": c.preview_numeric.get(i).copied().unwrap_or(false),
                                    "is_secret": c.preview_secret.get(i).copied().unwrap_or(false),
                                })
                            })
                            .collect();
                        json!({
                            "schema": c.table_ref.schema,
                            "name": c.table_ref.name,
                            "qualified": c.table_ref.qualified_sql(),
                            "row_count": c.row_count,
                            "column_count": c.column_count,
                            "has_secret": c.has_secret_columns,
                            "is_view": c.table_ref.is_view,
                            "provenance": c.provenance,
                            "preview_columns": cols,
                        })
                    })
                    .collect();
                self.record_action(
                    "tables",
                    ToolRiskLevel::L0ReadOnly,
                    format!("读取 {} 张表目录", items.len()),
                    true,
                );
                Ok(json!({ "tables": items }))
            }

            "search_tables" => {
                let query = payload
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let limit = payload
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(24)
                    .clamp(1, 100) as usize;
                let snap = self.kernel.call_blocking(|g| g.snapshot())??;
                let mut matched = Vec::new();
                for c in &snap.folio_cards {
                    let hay_hit = query.is_empty()
                        || matches_pinyin_text(&c.table_ref.name, query)
                        || matches_pinyin_text(&c.table_ref.schema, query)
                        || c.preview_headers
                            .iter()
                            .any(|h| matches_pinyin_text(h, query));
                    if hay_hit {
                        matched.push(json!({
                            "schema": c.table_ref.schema,
                            "name": c.table_ref.name,
                            "qualified": c.table_ref.qualified_sql(),
                            "row_count": c.row_count,
                            "column_count": c.column_count,
                            "has_secret": c.has_secret_columns,
                        }));
                        if matched.len() >= limit {
                            break;
                        }
                    }
                }
                self.record_action(
                    "search_tables",
                    ToolRiskLevel::L0ReadOnly,
                    format!("按「{}」命中 {} 张表", query, matched.len()),
                    true,
                );
                Ok(json!({ "tables": matched }))
            }

            "schema" => {
                let table = payload
                    .get("table")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let (tbl, cols) = self
                    .kernel
                    .call_blocking(move |g| g.list_table_columns_full(&table))??;
                let col_json: Vec<Value> = cols
                    .iter()
                    .map(|c| {
                        json!({
                            "name": c.name,
                            "data_type": c.data_type,
                            "short_type": c.short_type_badge(),
                            "is_numeric": c.is_numeric,
                            "is_temporal": c.is_temporal(),
                            "sensitivity": c.sensitivity.label_cn(),
                            "is_secret": c.sensitivity == SensitivityLevel::Secret,
                        })
                    })
                    .collect();
                self.record_action(
                    "schema",
                    ToolRiskLevel::L0ReadOnly,
                    format!("读取「{}」{} 列结构", tbl.name, col_json.len()),
                    true,
                );
                Ok(json!({
                    "schema": tbl.schema,
                    "name": tbl.name,
                    "qualified": tbl.qualified_sql(),
                    "columns": col_json,
                }))
            }

            "sql" => {
                let query = payload
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let limit = payload
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10_000)
                    .clamp(1, 100_000);
                if query.is_empty() {
                    bail!("aurry.sql(query) 不能为空");
                }

                let verdict = classify_sql_ast(query);
                match verdict.risk {
                    ToolRiskLevel::L2Destructive => {
                        self.record_action(
                            "sql",
                            ToolRiskLevel::L2Destructive,
                            format!("已阻断 L2 高危语句：{}", verdict.summary_cn),
                            false,
                        );
                        bail!(
                            "L2 物理安全护栏已阻断 `{}`。Python 沙箱禁止静默原地修改或删表；如需更新/删除原表请调用 `aurry.propose_mutation(sql, reason)` 进入人工差异预演，或用 `aurry.save_sql_table(name, select_sql)` 新建派生表。",
                            verdict.summary_cn
                        );
                    }
                    ToolRiskLevel::L1Reversible => {
                        self.ensure_write_allowed("sql(L1)")?;
                        if self.cfg.approval_mode == ToolApprovalMode::Strict {
                            bail!(
                                "当前处于「严格审阅」策略：请使用 `aurry.stage_table(name, select_sql)` 将结果写入影子分区 `{}` 待用户确认。",
                                SHADOW_STAGE_SCHEMA
                            );
                        }
                        let (known_secrets, explicit_non_secrets) =
                            self.kernel.known_secret_and_public_override_columns();
                        let hardened = if self.is_airlock_enforced()
                            && let Some(ref airlock) = self.airlock
                        {
                            harden_secret_sql_for_airlock(
                                query,
                                &known_secrets,
                                &explicit_non_secrets,
                                self.cfg.airlock_tier,
                                self.cfg.k_floor,
                                airlock,
                            )?
                        } else {
                            crate::sql_guard::HardenedSql {
                                sql: query.to_string(),
                                translated_tokens: 0,
                                injected_k_floor: false,
                                notes: Vec::new(),
                            }
                        };
                        let q_owned = hardened.sql.clone();
                        let page_opt = self.kernel.call_blocking(move |guard| {
                            guard.dispatch(
                                WorkbenchAction::ExecuteSheetSql {
                                    sql: q_owned,
                                    summary_tag: Some("Python 桥接 SQL".into()),
                                },
                                "智能助手",
                            )?;
                            Ok::<_, anyhow::Error>(guard.snapshot().ok().and_then(|s| s.sheet_page))
                        })??;
                        self.snapshot_mutated = true;
                        self.record_action(
                            "sql",
                            ToolRiskLevel::L1Reversible,
                            verdict.summary_cn.clone(),
                            true,
                        );
                        if let Some(mut page) = page_opt {
                            propagate_secret_taint_to_columns_ext(
                                &hardened.sql,
                                &known_secrets,
                                &explicit_non_secrets,
                                hardened.injected_k_floor,
                                &mut page.columns,
                            );
                            self.absorb_secret_page(&page);
                            return Ok(self.blind_page_for_python_vm(&page, limit));
                        }
                        Ok(json!({
                            "headers": [],
                            "rows": [],
                            "total_rows": 0,
                            "truncated": false,
                            "elapsed_ms": 0,
                            "columns": [],
                            "has_secret": false,
                            "message": verdict.summary_cn,
                        }))
                    }
                    ToolRiskLevel::L0ReadOnly => {
                        // Layer 5 绝密零知识仿真沙箱：将查询表引用透明路由至 __aurry_synth.*（0 字节真实数据参与）
                        if self.is_airlock_enforced()
                            && self.cfg.airlock_tier == AirlockComplianceTier::ZeroKnowledgeShadow
                        {
                            let synth_tables = ensure_synthetic_shadow_tables(
                                &self.kernel,
                                self.cfg.k_floor,
                                DEFAULT_SYNTH_ROW_COUNT,
                            )?;
                            let (synth_sql, _) = rewrite_sql_tables_to_schema(
                                query,
                                SYNTH_SHADOW_SCHEMA,
                                &synth_tables,
                            )?;
                            let page = self.query_readonly_lockfree(&synth_sql, limit, false)?;
                            self.record_action(
                                "sql",
                                ToolRiskLevel::L0ReadOnly,
                                format!(
                                    "[零知识仿真表] 返回 {} 行仿真样本（{}ms）",
                                    page.total_rows, page.elapsed_ms
                                ),
                                true,
                            );
                            let mut val = page_to_bridge_json(&page, limit);
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert("synthetic_shadow".to_string(), json!(true));
                            }
                            return Ok(val);
                        }
                        let (known_secrets, explicit_non_secrets) =
                            self.kernel.known_secret_and_public_override_columns();
                        let hardened = if self.is_airlock_enforced()
                            && let Some(ref airlock) = self.airlock
                        {
                            harden_secret_sql_for_airlock(
                                query,
                                &known_secrets,
                                &explicit_non_secrets,
                                self.cfg.airlock_tier,
                                self.cfg.k_floor,
                                airlock,
                            )?
                        } else {
                            crate::sql_guard::HardenedSql {
                                sql: query.to_string(),
                                translated_tokens: 0,
                                injected_k_floor: false,
                                notes: Vec::new(),
                            }
                        };
                        let page = self.query_readonly_lockfree(
                            &hardened.sql,
                            limit,
                            hardened.injected_k_floor,
                        )?;
                        self.absorb_secret_page(&page);
                        let headers: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
                        let rows_preview: Vec<Vec<String>> = page
                            .rows
                            .iter()
                            .take(12)
                            .map(|r| {
                                r.iter()
                                    .map(|c| c.clone().unwrap_or_else(|| "—".into()))
                                    .collect()
                            })
                            .collect();
                        self.capture_preview(headers, rows_preview, page.total_rows);
                        self.record_action(
                            "sql",
                            ToolRiskLevel::L0ReadOnly,
                            format!(
                                "DuckDB 查询返回 {} 行（{}ms）",
                                page.total_rows, page.elapsed_ms
                            ),
                            true,
                        );
                        Ok(self.blind_page_for_python_vm(&page, limit))
                    }
                }
            }

            "read_table" => {
                let source = payload
                    .get("source")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let limit = payload
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(20_000)
                    .clamp(1, 100_000) as usize;
                if source.is_empty() {
                    bail!("source 不能为空");
                }

                // Layer 5 绝密零知识仿真沙箱：read_table 同样重定向至 __aurry_synth 合成假表
                if self.is_airlock_enforced()
                    && self.cfg.airlock_tier == AirlockComplianceTier::ZeroKnowledgeShadow
                {
                    let synth_tables = ensure_synthetic_shadow_tables(
                        &self.kernel,
                        self.cfg.k_floor,
                        DEFAULT_SYNTH_ROW_COUNT,
                    )?;
                    let clean_name = source
                        .trim_matches('"')
                        .rsplit('.')
                        .next()
                        .unwrap_or(source)
                        .trim_matches('"');
                    if synth_tables.contains(&clean_name.to_ascii_lowercase()) {
                        let synth_sql = format!(
                            "SELECT * FROM \"{}\".{} LIMIT {}",
                            SYNTH_SHADOW_SCHEMA,
                            quote_ident(clean_name),
                            limit
                        );
                        let page = self.query_readonly_lockfree(&synth_sql, limit as u64, false)?;
                        self.record_action(
                            "read_table",
                            ToolRiskLevel::L0ReadOnly,
                            format!("[零知识仿真表] 读取「{}」{} 行仿真数据", clean_name, page.rows.len()),
                            true,
                        );
                        let mut val = page_to_bridge_json(&page, limit as u64);
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("synthetic_shadow".to_string(), json!(true));
                        }
                        return Ok(val);
                    }
                }

                // 若能匹配已存在表，同步登记涉密列污点并读取原始矩阵
                let src_owned = source.to_string();
                let (opt_cols, (headers, rows)) = self.kernel.call_blocking(move |g| {
                    let cols = g.list_table_columns_full(&src_owned).ok().map(|(_, c)| c);
                    let mat = g.fetch_table_matrix_for_python(&src_owned, limit)?;
                    Ok::<_, anyhow::Error>((cols, mat))
                })??;
                let (known_secrets, explicit_non_secrets) =
                    self.kernel.known_secret_and_public_override_columns();
                let mut col_is_secret: Vec<bool> = Vec::with_capacity(headers.len());
                let mut col_is_numeric: Vec<bool> = Vec::with_capacity(headers.len());
                for h in &headers {
                    let meta = opt_cols.as_ref().and_then(|cs| cs.iter().find(|c| c.name == *h));
                    let is_sec = meta
                        .map(|c| c.sensitivity == SensitivityLevel::Secret)
                        .unwrap_or_else(|| {
                            let lower = h.to_ascii_lowercase();
                            known_secrets.contains(&lower)
                                || (!explicit_non_secrets.contains(&lower)
                                    && aurry_storage::cn_format::classify_column_sensitivity(h, &[])
                                        == SensitivityLevel::Secret)
                        });
                    let is_num = meta.map(|c| c.is_numeric).unwrap_or(false);
                    if is_sec {
                        self.tainted_secret_cols.insert(h.clone());
                    }
                    col_is_secret.push(is_sec);
                    col_is_numeric.push(is_num);
                }

                let total_rows = rows.len() as u64;
                // 若存在污点列且处于公网模式，全量捕获涉密列真值供 Python 出口空气锁清洗
                if self.cfg.posture == SecurityPosture::PublicAirlock
                    && col_is_secret.iter().any(|&s| s)
                {
                    for r in &rows {
                        if self.discovered_entities.len() >= 4_000 {
                            break;
                        }
                        for (ci, &is_sec) in col_is_secret.iter().enumerate() {
                            if is_sec && let Some(raw) = r.get(ci) {
                                self.record_tainted_value(&headers[ci], raw);
                            }
                        }
                    }
                }

                self.capture_preview(
                    headers.clone(),
                    rows.iter().take(12).cloned().collect(),
                    total_rows,
                );

                // Layer 3 物理零明文：StrictAudit / ZeroKnowledgeShadow 下在进入 Python VM 前对涉密单元格全量盲化
                let vm_rows: Vec<Vec<String>> = if self.is_vm_physically_blind()
                    && col_is_secret.iter().any(|&s| s)
                    && let Some(mut airlock) = self.airlock.take()
                {
                    let out_rows = rows
                        .into_iter()
                        .map(|r| {
                            r.into_iter()
                                .enumerate()
                                .map(|(ci, cell)| {
                                    if col_is_secret.get(ci).copied().unwrap_or(false) {
                                        let is_num = col_is_numeric.get(ci).copied().unwrap_or(false);
                                        let h = headers.get(ci).map(String::as_str).unwrap_or("");
                                        airlock.mask_secret_cell_for_python_vm(h, is_num, &cell)
                                    } else {
                                        cell
                                    }
                                })
                                .collect()
                        })
                        .collect();
                    self.airlock = Some(airlock);
                    out_rows
                } else {
                    rows
                };

                self.record_action(
                    "read_table",
                    ToolRiskLevel::L0ReadOnly,
                    format!("读取「{}」{} 行 × {} 列", source, total_rows, headers.len()),
                    true,
                );
                let col_meta: Vec<Value> = headers
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        let is_sec = col_is_secret.get(i).copied().unwrap_or(false);
                        let is_num = col_is_numeric.get(i).copied().unwrap_or(false);
                        json!({
                            "name": h,
                            "data_type": if is_num { "DOUBLE" } else { "VARCHAR" },
                            "is_numeric": is_num,
                            "is_secret": is_sec,
                            "blinded_numeric": is_sec && is_num && self.is_vm_physically_blind(),
                        })
                    })
                    .collect();
                Ok(json!({
                    "headers": headers,
                    "rows": vm_rows,
                    "total_rows": total_rows,
                    "truncated": total_rows as usize >= limit,
                    "elapsed_ms": 0,
                    "columns": col_meta,
                    "has_secret": col_is_secret.iter().any(|&s| s),
                    "vm_physically_blind": self.is_vm_physically_blind(),
                }))
            }

            "dna" => {
                let table = payload
                    .get("table")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if table.is_empty() {
                    bail!("aurry.dna(table) 必须提供表名");
                }
                let sample_rows = payload
                    .get("max_sample_rows")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(2_000);
                let dna = compute_table_structural_dna(
                    &self.kernel,
                    table,
                    sample_rows,
                    self.cfg.k_floor,
                )?;
                let markdown = dna.to_llm_markdown();
                self.record_action(
                    "dna",
                    ToolRiskLevel::L0ReadOnly,
                    format!("生成「{}」零真值结构基因 ({} 列)", dna.table_name, dna.columns.len()),
                    true,
                );
                let mut val = serde_json::to_value(&dna)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("markdown".to_string(), json!(markdown));
                }
                Ok(val)
            }

            "join_overlap" => {
                let lt = payload.get("left_table").and_then(|v| v.as_str()).unwrap_or("").trim();
                let lc = payload.get("left_col").and_then(|v| v.as_str()).unwrap_or("").trim();
                let rt = payload.get("right_table").and_then(|v| v.as_str()).unwrap_or("").trim();
                let rc = payload.get("right_col").and_then(|v| v.as_str()).unwrap_or("").trim();
                if lt.is_empty() || lc.is_empty() || rt.is_empty() || rc.is_empty() {
                    bail!("aurry.join_overlap 必须提供 left_table, left_col, right_table, right_col");
                }
                let fallback_salt = *uuid::Uuid::new_v4().as_bytes();
                let salt = self
                    .airlock
                    .as_ref()
                    .map(|a| a.session_salt())
                    .unwrap_or(&fallback_salt);
                let rep = compute_blinded_join_overlap(&self.kernel, lt, lc, rt, rc, salt, 20_000)?;
                self.record_action(
                    "join_overlap",
                    ToolRiskLevel::L0ReadOnly,
                    format!(
                        "盲化哈希诊断 {}.{} ⇄ {}.{} (规范重合 {:.1}%)",
                        rep.left_table, rep.left_col, rep.right_table, rep.right_col, rep.normalized_jaccard_pct
                    ),
                    true,
                );
                Ok(serde_json::to_value(&rep)?)
            }

            "profile" => {
                let table = payload
                    .get("table")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let column = payload
                    .get("column")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let gran = match payload
                    .get("granularity")
                    .and_then(|v| v.as_str())
                    .unwrap_or("auto")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "year" => TemporalGranularity::Year,
                    "quarter" => TemporalGranularity::Quarter,
                    "month" => TemporalGranularity::Month,
                    "week" => TemporalGranularity::Week,
                    "day" => TemporalGranularity::Day,
                    "hour" => TemporalGranularity::Hour,
                    _ => TemporalGranularity::Auto,
                };
                let tbl_owned = table.to_string();
                let col_owned = column.to_string();
                let mut prof = self
                    .kernel
                    .call_blocking(move |g| g.profile_table_column(&tbl_owned, &col_owned, gran))??;
                if prof.sensitivity == SensitivityLevel::Secret {
                    self.tainted_secret_cols.insert(prof.column_name.clone());
                    if self.cfg.posture == SecurityPosture::PublicAirlock {
                        let col_nm = prof.column_name.clone();
                        for b in &prof.buckets {
                            self.record_tainted_value(&col_nm, &b.label);
                        }
                        if let Some(ref num) = prof.numeric {
                            for v in [num.min, num.p25, num.median, num.mean, num.p75, num.max, num.sum] {
                                self.record_tainted_value(&col_nm, &format!("{:.2}", v));
                                self.record_tainted_value(&col_nm, &format!("{}", v));
                            }
                        }
                        if let Some(ref tp) = prof.temporal {
                            self.record_tainted_value(&col_nm, &tp.min_val);
                            self.record_tainted_value(&col_nm, &tp.max_val);
                            self.record_tainted_value(&col_nm, &tp.peak_label);
                        }
                        if self.is_vm_physically_blind() {
                            // 涉密列极值绝不进入 Python 内存；桶标签经空气锁代号化并满足 k-匿名地板
                            prof.numeric = None;
                            prof.temporal = None;
                            let k_min = self.cfg.k_floor.max(3) as u64;
                            if let Some(mut airlock) = self.airlock.take() {
                                prof.buckets.retain(|b| b.count >= k_min);
                                for b in &mut prof.buckets {
                                    b.label = airlock.mask_secret_cell(&col_nm, &b.label);
                                }
                                self.airlock = Some(airlock);
                            } else {
                                prof.buckets.clear();
                            }
                        }
                    }
                }
                self.record_action(
                    "profile",
                    ToolRiskLevel::L0ReadOnly,
                    format!("剖析「{}.{}」统计分布", table, column),
                    true,
                );
                Ok(serde_json::to_value(&prof)?)
            }

            "diff_tables" => {
                let left = payload
                    .get("left_table")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let right = payload
                    .get("right_table")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let keys: Vec<String> = payload
                    .get("keys")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let compare_cols: Vec<String> = payload
                    .get("compare_cols")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let sample_limit = payload
                    .get("sample_limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(20)
                    .clamp(1, 200);

                let diff_res = self.run_table_diff(left, right, &keys, &compare_cols, sample_limit)?;
                self.record_action(
                    "diff_tables",
                    ToolRiskLevel::L0ReadOnly,
                    format!("跨表对账「{}」⇄「{}」", left, right),
                    true,
                );
                Ok(diff_res)
            }

            "save_table" => {
                self.ensure_write_allowed("save_table")?;
                let name = payload
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("python_result")
                    .trim();
                let raw_schema = payload
                    .get("schema")
                    .and_then(|v| v.as_str())
                    .unwrap_or("main")
                    .trim();
                let (schema, redirected) = if self.cfg.approval_mode == ToolApprovalMode::Strict
                    && raw_schema != SHADOW_STAGE_SCHEMA
                {
                    (SHADOW_STAGE_SCHEMA, true)
                } else {
                    (if raw_schema.is_empty() { "main" } else { raw_schema }, false)
                };
                let note = payload
                    .get("note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Python Workbench 产出表");
                let show = payload.get("show").and_then(|v| v.as_bool()).unwrap_or(true);
                let headers: Vec<String> = payload
                    .get("headers")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .map(|x| value_to_cell_str(x))
                            .collect()
                    })
                    .unwrap_or_default();
                let rows: Vec<Vec<String>> = payload
                    .get("rows")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .map(|r| {
                                r.as_array()
                                    .map(|cells| {
                                        cells
                                            .iter()
                                            .map(|c| {
                                                let s = value_to_cell_str(c);
                                                self.detokenize_for_local_user(&s)
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let total_rows = rows.len() as u64;
                let preview_rows: Vec<Vec<String>> = rows.iter().take(12).cloned().collect();
                let schema_owned = schema.to_string();
                let name_owned = name.to_string();
                let headers_for_mat = headers.clone();
                let note_owned = note.to_string();
                let created = self.kernel.call_blocking(move |g| {
                    g.materialize_python_cleaned_table_opts(
                        &schema_owned,
                        &name_owned,
                        headers_for_mat,
                        rows,
                        &note_owned,
                        "智能助手",
                        show,
                    )
                })??;
                self.snapshot_mutated = true;
                let qual = format!("{}.{}", created.schema, created.name);
                self.created_tables.push((qual.clone(), total_rows));
                self.capture_preview(headers, preview_rows, total_rows);
                self.record_action(
                    "save_table",
                    ToolRiskLevel::L1Reversible,
                    if redirected {
                        format!("严格策略重定向至影子表「{}」({} 行)", qual, total_rows)
                    } else {
                        format!("物化新表「{}」({} 行)", qual, total_rows)
                    },
                    true,
                );
                Ok(json!({
                    "schema": created.schema,
                    "name": created.name,
                    "qualified": created.qualified_sql(),
                    "row_count": total_rows,
                    "redirected_to_shadow": redirected,
                }))
            }

            "save_sql_table" => {
                self.ensure_write_allowed("save_sql_table")?;
                let name = payload
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("sql_derived")
                    .trim();
                let select_sql = payload
                    .get("select_sql")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let raw_schema = payload
                    .get("schema")
                    .and_then(|v| v.as_str())
                    .unwrap_or("main")
                    .trim();
                let (schema, redirected) = if self.cfg.approval_mode == ToolApprovalMode::Strict
                    && raw_schema != SHADOW_STAGE_SCHEMA
                {
                    (SHADOW_STAGE_SCHEMA, true)
                } else {
                    (if raw_schema.is_empty() { "main" } else { raw_schema }, false)
                };
                let note = payload
                    .get("note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Python Workbench SQL 零拷贝物化");
                let show = payload.get("show").and_then(|v| v.as_bool()).unwrap_or(true);

                let verdict = classify_sql_ast(select_sql);
                if verdict.risk != ToolRiskLevel::L0ReadOnly {
                    bail!("save_sql_table 的 select_sql 参数仅允许只读 SELECT / WITH 查询");
                }
                // 若 SQL 中包含合法会话代号（如 `WHERE "姓名" = '⟨人名_01⟩'`），在受信任本机物化前透明还原真值
                let effective_sql = self.detokenize_for_local_user(select_sql);

                let schema_owned = schema.to_string();
                let name_owned = name.to_string();
                let sql_owned = effective_sql;
                let note_owned = note.to_string();
                let (created, row_count) = self.kernel.call_blocking(move |g| {
                    g.materialize_sql_as_table(
                        &schema_owned,
                        &name_owned,
                        &sql_owned,
                        &note_owned,
                        "智能助手",
                        show,
                    )
                })??;
                self.snapshot_mutated = true;
                let qual = format!("{}.{}", created.schema, created.name);
                self.created_tables.push((qual.clone(), row_count));
                self.record_action(
                    "save_sql_table",
                    ToolRiskLevel::L1Reversible,
                    if redirected {
                        format!("严格策略重定向至影子表「{}」({} 行)", qual, row_count)
                    } else {
                        format!("DuckDB 零拷贝物化「{}」({} 行)", qual, row_count)
                    },
                    true,
                );
                Ok(json!({
                    "schema": created.schema,
                    "name": created.name,
                    "qualified": created.qualified_sql(),
                    "row_count": row_count,
                    "redirected_to_shadow": redirected,
                }))
            }

            "writer_open" => {
                self.ensure_write_allowed("writer_open")?;
                let name = payload
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("python_stream")
                    .trim();
                let raw_schema = payload
                    .get("schema")
                    .and_then(|v| v.as_str())
                    .unwrap_or("main")
                    .trim();
                let (schema, redirected) = if self.cfg.approval_mode == ToolApprovalMode::Strict
                    && raw_schema != SHADOW_STAGE_SCHEMA
                {
                    (SHADOW_STAGE_SCHEMA, true)
                } else {
                    (if raw_schema.is_empty() { "main" } else { raw_schema }, false)
                };
                let note = payload
                    .get("note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Python Workbench 流式高速写表")
                    .to_string();
                let show = payload.get("show").and_then(|v| v.as_bool()).unwrap_or(true);
                let mut col_specs: Vec<(String, String)> = Vec::new();
                if let Some(arr) = payload.get("columns").and_then(|v| v.as_array()) {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            col_specs.push((s.to_string(), "VARCHAR".to_string()));
                        } else if let Some(pair) = item.as_array()
                            && !pair.is_empty()
                        {
                            let cname = value_to_cell_str(&pair[0]);
                            let ctype = pair
                                .get(1)
                                .map(value_to_cell_str)
                                .unwrap_or_else(|| "VARCHAR".to_string());
                            col_specs.push((cname, ctype));
                        } else if let Some(obj) = item.as_object() {
                            let cname = obj
                                .get("name")
                                .map(value_to_cell_str)
                                .unwrap_or_default();
                            let ctype = obj
                                .get("type")
                                .map(value_to_cell_str)
                                .unwrap_or_else(|| "VARCHAR".to_string());
                            col_specs.push((cname, ctype));
                        }
                    }
                }
                if col_specs.is_empty() {
                    bail!("aurry.writer(name, columns) 必须提供至少 1 列定义");
                }
                let headers: Vec<String> = col_specs.iter().map(|(n, _)| n.clone()).collect();
                let schema_owned = schema.to_string();
                let name_owned = name.to_string();
                let specs_owned = col_specs.clone();
                let (table_ref, col_types) = self.kernel.call_blocking(move |g| {
                    g.begin_python_streaming_table(&schema_owned, &name_owned, &specs_owned)
                })??;
                let wid = format!("w_{}", self.next_writer_id);
                self.next_writer_id += 1;
                let resp = json!({
                    "writer_id": wid,
                    "schema": table_ref.schema,
                    "name": table_ref.name,
                    "qualified": table_ref.qualified_sql(),
                    "columns": headers,
                    "types": col_types,
                    "redirected_to_shadow": redirected,
                });
                self.writers.insert(
                    wid,
                    StreamingWriterSession {
                        table: table_ref,
                        headers,
                        col_types,
                        note,
                        show,
                        redirected,
                        total_rows: 0,
                        preview_rows: Vec::new(),
                        closed: false,
                    },
                );
                Ok(resp)
            }

            "writer_append" => {
                self.writer_append_calls += 1;
                let wid = payload
                    .get("writer_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (table, col_types) = {
                    let sess = self
                        .writers
                        .get(wid)
                        .ok_or_else(|| anyhow!("无效的 writer_id：{}", wid))?;
                    if sess.closed {
                        bail!("该流式写入器已关闭，无法继续追加");
                    }
                    (sess.table.clone(), sess.col_types.clone())
                };
                let rows: Vec<Vec<Option<String>>> = payload
                    .get("rows")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .map(|r| {
                                r.as_array()
                                    .map(|cells| {
                                        cells
                                            .iter()
                                            .map(|c| {
                                                if c.is_null() {
                                                    None
                                                } else {
                                                    Some(value_to_cell_str(c))
                                                }
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let preview_sample: Vec<Vec<String>> = {
                    let sess = self.writers.get(wid).unwrap();
                    let need = 12usize.saturating_sub(sess.preview_rows.len());
                    if need > 0 {
                        rows.iter()
                            .take(need)
                            .map(|r| {
                                r.iter()
                                    .map(|c| c.clone().unwrap_or_else(|| "—".into()))
                                    .collect()
                            })
                            .collect()
                    } else {
                        Vec::new()
                    }
                };
                let written = self.kernel.call_blocking(move |g| {
                    g.append_python_streaming_rows(&table, &col_types, &rows)
                })??;
                if let Some(sess) = self.writers.get_mut(wid) {
                    sess.total_rows = sess.total_rows.saturating_add(written);
                    sess.preview_rows.extend(preview_sample);
                }
                let total = self.writers.get(wid).map(|s| s.total_rows).unwrap_or(written);
                Ok(json!({ "written": written, "total_rows": total }))
            }

            "writer_close" => {
                let wid = payload
                    .get("writer_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (table, headers, note, show, redirected, total_rows, preview_rows) = {
                    let sess = self
                        .writers
                        .get_mut(wid)
                        .ok_or_else(|| anyhow!("无效的 writer_id：{}", wid))?;
                    if sess.closed {
                        return Ok(json!({
                            "schema": sess.table.schema,
                            "name": sess.table.name,
                            "qualified": sess.table.qualified_sql(),
                            "row_count": sess.total_rows,
                            "redirected_to_shadow": sess.redirected,
                        }));
                    }
                    sess.closed = true;
                    (
                        sess.table.clone(),
                        sess.headers.clone(),
                        sess.note.clone(),
                        sess.show,
                        sess.redirected,
                        sess.total_rows,
                        sess.preview_rows.clone(),
                    )
                };
                let tbl_for_fin = table.clone();
                let note_owned = note.clone();
                self.kernel.call_blocking(move |g| {
                    g.finish_python_streaming_table(
                        &tbl_for_fin,
                        total_rows,
                        &note_owned,
                        "智能助手",
                        show,
                    )
                })??;
                self.snapshot_mutated = true;
                let qual = format!("{}.{}", table.schema, table.name);
                self.created_tables.push((qual.clone(), total_rows));
                self.capture_preview(headers, preview_rows, total_rows);
                self.record_action(
                    "writer",
                    ToolRiskLevel::L1Reversible,
                    if redirected {
                        format!("流式写入影子表「{}」({} 行)", qual, total_rows)
                    } else {
                        format!("流式高速写入表「{}」({} 行)", qual, total_rows)
                    },
                    true,
                );
                Ok(json!({
                    "schema": table.schema,
                    "name": table.name,
                    "qualified": table.qualified_sql(),
                    "row_count": total_rows,
                    "redirected_to_shadow": redirected,
                }))
            }

            "chart" => {
                let raw_title = payload
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("分析图表")
                    .trim();
                let title = self.detokenize_for_local_user(raw_title);
                let x_label = payload
                    .get("x_label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("维度")
                    .trim()
                    .to_string();
                let y_label = payload
                    .get("y_label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("指标")
                    .trim()
                    .to_string();
                let subtitle = payload
                    .get("subtitle")
                    .and_then(|v| v.as_str())
                    .map(|s| self.detokenize_for_local_user(s.trim()))
                    .filter(|s| !s.is_empty());
                let kind = match payload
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
                if let Some(arr) = payload.get("points").and_then(|v| v.as_array()) {
                    for item in arr.iter().take(24) {
                        let raw_lbl = item
                            .get("label")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or_default();
                        let lbl: String = self
                            .detokenize_for_local_user(raw_lbl)
                            .chars()
                            .take(16)
                            .collect();
                        let val = item.get("value").and_then(|v| v.as_f64());
                        if !lbl.is_empty()
                            && let Some(v) = val
                            && v.is_finite()
                        {
                            points.push(ChartDataPoint { label: lbl, value: v });
                        }
                    }
                }
                if points.len() < 2 {
                    bail!("aurry.chart 至少需要 2 个有效数值数据点");
                }
                let pt_count = points.len();
                self.charts.push(AgentChartSpec {
                    title: title.clone(),
                    x_label,
                    y_label,
                    kind,
                    subtitle,
                    points,
                });
                self.record_action(
                    "chart",
                    ToolRiskLevel::L0ReadOnly,
                    format!("生成图表「{}」({} 个点)", title, pt_count),
                    true,
                );
                Ok(json!({ "ok": true, "title": title, "points_count": pt_count }))
            }

            "view" => {
                let payload_owned = payload.clone();
                let steps = self.kernel.call_blocking(move |guard| {
                    let mut steps = Vec::new();
                    if let Some(tbl_name) = payload_owned
                        .get("table")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let tbl = guard.resolve_table_ref(tbl_name)?;
                        guard.dispatch(
                            WorkbenchAction::FocusTable { table: tbl.clone() },
                            "智能助手",
                        )?;
                        steps.push(format!("打开表「{}」", tbl.name));
                    }
                    if let Some(sql) = payload_owned
                        .get("sql")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let verdict = classify_sql_ast(sql);
                        if verdict.risk != ToolRiskLevel::L0ReadOnly {
                            bail!("aurry.view(sql=...) 仅允许只读 SELECT 查询");
                        }
                        guard.dispatch(
                            WorkbenchAction::ExecuteSheetSql {
                                sql: sql.to_string(),
                                summary_tag: Some("AI 联动视图".into()),
                            },
                            "智能助手",
                        )?;
                        steps.push("投影查询至主画布".into());
                    }
                    if let Some(fcol) = payload_owned
                        .get("filter_col")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let expr = payload_owned
                            .get("filter_expr")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        guard.dispatch(
                            WorkbenchAction::SetColumnFilter {
                                column: fcol.to_string(),
                                expression: expr.clone(),
                            },
                            "智能助手",
                        )?;
                        steps.push(format!(
                            "筛选「{}」={}",
                            fcol,
                            expr.as_deref().unwrap_or("清除")
                        ));
                    }
                    if let Some(scol) = payload_owned
                        .get("sort_col")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let desc = payload_owned
                            .get("descending")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        guard.dispatch(
                            WorkbenchAction::SortByColumn {
                                column: scol.to_string(),
                                descending: desc,
                            },
                            "智能助手",
                        )?;
                        steps.push(format!(
                            "按「{}」{}",
                            scol,
                            if desc { "降序" } else { "升序" }
                        ));
                    }
                    Ok::<_, anyhow::Error>(steps)
                })??;
                self.snapshot_mutated = true;
                let summary = if steps.is_empty() {
                    "视图保持不变".into()
                } else {
                    steps.join(" → ")
                };
                self.record_action("view", ToolRiskLevel::L0ReadOnly, summary.clone(), true);
                Ok(json!({ "ok": true, "summary": summary }))
            }

            "export" => {
                self.ensure_write_allowed("export")?;
                let src = payload
                    .get("sql_or_table")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let fname = payload
                    .get("file_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Aurry分析结果")
                    .trim();
                let fmt = match payload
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
                let mask_secret = payload
                    .get("mask_secret")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let sql = normalize_sql_or_table(src, &self.kernel)?;
                let verdict = classify_sql_ast(&sql);
                if verdict.risk != ToolRiskLevel::L0ReadOnly {
                    bail!("导出仅允许只读表名或 SELECT 查询");
                }
                let clean_stem = sanitize_table_name(fname);
                let dest = safe_export_dir().join(format!("{}.{}", clean_stem, fmt.extension()));
                let opts = ExportOptions {
                    format: fmt,
                    csv_utf8_bom: true,
                    mask_secret_columns: mask_secret,
                    sheet_name: Some(clean_stem),
                    ..Default::default()
                };
                let receipt = self
                    .kernel
                    .export_query_independent(&sql, &dest, &opts, None)?;
                let rows = receipt.row_count;
                self.snapshot_mutated = true;
                let dest_str = dest.display().to_string();
                self.exported_files.push(dest_str.clone());
                self.record_action(
                    "export",
                    ToolRiskLevel::L1Reversible,
                    format!("导出 {} ({} 行)", dest.file_name().and_then(|n| n.to_str()).unwrap_or("文件"), rows),
                    true,
                );
                Ok(json!({ "path": dest_str, "row_count": rows, "format": fmt.short_name() }))
            }

            "export_workbook" => {
                self.ensure_write_allowed("export_workbook")?;
                let fname = payload
                    .get("file_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Aurry多表报告")
                    .trim();
                let mask_secret = payload
                    .get("mask_secret")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut sheets: Vec<(String, String)> = Vec::new();
                if let Some(arr) = payload.get("sheets").and_then(|v| v.as_array()) {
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
                            let sql = normalize_sql_or_table(src, &self.kernel)?;
                            let verdict = classify_sql_ast(&sql);
                            if verdict.risk != ToolRiskLevel::L0ReadOnly {
                                bail!("Sheet「{}」仅允许只读表名或 SELECT 查询", sname);
                            }
                            sheets.push((sname.to_string(), sql));
                        }
                    }
                }
                if sheets.is_empty() {
                    bail!("export_workbook 至少需要提供 1 个有效的 Sheet");
                }
                let clean_stem = sanitize_table_name(fname);
                let dest = safe_export_dir().join(format!("{}.xlsx", clean_stem));
                let sheet_cnt = sheets.len();
                let dest_clone = dest.clone();
                let rows = self.kernel.call_blocking(move |guard| {
                    guard.dispatch(
                        WorkbenchAction::ExportQueriesToWorkbook {
                            sheets,
                            target_path: dest_clone,
                            mask_secret_columns: mask_secret,
                        },
                        "智能助手",
                    )?;
                    Ok::<_, anyhow::Error>(
                        guard
                            .snapshot()
                            .ok()
                            .and_then(|s| s.last_export_receipt)
                            .map(|r| r.row_count)
                            .unwrap_or(0),
                    )
                })??;
                self.snapshot_mutated = true;
                let dest_str = dest.display().to_string();
                self.exported_files.push(dest_str.clone());
                self.record_action(
                    "export_workbook",
                    ToolRiskLevel::L1Reversible,
                    format!("导出 {} 个 Sheet 工作簿（共 {} 行）", sheet_cnt, rows),
                    true,
                );
                Ok(json!({
                    "path": dest_str,
                    "sheet_count": sheet_cnt,
                    "row_count": rows,
                }))
            }

            "mark_sensitivity" => {
                self.ensure_write_allowed("mark_sensitivity")?;
                let table = payload
                    .get("table")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let column = payload
                    .get("column")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let level = match payload
                    .get("level")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "public" | "公开" => SensitivityLevel::Public,
                    "sensitive" | "敏感" => SensitivityLevel::Sensitive,
                    "secret" | "涉密" => SensitivityLevel::Secret,
                    other => bail!("无效密级 `{}`，仅支持 public / sensitive / secret", other),
                };
                let tbl_owned = table.to_string();
                let col_owned = column.to_string();
                let tbl = self.kernel.call_blocking(move |guard| {
                    let tbl = guard.resolve_table_ref(&tbl_owned)?;
                    guard.dispatch(
                        WorkbenchAction::SetColumnSensitivity {
                            table: tbl.clone(),
                            column: col_owned,
                            level,
                        },
                        "智能助手",
                    )?;
                    Ok::<_, anyhow::Error>(tbl)
                })??;
                if level == SensitivityLevel::Secret {
                    self.tainted_secret_cols.insert(column.to_string());
                }
                self.snapshot_mutated = true;
                self.record_action(
                    "mark_sensitivity",
                    ToolRiskLevel::L1Reversible,
                    format!("标注「{}.{}」为 {}", tbl.name, column, level.label_cn()),
                    true,
                );
                Ok(json!({ "ok": true, "table": tbl.name, "column": column, "level": level.label_cn() }))
            }

            "propose_mutation" => {
                self.ensure_write_allowed("propose_mutation")?;
                let sql = payload
                    .get("sql")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let reason = payload
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("AI 建议的数据修改");
                let upper_head = sql
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if !matches!(upper_head.as_str(), "UPDATE" | "DELETE") {
                    bail!("propose_mutation 仅支持单表 UPDATE 或 DELETE 语句进入原地差异预演");
                }
                let sql_owned = sql.to_string();
                let tag_owned: String = reason.chars().take(24).collect();
                let mp_opt = self.kernel.call_blocking(move |guard| {
                    guard.dispatch(
                        WorkbenchAction::ExecuteSheetSql {
                            sql: sql_owned,
                            summary_tag: Some(tag_owned),
                        },
                        "智能助手",
                    )?;
                    Ok::<_, anyhow::Error>(guard.snapshot().ok().and_then(|s| s.pending_mutation))
                })??;
                let Some(mp) = mp_opt else {
                    bail!("该语句未生成可预演的修改差异");
                };
                self.snapshot_mutated = true;
                self.pending_l2 = Some((
                    mp.target_table.name.clone(),
                    reason.to_string(),
                    mp.affected_rows,
                ));
                self.record_action(
                    "propose_mutation",
                    ToolRiskLevel::L2Destructive,
                    format!(
                        "生成「{}」原地差异预演（影响 {} 行，待用户确认）",
                        mp.target_table.name, mp.affected_rows
                    ),
                    true,
                );
                Ok(json!({
                    "table": mp.target_table.name,
                    "affected_rows": mp.affected_rows,
                    "updated_rows": mp.updated_rows,
                    "deleted_rows": mp.deleted_rows,
                    "status": "pending_user_approval",
                }))
            }

            "staged_imports" => {
                let snap = self.kernel.call_blocking(|g| g.snapshot())??;
                let Some(sess) = snap.import_session else {
                    return Ok(json!({ "active": false, "tables": [], "locked_files": [] }));
                };
                let tables: Vec<Value> = sess
                    .tables
                    .iter()
                    .map(|t| {
                        json!({
                            "id": t.id,
                            "source_file_name": t.source_file_name,
                            "sheet_name": t.sheet_name,
                            "target_table_name": t.target_table_name,
                            "target_schema": t.target_schema,
                            "selected": t.selected,
                            "header_row_idx": t.header_row_idx,
                            "row_count": t.row_count,
                            "column_count": t.column_count,
                            "preview_headers": t.preview_headers,
                            "smart_notes": t.smart_notes,
                        })
                    })
                    .collect();
                let locked: Vec<Value> = sess
                    .locked_files
                    .iter()
                    .map(|f| {
                        json!({
                            "id": f.id,
                            "file_name": f.file_name,
                            "last_error": f.last_error,
                        })
                    })
                    .collect();
                self.record_action(
                    "staged_imports",
                    ToolRiskLevel::L0ReadOnly,
                    format!("读取 {} 张待导入暂存表", tables.len()),
                    true,
                );
                Ok(json!({
                    "active": true,
                    "tables": tables,
                    "locked_files": locked,
                    "merge_into_single": sess.merge_into_single,
                }))
            }

            "import_files" => {
                self.ensure_write_allowed("import_files")?;
                let raw_paths: Vec<PathBuf> = payload
                    .get("paths")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(PathBuf::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if raw_paths.is_empty() {
                    bail!("import_files 需要至少 1 个本地表格文件或目录路径");
                }
                for p in &raw_paths {
                    if !p.exists() {
                        bail!("路径不存在：{}", p.display());
                    }
                    if p.is_file() && !is_supported_tabular_path(p) {
                        bail!(
                            "安全沙箱仅允许导入受支持的表格/压缩归档文件（xlsx/xls/csv/parquet/json/zip），已拒绝：{}",
                            p.display()
                        );
                    }
                }
                let count = self.kernel.call_blocking(move |guard| {
                    guard.dispatch(
                        WorkbenchAction::StageImportFiles { paths: raw_paths },
                        "智能助手",
                    )?;
                    Ok::<_, anyhow::Error>(
                        guard
                            .snapshot()
                            .ok()
                            .and_then(|s| s.import_session)
                            .map(|s| s.tables.len())
                            .unwrap_or(0),
                    )
                })??;
                self.snapshot_mutated = true;
                self.record_action(
                    "import_files",
                    ToolRiskLevel::L1Reversible,
                    format!("载入 {} 张待导入表至预演区", count),
                    true,
                );
                Ok(json!({ "staged_table_count": count }))
            }

            "configure_import" => {
                self.ensure_write_allowed("configure_import")?;
                let id = payload
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if id.is_empty() {
                    bail!("configure_import 需要指定暂存表 id");
                }
                let target_name = payload
                    .get("target_name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let target_schema = payload
                    .get("target_schema")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let selected = payload.get("selected").and_then(|v| v.as_bool());
                let header_row_idx = payload
                    .get("header_row")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize);
                let id_for_act = id.clone();
                self.kernel.call_blocking(move |g| {
                    g.dispatch(
                        WorkbenchAction::UpdateStagedImport {
                            id: id_for_act,
                            target_name,
                            target_schema,
                            selected,
                            header_row_idx,
                        },
                        "智能助手",
                    )
                })??;
                self.snapshot_mutated = true;
                self.record_action(
                    "configure_import",
                    ToolRiskLevel::L1Reversible,
                    format!("微调暂存导入项 {}", id),
                    true,
                );
                Ok(json!({ "ok": true }))
            }

            "commit_import" => {
                self.ensure_write_allowed("commit_import")?;
                if self.cfg.approval_mode == ToolApprovalMode::Strict {
                    bail!("严格审阅策略下请由用户在导入预演区点击「确认正式入库」");
                }
                self.kernel
                    .call_blocking(|g| g.dispatch(WorkbenchAction::CommitImportSession, "智能助手"))??;
                self.snapshot_mutated = true;
                self.record_action(
                    "commit_import",
                    ToolRiskLevel::L1Reversible,
                    "提交待导入预演表正式入库",
                    true,
                );
                Ok(json!({ "ok": true }))
            }

            "memories" => {
                let snap = self.kernel.call_blocking(|g| g.snapshot())??;
                let mems: Vec<Value> = snap
                    .workspace_memories
                    .iter()
                    .map(|m| json!({ "scope": m.scope, "title": m.title, "content": m.content }))
                    .collect();
                Ok(json!({ "memories": mems }))
            }

            "telemetry" => {
                let only_errors = payload
                    .get("only_errors")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let limit = payload
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(15)
                    .clamp(1, 50) as usize;
                let entries = self
                    .kernel
                    .call_blocking(move |g| g.query_agent_telemetry(true, None, limit * 2))??;
                let filtered: Vec<Value> = entries
                    .into_iter()
                    .filter(|e| !only_errors || e.error_detail.is_some())
                    .take(limit)
                    .map(|e| {
                        json!({
                            "actor": e.actor,
                            "summary": e.summary,
                            "table": e.active_table,
                            "error": e.error_detail,
                            "elapsed_ms": e.elapsed_ms,
                        })
                    })
                    .collect();
                Ok(json!({ "entries": filtered }))
            }

            unknown => bail!("未知的 Aurry 桥接指令：`{}`", unknown),
        }
    }

    /// DuckDB 引擎级跨表对账 Diff（百万行级全量对比，输出仅左表、仅右表、值差异计数与采样）
    fn run_table_diff(
        &mut self,
        left: &str,
        right: &str,
        keys: &[String],
        compare_cols: &[String],
        sample_limit: u64,
    ) -> Result<Value> {
        if keys.is_empty() {
            bail!("diff_tables 必须至少指定 1 个关联主键列 keys");
        }
        let left_owned = left.to_string();
        let right_owned = right.to_string();
        let ((left_ref, left_cols), (right_ref, right_cols)) =
            self.kernel.call_blocking(move |g| {
                let l = g.list_table_columns_full(&left_owned)?;
                let r = g.list_table_columns_full(&right_owned)?;
                Ok::<_, anyhow::Error>((l, r))
            })??;

        let left_names: HashSet<&str> = left_cols.iter().map(|c| c.name.as_str()).collect();
        let right_names: HashSet<&str> = right_cols.iter().map(|c| c.name.as_str()).collect();
        for k in keys {
            if !left_names.contains(k.as_str()) {
                bail!("左表「{}」不存在主键列「{}」", left_ref.name, k);
            }
            if !right_names.contains(k.as_str()) {
                bail!("右表「{}」不存在主键列「{}」", right_ref.name, k);
            }
        }

        let effective_compare: Vec<String> = if compare_cols.is_empty() {
            left_cols
                .iter()
                .map(|c| c.name.clone())
                .filter(|name| right_names.contains(name.as_str()) && !keys.contains(name))
                .take(12)
                .collect()
        } else {
            compare_cols
                .iter()
                .filter(|c| left_names.contains(c.as_str()) && right_names.contains(c.as_str()))
                .cloned()
                .collect()
        };

        let join_cond = keys
            .iter()
            .map(|k| {
                let q = quote_ident(k);
                format!("CAST(l.{} AS VARCHAR) = CAST(r.{} AS VARCHAR)", q, q)
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        let first_key_q = quote_ident(&keys[0]);

        let diff_cond = if effective_compare.is_empty() {
            "FALSE".to_string()
        } else {
            effective_compare
                .iter()
                .map(|c| {
                    let q = quote_ident(c);
                    format!(
                        "CAST(l.{} AS VARCHAR) IS DISTINCT FROM CAST(r.{} AS VARCHAR)",
                        q, q
                    )
                })
                .collect::<Vec<_>>()
                .join(" OR ")
        };

        let summary_sql = format!(
            "SELECT \
                COUNT(*) FILTER (WHERE r.{fk} IS NULL) AS only_in_left, \
                COUNT(*) FILTER (WHERE l.{fk} IS NULL) AS only_in_right, \
                COUNT(*) FILTER (WHERE l.{fk} IS NOT NULL AND r.{fk} IS NOT NULL AND ({dc})) AS value_mismatch, \
                COUNT(*) FILTER (WHERE l.{fk} IS NOT NULL AND r.{fk} IS NOT NULL AND NOT ({dc})) AS exact_match \
             FROM {lq} AS l FULL OUTER JOIN {rq} AS r ON {jc}",
            fk = first_key_q,
            dc = diff_cond,
            lq = left_ref.qualified_sql(),
            rq = right_ref.qualified_sql(),
            jc = join_cond,
        );

        let sum_page = self.query_readonly_lockfree(&summary_sql, 4, false)?;
        let parse_u64 = |idx: usize| -> u64 {
            sum_page
                .rows
                .first()
                .and_then(|r| r.get(idx))
                .and_then(|c| c.as_deref())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
        };
        let only_in_left = parse_u64(0);
        let only_in_right = parse_u64(1);
        let value_mismatch = parse_u64(2);
        let exact_match = parse_u64(3);

        // 抽取前 sample_limit 条差异样本
        let mut select_cols = vec![format!(
            "CASE \
                WHEN r.{fk} IS NULL THEN '仅左表' \
                WHEN l.{fk} IS NULL THEN '仅右表' \
                ELSE '指标差异' \
             END AS \"差异类型\"",
            fk = first_key_q
        )];
        for k in keys {
            let q = quote_ident(k);
            select_cols.push(format!("COALESCE(CAST(l.{q} AS VARCHAR), CAST(r.{q} AS VARCHAR)) AS {q}"));
        }
        for c in effective_compare.iter().take(4) {
            let q = quote_ident(c);
            let left_alias = quote_ident(&format!("左_{}", c));
            let right_alias = quote_ident(&format!("右_{}", c));
            select_cols.push(format!("CAST(l.{q} AS VARCHAR) AS {left_alias}"));
            select_cols.push(format!("CAST(r.{q} AS VARCHAR) AS {right_alias}"));
        }

        let sample_sql = format!(
            "SELECT {} FROM {} AS l FULL OUTER JOIN {} AS r ON {} \
             WHERE r.{} IS NULL OR l.{} IS NULL OR ({}) LIMIT {}",
            select_cols.join(", "),
            left_ref.qualified_sql(),
            right_ref.qualified_sql(),
            join_cond,
            first_key_q,
            first_key_q,
            diff_cond,
            sample_limit
        );

        let sample_page = self.query_readonly_lockfree(&sample_sql, sample_limit, false)?;
        // 源表存在任何涉密列即标记污点并动态吸收样本实体
        let mut secret_col_names: HashSet<String> = HashSet::new();
        for c in left_cols.iter().chain(right_cols.iter()) {
            if c.sensitivity == SensitivityLevel::Secret {
                self.tainted_secret_cols.insert(c.name.clone());
                secret_col_names.insert(c.name.clone());
                secret_col_names.insert(format!("左_{}", c.name));
                secret_col_names.insert(format!("右_{}", c.name));
            }
        }
        self.absorb_secret_page(&sample_page);

        let headers: Vec<String> = sample_page.columns.iter().map(|c| c.name.clone()).collect();
        let preview_rows: Vec<Vec<String>> = sample_page
            .rows
            .iter()
            .take(12)
            .map(|r| {
                r.iter()
                    .map(|c| c.clone().unwrap_or_else(|| "—".into()))
                    .collect()
            })
            .collect();
        self.capture_preview(
            headers.clone(),
            preview_rows,
            only_in_left + only_in_right + value_mismatch,
        );

        let vm_rows: Vec<Vec<String>> = if self.is_vm_physically_blind()
            && !secret_col_names.is_empty()
            && let Some(mut airlock) = self.airlock.take()
        {
            let out_rows = sample_page
                .rows
                .iter()
                .map(|r| {
                    sample_page
                        .columns
                        .iter()
                        .enumerate()
                        .map(|(ci, col)| {
                            let raw = r.get(ci).and_then(|c| c.as_deref()).unwrap_or("—");
                            if col.sensitivity == SensitivityLevel::Secret
                                || secret_col_names.contains(&col.name)
                            {
                                airlock.mask_secret_cell_for_python_vm(&col.name, col.is_numeric, raw)
                            } else {
                                raw.to_string()
                            }
                        })
                        .collect()
                })
                .collect();
            self.airlock = Some(airlock);
            out_rows
        } else {
            sample_page
                .rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| c.clone().unwrap_or_else(|| "—".into()))
                        .collect()
                })
                .collect()
        };

        Ok(json!({
            "left_table": left_ref.name,
            "right_table": right_ref.name,
            "keys": keys,
            "compared_columns": effective_compare,
            "only_in_left": only_in_left,
            "only_in_right": only_in_right,
            "value_mismatch": value_mismatch,
            "exact_match": exact_match,
            "sample_headers": headers,
            "sample_rows": vm_rows,
        }))
    }
}

/// 在纯 Rust 隔离沙箱中运行 Aurry Python Workbench 脚本（原生能力桥 + 污点追踪 + 双域出口熔断）
pub fn run_workbench_script(
    script: &str,
    kernel: KernelHandle,
    cfg: PythonWorkbenchConfig,
) -> Result<PythonWorkbenchOutput> {
    run_workbench_script_cancellable(script, kernel, cfg, None)
}

/// 可协同取消版本的 Python Workbench 执行器（兼容直接调用，公网模式下自动创建临时空气锁实例）
pub fn run_workbench_script_cancellable(
    script: &str,
    kernel: KernelHandle,
    cfg: PythonWorkbenchConfig,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<PythonWorkbenchOutput> {
    let mut temp_airlock = AirlockSession::new(cfg.posture, &[], &[]);
    run_workbench_script_with_airlock(script, kernel, cfg, Some(&mut temp_airlock), cancel)
}

/// 绑定会话级 `AirlockSession` 的企业双域盲算 Python Workbench 执行器：
/// - 共享同一会话 AES-FF1 密钥、实体代号字典与数值盲化因子 $\alpha$；
/// - 无论脚本成功、报错、超时还是取消，均通过 RAII 守卫无损归还 `AirlockSession` 给调用方；
/// - 无论是用户主动停止还是执行超时，都会立刻物理中断 DuckDB 读写双通道（`interrupt_write` + `interrupt_agent`）。
pub fn run_workbench_script_with_airlock(
    script: &str,
    kernel: KernelHandle,
    cfg: PythonWorkbenchConfig,
    mut airlock: Option<&mut AirlockSession>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<PythonWorkbenchOutput> {
    if script.trim().is_empty() {
        bail!("Python 剧本代码不能为空");
    }

    let script_owned = script.to_string();
    // timeout_secs == 0 表示不设人为超时，由用户随时点击「停止」实时中断
    let deadline: Option<Duration> = if cfg.timeout_secs == 0 {
        None
    } else {
        Some(Duration::from_secs(cfg.timeout_secs))
    };
    let timeout_secs = cfg.timeout_secs;
    let local_trusted = cfg.local_trusted_context;
    let posture = cfg.posture;
    let started = Instant::now();

    let moved_airlock = airlock.as_deref_mut().map(|a| {
        std::mem::replace(a, AirlockSession::new(SecurityPosture::OfflineAirgap, &[], &[]))
    });

    let kernel_for_interrupt = kernel.clone();
    let state = Arc::new(Mutex::new(BridgeRuntimeState::new(
        kernel,
        cfg,
        moved_airlock,
        cancel.clone(),
    )));
    // RAII 归还守卫：确保即使早退/报错/超时，会话空气锁密钥与代号字典也完整归还
    struct AirlockRestoreGuard<'a> {
        state: Arc<Mutex<BridgeRuntimeState>>,
        slot: Option<&'a mut AirlockSession>,
    }
    impl Drop for AirlockRestoreGuard<'_> {
        fn drop(&mut self) {
            if let Some(target) = self.slot.as_deref_mut()
                && let Some(restored) = self.state.lock().airlock.take()
            {
                *target = restored;
            }
        }
    }
    let _restore_guard = AirlockRestoreGuard {
        state: state.clone(),
        slot: airlock,
    };

    let state_worker = state.clone();
    let (tx, rx) = mpsc::channel::<Result<RawWorkbenchPayload>>();

    std::thread::Builder::new()
        .name("aurry-py-workbench".into())
        .spawn(move || {
            let res = execute_workbench_vm(&script_owned, state_worker);
            let _ = tx.send(res);
        })
        .map_err(|e| anyhow!("无法启动 Python Workbench 沙箱线程：{}", e))?;

    let raw = loop {
        if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
            kernel_for_interrupt.interrupt_write();
            kernel_for_interrupt.interrupt_agent();
            bail!("已按用户要求中止 Python 剧本（底层 DuckDB 算子已同步中断）");
        }
        let slice = if let Some(limit) = deadline {
            let elapsed = started.elapsed();
            if elapsed >= limit {
                if let Some(ref c) = cancel {
                    c.store(true, Ordering::Relaxed);
                }
                kernel_for_interrupt.interrupt_write();
                kernel_for_interrupt.interrupt_agent();
                bail!(
                    "Python Workbench 脚本执行超时（>{} 秒），已安全中止并物理中断底层 DuckDB 计算",
                    timeout_secs
                );
            }
            (limit - elapsed).min(Duration::from_millis(120))
        } else {
            Duration::from_millis(120)
        };
        match rx.recv_timeout(slice) {
            Ok(res) => break res?,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("Python Workbench 沙箱异常终止");
            }
        }
    };

    if !raw.ok {
        let mut msg = raw
            .error
            .unwrap_or_else(|| "Python Workbench 脚本执行失败".to_string());
        if !raw.stdout.trim().is_empty() {
            let tail: String = raw.stdout.trim().chars().take(600).collect();
            msg.push_str(&format!("\n【前置输出】{}", tail));
        }
        bail!("{}", msg);
    }

    let guard = state.lock();
    let mut tainted: Vec<String> = guard.tainted_secret_cols.iter().cloned().collect();
    tainted.sort();

    // 双域 Egress 出口熔断：公网模式严格限制字符与涉密行数，本地/内网模式放开上限
    let (stdout_log, stdout_truncated) = apply_egress_stdout_budget(
        &raw.stdout,
        posture,
        local_trusted,
        !tainted.is_empty(),
    );

    Ok(PythonWorkbenchOutput {
        stdout_log,
        stdout_truncated,
        summary_markdown: raw.summary_markdown.filter(|s| !s.trim().is_empty()),
        charts: guard.charts.clone(),
        created_tables: guard.created_tables.clone(),
        exported_files: guard.exported_files.clone(),
        actions: guard.actions.clone(),
        tainted_secret_columns: tainted,
        discovered_secret_entities: guard.discovered_entities.clone(),
        pending_l2_approval: guard.pending_l2.clone(),
        snapshot_mutated: guard.snapshot_mutated,
        preview_headers: guard.last_preview_headers.clone(),
        preview_rows: guard.last_preview_rows.clone(),
        preview_total_rows: guard.last_preview_total_rows,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn execute_workbench_vm(
    user_script: &str,
    state: Arc<Mutex<BridgeRuntimeState>>,
) -> Result<RawWorkbenchPayload> {
    let interp = InterpreterBuilder::new().init_stdlib().build();

    let raw_json_result: Result<String> = interp.enter(|vm| {
        let scope = vm.new_scope_with_builtins();
        let entropy_seed = {
            let u = uuid::Uuid::new_v4().as_u128();
            ((u >> 64) as u64) ^ (u as u64)
        };
        scope
            .globals
            .set_item("__aurry_user_code__", vm.ctx.new_str(user_script).into(), vm)
            .map_err(|e| format_py_err(vm, e))?;
        scope
            .globals
            .set_item(
                "__aurry_entropy_seed__",
                vm.ctx.new_int(entropy_seed).into(),
                vm,
            )
            .map_err(|e| format_py_err(vm, e))?;

        let bridge_state = state.clone();
        let bridge_fn = vm.new_function(
            "__aurry_bridge_call__",
            move |op: String, payload_json: String| -> String {
                let payload: Value =
                    serde_json::from_str(&payload_json).unwrap_or_else(|_| json!({}));
                let res = bridge_state.lock().handle_bridge_call(&op, &payload);
                match res {
                    Ok(data) => json!({ "ok": true, "data": data }).to_string(),
                    Err(e) => json!({ "ok": false, "error": format!("{}", e) }).to_string(),
                }
            },
        );
        scope
            .globals
            .set_item("__aurry_bridge_call__", bridge_fn.into(), vm)
            .map_err(|e| format_py_err(vm, e))?;

        let full_harness = format!("{}\n{}", SANDBOX_SAFE_STDLIB_SHIMS_PY, WORKBENCH_HARNESS_PY);
        let code_obj = vm
            .compile(
                &full_harness,
                vm::compiler::Mode::Exec,
                "<aurry_workbench_harness>".to_owned(),
            )
            .map_err(|e| anyhow!("Workbench 沙箱引导脚本编译失败：{:?}", e))?;

        vm.run_code_obj(code_obj, scope.clone())
            .map_err(|e| format_py_err(vm, e))?;

        let out_obj = scope
            .globals
            .get_item("__aurry_output_json__", vm)
            .map_err(|e| format_py_err(vm, e))?;
        let out_str: String = out_obj.try_into_value(vm).map_err(|e| format_py_err(vm, e))?;
        Ok(out_str)
    });

    let raw = raw_json_result?;
    let parsed: RawWorkbenchPayload =
        serde_json::from_str(&raw).map_err(|e| anyhow!("解析 Workbench 沙箱输出失败：{}", e))?;
    Ok(parsed)
}

fn apply_egress_stdout_budget(
    raw: &str,
    posture: SecurityPosture,
    local_trusted: bool,
    touched_secret: bool,
) -> (String, bool) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), false);
    }

    let (char_limit, line_limit) = if local_trusted || posture == SecurityPosture::TrustedIntranet {
        (32_000usize, 500usize)
    } else if touched_secret {
        (4_800usize, 60usize)
    } else {
        (12_000usize, 200usize)
    };

    let lines: Vec<&str> = trimmed.lines().collect();
    let mut clipped = if lines.len() > line_limit {
        lines[..line_limit].join("\n")
    } else {
        trimmed.to_string()
    };
    let mut truncated = lines.len() > line_limit;

    if clipped.chars().count() > char_limit {
        clipped = clipped.chars().take(char_limit).collect();
        truncated = true;
    }

    if truncated {
        if touched_secret && !local_trusted {
            clipped.push_str("\n…[已触发公网数据面出口熔断：请仅 print 聚合指标或少量样本，勿批量打印涉密原表]");
        } else {
            clipped.push_str("\n…[输出过长已自动截断]");
        }
    }
    (clipped, truncated)
}

fn normalize_sql_or_table(src: &str, kernel: &KernelHandle) -> Result<String> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        bail!("SQL 或表名不能为空");
    }
    let lower = trimmed.to_ascii_lowercase();
    let trimmed_owned = trimmed.to_string();
    if lower.starts_with("select ") || lower.starts_with("with ") {
        Ok(trimmed_owned)
    } else if let Ok(Ok(tbl)) = kernel.call_blocking(move |g| g.resolve_table_ref(&trimmed_owned)) {
        Ok(format!("SELECT * FROM {}", tbl.qualified_sql()))
    } else {
        Ok(format!("SELECT * FROM {}", quote_ident(trimmed)))
    }
}

fn safe_export_dir() -> PathBuf {
    dirs::desktop_dir()
        .or_else(dirs::document_dir)
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn value_to_cell_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn page_to_bridge_json(page: &aurry_proto::SheetPage, limit: u64) -> Value {
    let headers: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
    let cols: Vec<Value> = page
        .columns
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "data_type": c.data_type,
                "short_type": c.short_type_badge(),
                "is_numeric": c.is_numeric,
                "is_secret": c.sensitivity == SensitivityLevel::Secret,
            })
        })
        .collect();
    let has_secret = page
        .columns
        .iter()
        .any(|c| c.sensitivity == SensitivityLevel::Secret);
    let rows: Vec<Vec<String>> = page
        .rows
        .iter()
        .map(|r| r.iter().map(|c| c.clone().unwrap_or_default()).collect())
        .collect();
    json!({
        "headers": headers,
        "rows": rows,
        "total_rows": page.total_rows,
        "truncated": page.total_rows > limit,
        "elapsed_ms": page.elapsed_ms,
        "columns": cols,
        "has_secret": has_secret,
    })
}

fn format_py_err(vm: &vm::VirtualMachine, exc: vm::builtins::PyBaseExceptionRef) -> anyhow::Error {
    let mut msg = String::new();
    let _ = vm.write_exception(&mut msg, &exc);
    anyhow!("Python Workbench 异常：{}", msg.trim())
}

const WORKBENCH_HARNESS_PY: &str = r#"
import io
import json

_ALLOWED_MODULES = {
    "re", "json", "csv", "math", "cmath", "decimal", "datetime", "time", "calendar",
    "collections", "itertools", "functools", "operator", "string", "textwrap",
    "unicodedata", "statistics", "fractions", "bisect", "heapq", "copy", "io",
    "typing", "enum", "dataclasses", "numbers", "difflib", "hashlib", "hmac", "base64",
    "urllib", "urllib.parse",
    "random", "uuid", "secrets", "struct", "array", "binascii", "zlib", "gzip",
    "pprint", "shlex", "fnmatch", "abc", "contextlib", "types", "weakref", "copyreg",
    "html", "html.parser", "xml", "xml.etree", "xml.etree.ElementTree",
    "email", "email.utils", "ipaddress", "colorsys", "graphlib", "keyword",
}

# 预先在沙箱锁定前加载依赖底层熵源（如 os.urandom）的纯数据安全模块：
# 用户代码 `import random / uuid / secrets / statistics / gzip / ipaddress` 可 100% 正常使用，
# 但直接 `import os / sys / subprocess / socket` 或调用 `open()` 仍会被铁闸彻底阻断！
_PRELOADED_SAFE = _install_safe_entropy_modules(__aurry_entropy_seed__)
for _mod_name in (
    "statistics", "datetime", "decimal",
    "hashlib", "hmac", "base64", "zlib", "ipaddress",
    "collections", "itertools", "functools", "re", "csv", "math", "cmath",
    "struct", "array", "binascii", "string", "textwrap", "unicodedata",
    "difflib", "pprint", "shlex", "fnmatch", "html", "colorsys", "graphlib",
):
    try:
        _PRELOADED_SAFE[_mod_name] = __import__(_mod_name, None, None, (), 0)
    except Exception:
        pass

_orig_import = __builtins__["__import__"] if isinstance(__builtins__, dict) else __builtins__.__import__

def _safe_import(name, globals=None, locals=None, fromlist=(), level=0):
    root = name.split(".")[0]
    if name not in _ALLOWED_MODULES and root not in _ALLOWED_MODULES:
        raise ImportError(f"安全沙箱已禁止导入外部/系统模块: {name}")
    if name in _PRELOADED_SAFE and not fromlist and level == 0:
        return _PRELOADED_SAFE[name]
    return _orig_import(name, globals, locals, fromlist, level)

_raw_builtins = __builtins__ if isinstance(__builtins__, dict) else __builtins__.__dict__
_safe_builtins = {
    k: v for k, v in _raw_builtins.items()
    if k not in ("open", "exec", "eval", "compile", "input", "breakpoint", "__import__")
}
_safe_builtins["__import__"] = _safe_import

_stdout_buf = io.StringIO()
def _safe_print(*args, sep=" ", end="\n", **kwargs):
    _stdout_buf.write(sep.join(str(a) for a in args) + end)
_safe_builtins["print"] = _safe_print

_native_bridge = __aurry_bridge_call__

def _call_bridge(op, payload=None):
    raw = _native_bridge(op, json.dumps(payload or {}, ensure_ascii=False))
    resp = json.loads(raw)
    if not resp.get("ok"):
        raise RuntimeError(resp.get("error") or f"桥接调用 {op} 失败")
    return resp.get("data", {})

class QueryResult:
    def __init__(self, payload):
        self.headers = list(payload.get("headers", []))
        self.rows = [list(r) for r in payload.get("rows", [])]
        self.total_rows = int(payload.get("total_rows", len(self.rows)))
        self.truncated = bool(payload.get("truncated", False))
        self.elapsed_ms = int(payload.get("elapsed_ms", 0))
        self.columns = list(payload.get("columns", []))
        self.has_secret = bool(payload.get("has_secret", False))

    def __len__(self):
        return len(self.rows)

    def __iter__(self):
        return iter(self.rows)

    def to_dicts(self):
        return [dict(zip(self.headers, r)) for r in self.rows]

    def col(self, name):
        idx = self.headers.index(name)
        return [r[idx] if idx < len(r) else "" for r in self.rows]

    def nums(self, name):
        out = []
        for v in self.col(name):
            s = str(v).strip().replace(",", "").replace("¥", "").replace("$", "").replace("元", "").replace("%", "")
            if not s or s == "—":
                continue
            try:
                out.append(float(s))
            except Exception:
                pass
        return out

    def scalar(self, default=None):
        if self.rows and self.rows[0]:
            return self.rows[0][0]
        return default

    def head(self, n=5):
        return self.rows[:n]

    def summary(self, max_rows=8):
        if not self.headers:
            return "(空结果集)"
        lines = [" | ".join(self.headers), " | ".join(["---"] * len(self.headers))]
        for r in self.rows[:max_rows]:
            lines.append(" | ".join(str(c)[:36] for c in r))
        if self.total_rows > max_rows:
            lines.append(f"... 共 {self.total_rows} 行")
        return "\n".join(lines)

def _normalize_tabular_input(headers_or_dicts, rows=None):
    if rows is None and isinstance(headers_or_dicts, (list, tuple)) and len(headers_or_dicts) > 0 and isinstance(headers_or_dicts[0], dict):
        seen = []
        for item in headers_or_dicts:
            if isinstance(item, dict):
                for k in item.keys():
                    ks = str(k)
                    if ks not in seen:
                        seen.append(ks)
        norm_rows = [["" if item.get(h) is None else str(item.get(h)) for h in seen] for item in headers_or_dicts if isinstance(item, dict)]
        return seen, norm_rows
    headers = [str(h) for h in (headers_or_dicts or [])]
    norm_rows = []
    for r in (rows or []):
        if isinstance(r, dict):
            norm_rows.append(["" if r.get(h) is None else str(r.get(h)) for h in headers])
        elif isinstance(r, (list, tuple)):
            norm_rows.append(["" if c is None else str(c) for c in r])
        else:
            norm_rows.append(["" if r is None else str(r)])
    return headers, norm_rows

class TableWriter:
    """高速流式写表器：分批直通 DuckDB 原生 Appender，支持 with 上下文自动刷盘收尾"""
    def __init__(self, name, columns, schema="main", note=None, show=True, batch_size=5000):
        norm_cols = []
        col_names = []
        for c in (columns or []):
            if isinstance(c, (list, tuple)) and len(c) >= 2:
                norm_cols.append([str(c[0]), str(c[1])])
                col_names.append(str(c[0]))
            elif isinstance(c, dict):
                nm = str(c.get("name", ""))
                tp = str(c.get("type", "VARCHAR"))
                norm_cols.append([nm, tp])
                col_names.append(nm)
            else:
                norm_cols.append([str(c), "VARCHAR"])
                col_names.append(str(c))
        meta = _call_bridge("writer_open", {
            "name": str(name),
            "columns": norm_cols,
            "schema": str(schema or "main"),
            "note": note,
            "show": bool(show),
        })
        self.writer_id = meta["writer_id"]
        self.schema = meta["schema"]
        self.name = meta["name"]
        self.qualified = meta["qualified"]
        self.columns = col_names
        self.batch_size = max(100, min(int(batch_size or 5000), 50000))
        self._buf = []
        self._closed = False
        self.row_count = 0

    def _norm_row(self, row):
        if isinstance(row, dict):
            return [None if row.get(c) is None else row.get(c) for c in self.columns]
        if isinstance(row, (list, tuple)):
            return [None if v is None else v for v in row]
        return [row]

    def write_row(self, row):
        if self._closed:
            raise RuntimeError("TableWriter 已关闭")
        self._buf.append(self._norm_row(row))
        if len(self._buf) >= self.batch_size:
            self.flush()

    def write_rows(self, rows):
        if self._closed:
            raise RuntimeError("TableWriter 已关闭")
        for r in rows:
            self._buf.append(self._norm_row(r))
            if len(self._buf) >= self.batch_size:
                self.flush()

    def flush(self):
        if not self._buf:
            return 0
        res = _call_bridge("writer_append", {
            "writer_id": self.writer_id,
            "rows": self._buf,
        })
        self._buf = []
        self.row_count = int(res.get("total_rows", self.row_count))
        return int(res.get("written", 0))

    def finish(self):
        if self._closed:
            return {"schema": self.schema, "name": self.name, "qualified": self.qualified, "row_count": self.row_count}
        self.flush()
        self._closed = True
        res = _call_bridge("writer_close", {"writer_id": self.writer_id})
        self.row_count = int(res.get("row_count", self.row_count))
        return res

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc_val, exc_tb):
        self.finish()
        return False

class AurryWorkbench:
    def capabilities(self):
        return {
            "python_modules": sorted(_ALLOWED_MODULES),
            "forbidden": ["os", "sys", "subprocess", "socket", "open (物理断网零逃逸)"],
            "duckdb_sql": [
                "aurry.sql(query, limit=5000) -> QueryResult（DuckDB SQL 查询，L0 只读走并发通道）",
                "aurry.save_sql_table(name, select_sql, schema='main', note=None, show=True) -> 亚秒级 DuckDB 向量化建表/造数（推荐百万行大表用 range(N)）",
                "aurry.stage_table(name, headers_or_sql, rows=None) -> 写入影子草稿分区 __aurry_stage",
            ],
            "streaming_writer": [
                "with aurry.writer(name, columns, schema='main', batch_size=5000) as w: w.write_row(r) / w.write_rows(batch) -> 直通 DuckDB Appender 高速流式写表（columns 支持 ['col'] 或 [('id','BIGINT'),('amt','DOUBLE'),('dt','DATE')]）",
                "aurry.save_table(name, headers_or_dicts, rows=None, schema='main', show=True) -> 中小表一键落表",
            ],
            "inspect_and_analysis": [
                "aurry.tables() / aurry.search_tables(query) / aurry.schema(table) / aurry.read_table(source, limit=20000)",
                "aurry.dna(table, max_sample_rows=2000) -> 零真值结构基因（模式骨架/脏格式/k-匿名分位，0明文泄露）",
                "aurry.join_overlap(left_table, left_col, right_table, right_col) -> 加盐盲化哈希跨表关联重合度诊断",
                "aurry.profile(table, column, granularity='auto') / aurry.diff_tables(left, right, keys, compare_cols=None)",
                "aurry.chart(title, x_label, y_label, points, kind='bar'|'line') / aurry.view(table=..., sql=..., filter_col=..., sort_col=...)",
            ],
            "import_export_and_governance": [
                "aurry.export(sql_or_table, file_name, format='xlsx'|'csv'|'parquet'|'json', mask_secret=False) -> 导出至桌面",
                "aurry.export_workbook(sheets, file_name, mask_secret=False) -> 多 Sheet 工作簿导出至桌面",
                "aurry.import_files(paths) / aurry.staged_imports() / aurry.configure_import(...) / aurry.commit_import()",
                "aurry.mark_sensitivity(table, column, level) / aurry.propose_mutation(sql, reason) / aurry.memories() / aurry.telemetry()",
            ],
        }

    def help(self):
        cap = self.capabilities()
        lines = [
            "=== Aurry Python Workbench 能力自省 ===",
            "可用标准库: " + ", ".join(cap["python_modules"]),
            "安全禁区: " + ", ".join(cap["forbidden"]),
            "[DuckDB SQL 直通]",
            *("  - " + x for x in cap["duckdb_sql"]),
            "[高速流式写表 / 造数]",
            *("  - " + x for x in cap["streaming_writer"]),
            "[查表 / 统计 / 对账 / 图表]",
            *("  - " + x for x in cap["inspect_and_analysis"]),
            "[导入 / 桌面导出 / 治理]",
            *("  - " + x for x in cap["import_export_and_governance"]),
        ]
        return "\n".join(lines)

    def writer(self, name, columns, schema="main", note=None, show=True, batch_size=5000):
        return TableWriter(name, columns, schema=schema, note=note, show=show, batch_size=batch_size)

    def tables(self):
        return _call_bridge("tables").get("tables", [])

    def search_tables(self, query="", limit=24):
        return _call_bridge("search_tables", {"query": str(query or ""), "limit": int(limit)}).get("tables", [])

    def schema(self, table):
        return _call_bridge("schema", {"table": str(table)})

    def dna(self, table, max_sample_rows=2000):
        return _call_bridge("dna", {"table": str(table), "max_sample_rows": int(max_sample_rows)})

    def join_overlap(self, left_table, left_col, right_table, right_col):
        return _call_bridge("join_overlap", {
            "left_table": str(left_table),
            "left_col": str(left_col),
            "right_table": str(right_table),
            "right_col": str(right_col),
        })

    def sql(self, query, limit=5000):
        return QueryResult(_call_bridge("sql", {"query": str(query), "limit": int(limit)}))

    def read_table(self, source, limit=20000):
        return QueryResult(_call_bridge("read_table", {"source": str(source), "limit": int(limit)}))

    def profile(self, table, column, granularity="auto"):
        return _call_bridge("profile", {"table": str(table), "column": str(column), "granularity": str(granularity)})

    def diff_tables(self, left_table, right_table, keys, compare_cols=None, sample_limit=20):
        if isinstance(keys, str):
            keys = [keys]
        return _call_bridge("diff_tables", {
            "left_table": str(left_table),
            "right_table": str(right_table),
            "keys": [str(k) for k in keys],
            "compare_cols": [str(c) for c in (compare_cols or [])],
            "sample_limit": int(sample_limit),
        })

    def save_table(self, name, headers_or_dicts, rows=None, schema="main", note=None, show=True):
        headers, norm_rows = _normalize_tabular_input(headers_or_dicts, rows)
        return _call_bridge("save_table", {
            "name": str(name),
            "headers": headers,
            "rows": norm_rows,
            "schema": str(schema or "main"),
            "note": note,
            "show": bool(show),
        })

    def save_sql_table(self, name, select_sql, schema="main", note=None, show=True):
        return _call_bridge("save_sql_table", {
            "name": str(name),
            "select_sql": str(select_sql),
            "schema": str(schema or "main"),
            "note": note,
            "show": bool(show),
        })

    def stage_table(self, name, headers_or_sql, rows=None, note=None):
        if isinstance(headers_or_sql, str) and rows is None:
            return self.save_sql_table(name, headers_or_sql, schema="__aurry_stage", note=note or "影子草稿表", show=False)
        return self.save_table(name, headers_or_sql, rows=rows, schema="__aurry_stage", note=note or "影子草稿表", show=False)

    def chart(self, title, x_label, y_label, points, kind="bar", subtitle=None):
        norm_pts = []
        for item in points:
            if isinstance(item, dict):
                norm_pts.append({"label": str(item.get("label", "")), "value": float(item.get("value", 0))})
            elif isinstance(item, (list, tuple)) and len(item) >= 2:
                norm_pts.append({"label": str(item[0]), "value": float(item[1])})
        return _call_bridge("chart", {
            "title": str(title),
            "x_label": str(x_label),
            "y_label": str(y_label),
            "points": norm_pts,
            "kind": str(kind or "bar"),
            "subtitle": subtitle,
        })

    def view(self, table=None, sql=None, filter_col=None, filter_expr=None, sort_col=None, descending=False):
        return _call_bridge("view", {
            "table": table,
            "sql": sql,
            "filter_col": filter_col,
            "filter_expr": filter_expr,
            "sort_col": sort_col,
            "descending": bool(descending),
        })

    def export(self, sql_or_table, file_name, format="xlsx", mask_secret=False):
        return _call_bridge("export", {
            "sql_or_table": str(sql_or_table),
            "file_name": str(file_name),
            "format": str(format),
            "mask_secret": bool(mask_secret),
        })

    def export_workbook(self, sheets, file_name, mask_secret=False):
        norm_sheets = []
        if isinstance(sheets, dict):
            for k, v in sheets.items():
                norm_sheets.append({"name": str(k), "sql_or_table": str(v)})
        else:
            for item in sheets:
                if isinstance(item, dict):
                    norm_sheets.append({"name": str(item.get("name", "Sheet")), "sql_or_table": str(item.get("sql_or_table", ""))})
                elif isinstance(item, (list, tuple)) and len(item) >= 2:
                    norm_sheets.append({"name": str(item[0]), "sql_or_table": str(item[1])})
        return _call_bridge("export_workbook", {
            "sheets": norm_sheets,
            "file_name": str(file_name),
            "mask_secret": bool(mask_secret),
        })

    def mark_sensitivity(self, table, column, level):
        return _call_bridge("mark_sensitivity", {
            "table": str(table),
            "column": str(column),
            "level": str(level),
        })

    def propose_mutation(self, sql, reason=None):
        return _call_bridge("propose_mutation", {"sql": str(sql), "reason": reason})

    def staged_imports(self):
        return _call_bridge("staged_imports")

    def import_files(self, paths):
        if isinstance(paths, str):
            paths = [paths]
        return _call_bridge("import_files", {"paths": [str(p) for p in paths]})

    def configure_import(self, staged_id, target_name=None, target_schema=None, selected=None, header_row=None):
        return _call_bridge("configure_import", {
            "id": str(staged_id),
            "target_name": target_name,
            "target_schema": target_schema,
            "selected": selected,
            "header_row": header_row,
        })

    def commit_import(self):
        return _call_bridge("commit_import")

    def memories(self):
        return _call_bridge("memories").get("memories", [])

    def telemetry(self, only_errors=False, limit=15):
        return _call_bridge("telemetry", {"only_errors": bool(only_errors), "limit": int(limit)}).get("entries", [])

_aurry_api = AurryWorkbench()
_env = {
    "__builtins__": _safe_builtins,
    "aurry": _aurry_api,
    "QueryResult": QueryResult,
    "summary_markdown": None,
}

_out = {"ok": False, "error": None, "stdout": "", "summary_markdown": None}
try:
    _compiled = compile(__aurry_user_code__, "<aurry_workbench_script>", "exec")
    exec(_compiled, _env, _env)
    _out["ok"] = True
    _out["stdout"] = _stdout_buf.getvalue()
    _sm = _env.get("summary_markdown")
    if _sm is not None:
        _out["summary_markdown"] = str(_sm)
except Exception as _exc:
    _out["ok"] = False
    _out["error"] = f"{type(_exc).__name__}: {_exc}"
    _out["stdout"] = _stdout_buf.getvalue()

__aurry_output_json__ = json.dumps(_out, ensure_ascii=False)
"#;
