use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use aurry_core::{WorkbenchKernel, WorkbenchSnapshot};
use aurry_proto::{
    AgentChartSpec, AgentContextLensSnapshot, AirlockDiffReport, ChartDataPoint, ContextualChip,
    FocusContext, InlineTweakSpan, SecurityPosture, SensitivityLevel, SpatialStage,
    ToolApprovalMode, ToolRiskLevel,
};
use parking_lot::Mutex;

use crate::airlock::AirlockSession;
use crate::llm::{ChatMessage, stream_llm_with_airlock, test_llm_connectivity};
use crate::tools::{AgentArtifactPayload, build_unified_tool_definitions, execute_tool_call};

/// 从后台 Agent Harness 实时推送至 GPUI 120 FPS UI 线程的事件流
#[derive(Debug, Clone)]
pub enum AgentEvent {
    ThinkingDelta(String),
    ContentDelta(String),
    ToolStarted {
        name: String,
        risk: ToolRiskLevel,
        label: String,
        input_code: Option<String>,
    },
    ToolFinished {
        name: String,
        risk: ToolRiskLevel,
        ok: bool,
        label: String,
        detail: String,
        elapsed_ms: u64,
        snapshot_mutated: bool,
        input_code: Option<String>,
    },
    ArtifactReady(AgentArtifactPayload),
    ChartReady(AgentChartSpec),
    ContextLensReady(AgentContextLensSnapshot),
    AirlockDiffReady(AirlockDiffReport),
    PendingL2Approval {
        table_name: String,
        summary: String,
        affected_rows: u64,
    },
    AirlockSummary {
        fpe_count: usize,
        entity_count: usize,
        posture: SecurityPosture,
    },
    InlineTweaks(Vec<InlineTweakSpan>),
    Finished {
        final_response: String,
    },
    Error(String),
}

/// 多轮历史摘要（用于跨轮上下文连贯记忆）
#[derive(Debug, Clone)]
pub struct HistoryTurnBrief {
    pub user_prompt: String,
    pub assistant_response: String,
}

/// Aurry v4 独立异步 Agent 运行时（专属 Tokio 线程池，UI 主线程永不阻塞）
pub struct AgentRuntime {
    rt: tokio::runtime::Runtime,
}

impl AgentRuntime {
    pub fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("aurry-agent-rt")
            .enable_all()
            .build()
            .expect("初始化 Aurry Agent 异步运行时失败");
        Self { rt }
    }

    /// 异步执行偏好设置页「一键连通测试」
    pub fn spawn_connectivity_test(
        &self,
        kernel: Arc<Mutex<WorkbenchKernel>>,
    ) -> mpsc::Receiver<Result<(String, u64), String>> {
        let (tx, rx) = mpsc::channel();
        self.rt.spawn(async move {
            let (cfg, posture, api_key) = {
                let guard = kernel.lock();
                let Ok(snap) = guard.snapshot() else {
                    let _ = tx.send(Err("读取工作台配置失败".into()));
                    return;
                };
                let pkey = snap.settings.llm_config.provider.key();
                let secret = guard.get_llm_api_key_secret(pkey);
                (snap.settings.llm_config, snap.settings.security_posture, secret)
            };
            let res = test_llm_connectivity(
                &cfg,
                api_key.as_ref().map(|s| s.expose()),
                posture,
                &kernel,
            )
            .await
            .map_err(|e| format!("{}", e));
            let _ = tx.send(res);
        });
        rx
    }

    /// 启动一轮完整 Observe → Plan → Act → Verify 自纠错 Agent 闭环
    pub fn spawn_agent_turn(
        &self,
        user_prompt: String,
        focus: FocusContext,
        history: Vec<HistoryTurnBrief>,
        kernel: Arc<Mutex<WorkbenchKernel>>,
    ) -> (mpsc::Receiver<AgentEvent>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = cancel.clone();

        self.rt.spawn(async move {
            run_agent_loop(user_prompt, focus, history, kernel, tx, cancel_worker).await;
        });

        (rx, cancel)
    }

    /// 异步请求配置的大模型接口生成悬浮指令舱上方的 3 枚动态情境建议（仅发送元数据，全程经四道铁闸护航）
    pub fn spawn_ai_suggestions(
        &self,
        focus: FocusContext,
        kernel: Arc<Mutex<WorkbenchKernel>>,
    ) -> mpsc::Receiver<Result<Vec<ContextualChip>, String>> {
        let (tx, rx) = mpsc::channel();
        self.rt.spawn(async move {
            let res = fetch_ai_suggestions(focus, kernel).await;
            let _ = tx.send(res);
        });
        rx
    }
}

async fn fetch_ai_suggestions(
    focus: FocusContext,
    kernel: Arc<Mutex<WorkbenchKernel>>,
) -> Result<Vec<ContextualChip>, String> {
    let (snap, api_key) = {
        let guard = kernel.lock();
        let snap = guard
            .snapshot()
            .map_err(|e| format!("读取快照失败：{}", e))?;
        let pkey = snap.settings.llm_config.provider.key();
        let secret = guard.get_llm_api_key_secret(pkey);
        (snap, secret)
    };

    let cfg = snap.settings.llm_config.clone();
    let posture = snap.settings.security_posture;
    if posture == SecurityPosture::OfflineAirgap {
        return Err("单机零出网模式不调用大模型建议".into());
    }
    if !cfg.provider.is_local_or_intranet() && api_key.is_none() {
        return Err("未配置大模型 API 密钥".into());
    }

    let mut ctx_lines = Vec::new();
    ctx_lines.push(format!(
        "当前空间：{}，共 {} 张表。",
        snap.workspace_kind.display_title(),
        snap.folio_cards.len()
    ));
    if let Some(ref tbl) = snap.focused_table {
        ctx_lines.push(format!("当前打开表：{}.{}", tbl.schema, tbl.name));
    }
    if let Some(ref page) = snap.sheet_page {
        let col_brief: Vec<String> = page
            .columns
            .iter()
            .take(18)
            .map(|c| {
                let sec = if c.sensitivity == SensitivityLevel::Secret {
                    "[涉密]"
                } else {
                    ""
                };
                format!("{}({}{})", c.name, c.short_type_badge(), sec)
            })
            .collect();
        ctx_lines.push(format!(
            "当前视图行数：{}，字段：{}",
            page.total_rows,
            col_brief.join("、")
        ));
    } else if !snap.folio_cards.is_empty() {
        let tbl_brief: Vec<String> = snap
            .folio_cards
            .iter()
            .take(16)
            .map(|c| format!("{}({}行/{}列)", c.table_ref.name, c.row_count, c.column_count))
            .collect();
        ctx_lines.push(format!("主要数据表：{}", tbl_brief.join("、")));
    }
    if let Some(ref col) = focus.focused_column {
        ctx_lines.push(format!("用户当前鼠标聚焦字段：{}", col));
    }
    if !snap.workspace_memories.is_empty() {
        let mems: Vec<String> = snap
            .workspace_memories
            .iter()
            .take(6)
            .map(|m| format!("{}={}", m.title, m.content))
            .collect();
        ctx_lines.push(format!("业务口径：{}", mems.join("；")));
    }

    let system = "你是数据分析工作台的下一步推荐引擎。请根据用户当前所处库表结构与焦点字段，返回严格合法的 JSON 数组，包含 3 条高价值、具体、可直接执行的中文分析建议。\n\
格式要求：[{\"label\":\"不超过12字的极简按钮标签\",\"prompt\":\"点击后发送给数据分析助手的完整中文指令\"}]\n\
规则：1. 严禁输出任何 Markdown 代码块以外的解释文字；2. 结合真实表名与列名；3. 涵盖汇总洞察、异常核查或趋势对比等不同维度。";
    let messages = vec![
        ChatMessage::system(system),
        ChatMessage::user(ctx_lines.join("\n")),
    ];

    let mut airlock = AirlockSession::new(posture, &[], &snap.settings.custom_secret_terms);
    let cancel = AtomicBool::new(false);
    let out = stream_llm_with_airlock(
        &cfg,
        api_key.as_ref().map(|s| s.expose()),
        posture,
        &messages,
        &[],
        &mut airlock,
        &kernel,
        &cancel,
        |_, _| {},
    )
    .await
    .map_err(|e| format!("{}", e))?;

    let chips = parse_ai_suggestion_chips(&out.content);
    if chips.is_empty() {
        return Err("大模型未返回有效 JSON 建议".into());
    }
    Ok(chips)
}

/// 解析大模型返回的情境建议 JSON 数组（自动兼容代码块包裹与前后杂文）
pub fn parse_ai_suggestion_chips(raw: &str) -> Vec<ContextualChip> {
    #[derive(serde::Deserialize)]
    struct RawChip {
        label: String,
        prompt: String,
    }

    let trimmed = raw.trim();
    let json_slice = if let (Some(s), Some(e)) = (trimmed.find('['), trimmed.rfind(']'))
        && e > s
    {
        &trimmed[s..=e]
    } else {
        trimmed
    };

    let Ok(items) = serde_json::from_str::<Vec<RawChip>>(json_slice) else {
        return Vec::new();
    };

    items
        .into_iter()
        .filter_map(|item| {
            let label = item.label.trim().to_string();
            let prompt = item.prompt.trim().to_string();
            if label.is_empty() || prompt.is_empty() {
                return None;
            }
            let short_label: String = label.chars().take(16).collect();
            Some(ContextualChip {
                label: short_label,
                prompt,
                local_fast_path: false,
            })
        })
        .take(3)
        .collect()
}

impl Default for AgentRuntime {
    fn default() -> Self {
        Self::new()
    }
}

async fn run_agent_loop(
    user_prompt: String,
    focus: FocusContext,
    history: Vec<HistoryTurnBrief>,
    kernel: Arc<Mutex<WorkbenchKernel>>,
    tx: mpsc::Sender<AgentEvent>,
    cancel: Arc<AtomicBool>,
) {
    // 1. 观测阶段（Observe）：拉取当前快照、业务记忆、自定义涉密词、以及当前库涉密列词典
    let (snap, api_key_secret, secret_entities) = {
        let guard = kernel.lock();
        let Ok(snap) = guard.snapshot() else {
            let _ = tx.send(AgentEvent::Error("无法读取工作台态势快照".into()));
            return;
        };
        let pkey = snap.settings.llm_config.provider.key();
        let secret = guard.get_llm_api_key_secret(pkey);
        let entities = if snap.settings.security_posture == SecurityPosture::PublicAirlock {
            guard.collect_secret_entity_values(240)
        } else {
            Vec::new()
        };
        (snap, secret, entities)
    };

    let cfg = snap.settings.llm_config.clone();
    let posture = snap.settings.security_posture;

    // 2. 初始化第三道铁闸会话空气锁（FF1 + Aho-Corasick）
    let mut airlock = AirlockSession::new(
        posture,
        &secret_entities,
        &snap.settings.custom_secret_terms,
    );

    // 3. 编译动态上下文系统提示词（搭档人格 + 实时焦点态势 + 可控视野表清单 + 业务记忆）并立即向 UI 广播实时「AI 视界」
    let lens_snap = build_context_lens_snapshot(&snap, &focus);
    let _ = tx.send(AgentEvent::ContextLensReady(lens_snap));
    let system_prompt = build_partner_system_prompt(&snap, &focus);
    let mut messages = vec![ChatMessage::system(system_prompt)];

    // 注入最近 6 轮精炼历史上下文（自动控制上下文长度）
    for h in history.iter().rev().take(6).rev() {
        messages.push(ChatMessage::user(h.user_prompt.clone()));
        let trimmed_reply: String = h.assistant_response.chars().take(600).collect();
        if !trimmed_reply.is_empty() {
            messages.push(ChatMessage::assistant(trimmed_reply, None, Vec::new()));
        }
    }
    messages.push(ChatMessage::user(user_prompt));

    let tools = build_unified_tool_definitions();
    let max_steps = cfg.max_steps.clamp(2, 12);
    let mut total_fpe = 0usize;
    let mut total_entities = 0usize;
    let mut best_diff_hits = 0usize;
    let mut has_sent_diff = false;
    let mut final_text = String::new();

    // 4. Observe → Plan → Act → Verify 多步自纠错状态机
    for step in 0..max_steps {
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(AgentEvent::Error("已停止当前推理".into()));
            return;
        }

        let tx_delta = tx.clone();
        let stream_res = stream_llm_with_airlock(
            &cfg,
            api_key_secret.as_ref().map(|s| s.expose()),
            posture,
            &messages,
            &tools,
            &mut airlock,
            &kernel,
            &cancel,
            |is_thinking, delta| {
                if is_thinking {
                    let _ = tx_delta.send(AgentEvent::ThinkingDelta(delta));
                } else {
                    let _ = tx_delta.send(AgentEvent::ContentDelta(delta));
                }
            },
        )
        .await;

        let out = match stream_res {
            Ok(o) => o,
            Err(e) => {
                let _ = tx.send(AgentEvent::Error(format!("{}", e)));
                return;
            }
        };

        total_fpe += out.airlock_stats.fpe_count;
        total_entities += out.airlock_stats.entity_count;
        let _ = tx.send(AgentEvent::AirlockSummary {
            fpe_count: total_fpe,
            entity_count: total_entities,
            posture,
        });
        if let Some(diff_rep) = out.airlock_diff.clone() {
            let hits = diff_rep.fpe_count + diff_rep.entity_count;
            if !has_sent_diff || hits >= best_diff_hits && hits > 0 {
                best_diff_hits = hits;
                has_sent_diff = true;
                let _ = tx.send(AgentEvent::AirlockDiffReady(diff_rep));
            }
        }

        if !out.content.trim().is_empty() {
            final_text = out.content.clone();
        }

        // 无工具调用 => 本轮推理圆满收官
        if out.tool_calls.is_empty() {
            let _ = tx.send(AgentEvent::Finished {
                final_response: final_text,
            });
            return;
        }

        // 记录助手思考链（DeepSeek-R1 关键）与工具调用请求
        messages.push(ChatMessage::assistant(
            out.content.clone(),
            if out.reasoning.is_empty() {
                None
            } else {
                Some(out.reasoning.clone())
            },
            out.tool_calls.clone(),
        ));

        let mut hit_l2_pause = false;
        for tc in &out.tool_calls {
            if cancel.load(Ordering::Relaxed) {
                let _ = tx.send(AgentEvent::Error("已停止当前推理".into()));
                return;
            }
            let input_code = extract_reproducible_tool_input(&tc.name, &tc.arguments);
            let _ = tx.send(AgentEvent::ToolStarted {
                name: tc.name.clone(),
                risk: ToolRiskLevel::L0ReadOnly,
                label: friendly_tool_label(&tc.name).into(),
                input_code: input_code.clone(),
            });

            // 按用户设定的工具审批策略（ReadOnly / Strict / Standard）拦截越权写入工具
            let blocked_by_policy: Option<String> = match cfg.tool_approval_mode {
                ToolApprovalMode::ReadOnly
                    if matches!(
                        tc.name.as_str(),
                        "run_python_cleaning" | "manage_assets" | "export_data"
                    ) =>
                {
                    Some("当前处于「纯只读」工具策略，已拦截写入/导出操作。".into())
                }
                ToolApprovalMode::Strict if tc.name == "run_python_cleaning" => {
                    Some("当前处于「严格审阅」策略：请先以 SQL 只读方案展示清洗逻辑，待用户确认后再执行写表。".into())
                }
                _ => None,
            };

            let outcome = if let Some(msg) = blocked_by_policy {
                crate::tools::ToolExecutionOutcome {
                    risk: ToolRiskLevel::L2Destructive,
                    ok: false,
                    label_cn: friendly_tool_label(&tc.name).into(),
                    detail_cn: msg.clone(),
                    llm_result_text: msg,
                    elapsed_ms: 0,
                    snapshot_mutated: false,
                    artifact: None,
                    tweaks: Vec::new(),
                    pending_l2_approval: None,
                }
            } else {
                execute_tool_call(&tc.name, &tc.arguments, posture, &focus, &kernel, &mut airlock)
            };
            let _ = tx.send(AgentEvent::ToolFinished {
                name: tc.name.clone(),
                risk: outcome.risk,
                ok: outcome.ok,
                label: outcome.label_cn.clone(),
                detail: outcome.detail_cn.clone(),
                elapsed_ms: outcome.elapsed_ms,
                snapshot_mutated: outcome.snapshot_mutated,
                input_code,
            });

            if let Some(art) = outcome.artifact {
                // 自动从查询或清洗结果中推断原生 GPU 交互图表规格（零额外 LLM 延迟）
                let chart_opt = match &art {
                    AgentArtifactPayload::SqlResult {
                        headers,
                        sample_rows,
                        ..
                    } => infer_chart_spec_from_table("查询维度分布", headers, sample_rows),
                    AgentArtifactPayload::PythonCleanResult {
                        table_name,
                        headers,
                        sample_rows,
                        ..
                    } => infer_chart_spec_from_table(table_name, headers, sample_rows),
                };
                if let Some(chart) = chart_opt {
                    let _ = tx.send(AgentEvent::ChartReady(chart));
                }
                let _ = tx.send(AgentEvent::ArtifactReady(art));
            }
            if !outcome.tweaks.is_empty() {
                let _ = tx.send(AgentEvent::InlineTweaks(outcome.tweaks));
            }
            if let Some((table_name, summary, affected_rows)) = outcome.pending_l2_approval {
                hit_l2_pause = true;
                let _ = tx.send(AgentEvent::PendingL2Approval {
                    table_name,
                    summary,
                    affected_rows,
                });
            }

            messages.push(ChatMessage::tool_result(
                tc.id.clone(),
                tc.name.clone(),
                outcome.llm_result_text,
            ));
        }

        // 若已经触发 L2 原地修改预演，仅再允许模型输出简明汇报后立即把确认权交给人类
        if hit_l2_pause && step + 1 < max_steps {
            let tx_delta = tx.clone();
            if let Ok(wrap) = stream_llm_with_airlock(
                &cfg,
                api_key_secret.as_ref().map(|s| s.expose()),
                posture,
                &messages,
                &[],
                &mut airlock,
                &kernel,
                &cancel,
                |is_thinking, delta| {
                    if is_thinking {
                        let _ = tx_delta.send(AgentEvent::ThinkingDelta(delta));
                    } else {
                        let _ = tx_delta.send(AgentEvent::ContentDelta(delta));
                    }
                },
            )
            .await
            {
                if !wrap.content.trim().is_empty() {
                    final_text = wrap.content;
                }
            }
            let _ = tx.send(AgentEvent::Finished {
                final_response: if final_text.is_empty() {
                    "修改预演已就绪，请核对差异后点击「确认生效」或「另存为新表」。".into()
                } else {
                    final_text
                },
            });
            return;
        }
    }

    let _ = tx.send(AgentEvent::Finished {
        final_response: if final_text.is_empty() {
            "已完成多步分析与工具执行。".into()
        } else {
            final_text
        },
    });
}

fn extract_reproducible_tool_input(tool_name: &str, raw_args: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw_args).ok()?;
    match tool_name {
        "execute_sql" => v
            .get("sql")
            .and_then(|s| s.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        "run_python_cleaning" => v
            .get("script")
            .and_then(|s| s.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        _ => serde_json::to_string_pretty(&v)
            .ok()
            .filter(|s| s != "{}" && !s.trim().is_empty()),
    }
}

fn friendly_tool_label(name: &str) -> &'static str {
    match name {
        "workspace_overview" => "感知工作台态势",
        "execute_sql" => "执行 DuckDB SQL",
        "profile_column" => "剖析列分布",
        "control_table_view" => "同步表格视图",
        "manage_assets" => "管理库表资产",
        "export_data" => "无损导出数据",
        "run_python_cleaning" => "Python 沙箱清洗",
        "query_telemetry_logs" => "检索诊断黑匣子",
        "manage_memory_and_skills" => "读写记忆与口令",
        "update_workbench_settings" => "调整偏好设置",
        _ => "执行工具",
    }
}

/// 估算中英混合文本的精准 Token 数（中文约 1.6 字符/token，英文约 4 字符/token）
pub fn estimate_cjk_tokens(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut ascii = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            cjk += 1;
        }
    }
    ((cjk * 10) / 16) + (ascii / 4) + 1
}

fn is_table_excluded(tref: &aurry_proto::TableRef, excluded: &[String]) -> bool {
    if excluded.is_empty() {
        return false;
    }
    let qual = tref.qualified_sql();
    let plain = format!("{}.{}", tref.schema, tref.name);
    excluded.iter().any(|ex| ex == &qual || ex == &plain)
}

/// 生成实时「AI 视界」透明快照（精准反映当前纳入/屏蔽的库表、业务口径、武装密词与 Token 占用）
pub fn build_context_lens_snapshot(
    snap: &WorkbenchSnapshot,
    focus: &FocusContext,
) -> AgentContextLensSnapshot {
    let limit = snap.settings.llm_config.context_table_limit.clamp(4, 200);
    let mut visible_tables = Vec::new();
    let mut excluded_count = 0usize;
    let mut armed_secret_columns = 0usize;

    // 焦点表永远优先纳入视野首位
    let active_key = focus
        .active_table
        .as_ref()
        .map(|t| format!("{}.{}", t.schema, t.name));

    let mut ordered_cards = snap.folio_cards.clone();
    if let Some(ref ak) = active_key
        && let Some(pos) = ordered_cards
            .iter()
            .position(|c| format!("{}.{}", c.table_ref.schema, c.table_ref.name) == *ak)
    {
        let item = ordered_cards.remove(pos);
        ordered_cards.insert(0, item);
    }

    for card in ordered_cards {
        let key = format!("{}.{}", card.table_ref.schema, card.table_ref.name);
        if is_table_excluded(&card.table_ref, &focus.excluded_tables) {
            excluded_count += 1;
            continue;
        }
        if visible_tables.len() < limit {
            if card.has_secret_columns {
                armed_secret_columns += card
                    .preview_secret
                    .iter()
                    .filter(|&&s| s)
                    .count()
                    .max(1);
            }
            visible_tables.push((key, card.row_count, card.column_count, card.has_secret_columns));
        }
    }

    let injected_memories: Vec<(String, String)> = snap
        .workspace_memories
        .iter()
        .take(12)
        .map(|m| (m.title.clone(), m.content.clone()))
        .collect();

    let prompt_preview = build_partner_system_prompt(snap, focus);
    let estimated_prompt_tokens = estimate_cjk_tokens(&prompt_preview);

    AgentContextLensSnapshot {
        visible_tables,
        excluded_count,
        focused_table: focus.active_table.as_ref().map(|t| t.name.clone()),
        focused_column: focus.focused_column.clone(),
        injected_memories,
        armed_secret_terms: snap.settings.custom_secret_terms.len(),
        armed_secret_columns,
        estimated_prompt_tokens,
        token_budget: 32_000,
    }
}

/// 从任意 SQL / Python 二维结果表中自动识别 `[维度标签列, 数值指标列]` 生成原生 GPU 交互图表规格
pub fn infer_chart_spec_from_table(
    title: &str,
    headers: &[String],
    rows: &[Vec<String>],
) -> Option<AgentChartSpec> {
    if headers.len() < 2 || rows.len() < 2 || rows.len() > 28 {
        return None;
    }

    let mut label_col: Option<usize> = None;
    let mut value_col: Option<usize> = None;

    for col_i in 0..headers.len() {
        let mut numeric_hits = 0usize;
        let mut non_empty = 0usize;
        for r in rows {
            if let Some(cell) = r.get(col_i) {
                let clean = cell.trim().replace([',', '¥', '$', '元', '%'], "");
                if !clean.is_empty() && clean != "—" {
                    non_empty += 1;
                    if clean.parse::<f64>().is_ok_and(|v| v.is_finite()) {
                        numeric_hits += 1;
                    }
                }
            }
        }
        if non_empty == 0 {
            continue;
        }
        let is_num = numeric_hits * 10 >= non_empty * 8;
        let is_id_like = headers[col_i].contains("编号")
            || headers[col_i].contains("序号")
            || headers[col_i].eq_ignore_ascii_case("id");
        if !is_num && label_col.is_none() {
            label_col = Some(col_i);
        } else if is_num && !is_id_like && value_col.is_none() {
            value_col = Some(col_i);
        }
    }

    let x_i = label_col.unwrap_or(0);
    let y_i = value_col?;
    if x_i == y_i {
        return None;
    }

    let mut points = Vec::new();
    for r in rows.iter().take(16) {
        let lbl = r
            .get(x_i)
            .map(|s| s.trim().chars().take(10).collect::<String>())
            .unwrap_or_default();
        let val_str = r
            .get(y_i)
            .map(|s| s.trim().replace([',', '¥', '$', '元', '%'], ""))
            .unwrap_or_default();
        if !lbl.is_empty()
            && let Ok(v) = val_str.parse::<f64>()
            && v.is_finite()
        {
            points.push(ChartDataPoint {
                label: lbl,
                value: v,
            });
        }
    }
    if points.len() < 2 {
        return None;
    }

    Some(AgentChartSpec {
        title: format!("{} · {} 按 {}", title, headers[y_i], headers[x_i]),
        x_label: headers[x_i].clone(),
        y_label: headers[y_i].clone(),
        points,
    })
}

fn build_partner_system_prompt(snap: &WorkbenchSnapshot, focus: &FocusContext) -> String {
    let cfg = &snap.settings.llm_config;
    let mut lines = vec![
        "你是 Aurry（深空本地 AI 数据工作台）的常驻数据分析搭档。".to_string(),
        cfg.assistant_style.prompt_directive().to_string(),
        "工作原则：".to_string(),
        "1. 结论先行、数字说话、善用结构化 Markdown（标题、加粗指标、简洁对比表格、重点引用块）；严禁机械客服套话。".to_string(),
        "2. 人机同权：优先直接调用工具查数、筛选、排序、建表、清洗、导出或同步界面，而非只贴一段 SQL 让用户手动复制。".to_string(),
        "3. 遇到 DuckDB SQL 语法或列名报错时主动自愈重试；发现异常值、空值或重复主键时简明提醒。".to_string(),
        "4. 涉密保护：你会看到经 NIST FF1 格式保持加密或 ⟨人名_01⟩ 形式代号化的占位符，请直接原样在 SQL 或回答中引用，本机空气锁会自动无损还原，严禁擅自篡改占位符格式。".to_string(),
    ];

    if !cfg.custom_system_prompt.trim().is_empty() {
        lines.push(format!("【用户专属补充要求】{}", cfg.custom_system_prompt.trim()));
    }

    lines.push(String::new());
    lines.push(format!(
        "【当前态势】数据库：{}（{}）｜当前界面：{}｜审批策略：{}",
        focus.db_title,
        if focus.is_in_memory { "内存工作台" } else { "本地用户库" },
        focus.stage_label,
        cfg.tool_approval_mode.label_cn()
    ));

    if let Some(ref tbl) = focus.active_table {
        lines.push(format!("当前聚焦表：{}", tbl.qualified_sql()));
    }
    if let Some(ref col) = focus.focused_column {
        lines.push(format!("当前聚焦列：{}", col));
    }
    if let Some((r1, r2)) = focus.selected_row_range {
        lines.push(format!(
            "用户当前框选区域：第 {}~{} 行，涉及列：[{}]",
            r1 + 1,
            r2 + 1,
            focus.selected_columns.join(", ")
        ));
    }
    if !focus.active_filters.is_empty() {
        lines.push(format!("当前活跃筛选：{}", focus.active_filters.join("；")));
    }
    if !focus.active_sorts.is_empty() {
        lines.push(format!("当前活跃排序：{}", focus.active_sorts.join("，")));
    }

    let tbl_limit = cfg.context_table_limit.clamp(4, 200);
    let active_key = focus
        .active_table
        .as_ref()
        .map(|t| format!("{}.{}", t.schema, t.name));
    let mut visible_cards: Vec<_> = snap
        .folio_cards
        .iter()
        .filter(|c| !is_table_excluded(&c.table_ref, &focus.excluded_tables))
        .collect();
    if let Some(ref ak) = active_key
        && let Some(pos) = visible_cards
            .iter()
            .position(|c| format!("{}.{}", c.table_ref.schema, c.table_ref.name) == *ak)
    {
        let item = visible_cards.remove(pos);
        visible_cards.insert(0, item);
    }

    if !visible_cards.is_empty() {
        lines.push(format!(
            "\n【当前已授权 AI 可见的数据表清单（显示 {} / {} 张）】",
            visible_cards.len().min(tbl_limit),
            visible_cards.len()
        ));
        for card in visible_cards.into_iter().take(tbl_limit) {
            let cols: Vec<String> = card
                .preview_headers
                .iter()
                .zip(card.preview_types.iter())
                .map(|(h, t)| format!("{}({})", h, t))
                .collect();
            lines.push(format!(
                "- {} [分区:{} | {} 行 | {} 列] 字段预览: {}",
                card.table_ref.name,
                card.table_ref.schema,
                card.row_count,
                card.column_count,
                cols.join(", ")
            ));
        }
    }

    if !snap.workspace_memories.is_empty() {
        lines.push("\n【已沉淀的业务口径记忆（请严格遵守）】".to_string());
        for m in snap.workspace_memories.iter().take(12) {
            lines.push(format!("- {}: {}", m.title, m.content));
        }
    }

    lines.join("\n")
}

/// 动态情境灵光胶囊生成器（根据用户当前视线焦点，在悬浮舱正上方静默提供 2~3 枚零摩擦下一步短语）
pub fn compute_contextual_chips(
    snap: &WorkbenchSnapshot,
    focused_column: Option<&str>,
) -> Vec<ContextualChip> {
    let mut chips = Vec::new();

    match snap.stage {
        SpatialStage::Folio => {
            if snap.folio_cards.is_empty() {
                chips.push(ContextualChip {
                    label: "载入示例数据".into(),
                    prompt: "载入示例数据".into(),
                    local_fast_path: true,
                });
                chips.push(ContextualChip {
                    label: "导入本地表格".into(),
                    prompt: "/import".into(),
                    local_fast_path: true,
                });
            } else {
                if let Some(first) = snap.folio_cards.first() {
                    chips.push(ContextualChip {
                        label: format!("体检「{}」异常值", first.table_ref.name),
                        prompt: format!("帮我快速体检「{}」各字段的空值、重复与异常极值", first.table_ref.name),
                        local_fast_path: false,
                    });
                }
                if snap.folio_cards.len() >= 2 {
                    chips.push(ContextualChip {
                        label: "跨表核对关联关系".into(),
                        prompt: "分析当前库中这几张表之间可以按哪些字段做关联对账".into(),
                        local_fast_path: false,
                    });
                }
            }
        }
        SpatialStage::Sheet => {
            if let Some(ref page) = snap.sheet_page {
                if let Some(col_name) = focused_column
                    && let Some(col) = page.columns.iter().find(|c| c.name == col_name)
                {
                    if col.is_numeric {
                        chips.push(ContextualChip {
                            label: format!("按「{}」降序", col.name),
                            prompt: format!("按{}降序", col.name),
                            local_fast_path: true,
                        });
                        chips.push(ContextualChip {
                            label: format!("看「{}」分布极值", col.name),
                            prompt: format!("查看{}分布统计", col.name),
                            local_fast_path: true,
                        });
                    } else if col.sensitivity == SensitivityLevel::Secret {
                        chips.push(ContextualChip {
                            label: format!("查「{}」重复记录", col.name),
                            prompt: format!("帮我排查「{}」中存在重复出现的记录并列出频次", col.name),
                            local_fast_path: false,
                        });
                    } else {
                        chips.push(ContextualChip {
                            label: format!("按「{}」分组汇总", col.name),
                            prompt: format!("按「{}」分组统计各组行数与核心金额合计", col.name),
                            local_fast_path: false,
                        });
                        chips.push(ContextualChip {
                            label: format!("「{}」唯一值", col.name),
                            prompt: format!("{}去重", col.name),
                            local_fast_path: true,
                        });
                    }
                } else {
                    chips.push(ContextualChip {
                        label: "全字段统计摘要".into(),
                        prompt: "生成统计摘要".into(),
                        local_fast_path: true,
                    });
                    if let Some(num_col) = page.columns.iter().find(|c| c.is_numeric) {
                        chips.push(ContextualChip {
                            label: format!("按「{}」从高到低", num_col.name),
                            prompt: format!("按{}降序", num_col.name),
                            local_fast_path: true,
                        });
                    }
                    chips.push(ContextualChip {
                        label: "排查异常数据".into(),
                        prompt: "帮我检查当前表中是否存在明显异常值、缺失或重复记录".into(),
                        local_fast_path: false,
                    });
                }
            }
        }
        SpatialStage::ImportStaging => {
            chips.push(ContextualChip {
                label: "用 Python 清洗异形表".into(),
                prompt: "请分析当前待导入的表格结构，用 Python 沙箱清洗杂乱表头和格式不规范的金额/日期并生成干净新表".into(),
                local_fast_path: false,
            });
        }
        SpatialStage::AgentSpace => {
            if !snap.folio_cards.is_empty() {
                chips.push(ContextualChip {
                    label: "全局数据体检".into(),
                    prompt: "请对当前库里的所有表做一次简明数据体检，告诉我最值得关注的 3 个发现".into(),
                    local_fast_path: false,
                });
                chips.push(ContextualChip {
                    label: "诊断最近报错".into(),
                    prompt: "帮我查看内部遥测日志，诊断最近是否有执行报错或导入异常".into(),
                    local_fast_path: false,
                });
            }
        }
        SpatialStage::Control | SpatialStage::ExportStaging => {}
    }

    chips.truncate(3);
    chips
}
