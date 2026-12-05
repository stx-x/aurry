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
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::airlock::AirlockSession;
use crate::sql_guard::{
    classify_sql_ast, harden_secret_sql_for_airlock, propagate_secret_taint_to_columns_ext,
    rewrite_sql_tables_to_schema,
};
use crate::structural_dna::{compute_blinded_join_overlap, compute_table_structural_dna};
use crate::synthetic_shadow::{
    DEFAULT_SYNTH_ROW_COUNT, SYNTH_SHADOW_SCHEMA, ensure_synthetic_shadow_tables,
};

const DEFAULT_JS_WORKBENCH_MEMORY_MB: usize = 128;
const DEFAULT_JS_WORKBENCH_STACK_MB: usize = 2;

/// 影子草稿分区名（严格模式或主动预演时隔离写入，绝不污染用户正式分区）
pub const SHADOW_STAGE_SCHEMA: &str = "__aurry_stage";

/// 单次 QuickJS Workbench 桥接动作审计轨迹
#[derive(Debug, Clone)]
pub struct BridgeActionRecord {
    pub op: String,
    pub risk: ToolRiskLevel,
    pub summary: String,
    pub ok: bool,
}

/// AI 专用 QuickJS Workbench 运行时策略与双域安全配置
#[derive(Debug, Clone)]
pub struct JsWorkbenchConfig {
    pub posture: SecurityPosture,
    pub approval_mode: ToolApprovalMode,
    /// 本地 Ollama / 内网 vLLM / TrustedIntranet 下可放开上下文出口上限
    pub local_trusted_context: bool,
    pub timeout_secs: u64,
    pub max_bridge_calls: usize,
    /// Airlock v3 合规档位（StrictAudit / ZeroKnowledgeShadow 下 QuickJS VM 物理零明文）
    pub airlock_tier: AirlockComplianceTier,
    /// $k$-匿名聚合地板阈值（默认 5；0 或 1 = 关闭分组人数下限过滤）
    pub k_floor: usize,
    /// 未纳入 AI 可见范围的表清单（白名单/作用域诚实强制拦截）
    pub excluded_tables: Vec<String>,
    /// QuickJS 内存上限 MiB（默认 128，0 = 不限）
    pub memory_limit_mb: usize,
    /// QuickJS 调用栈上限 MiB（默认 2，0 = 不限）
    pub stack_limit_mb: usize,
    /// QuickJS 单次读表/SQL 返回行数上限（默认 100000，0 = 不限/最多 500 万行）
    pub max_sql_rows: u64,
    /// QuickJS 标准输出发往大模型的字符上限（0 = 自动按涉密/内网分级）
    pub stdout_max_chars: usize,
    /// QuickJS 标准输出发往大模型的行数上限（0 = 自动分级）
    pub stdout_max_lines: usize,
    /// 绝密零知识影子表合成行数（默认 200）
    pub synth_shadow_rows: usize,
    /// 结构基因 DNA 抽样行数（默认 2000，0 = 全表/上限 20 万行）
    pub dna_sample_rows: u64,
}

impl Default for JsWorkbenchConfig {
    fn default() -> Self {
        Self {
            posture: SecurityPosture::PublicAirlock,
            approval_mode: ToolApprovalMode::Standard,
            local_trusted_context: false,
            // 0 = 不设人为超时与调用次数上限，完全由用户点击「制止」实时物理中断
            timeout_secs: 0,
            max_bridge_calls: 0,
            airlock_tier: AirlockComplianceTier::StrictAudit,
            k_floor: 5,
            excluded_tables: Vec::new(),
            memory_limit_mb: DEFAULT_JS_WORKBENCH_MEMORY_MB,
            stack_limit_mb: DEFAULT_JS_WORKBENCH_STACK_MB,
            max_sql_rows: 100_000,
            stdout_max_chars: 0,
            stdout_max_lines: 0,
            synth_shadow_rows: DEFAULT_SYNTH_ROW_COUNT,
            dna_sample_rows: 2_000,
        }
    }
}

/// AI 专用 QuickJS Workbench 执行完整回执（供 Agent Harness、出口空气锁与 UI 过程面板共同消费）
#[derive(Debug, Clone)]
pub struct JsWorkbenchOutput {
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
    cfg: JsWorkbenchConfig,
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
        cfg: JsWorkbenchConfig,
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
        let row_cap = if self.cfg.max_sql_rows == 0 {
            5_000_000
        } else {
            self.cfg.max_sql_rows.clamp(1, 5_000_000)
        };
        let mut page = read_pool.query_readonly_on_agent(sql, max_rows.clamp(1, row_cap), &col_sens)?;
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

    fn is_table_excluded(&self, tref: &aurry_proto::TableRef) -> bool {
        is_table_ref_excluded(tref, &self.cfg.excluded_tables)
    }

    fn ensure_table_in_scope(&self, tref: &aurry_proto::TableRef) -> Result<()> {
        if self.is_table_excluded(tref) {
            bail!(
                "表「{}」当前未纳入 AI 可见范围。如需访问，请先在「AI 可见范围」中勾选该表，或在智能对话框中 @{} 引用。",
                tref.name,
                tref.name
            );
        }
        Ok(())
    }

    fn ensure_sql_in_scope(&self, sql: &str) -> Result<()> {
        if self.cfg.excluded_tables.is_empty() {
            return Ok(());
        }
        let snap = self.kernel.latest_snapshot();
        ensure_sql_respects_ai_scope(sql, &snap.folio_cards, &self.cfg.excluded_tables)
    }

    fn handle_bridge_call(&mut self, op: &str, payload: &Value) -> Result<Value> {
        if self
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            bail!("已按用户要求制止 JS 剧本");
        }
        if op != "writer_append" {
            self.bridge_calls += 1;
            if self.cfg.max_bridge_calls > 0 && self.bridge_calls > self.cfg.max_bridge_calls {
                bail!(
                    "单次 JS 脚本桥接调用次数超过设定上限（{} 次）",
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
                    .filter(|c| !self.is_table_excluded(&c.table_ref))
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
                    if self.is_table_excluded(&c.table_ref) {
                        continue;
                    }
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
                self.ensure_table_in_scope(&tbl)?;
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
                let sql_row_cap = if self.cfg.max_sql_rows == 0 {
                    5_000_000
                } else {
                    self.cfg.max_sql_rows.clamp(1, 5_000_000)
                };
                let limit = payload
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10_000)
                    .clamp(1, sql_row_cap);
                if query.is_empty() {
                    bail!("aurry.sql(query) 不能为空");
                }
                self.ensure_sql_in_scope(query)?;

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
                            "L2 物理安全护栏已阻断 `{}`。QuickJS 沙箱禁止静默原地修改或删表；如需更新/删除原表请调用 `aurry.proposeMutation(sql, reason)` 进入人工差异预演，或用 `aurry.saveSqlTable(name, selectSql)` 新建派生表。",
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
                                    summary_tag: Some("QuickJS 桥接 SQL".into()),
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
                                self.cfg.synth_shadow_rows.max(10),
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
                let table_row_cap = if self.cfg.max_sql_rows == 0 {
                    5_000_000
                } else {
                    self.cfg.max_sql_rows.clamp(1, 5_000_000)
                };
                let limit = payload
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(20_000)
                    .clamp(1, table_row_cap) as usize;
                if source.is_empty() {
                    bail!("source 不能为空");
                }
                self.ensure_sql_in_scope(source)?;

                // Layer 5 绝密零知识仿真沙箱：read_table 同样重定向至 __aurry_synth 合成假表
                if self.is_airlock_enforced()
                    && self.cfg.airlock_tier == AirlockComplianceTier::ZeroKnowledgeShadow
                {
                    let synth_tables = ensure_synthetic_shadow_tables(
                        &self.kernel,
                        self.cfg.k_floor,
                        self.cfg.synth_shadow_rows.max(10),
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
                self.ensure_sql_in_scope(table)?;
                let sample_rows = payload
                    .get("max_sample_rows")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(self.cfg.dna_sample_rows);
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
                self.ensure_sql_in_scope(lt)?;
                self.ensure_sql_in_scope(rt)?;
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
                self.ensure_sql_in_scope(&tbl_owned)?;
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
                            let k_min = self.cfg.k_floor.max(1) as u64;
                            if let Some(mut airlock) = self.airlock.take() {
                                if k_min > 1 {
                                    prof.buckets.retain(|b| b.count >= k_min);
                                }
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
                    .unwrap_or("QuickJS 沙箱产出表");
                let show = payload.get("show").and_then(|v| v.as_bool()).unwrap_or(true);
                let headers: Vec<String> = payload
                    .get("headers")
                    .and_then(|v| v.as_array())
                    .map(|arr| arr.iter().map(value_to_cell_str).collect())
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
                    .unwrap_or("QuickJS SQL 零拷贝物化");
                let show = payload.get("show").and_then(|v| v.as_bool()).unwrap_or(true);

                let verdict = classify_sql_ast(select_sql);
                if verdict.risk != ToolRiskLevel::L0ReadOnly {
                    bail!("save_sql_table 的 select_sql 参数仅允许只读 SELECT / WITH 查询");
                }
                self.ensure_sql_in_scope(select_sql)?;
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
                    .unwrap_or("js_stream")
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
                    .unwrap_or("QuickJS 流式高速写表")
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
                                                    let raw = value_to_cell_str(c);
                                                    Some(self.detokenize_for_local_user(&raw))
                                                }
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let preview_sample: Vec<Vec<String>> = self
                    .writers
                    .get(wid)
                    .map(|sess| {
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
                    })
                    .unwrap_or_default();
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
                self.ensure_sql_in_scope(&sql)?;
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
                            self.ensure_sql_in_scope(&sql)?;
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
                self.ensure_sql_in_scope(&tbl_owned)?;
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
        self.ensure_table_in_scope(&left_ref)?;
        self.ensure_table_in_scope(&right_ref)?;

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

/// 判断某张表是否已被排除出 AI 可见范围
pub fn is_table_ref_excluded(tref: &aurry_proto::TableRef, excluded: &[String]) -> bool {
    if excluded.is_empty() {
        return false;
    }
    let qual = tref.qualified_sql();
    let plain = format!("{}.{}", tref.schema, tref.name);
    excluded
        .iter()
        .any(|ex| ex == &qual || ex == &plain || ex == &tref.name)
}

/// 诚实执行「AI 可见范围」：若 SQL 或表名引用了未纳入 AI 视野的数据表，硬性拦截并给出直白指引
pub fn ensure_sql_respects_ai_scope(
    sql_or_table: &str,
    cards: &[aurry_proto::FolioTableCard],
    excluded_tables: &[String],
) -> Result<()> {
    if excluded_tables.is_empty() {
        return Ok(());
    }
    let trimmed = sql_or_table.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    // 1. 直接按表名/限定名匹配
    let unquoted = trimmed.trim_matches('"');
    for card in cards {
        if !is_table_ref_excluded(&card.table_ref, excluded_tables) {
            continue;
        }
        let plain = format!("{}.{}", card.table_ref.schema, card.table_ref.name);
        if unquoted == card.table_ref.name
            || unquoted == plain
            || trimmed == card.table_ref.qualified_sql()
        {
            bail!(
                "表「{}」当前未纳入 AI 可见范围。如需访问，请先在「AI 可见范围」中勾选该表，或在智能对话框中 @{} 引用。",
                card.table_ref.name,
                card.table_ref.name
            );
        }
    }

    // 2. 通过 SQL AST + 词法回退提取所有引用的表标识符并逐一核验（兼容 DuckDB 扩展语法如 SUMMARIZE / PIVOT / DESCRIBE）
    let mut referenced: Vec<String> = Vec::new();
    let dialect = sqlparser::dialect::DuckDbDialect {};
    if let Ok(stmts) = sqlparser::parser::Parser::parse_sql(&dialect, trimmed) {
        fn push_obj_name(name: &sqlparser::ast::ObjectName, out: &mut Vec<String>) {
            let parts: Vec<String> = name
                .0
                .iter()
                .map(|id| id.to_string().trim_matches('"').to_string())
                .collect();
            if let Some(last) = parts.last() {
                out.push(last.clone());
            }
            if parts.len() >= 2 {
                out.push(format!(
                    "{}.{}",
                    parts[parts.len() - 2],
                    parts[parts.len() - 1]
                ));
            }
        }
        fn collect_expr(expr: &sqlparser::ast::Expr, out: &mut Vec<String>) {
            use sqlparser::ast::Expr;
            match expr {
                Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => collect_query(q, out),
                Expr::In { expr, target, .. } => {
                    collect_expr(expr, out);
                    match target {
                        sqlparser::ast::InTarget::Subquery(q) => collect_query(q, out),
                        sqlparser::ast::InTarget::Table { name, .. } => push_obj_name(name, out),
                        sqlparser::ast::InTarget::List(list) => {
                            for e in list {
                                collect_expr(e, out);
                            }
                        }
                        sqlparser::ast::InTarget::Unnest(e) => collect_expr(e, out),
                    }
                }
                Expr::BinaryOp { left, right, .. } => {
                    collect_expr(left, out);
                    collect_expr(right, out);
                }
                Expr::UnaryOp { expr, .. }
                | Expr::Nested(expr)
                | Expr::IsNull(expr)
                | Expr::IsNotNull(expr)
                | Expr::Cast { expr, .. } => collect_expr(expr, out),
                Expr::Between {
                    expr, low, high, ..
                } => {
                    collect_expr(expr, out);
                    collect_expr(low, out);
                    collect_expr(high, out);
                }
                Expr::Case {
                    operand,
                    conditions,
                    else_result,
                    ..
                } => {
                    if let Some(op) = operand {
                        collect_expr(op, out);
                    }
                    for cw in conditions {
                        collect_expr(&cw.condition, out);
                        collect_expr(&cw.result, out);
                    }
                    if let Some(el) = else_result {
                        collect_expr(el, out);
                    }
                }
                _ => {}
            }
        }
        fn collect_table_factor(tf: &sqlparser::ast::TableFactor, out: &mut Vec<String>) {
            use sqlparser::ast::TableFactor;
            match tf {
                TableFactor::Table { name, .. } => push_obj_name(name, out),
                TableFactor::Derived { subquery, .. } => collect_query(subquery, out),
                TableFactor::NestedJoin {
                    table_with_joins, ..
                } => {
                    collect_table_factor(&table_with_joins.relation, out);
                    for j in &table_with_joins.joins {
                        collect_table_factor(&j.relation, out);
                    }
                }
                TableFactor::Pivot { table, .. } | TableFactor::Unpivot { table, .. } => {
                    collect_table_factor(table, out);
                }
                _ => {}
            }
        }
        fn collect_set_expr(body: &sqlparser::ast::SetExpr, out: &mut Vec<String>) {
            use sqlparser::ast::SetExpr;
            match body {
                SetExpr::Select(sel) => {
                    for twj in &sel.from {
                        collect_table_factor(&twj.relation, out);
                        for j in &twj.joins {
                            collect_table_factor(&j.relation, out);
                        }
                    }
                    if let Some(w) = &sel.selection {
                        collect_expr(w, out);
                    }
                    if let Some(h) = &sel.having {
                        collect_expr(h, out);
                    }
                    for item in &sel.projection {
                        match item {
                            sqlparser::ast::SelectItem::UnnamedExpr(e)
                            | sqlparser::ast::SelectItem::ExprWithAlias { expr: e, .. } => {
                                collect_expr(e, out);
                            }
                            _ => {}
                        }
                    }
                }
                SetExpr::Query(q) => collect_query(q, out),
                SetExpr::SetOperation { left, right, .. } => {
                    collect_set_expr(left, out);
                    collect_set_expr(right, out);
                }
                _ => {}
            }
        }
        fn collect_query(q: &sqlparser::ast::Query, out: &mut Vec<String>) {
            if let Some(with) = &q.with {
                for cte in &with.cte_tables {
                    collect_query(&cte.query, out);
                }
            }
            collect_set_expr(&q.body, out);
        }
        for stmt in &stmts {
            match stmt {
                sqlparser::ast::Statement::Query(q) => collect_query(q, &mut referenced),
                sqlparser::ast::Statement::CreateTable(ct) => {
                    if let Some(q) = &ct.query {
                        collect_query(q, &mut referenced);
                    }
                }
                sqlparser::ast::Statement::CreateView(cv) => collect_query(&cv.query, &mut referenced),
                sqlparser::ast::Statement::Explain { statement, .. } => {
                    if let sqlparser::ast::Statement::Query(q) = statement.as_ref() {
                        collect_query(q, &mut referenced);
                    }
                }
                _ => {}
            }
        }
    } else if let Ok(tokens) = sqlparser::tokenizer::Tokenizer::new(&dialect, trimmed).tokenize() {
        // DuckDB 特有语法（如 SUMMARIZE tbl / FROM tbl SELECT ... / DESCRIBE tbl）词法兜底
        for tok in tokens {
            if let sqlparser::tokenizer::Token::Word(w) = tok {
                referenced.push(w.value.trim_matches('"').to_string());
            }
        }
    }

    for card in cards {
        if !is_table_ref_excluded(&card.table_ref, excluded_tables) {
            continue;
        }
        let plain = format!("{}.{}", card.table_ref.schema, card.table_ref.name);
        if referenced
            .iter()
            .any(|r| r == &card.table_ref.name || r == &plain)
        {
            bail!(
                "SQL 引用了未纳入 AI 可见范围的表「{}」。请先在「AI 可见范围」中勾选该表，或在智能对话框中 @{} 引用。",
                card.table_ref.name,
                card.table_ref.name
            );
        }
    }
    Ok(())
}

/// 在 AI 专用 QuickJS (ES2023) 隔离沙箱中运行 Aurry Workbench 脚本（原生能力桥 + 污点追踪 + 双域出口熔断）
pub fn run_js_workbench_script(
    script: &str,
    kernel: KernelHandle,
    cfg: JsWorkbenchConfig,
) -> Result<JsWorkbenchOutput> {
    run_js_workbench_script_cancellable(script, kernel, cfg, None)
}

/// 可协同取消版本的 QuickJS Workbench 执行器（公网模式下自动创建临时空气锁实例）
pub fn run_js_workbench_script_cancellable(
    script: &str,
    kernel: KernelHandle,
    cfg: JsWorkbenchConfig,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<JsWorkbenchOutput> {
    let mut temp_airlock = AirlockSession::new(cfg.posture, &[], &[]);
    run_js_workbench_script_with_airlock(script, kernel, cfg, Some(&mut temp_airlock), cancel)
}

/// 绑定会话级 `AirlockSession` 的企业双域盲算 QuickJS Workbench 执行器（AI 专用）：
/// - 共享同一会话 AES-FF1 密钥、实体代号字典与数值盲化因子 $\alpha$；
/// - 128MB 内存上限 + 2MB 栈上限 + QuickJS 原生字节码 `set_interrupt_handler`，点击「制止」<1ms 物理中断；
/// - 无论是用户主动制止还是执行超时，都会立刻物理中断 DuckDB 读写双通道（`interrupt_write` + `interrupt_agent`）。
pub fn run_js_workbench_script_with_airlock(
    script: &str,
    kernel: KernelHandle,
    cfg: JsWorkbenchConfig,
    mut airlock: Option<&mut AirlockSession>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<JsWorkbenchOutput> {
    if script.trim().is_empty() {
        bail!("JS 剧本代码不能为空");
    }

    let script_owned = script.to_string();
    let deadline: Option<Duration> = if cfg.timeout_secs == 0 {
        None
    } else {
        Some(Duration::from_secs(cfg.timeout_secs))
    };
    let timeout_secs = cfg.timeout_secs;
    let local_trusted = cfg.local_trusted_context;
    let posture = cfg.posture;
    let mem_limit_mb = cfg.memory_limit_mb;
    let stack_limit_mb = cfg.stack_limit_mb;
    let stdout_max_chars = cfg.stdout_max_chars;
    let stdout_max_lines = cfg.stdout_max_lines;
    let started = Instant::now();
    let effective_cancel = cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));

    let moved_airlock = airlock.as_deref_mut().map(|a| {
        std::mem::replace(a, AirlockSession::new(posture, &[], &[]))
    });

    let kernel_for_interrupt = kernel.clone();
    let state = Arc::new(Mutex::new(BridgeRuntimeState::new(
        kernel,
        cfg,
        moved_airlock,
        Some(effective_cancel.clone()),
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
    let cancel_worker = effective_cancel.clone();
    let deadline_instant = deadline.map(|d| started + d);
    let (tx, rx) = mpsc::channel::<Result<RawWorkbenchPayload>>();

    std::thread::Builder::new()
        .name("aurry-js-workbench".into())
        .spawn(move || {
            let res = execute_js_workbench_vm(
                &script_owned,
                state_worker,
                cancel_worker,
                deadline_instant,
                mem_limit_mb,
                stack_limit_mb,
            );
            let _ = tx.send(res);
        })
        .map_err(|e| anyhow!("无法启动 QuickJS Workbench 沙箱线程：{}", e))?;

    let raw = loop {
        if effective_cancel.load(Ordering::Relaxed) {
            kernel_for_interrupt.interrupt_write();
            kernel_for_interrupt.interrupt_agent();
            bail!("已按用户要求制止 JS 剧本（QuickJS 虚拟机与底层 DuckDB 算子已同步中断）");
        }
        let slice = if let Some(limit) = deadline {
            let elapsed = started.elapsed();
            if elapsed >= limit {
                effective_cancel.store(true, Ordering::Relaxed);
                kernel_for_interrupt.interrupt_write();
                kernel_for_interrupt.interrupt_agent();
                bail!(
                    "QuickJS Workbench 脚本执行超时（>{} 秒），已安全中断并终止底层 DuckDB 计算",
                    timeout_secs
                );
            }
            (limit - elapsed).min(Duration::from_millis(80))
        } else {
            Duration::from_millis(80)
        };
        match rx.recv_timeout(slice) {
            Ok(res) => break res?,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("QuickJS Workbench 沙箱异常终止");
            }
        }
    };

    if !raw.ok {
        let mut msg = raw
            .error
            .unwrap_or_else(|| "QuickJS Workbench 脚本执行失败".to_string());
        if !raw.stdout.trim().is_empty() {
            let tail: String = raw.stdout.trim().chars().take(600).collect();
            msg.push_str(&format!("\n【前置输出】{}", tail));
        }
        bail!("{}", msg);
    }

    let guard = state.lock();
    let mut tainted: Vec<String> = guard.tainted_secret_cols.iter().cloned().collect();
    tainted.sort();

    // 双域 Egress 出口熔断：支持用户自定义输出配额，0 时按公网/涉密/内网自动分级
    let (stdout_log, stdout_truncated) = apply_egress_stdout_budget(
        &raw.stdout,
        posture,
        local_trusted,
        !tainted.is_empty(),
        stdout_max_chars,
        stdout_max_lines,
    );

    Ok(JsWorkbenchOutput {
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

fn execute_js_workbench_vm(
    user_script: &str,
    state: Arc<Mutex<BridgeRuntimeState>>,
    cancel: Arc<AtomicBool>,
    deadline: Option<Instant>,
    memory_limit_mb: usize,
    stack_limit_mb: usize,
) -> Result<RawWorkbenchPayload> {
    let rt = Runtime::new().map_err(|e| anyhow!("初始化 QuickJS 运行时失败：{}", e))?;
    if memory_limit_mb == 0 {
        rt.set_memory_limit(usize::MAX);
    } else {
        rt.set_memory_limit(memory_limit_mb.saturating_mul(1024 * 1024));
    }
    if stack_limit_mb == 0 {
        rt.set_max_stack_size(0);
    } else {
        rt.set_max_stack_size(stack_limit_mb.saturating_mul(1024 * 1024));
    }

    let cancel_cb = cancel.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        if cancel_cb.load(Ordering::Relaxed) {
            return true;
        }
        if let Some(dl) = deadline
            && Instant::now() >= dl
        {
            return true;
        }
        false
    })));

    let ctx = Context::full(&rt).map_err(|e| anyhow!("初始化 QuickJS 上下文失败：{}", e))?;
    let raw_json_result: Result<String> = ctx.with(|ctx| {
        let globals = ctx.globals();
        globals
            .set("__aurry_user_code__", user_script)
            .map_err(|e| anyhow!("注入 JS 剧本代码失败：{}", e))?;

        let bridge_state = state.clone();
        let bridge_fn = Function::new(
            ctx.clone(),
            move |op: String, payload_json: String| -> String {
                let payload: Value =
                    serde_json::from_str(&payload_json).unwrap_or_else(|_| json!({}));
                let res = bridge_state.lock().handle_bridge_call(&op, &payload);
                match res {
                    Ok(data) => json!({ "ok": true, "data": data }).to_string(),
                    Err(e) => json!({ "ok": false, "error": format!("{}", e) }).to_string(),
                }
            },
        )
        .map_err(|e| anyhow!("注册 QuickJS 桥接函数失败：{}", e))?;
        globals
            .set("__aurry_bridge_call__", bridge_fn)
            .map_err(|e| anyhow!("挂载 QuickJS 桥接函数失败：{}", e))?;

        let uuid_fn = Function::new(ctx.clone(), || uuid::Uuid::new_v4().to_string())
            .map_err(|e| anyhow!("注册 QuickJS uuid 函数失败：{}", e))?;
        globals
            .set("__aurry_uuid_v4__", uuid_fn)
            .map_err(|e| anyhow!("挂载 QuickJS uuid 函数失败：{}", e))?;

        match ctx.eval::<String, _>(WORKBENCH_HARNESS_JS).catch(&ctx) {
            Ok(s) => Ok(s),
            Err(caught) => {
                if cancel.load(Ordering::Relaxed) {
                    bail!("已按用户要求制止 JS 剧本");
                }
                Err(anyhow!("QuickJS Workbench 异常：{}", caught))
            }
        }
    });
    rt.set_interrupt_handler(None);
    drop(ctx);
    drop(rt);

    let raw = raw_json_result?;
    let parsed: RawWorkbenchPayload = serde_json::from_str(&raw)
        .map_err(|e| anyhow!("解析 QuickJS Workbench 沙箱输出失败：{}", e))?;
    Ok(parsed)
}

fn apply_egress_stdout_budget(
    raw: &str,
    posture: SecurityPosture,
    local_trusted: bool,
    touched_secret: bool,
    override_chars: usize,
    override_lines: usize,
) -> (String, bool) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), false);
    }

    let (auto_chars, auto_lines) = if local_trusted || posture == SecurityPosture::TrustedIntranet {
        (32_000usize, 500usize)
    } else if touched_secret {
        (4_800usize, 60usize)
    } else {
        (12_000usize, 200usize)
    };
    let char_limit = if override_chars > 0 { override_chars } else { auto_chars };
    let line_limit = if override_lines > 0 { override_lines } else { auto_lines };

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

const WORKBENCH_HARNESS_JS: &str = r#"
(() => {
  const _logs = [];
  const _fmtVal = (v) => {
    if (v === null || v === undefined) return "";
    if (typeof v === "string") return v;
    if (typeof v === "number" || typeof v === "boolean" || typeof v === "bigint") return String(v);
    try { return JSON.stringify(v); } catch (_) { return String(v); }
  };
  const _print = (...args) => { _logs.push(args.map(_fmtVal).join(" ")); };
  globalThis.print = _print;
  globalThis.console = { log: _print, info: _print, warn: _print, error: _print };
  globalThis.summary_markdown = null;

  const _rawBridge = __aurry_bridge_call__;
  const _rawUuid = __aurry_uuid_v4__;
  const _userCode = __aurry_user_code__;
  delete globalThis.__aurry_bridge_call__;
  delete globalThis.__aurry_uuid_v4__;
  delete globalThis.__aurry_user_code__;

  const _callBridge = (op, payload) => {
    const raw = _rawBridge(op, JSON.stringify(payload || {}));
    const resp = JSON.parse(raw);
    if (!resp.ok) {
      throw new Error(resp.error || `桥接调用 ${op} 失败`);
    }
    return resp.data || {};
  };

  class QueryResult {
    constructor(payload) {
      const p = payload || {};
      this.headers = Array.isArray(p.headers) ? p.headers.slice() : [];
      this.rows = Array.isArray(p.rows) ? p.rows.map(r => Array.isArray(r) ? r.slice() : [r]) : [];
      this.total_rows = Number(p.total_rows ?? this.rows.length);
      this.totalRows = this.total_rows;
      this.truncated = Boolean(p.truncated);
      this.elapsed_ms = Number(p.elapsed_ms ?? 0);
      this.elapsedMs = this.elapsed_ms;
      this.columns = Array.isArray(p.columns) ? p.columns.slice() : [];
      this.has_secret = Boolean(p.has_secret);
      this.hasSecret = this.has_secret;
    }
    get length() { return this.rows.length; }
    [Symbol.iterator]() { return this.rows[Symbol.iterator](); }
    toObjects() {
      return this.rows.map(r => {
        const obj = {};
        for (let i = 0; i < this.headers.length; i++) {
          obj[this.headers[i]] = i < r.length ? r[i] : "";
        }
        return obj;
      });
    }
    to_dicts() { return this.toObjects(); }
    col(name) {
      const idx = this.headers.indexOf(name);
      if (idx < 0) throw new Error(`结果集中不存在列「${name}」`);
      return this.rows.map(r => (idx < r.length ? r[idx] : ""));
    }
    nums(name) {
      const out = [];
      for (const v of this.col(name)) {
        const s = String(v ?? "").trim().replace(/[¥$,元%\s]/g, "");
        if (!s || s === "—") continue;
        const n = Number(s);
        if (Number.isFinite(n)) out.push(n);
      }
      return out;
    }
    scalar(defaultVal = null) {
      return (this.rows.length > 0 && this.rows[0].length > 0) ? this.rows[0][0] : defaultVal;
    }
    head(n = 5) { return this.rows.slice(0, n); }
    summary(maxRows = 8) {
      if (!this.headers.length) return "(空结果集)";
      const lines = [
        this.headers.join(" | "),
        this.headers.map(() => "---").join(" | "),
      ];
      for (const r of this.rows.slice(0, maxRows)) {
        lines.push(r.map(c => String(c ?? "").slice(0, 36)).join(" | "));
      }
      if (this.total_rows > maxRows) {
        lines.push(`... 共 ${this.total_rows} 行`);
      }
      return lines.join("\n");
    }
  }

  const _normalizeTabular = (headersOrObjs, rows) => {
    if ((rows === null || rows === undefined) && Array.isArray(headersOrObjs) && headersOrObjs.length > 0 && headersOrObjs[0] && typeof headersOrObjs[0] === "object" && !Array.isArray(headersOrObjs[0])) {
      const seen = [];
      for (const item of headersOrObjs) {
        if (item && typeof item === "object" && !Array.isArray(item)) {
          for (const k of Object.keys(item)) {
            if (!seen.includes(k)) seen.push(k);
          }
        }
      }
      const normRows = headersOrObjs
        .filter(item => item && typeof item === "object" && !Array.isArray(item))
        .map(item => seen.map(h => (item[h] === null || item[h] === undefined) ? "" : String(item[h])));
      return [seen, normRows];
    }
    const headers = (Array.isArray(headersOrObjs) ? headersOrObjs : []).map(h => String(h));
    const normRows = (Array.isArray(rows) ? rows : []).map(r => {
      if (Array.isArray(r)) return r.map(c => (c === null || c === undefined) ? "" : String(c));
      if (r && typeof r === "object") return headers.map(h => (r[h] === null || r[h] === undefined) ? "" : String(r[h]));
      return [r === null || r === undefined ? "" : String(r)];
    });
    return [headers, normRows];
  };

  const _openWriters = [];

  class TableWriter {
    constructor(name, columns, opts) {
      const o = (opts && typeof opts === "object") ? opts : {};
      const normCols = [];
      const colNames = [];
      for (const c of (Array.isArray(columns) ? columns : [])) {
        if (Array.isArray(c) && c.length >= 2) {
          normCols.push([String(c[0]), String(c[1])]);
          colNames.push(String(c[0]));
        } else if (c && typeof c === "object") {
          const nm = String(c.name || "");
          const tp = String(c.type || "VARCHAR");
          normCols.push([nm, tp]);
          colNames.push(nm);
        } else {
          normCols.push([String(c), "VARCHAR"]);
          colNames.push(String(c));
        }
      }
      const meta = _callBridge("writer_open", {
        name: String(name),
        columns: normCols,
        schema: String(o.schema || "main"),
        note: o.note ?? null,
        show: o.show !== undefined ? Boolean(o.show) : true,
      });
      this.writer_id = meta.writer_id;
      this.schema = meta.schema;
      this.name = meta.name;
      this.qualified = meta.qualified;
      this.columns = colNames;
      this.batch_size = Math.max(100, Math.min(Number(o.batch_size ?? o.batchSize ?? 5000), 50000));
      this._buf = [];
      this._closed = false;
      this.row_count = 0;
      _openWriters.push(this);
    }
    _normRow(row) {
      if (Array.isArray(row)) return row.map(v => v === undefined ? null : v);
      if (row && typeof row === "object") return this.columns.map(c => row[c] === undefined ? null : row[c]);
      return [row === undefined ? null : row];
    }
    writeRow(row) {
      if (this._closed) throw new Error("TableWriter 已关闭");
      this._buf.push(this._normRow(row));
      if (this._buf.length >= this.batch_size) this.flush();
    }
    write_row(row) { return this.writeRow(row); }
    writeRows(rows) {
      if (this._closed) throw new Error("TableWriter 已关闭");
      for (const r of rows) {
        this._buf.push(this._normRow(r));
        if (this._buf.length >= this.batch_size) this.flush();
      }
    }
    write_rows(rows) { return this.writeRows(rows); }
    flush() {
      if (!this._buf.length) return 0;
      const res = _callBridge("writer_append", { writer_id: this.writer_id, rows: this._buf });
      this._buf = [];
      this.row_count = Number(res.total_rows ?? this.row_count);
      return Number(res.written ?? 0);
    }
    finish() {
      if (this._closed) {
        return { schema: this.schema, name: this.name, qualified: this.qualified, row_count: this.row_count };
      }
      this.flush();
      this._closed = true;
      const res = _callBridge("writer_close", { writer_id: this.writer_id });
      this.row_count = Number(res.row_count ?? this.row_count);
      return res;
    }
    close() { return this.finish(); }
  }

  const aurry = {
    capabilities() {
      return {
        engine: "QuickJS (ES2023)",
        runtime: "QuickJS (ES2023, 128MB cap, sub-ms interrupt)",
        builtins: ["JSON", "Math", "Date", "RegExp", "Map", "Set", "Array", "TypedArray", "BigInt", "Intl", "aurry.uuid()", "aurry.stats(nums)"],
        forbidden: ["fs", "os", "process", "child_process", "fetch", "require (物理断网零逃逸)"],
        duckdb_sql: [
          "aurry.sql(query, limit=5000) -> QueryResult",
          "aurry.saveSqlTable(name, selectSql, {schema, note, show}) -> 亚秒级 DuckDB 向量化建表/造数",
          "aurry.stageTable(name, headersOrSql, rows, note) -> 写入影子草稿分区 __aurry_stage",
        ],
        streaming_writer: [
          "const w = aurry.writer(name, columns, {schema, batchSize}); w.writeRows(batch); w.finish()",
          "aurry.saveTable(name, headersOrObjects, rows, {schema, note, show})",
        ],
        inspect_and_analysis: [
          "aurry.tables() / aurry.searchTables(query) / aurry.schema(table) / aurry.readTable(source, limit)",
          "aurry.dna(table) / aurry.joinOverlap(lTbl, lCol, rTbl, rCol) / aurry.profile(table, col)",
          "aurry.diffTables(left, right, keys, compareCols) / aurry.chart(title, xLabel, yLabel, points, kind, subtitle)",
        ],
        import_export_and_governance: [
          "aurry.export(sqlOrTable, fileName, format, maskSecret) / aurry.exportWorkbook(sheets, fileName, maskSecret)",
          "aurry.view({table, sql, filter_col, filter_expr, sort_col, descending}) / aurry.markSensitivity(table, col, level)",
          "aurry.proposeMutation(sql, reason) / aurry.stagedImports() / aurry.importFiles(paths) / aurry.memories() / aurry.telemetry()",
        ],
      };
    },
    help() {
      const cap = this.capabilities();
      return [
        "=== Aurry QuickJS (ES2023) AI 计算引擎能力自省 ===",
        "运行时: " + cap.runtime,
        "内置能力: " + cap.builtins.join(", "),
        "安全禁区: " + cap.forbidden.join(", "),
        "[DuckDB SQL 直通]\n  - " + cap.duckdb_sql.join("\n  - "),
        "[流式写表]\n  - " + cap.streaming_writer.join("\n  - "),
        "[查表/统计/对账/图表]\n  - " + cap.inspect_and_analysis.join("\n  - "),
        "[导入/导出/治理]\n  - " + cap.import_export_and_governance.join("\n  - "),
      ].join("\n");
    },
    uuid() { return _rawUuid(); },
    stats(arr) {
      const nums = (Array.isArray(arr) ? arr : []).map(Number).filter(Number.isFinite).sort((a, b) => a - b);
      const n = nums.length;
      if (!n) return { count: 0, sum: 0, mean: 0, median: 0, min: null, max: null, stdev: 0 };
      const sum = nums.reduce((a, b) => a + b, 0);
      const mean = sum / n;
      const median = n % 2 === 1 ? nums[(n - 1) >> 1] : (nums[n / 2 - 1] + nums[n / 2]) / 2;
      const variance = n > 1 ? nums.reduce((acc, x) => acc + (x - mean) ** 2, 0) / n : 0;
      return { count: n, sum, mean, median, min: nums[0], max: nums[n - 1], stdev: Math.sqrt(variance) };
    },
    writer(name, columns, opts) { return new TableWriter(name, columns, opts); },
    tables() { return _callBridge("tables").tables || []; },
    searchTables(query = "", limit = 24) {
      return _callBridge("search_tables", { query: String(query || ""), limit: Number(limit || 24) }).tables || [];
    },
    schema(table) { return _callBridge("schema", { table: String(table) }); },
    dna(table, maxSampleRows = 2000) {
      return _callBridge("dna", { table: String(table), max_sample_rows: Number(maxSampleRows || 2000) });
    },
    joinOverlap(leftTable, leftCol, rightTable, rightCol) {
      return _callBridge("join_overlap", {
        left_table: String(leftTable),
        left_col: String(leftCol),
        right_table: String(rightTable),
        right_col: String(rightCol),
      });
    },
    sql(query, limit = 5000) {
      return new QueryResult(_callBridge("sql", { query: String(query), limit: Number(limit || 5000) }));
    },
    readTable(source, limit = 20000) {
      return new QueryResult(_callBridge("read_table", { source: String(source), limit: Number(limit || 20000) }));
    },
    profile(table, column, granularity = "auto") {
      return _callBridge("profile", { table: String(table), column: String(column), granularity: String(granularity || "auto") });
    },
    diffTables(leftTable, rightTable, keys, compareCols = null, sampleLimit = 20) {
      const keyArr = typeof keys === "string" ? [keys] : (Array.isArray(keys) ? keys.map(String) : []);
      return _callBridge("diff_tables", {
        left_table: String(leftTable),
        right_table: String(rightTable),
        keys: keyArr,
        compare_cols: Array.isArray(compareCols) ? compareCols.map(String) : [],
        sample_limit: Number(sampleLimit || 20),
      });
    },
    saveTable(name, headersOrObjs, rows = null, opts = null) {
      const o = (opts && typeof opts === "object") ? opts : (typeof opts === "string" ? { schema: opts } : {});
      const [headers, normRows] = _normalizeTabular(headersOrObjs, rows);
      return _callBridge("save_table", {
        name: String(name),
        headers,
        rows: normRows,
        schema: String(o.schema || "main"),
        note: o.note ?? null,
        show: o.show !== undefined ? Boolean(o.show) : true,
      });
    },
    saveSqlTable(name, selectSql, opts = null) {
      const o = (opts && typeof opts === "object") ? opts : (typeof opts === "string" ? { schema: opts } : {});
      return _callBridge("save_sql_table", {
        name: String(name),
        select_sql: String(selectSql),
        schema: String(o.schema || "main"),
        note: o.note ?? null,
        show: o.show !== undefined ? Boolean(o.show) : true,
      });
    },
    stageTable(name, headersOrSql, rows = null, note = null) {
      if (typeof headersOrSql === "string" && (rows === null || rows === undefined)) {
        return this.saveSqlTable(name, headersOrSql, { schema: "__aurry_stage", note: note || "影子草稿表", show: false });
      }
      return this.saveTable(name, headersOrSql, rows, { schema: "__aurry_stage", note: note || "影子草稿表", show: false });
    },
    chart(titleOrObj, xLabel, yLabel, points, kindOrOpts = "bar", subtitle = null) {
      let title = titleOrObj;
      let xl = xLabel, yl = yLabel, pts = points, k = "bar", sub = subtitle;
      if (kindOrOpts && typeof kindOrOpts === "object") {
        k = kindOrOpts.kind || "bar";
        if (kindOrOpts.subtitle !== undefined) sub = kindOrOpts.subtitle;
      } else if (typeof kindOrOpts === "string" && kindOrOpts) {
        k = kindOrOpts;
      }
      if (titleOrObj && typeof titleOrObj === "object") {
        title = titleOrObj.title || "分析图表";
        xl = titleOrObj.x_label ?? titleOrObj.xLabel ?? "";
        yl = titleOrObj.y_label ?? titleOrObj.yLabel ?? "";
        pts = titleOrObj.points || [];
        k = titleOrObj.kind || "bar";
        sub = titleOrObj.subtitle ?? null;
      }
      const normPts = (Array.isArray(pts) ? pts : []).map(item => {
        if (Array.isArray(item) && item.length >= 2) {
          return { label: String(item[0]), value: Number(item[1]) || 0 };
        }
        return { label: String(item?.label ?? ""), value: Number(item?.value ?? 0) || 0 };
      });
      return _callBridge("chart", {
        title: String(title),
        x_label: String(xl ?? ""),
        y_label: String(yl ?? ""),
        points: normPts,
        kind: String(k || "bar"),
        subtitle: sub,
      });
    },
    view(opts = {}) {
      const o = typeof opts === "string" ? { table: opts } : (opts || {});
      return _callBridge("view", {
        table: o.table ?? null,
        sql: o.sql ?? null,
        filter_col: o.filter_col ?? o.filterCol ?? null,
        filter_expr: o.filter_expr ?? o.filterExpr ?? null,
        sort_col: o.sort_col ?? o.sortCol ?? null,
        descending: Boolean(o.descending),
      });
    },
    export(sqlOrTable, fileName, format = "xlsx", maskSecret = false) {
      return _callBridge("export", {
        sql_or_table: String(sqlOrTable),
        file_name: String(fileName),
        format: String(format || "xlsx"),
        mask_secret: Boolean(maskSecret),
      });
    },
    exportWorkbook(sheets, fileName, maskSecret = false) {
      const normSheets = [];
      if (Array.isArray(sheets)) {
        for (const item of sheets) {
          if (Array.isArray(item) && item.length >= 2) {
            normSheets.push({ name: String(item[0]), sql_or_table: String(item[1]) });
          } else if (item && typeof item === "object") {
            normSheets.push({ name: String(item.name || "Sheet"), sql_or_table: String(item.sql_or_table ?? item.sql ?? "") });
          }
        }
      } else if (sheets && typeof sheets === "object") {
        for (const [k, v] of Object.entries(sheets)) {
          normSheets.push({ name: String(k), sql_or_table: String(v) });
        }
      }
      return _callBridge("export_workbook", {
        sheets: normSheets,
        file_name: String(fileName),
        mask_secret: Boolean(maskSecret),
      });
    },
    markSensitivity(table, column, level) {
      return _callBridge("mark_sensitivity", { table: String(table), column: String(column), level: String(level) });
    },
    proposeMutation(sql, reason = null) {
      return _callBridge("propose_mutation", { sql: String(sql), reason });
    },
    stagedImports() { return _callBridge("staged_imports"); },
    importFiles(paths) {
      const arr = typeof paths === "string" ? [paths] : (Array.isArray(paths) ? paths.map(String) : []);
      return _callBridge("import_files", { paths: arr });
    },
    configureImport(stagedId, opts = {}) {
      const o = opts || {};
      return _callBridge("configure_import", {
        id: String(stagedId),
        target_name: o.target_name ?? o.targetName ?? null,
        target_schema: o.target_schema ?? o.targetSchema ?? null,
        selected: o.selected ?? null,
        header_row: o.header_row ?? o.headerRow ?? null,
      });
    },
    commitImport() { return _callBridge("commit_import"); },
    memories() { return _callBridge("memories").memories || []; },
    telemetry(onlyErrors = false, limit = 15) {
      return _callBridge("telemetry", { only_errors: Boolean(onlyErrors), limit: Number(limit || 15) }).entries || [];
    },
  };

  // 同时暴露 snake_case 别名，确保大模型无论使用 camelCase 还是 snake_case 均 100% 命中
  aurry.search_tables = aurry.searchTables.bind(aurry);
  aurry.join_overlap = aurry.joinOverlap.bind(aurry);
  aurry.read_table = aurry.readTable.bind(aurry);
  aurry.diff_tables = aurry.diffTables.bind(aurry);
  aurry.save_table = aurry.saveTable.bind(aurry);
  aurry.save_sql_table = aurry.saveSqlTable.bind(aurry);
  aurry.stage_table = aurry.stageTable.bind(aurry);
  aurry.export_workbook = aurry.exportWorkbook.bind(aurry);
  aurry.mark_sensitivity = aurry.markSensitivity.bind(aurry);
  aurry.propose_mutation = aurry.proposeMutation.bind(aurry);
  aurry.staged_imports = aurry.stagedImports.bind(aurry);
  aurry.import_files = aurry.importFiles.bind(aurry);
  aurry.configure_import = aurry.configureImport.bind(aurry);
  aurry.commit_import = aurry.commitImport.bind(aurry);

  globalThis.aurry = aurry;
  globalThis.QueryResult = QueryResult;

  const out = { ok: false, error: null, stdout: "", summary_markdown: null };
  try {
    const _fn = new Function(_userCode);
    const _ret = _fn();
    for (const w of _openWriters) {
      if (!w._closed) w.finish();
    }
    out.ok = true;
    const sm = globalThis.summary_markdown;
    if (sm !== null && sm !== undefined) {
      out.summary_markdown = String(sm);
    } else if (typeof _ret === "string" && _ret.trim().length > 0) {
      out.summary_markdown = _ret;
    }
  } catch (e) {
    for (const w of _openWriters) {
      try { if (!w._closed) w.finish(); } catch (_) {}
    }
    out.ok = false;
    out.error = (e && e.name && e.message) ? `${e.name}: ${e.message}` : String(e);
  }
  out.stdout = _logs.join("\n");
  return JSON.stringify(out);
})()
"#;
