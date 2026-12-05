use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aurry_core::{KernelHandle, WorkbenchSnapshot};
use aurry_proto::{
    AgentChartKind, AgentChartSpec, AgentContextLensSnapshot, AirlockDiffReport, ChartDataPoint,
    ContextualChip, FocusContext, InlineTweakSpan, SecurityPosture, SensitivityLevel,
    SpatialStage, ToolApprovalMode, ToolRiskLevel,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// 原子级双通道 Agent 制止句柄：同时触发 `AtomicBool`（QuickJS 字节码中断 / DuckDB 线程）与 `CancellationToken`（HTTP/SSE/挂起审批 0ms 瞬断）
#[derive(Clone, Default)]
pub struct AgentCancelHandle {
    flag: Arc<AtomicBool>,
    token: CancellationToken,
}

impl AgentCancelHandle {
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            token: CancellationToken::new(),
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
        self.token.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed) || self.token.is_cancelled()
    }

    pub fn atomic_flag(&self) -> Arc<AtomicBool> {
        self.flag.clone()
    }

    pub fn token(&self) -> &CancellationToken {
        &self.token
    }
}

use crate::airlock::AirlockSession;
use crate::llm::{
    ChatMessage, probe_llm_endpoint_and_models, stream_llm_with_airlock, test_llm_connectivity,
};
use crate::tools::{
    AgentArtifactPayload, build_unified_tool_definitions, execute_tool_call_cancellable,
};

/// 交互式意图澄清单个可选项（供 GPUI 决策卡片渲染）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserDecisionOption {
    pub label: String,
    pub description: Option<String>,
    pub recommended: bool,
}

/// 挂起/恢复决策卡片载荷（由 `ask_user` 工具经 `oneshot` 频道驱动）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserDecisionRequest {
    pub question: String,
    pub context_hint: Option<String>,
    pub options: Vec<UserDecisionOption>,
    pub allow_custom: bool,
}

/// 高风险工具或数据写变更的交互式审批请求（挂起等待用户在卡片点击批准/另存新表/拒绝后无缝续跑）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolApprovalRequest {
    pub title: String,
    pub tool_name: String,
    pub risk: ToolRiskLevel,
    pub summary: String,
    pub target_label: Option<String>,
    pub affected_rows: Option<u64>,
    pub preview_code: Option<String>,
    /// 为 true 时表示 DuckDB 已生成 L2 原地修改差异预演，卡片额外展示「另存为新表」与「查看差异表」按钮
    #[serde(default)]
    pub is_l2_mutation_preview: bool,
    #[serde(default)]
    pub suggested_new_table: Option<String>,
}

/// 用户对审批卡片做出的裁决（通过 `oneshot` 频道实时唤醒后台 Agent）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolApprovalDecision {
    Approve,
    SaveAsNewTable(String),
    Reject(Option<String>),
}

impl ToolApprovalDecision {
    pub fn receipt_label(&self) -> String {
        match self {
            Self::Approve => "已批准并生效".to_string(),
            Self::SaveAsNewTable(name) => format!("已另存为新表「{}」", name),
            Self::Reject(Some(r)) if !r.trim().is_empty() => format!("已拒绝（{}）", r.trim()),
            Self::Reject(_) => "已拒绝取消".to_string(),
        }
    }
}

/// 容错解析 `ask_user` 入参：兼容标准对象数组、纯字符串数组 `["方案A", "方案B"]` 与常见别名字段，永不静默丢弃选项
pub fn parse_ask_user_args(raw: &str) -> UserDecisionRequest {
    let val: serde_json::Value = serde_json::from_str(raw).unwrap_or(serde_json::Value::Null);
    let question = val
        .get("question")
        .or_else(|| val.get("prompt"))
        .or_else(|| val.get("message"))
        .or_else(|| val.get("title"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("请确认您的处理偏好：")
        .to_string();
    let context_hint = val
        .get("context_hint")
        .or_else(|| val.get("context"))
        .or_else(|| val.get("hint"))
        .or_else(|| val.get("reason"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let allow_custom = val
        .get("allow_custom")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let mut options: Vec<UserDecisionOption> = Vec::new();
    if let Some(arr) = val
        .get("options")
        .or_else(|| val.get("choices"))
        .or_else(|| val.get("items"))
        .and_then(|v| v.as_array())
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                let lbl = s.trim();
                if !lbl.is_empty() {
                    options.push(UserDecisionOption {
                        label: lbl.to_string(),
                        description: None,
                        recommended: options.is_empty(),
                    });
                }
            } else if let Some(obj) = item.as_object() {
                let lbl = obj
                    .get("label")
                    .or_else(|| obj.get("title"))
                    .or_else(|| obj.get("name"))
                    .or_else(|| obj.get("text"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !lbl.is_empty() {
                    let desc = obj
                        .get("description")
                        .or_else(|| obj.get("desc"))
                        .or_else(|| obj.get("detail"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let rec = obj
                        .get("recommended")
                        .or_else(|| obj.get("default"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    options.push(UserDecisionOption {
                        label: lbl.to_string(),
                        description: desc,
                        recommended: rec,
                    });
                }
            }
        }
    }

    UserDecisionRequest {
        question,
        context_hint,
        options,
        allow_custom,
    }
}

/// Agent Harness 显式状态机阶段（可审计、可回放、驱动 UI 实时状态指示与合法转移校验）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HarnessPhase {
    #[default]
    Idle,
    Observing,
    Thinking,
    ToolExecuting,
    AwaitingUserDecision,
    AwaitingL2Approval,
    StreamingAnswer,
    Completed,
    Failed,
    Cancelled,
}

impl HarnessPhase {
    pub fn label_cn(self) -> &'static str {
        match self {
            Self::Idle => "就绪",
            Self::Observing => "感知上下文",
            Self::Thinking => "推理规划中",
            Self::ToolExecuting => "执行工具中",
            Self::AwaitingUserDecision => "等待方案确认",
            Self::AwaitingL2Approval => "等待写改确认",
            Self::StreamingAnswer => "生成结论中",
            Self::Completed => "已完成",
            Self::Failed => "执行异常",
            Self::Cancelled => "已手动停止",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        if self == next {
            return true;
        }
        if matches!(next, Self::Cancelled | Self::Failed) {
            return !self.is_terminal();
        }
        match self {
            Self::Idle => matches!(next, Self::Observing),
            Self::Observing => matches!(next, Self::Thinking | Self::StreamingAnswer),
            Self::Thinking => matches!(
                next,
                Self::ToolExecuting | Self::StreamingAnswer | Self::Completed
            ),
            Self::ToolExecuting => matches!(
                next,
                Self::AwaitingUserDecision
                    | Self::AwaitingL2Approval
                    | Self::Thinking
                    | Self::StreamingAnswer
                    | Self::Completed
            ),
            Self::AwaitingUserDecision => {
                matches!(next, Self::ToolExecuting | Self::Thinking | Self::StreamingAnswer)
            }
            Self::AwaitingL2Approval => matches!(
                next,
                Self::ToolExecuting | Self::Thinking | Self::StreamingAnswer | Self::Completed
            ),
            Self::StreamingAnswer => matches!(next, Self::Completed | Self::ToolExecuting),
            Self::Completed | Self::Failed | Self::Cancelled => false,
        }
    }
}

/// 单条 Harness 状态机转移留痕（支持单测校验与离线回放排障）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessTransition {
    pub from: HarnessPhase,
    pub to: HarnessPhase,
    pub step: usize,
    pub detail: String,
}

/// 显式 Harness 状态机：严格约束阶段流转并在每次转移时推送 `AgentEvent::PhaseChanged`
#[derive(Debug, Default)]
pub struct HarnessStateMachine {
    phase: HarnessPhase,
    history: Vec<HarnessTransition>,
}

impl HarnessStateMachine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn phase(&self) -> HarnessPhase {
        self.phase
    }

    pub fn history(&self) -> &[HarnessTransition] {
        &self.history
    }

    pub fn transition(&mut self, to: HarnessPhase, step: usize, detail: impl Into<String>) -> bool {
        if !self.phase.can_transition_to(to) {
            return false;
        }
        let from = self.phase;
        let detail = detail.into();
        self.phase = to;
        if from != to || self.history.is_empty() {
            self.history.push(HarnessTransition {
                from,
                to,
                step,
                detail,
            });
            if self.history.len() > 64 {
                let drain = self.history.len() - 64;
                self.history.drain(..drain);
            }
        }
        true
    }

    pub fn transition_and_emit(
        &mut self,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        to: HarnessPhase,
        step: usize,
        detail: impl Into<String>,
    ) {
        let detail_str = detail.into();
        if self.transition(to, step, detail_str.clone()) {
            let _ = tx.send(AgentEvent::PhaseChanged {
                phase: to,
                step,
                detail: detail_str,
            });
        }
    }
}

/// 从后台 Agent Harness 实时推送至 GPUI 120 FPS UI 线程的事件流
#[derive(Debug, Clone)]
pub enum AgentEvent {
    PhaseChanged {
        phase: HarnessPhase,
        step: usize,
        detail: String,
    },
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
    /// v4.5 交互式意图澄清卡片：Agent 挂起等待用户在 UI 点选方案后经 `reply_tx` 原地恢复执行
    NeedUserDecision {
        request: UserDecisionRequest,
        reply_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<String>>>>,
    },
    /// 交互式高危操作/写改审批卡片：Agent 挂起等待用户点击批准/另存新表/拒绝后原地继续
    NeedToolApproval {
        request: ToolApprovalRequest,
        reply_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<ToolApprovalDecision>>>>,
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

/// 多轮历史摘要（保留用于兼容辅助构造）
#[derive(Debug, Clone)]
pub struct HistoryTurnBrief {
    pub user_prompt: String,
    pub assistant_response: String,
}

/// v4.5 跨轮持久化 AI 大脑状态：
/// - 完整保留多轮 `user / assistant / tool_calls / tool_result` 真实轨迹（彻底根治 600 字失忆）
/// - 会话级持久 `AirlockSession`（整场会话共享同一 AES-FF1 密钥与实体代号 ⟨人名_01⟩）
/// - 三层记忆分层：热区（最近 4 轮完整） / 温区（旧工具输出折叠为结构化回执） / 冷区（逼近预算自动压缩摘要）
#[derive(Serialize, Deserialize)]
pub struct AgentSessionState {
    pub messages: Vec<ChatMessage>,
    #[serde(skip)]
    pub airlock: Option<AirlockSession>,
    pub working_set: Vec<String>,
    pub compacted_summary: Option<String>,
    pub turn_count: usize,
    #[serde(default)]
    pub last_phase_trace: Vec<HarnessTransition>,
}

impl Default for AgentSessionState {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentSessionState {
    pub fn new() -> Self {
        Self {
            messages: Vec::new(),
            airlock: None,
            working_set: Vec::new(),
            compacted_summary: None,
            turn_count: 0,
            last_phase_trace: Vec::new(),
        }
    }

    /// 确保并同步会话级空气锁（复用同一 AES-FF1 密钥与既有实体代号，零破坏增量注册新词）
    pub fn ensure_airlock(
        &mut self,
        posture: SecurityPosture,
        secret_entities: &[(String, String)],
        custom_secret_terms: &[String],
    ) -> &mut AirlockSession {
        if let Some(ref mut existing) = self.airlock {
            existing.set_posture(posture);
            existing.register_custom_terms(custom_secret_terms);
            existing.register_entities(secret_entities);
        }
        self.airlock
            .get_or_insert_with(|| AirlockSession::new(posture, secret_entities, custom_secret_terms))
    }

    /// 记录会话期间创建/修改的表或导出文件到工作集（冷区压缩时永不遗忘）
    pub fn record_working_asset(&mut self, item: impl Into<String>) {
        let entry = item.into();
        if !entry.trim().is_empty() && !self.working_set.contains(&entry) {
            if self.working_set.len() >= 24 {
                self.working_set.remove(0);
            }
            self.working_set.push(entry);
        }
    }

    /// 将当前会话消息按热/温/冷三层编译为发送给大模型的完整 `Vec<ChatMessage>`：
    /// - 静态 System Prompt 恒定不变（最大化 KV-Cache 命中率）
    /// - 动态 `<workspace_state>` 仅附着在最新一轮 user 消息头部（避免旧快照污染历史）
    pub fn build_prompt_messages(
        &self,
        static_system_prompt: String,
        dynamic_workspace_state: &str,
        latest_user_prompt: &str,
    ) -> Vec<ChatMessage> {
        let mut out = Vec::with_capacity(self.messages.len() + 4);
        out.push(ChatMessage::system(static_system_prompt));

        if let Some(ref summary) = self.compacted_summary
            && !summary.trim().is_empty()
        {
            out.push(ChatMessage::user(format!(
                "<session_memory_summary>\n{}\n</session_memory_summary>",
                summary.trim()
            )));
            out.push(ChatMessage::assistant(
                "已加载上述较早轮次的工作记忆摘要与资产清单，我将在此基础上继续衔接执行。"
                    .to_string(),
                None,
                Vec::new(),
            ));
        }

        // 将历史消息按轮次切分（每遇到 role == "user" 开启一轮）
        let mut turn_starts: Vec<usize> = Vec::new();
        for (i, msg) in self.messages.iter().enumerate() {
            if msg.role == "user" {
                turn_starts.push(i);
            }
        }
        let hot_turn_cutoff = if turn_starts.len() > 4 {
            turn_starts[turn_starts.len() - 4]
        } else {
            0
        };

        for (i, msg) in self.messages.iter().enumerate() {
            let mut cloned = msg.clone();
            // DeepSeek-R1 等协议规范：已完成历史轮次不回传 reasoning_content
            cloned.reasoning_content = None;
            if i < hot_turn_cutoff && cloned.role == "tool" && cloned.content.chars().count() > 320
            {
                let head: String = cloned.content.chars().take(280).collect();
                let tname = cloned.name.as_deref().unwrap_or("tool");
                cloned.content = format!("[已折叠历史工具回执 · {}] {} …", tname, head);
            }
            out.push(cloned);
        }

        let latest_combined = if dynamic_workspace_state.trim().is_empty() {
            latest_user_prompt.to_string()
        } else {
            format!(
                "<workspace_state>\n{}\n</workspace_state>\n\n{}",
                dynamic_workspace_state.trim(),
                latest_user_prompt
            )
        };
        out.push(ChatMessage::user(latest_combined));
        out
    }

    /// 持久化本轮完整交互（纯净用户输入 + 全部工具调用与回执 + 最终助手回答），并在超出预算时自动冷区压缩
    pub fn commit_turn(
        &mut self,
        clean_user_prompt: String,
        turn_steps: Vec<ChatMessage>,
        final_assistant_text: String,
        token_budget: usize,
    ) {
        self.messages.push(ChatMessage::user(clean_user_prompt));
        for mut m in turn_steps {
            m.reasoning_content = None;
            self.messages.push(m);
        }
        if !final_assistant_text.trim().is_empty() {
            self.messages
                .push(ChatMessage::assistant(final_assistant_text, None, Vec::new()));
        }
        self.turn_count += 1;
        self.compact_if_needed(token_budget);
    }

    /// 冷区自动压缩：估算历史 Token 逼近预算时，将最老轮次整轮折叠进 `compacted_summary`（始终完整保留最近 4 轮）
    pub fn compact_if_needed(&mut self, token_budget: usize) {
        let total_tokens: usize = self
            .messages
            .iter()
            .map(|m| {
                estimate_cjk_tokens(&m.content)
                    + m.tool_calls
                        .iter()
                        .map(|tc| estimate_cjk_tokens(&tc.arguments) + 12)
                        .sum::<usize>()
            })
            .sum();
        if total_tokens <= token_budget {
            return;
        }

        let turn_starts: Vec<usize> = self
            .messages
            .iter()
            .enumerate()
            .filter_map(|(i, m)| (m.role == "user").then_some(i))
            .collect();
        if turn_starts.len() <= 4 {
            return;
        }

        // 保留最近 4 轮完整结构，将更早的轮次按整轮折叠（绝不撕裂 tool_calls 与 tool_result 配对）
        let keep_from = turn_starts[turn_starts.len() - 4];
        let old_msgs: Vec<ChatMessage> = self.messages.drain(0..keep_from).collect();

        let mut summary_lines = Vec::new();
        if let Some(prev) = self.compacted_summary.take()
            && !prev.trim().is_empty()
        {
            summary_lines.push(prev);
        }

        for m in &old_msgs {
            match m.role.as_str() {
                "user" => {
                    let brief: String = m.content.replace('\n', " ").chars().take(120).collect();
                    summary_lines.push(format!("- 用户需求：{}", brief));
                }
                "assistant" => {
                    if !m.tool_calls.is_empty() {
                        let names: Vec<&str> =
                            m.tool_calls.iter().map(|t| t.name.as_str()).collect();
                        summary_lines.push(format!("  · 调用工具：{}", names.join(", ")));
                    }
                    if !m.content.trim().is_empty() {
                        let brief: String =
                            m.content.replace('\n', " ").chars().take(180).collect();
                        summary_lines.push(format!("  · 助手结论：{}", brief));
                    }
                }
                _ => {}
            }
        }
        if !self.working_set.is_empty() {
            summary_lines.push(format!("当前会话工作集资产：{}", self.working_set.join("、")));
        }

        let mut merged = summary_lines.join("\n");
        // 防止摘要本身无限膨胀，仅保留最新 3600 字符
        if merged.chars().count() > 3_600 {
            let total_c = merged.chars().count();
            merged = merged.chars().skip(total_c - 3_600).collect();
        }
        self.compacted_summary = Some(merged);
    }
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

    /// 异步执行偏好设置页「一键探测模型与能力」（真实拉取模型清单 + 窗口元数据 + 连通延迟，全无锁零阻塞）
    pub fn spawn_llm_probe(
        &self,
        kernel: KernelHandle,
    ) -> oneshot::Receiver<Result<aurry_proto::LlmProbeReport, String>> {
        let (tx, rx) = oneshot::channel();
        self.rt.spawn(async move {
            let snap = kernel.latest_snapshot();
            let cfg = snap.settings.llm_config.clone();
            let posture = snap.settings.security_posture;
            let api_key = kernel.active_llm_api_key_secret();
            let res = probe_llm_endpoint_and_models(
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

    /// 异步执行偏好设置页「一键连通测试」（全链路无锁读取最新配置与密钥，绝不排队等写队列）
    pub fn spawn_connectivity_test(
        &self,
        kernel: KernelHandle,
    ) -> oneshot::Receiver<Result<(String, u64), String>> {
        let (tx, rx) = oneshot::channel();
        self.rt.spawn(async move {
            let snap = kernel.latest_snapshot();
            let cfg = snap.settings.llm_config.clone();
            let posture = snap.settings.security_posture;
            let api_key = kernel.active_llm_api_key_secret();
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

    /// 启动一轮完整 Observe → Plan → Act → Verify 自纠错 Agent 闭环（返回 `tokio::sync::mpsc::UnboundedReceiver` 与双通道 `AgentCancelHandle`）
    pub fn spawn_agent_turn(
        &self,
        user_prompt: String,
        focus: FocusContext,
        session: Arc<Mutex<AgentSessionState>>,
        kernel: KernelHandle,
    ) -> (mpsc::UnboundedReceiver<AgentEvent>, AgentCancelHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = AgentCancelHandle::new();
        let cancel_worker = cancel.clone();

        self.rt.spawn(async move {
            run_agent_loop(user_prompt, focus, session, kernel, tx, cancel_worker).await;
        });

        (rx, cancel)
    }

    /// 异步请求配置的大模型接口生成悬浮指令舱上方的 3 枚动态情境建议（返回 `oneshot::Receiver`，零定时器轮询）
    pub fn spawn_ai_suggestions(
        &self,
        focus: FocusContext,
        kernel: KernelHandle,
    ) -> oneshot::Receiver<Result<Vec<ContextualChip>, String>> {
        let (tx, rx) = oneshot::channel();
        self.rt.spawn(async move {
            let res = fetch_ai_suggestions(focus, kernel).await;
            let _ = tx.send(res);
        });
        rx
    }
}

async fn fetch_ai_suggestions(
    focus: FocusContext,
    kernel: KernelHandle,
) -> Result<Vec<ContextualChip>, String> {
    // 统一并发宪章：只读态势与活跃密钥全走无锁 O(1) 镜像，永不阻塞于 KernelActor 写队列
    let snap = kernel.latest_snapshot();
    let api_key = kernel.active_llm_api_key_secret();

    let cfg = snap.settings.llm_config.clone();
    let posture = snap.settings.security_posture;
    if posture == SecurityPosture::OfflineAirgap {
        return Err("单机零出网模式不调用大模型建议".into());
    }
    if !cfg.is_active_local_or_intranet() && api_key.is_none() {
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

    let cached_entities = if posture == SecurityPosture::PublicAirlock {
        kernel.cached_secret_entities(240)
    } else {
        Vec::new()
    };
    let mut airlock = AirlockSession::new(posture, &cached_entities, &snap.settings.custom_secret_terms);
    let cancel = AtomicBool::new(false);
    let cancel_token = CancellationToken::new();
    let out = stream_llm_with_airlock(
        &cfg,
        api_key.as_ref().map(|s| s.expose()),
        posture,
        &messages,
        &[],
        &mut airlock,
        &kernel,
        &cancel,
        &cancel_token,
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

/// RAII 归还守卫：确保无论本轮正常收官、触发 L2 停驻、取消还是报错，会话级空气锁（密钥与动态词表）始终完整归还给 `AgentSessionState`
struct AirlockSessionGuard {
    session: Arc<Mutex<AgentSessionState>>,
    airlock: Option<AirlockSession>,
    fallback_posture: SecurityPosture,
    fallback_terms: Vec<String>,
}

impl AirlockSessionGuard {
    fn as_mut(&mut self) -> &mut AirlockSession {
        let posture = self.fallback_posture;
        let terms = &self.fallback_terms;
        self.airlock
            .get_or_insert_with(|| AirlockSession::new(posture, &[], terms))
    }

    fn take_or_fresh(&mut self) -> AirlockSession {
        self.airlock
            .take()
            .unwrap_or_else(|| AirlockSession::new(self.fallback_posture, &[], &self.fallback_terms))
    }

    fn restore_fallback(&mut self) {
        if self.airlock.is_none() {
            self.airlock = Some(AirlockSession::new(
                self.fallback_posture,
                &[],
                &self.fallback_terms,
            ));
        }
    }
}

impl Drop for AirlockSessionGuard {
    fn drop(&mut self) {
        if let Some(a) = self.airlock.take() {
            self.session.lock().airlock = Some(a);
        }
    }
}

/// RAII 守卫：精准标记 Agent 当前正在执行可能占用 `KernelActor` 写通道的工具，供一键「停止」精确联动打断写连接
struct AgentWriteScope {
    kernel: KernelHandle,
}

impl AgentWriteScope {
    fn enter(kernel: KernelHandle) -> Self {
        kernel.set_agent_write_active(true);
        Self { kernel }
    }
}

impl Drop for AgentWriteScope {
    fn drop(&mut self) {
        self.kernel.set_agent_write_active(false);
    }
}

async fn run_agent_loop(
    user_prompt: String,
    focus: FocusContext,
    session: Arc<Mutex<AgentSessionState>>,
    kernel: KernelHandle,
    tx: mpsc::UnboundedSender<AgentEvent>,
    cancel: AgentCancelHandle,
) {
    let mut fsm = HarnessStateMachine::new();
    fsm.transition_and_emit(&tx, HarnessPhase::Observing, 0, "读取无锁工作区快照与涉密字典");
    // 1. 观测阶段（Observe）：严格遵守统一并发宪章——全部走无锁 O(1) 镜像 + 独立只读 `agent_conn`，
    //    绝不进入单写者 `KernelActor` 写队列！即使后台正在建千万行物理表，本轮对话也能 0ms 秒发请求并流式吐字！
    let snap = kernel.latest_snapshot();
    let api_key_secret = kernel.active_llm_api_key_secret();
    let recent_human_actions = kernel.recent_human_actions();

    let focus_active = focus.active_table.clone();
    let need_entities = snap.settings.security_posture == SecurityPosture::PublicAirlock;
    let cached_entities = if need_entities {
        kernel.cached_secret_entities(480)
    } else {
        Vec::new()
    };
    let secret_cards: Vec<aurry_proto::FolioTableCard> = if need_entities && cached_entities.is_empty()
    {
        snap.folio_cards
            .iter()
            .filter(|c| c.has_secret_columns)
            .take(24)
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    let (focused_full_cols, secret_entities) = if focus_active.is_some() || !secret_cards.is_empty()
    {
        let k_bg = kernel.clone();
        let cached_bg = cached_entities;
        tokio::task::spawn_blocking(move || {
            let pool = k_bg.read_pool();
            let col_highest_sens = k_bg.column_highest_sensitivities();

            let full_cols = focus_active.as_ref().and_then(|t| {
                let sql = format!("SELECT * FROM {}", t.qualified_sql());
                pool.query_readonly_on_agent(&sql, 1, &col_highest_sens)
                    .ok()
                    .map(|p| p.columns)
            });

            let entities = if !cached_bg.is_empty() || secret_cards.is_empty() {
                cached_bg
            } else {
                let mut out: Vec<(String, String)> = Vec::new();
                for card in &secret_cards {
                    if out.len() >= 240 {
                        break;
                    }
                    let sql = format!("SELECT * FROM {}", card.table_ref.qualified_sql());
                    let Ok(page) = pool.query_readonly_on_agent(&sql, 80, &col_highest_sens)
                    else {
                        continue;
                    };
                    for (ci, col) in page.columns.iter().enumerate() {
                        if col.sensitivity != SensitivityLevel::Secret {
                            continue;
                        }
                        let category = if col.name.contains("姓名")
                            || col.name.contains("名字")
                            || col.name.contains("联系人")
                            || col.name.contains("法人")
                            || col.name.contains("收款人")
                            || col.name.contains("户名")
                        {
                            "人名"
                        } else if col.name.contains("单位")
                            || col.name.contains("公司")
                            || col.name.contains("机构")
                            || col.name.contains("部门")
                        {
                            "单位"
                        } else if col.name.contains("地址") || col.name.contains("住址") {
                            "住址"
                        } else {
                            "密值"
                        };
                        for row in &page.rows {
                            if out.len() >= 240 {
                                break;
                            }
                            if let Some(Some(val)) = row.get(ci) {
                                let trimmed = val.trim();
                                if trimmed.chars().count() >= 2
                                    && !trimmed
                                        .bytes()
                                        .all(|b| b.is_ascii_digit() || b == b'X' || b == b'x')
                                {
                                    let pair = (category.to_string(), trimmed.to_string());
                                    if !out.contains(&pair) {
                                        out.push(pair);
                                    }
                                }
                            }
                        }
                    }
                }
                if !out.is_empty() {
                    k_bg.store_secret_entities(out.clone());
                }
                out
            };

            (full_cols, entities)
        })
        .await
        .unwrap_or((None, Vec::new()))
    } else {
        (None, cached_entities)
    };

    let cfg = snap.settings.llm_config.clone();
    let posture = snap.settings.security_posture;
    // 铁律：仅在用户显式启用「内网直连 (TrustedIntranet)」时放开直传；
    // 处于「公网空气锁 (PublicAirlock)」时一律严格零真值隔离，绝不因自定义端点形态削弱护栏。
    let local_trusted_context = posture == SecurityPosture::TrustedIntranet;
    // 按模型真实上下文窗口（实测/档案/手动）动态计算 70% 历史压缩阈值，彻底告别硬编码 22K/48K！
    let token_budget = cfg.effective_history_token_budget();

    // 2. 取出并同步会话级持久空气锁（跨轮复用同一 AES-FF1 密钥与实体代号 ⟨人名_01⟩）
    let (mut airlock_guard, mut messages) = {
        let mut sess = session.lock();
        sess.ensure_airlock(posture, &secret_entities, &snap.settings.custom_secret_terms);
        let airlock = sess.airlock.take().unwrap_or_else(|| {
            AirlockSession::new(posture, &secret_entities, &snap.settings.custom_secret_terms)
        });
        let static_system = build_static_system_prompt(&snap);
        let dynamic_state = build_dynamic_workspace_state(
            &snap,
            &focus,
            focused_full_cols.as_deref(),
            &recent_human_actions,
            &sess.working_set,
        );
        let msgs = sess.build_prompt_messages(static_system, &dynamic_state, &user_prompt);
        (
            AirlockSessionGuard {
                session: session.clone(),
                airlock: Some(airlock),
                fallback_posture: posture,
                fallback_terms: snap.settings.custom_secret_terms.clone(),
            },
            msgs,
        )
    };

    // 3. 广播实时「AI 视界」透明快照
    let lens_snap = build_context_lens_snapshot(&snap, &focus);
    let _ = tx.send(AgentEvent::ContextLensReady(lens_snap));

    let tools = build_unified_tool_definitions();
    // max_steps == 0 表示不设人为步数上限，一直推进到完成或用户手动点击「停止」
    let max_steps = if cfg.max_steps == 0 {
        usize::MAX
    } else {
        cfg.max_steps.max(2)
    };
    let mut total_fpe = 0usize;
    let mut total_entities = 0usize;
    let mut best_diff_hits = 0usize;
    let mut has_sent_diff = false;
    let mut final_text = String::new();
    let mut turn_steps: Vec<ChatMessage> = Vec::new();
    let mut newly_created_assets: Vec<String> = Vec::new();

    // 4. Observe → Plan → Act → Verify 多步自纠错显式状态机
    for step in 0..max_steps {
        if cancel.is_cancelled() {
            fsm.transition_and_emit(&tx, HarnessPhase::Cancelled, step + 1, "用户手动制止推理");
            session.lock().last_phase_trace = fsm.history().to_vec();
            let _ = tx.send(AgentEvent::Error("已制止当前推理".into()));
            return;
        }
        fsm.transition_and_emit(
            &tx,
            HarnessPhase::Thinking,
            step + 1,
            format!("第 {} 步推理规划", step + 1),
        );

        let tx_delta = tx.clone();
        let cancel_flag_ref = cancel.atomic_flag();
        let stream_res = stream_llm_with_airlock(
            &cfg,
            api_key_secret.as_ref().map(|s| s.expose()),
            posture,
            &messages,
            &tools,
            airlock_guard.as_mut(),
            &kernel,
            &cancel_flag_ref,
            cancel.token(),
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
                let err_phase = if cancel.is_cancelled() {
                    HarnessPhase::Cancelled
                } else {
                    HarnessPhase::Failed
                };
                fsm.transition_and_emit(&tx, err_phase, step + 1, format!("{}", e));
                session.lock().last_phase_trace = fsm.history().to_vec();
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

        // 无工具调用 => 本轮推理圆满收官，将完整对话与工具轨迹持久化回 AgentSessionState
        if out.tool_calls.is_empty() {
            fsm.transition_and_emit(&tx, HarnessPhase::Completed, step + 1, "回答生成完成");
            {
                let mut sess = session.lock();
                for a in newly_created_assets {
                    sess.record_working_asset(a);
                }
                sess.last_phase_trace = fsm.history().to_vec();
                sess.commit_turn(user_prompt, turn_steps, final_text.clone(), token_budget);
            }
            let _ = tx.send(AgentEvent::Finished {
                final_response: final_text,
            });
            return;
        }

        // 记录助手思考链（DeepSeek-R1 关键）与工具调用请求
        let assistant_tc_msg = ChatMessage::assistant(
            out.content.clone(),
            if out.reasoning.is_empty() {
                None
            } else {
                Some(out.reasoning.clone())
            },
            out.tool_calls.clone(),
        );
        messages.push(assistant_tc_msg.clone());
        turn_steps.push(assistant_tc_msg);

        for tc in &out.tool_calls {
            if cancel.is_cancelled() {
                fsm.transition_and_emit(&tx, HarnessPhase::Cancelled, step + 1, "工具执行前已制止");
                session.lock().last_phase_trace = fsm.history().to_vec();
                let _ = tx.send(AgentEvent::Error("已制止当前推理".into()));
                return;
            }
            fsm.transition_and_emit(
                &tx,
                HarnessPhase::ToolExecuting,
                step + 1,
                friendly_tool_label(&tc.name),
            );
            let input_code = extract_reproducible_tool_input(&tc.name, &tc.arguments);
            let _ = tx.send(AgentEvent::ToolStarted {
                name: tc.name.clone(),
                risk: ToolRiskLevel::L0ReadOnly,
                label: friendly_tool_label(&tc.name).into(),
                input_code: input_code.clone(),
            });

            // 1. 交互式意图澄清挂起/恢复协议（容错解析 + tokio::sync::oneshot）
            if tc.name == "ask_user" {
                fsm.transition_and_emit(
                    &tx,
                    HarnessPhase::AwaitingUserDecision,
                    step + 1,
                    "挂起等待用户选择处理方案",
                );
                let request = parse_ask_user_args(&tc.arguments);
                let (reply_tx, mut reply_rx) = tokio::sync::oneshot::channel::<String>();
                let reply_slot = Arc::new(Mutex::new(Some(reply_tx)));
                let _ = tx.send(AgentEvent::NeedUserDecision {
                    request,
                    reply_tx: reply_slot,
                });

                let decision_started = std::time::Instant::now();
                let chosen: Option<String> = tokio::select! {
                    biased;
                    _ = cancel.token().cancelled() => None,
                    res = &mut reply_rx => res.ok(),
                };
                let Some(user_choice) = chosen else {
                    fsm.transition_and_emit(&tx, HarnessPhase::Cancelled, step + 1, "决策挂起期间已制止");
                    session.lock().last_phase_trace = fsm.history().to_vec();
                    let _ = tx.send(AgentEvent::Error("已制止当前推理".into()));
                    return;
                };
                let elapsed_ms = decision_started.elapsed().as_millis() as u64;
                let cancelled_choice = user_choice == "__CANCEL_DECISION__";
                let (detail_lbl, llm_feedback) = if cancelled_choice {
                    (
                        "用户跳过/取消问询".to_string(),
                        "用户取消了本次方案问询。请不要重复追问，直接用安全只读方式给出建议或说明即可。".to_string(),
                    )
                } else {
                    (
                        format!("已选择：{}", user_choice),
                        format!("用户已确认选择方案：「{}」。请直接据此继续执行。", user_choice),
                    )
                };
                let _ = tx.send(AgentEvent::ToolFinished {
                    name: tc.name.clone(),
                    risk: ToolRiskLevel::L0ReadOnly,
                    ok: !cancelled_choice,
                    label: "用户方案确认".into(),
                    detail: detail_lbl,
                    elapsed_ms,
                    snapshot_mutated: false,
                    input_code,
                });
                let tool_msg = ChatMessage::tool_result(tc.id.clone(), tc.name.clone(), llm_feedback);
                messages.push(tool_msg.clone());
                turn_steps.push(tool_msg);
                continue;
            }

            // 2. 纯只读策略直接拦截写入/导出工具
            let blocked_by_readonly: Option<String> = match cfg.tool_approval_mode {
                ToolApprovalMode::ReadOnly
                    if matches!(
                        tc.name.as_str(),
                        "run_js_cleaning"
                            | "run_python_cleaning"
                            | "manage_assets"
                            | "export_data"
                            | "export_workbook"
                    ) =>
                {
                    Some("当前处于「纯只读」工具策略，已拦截写入/导出操作；如需只读多表分析与画图请使用 run_js_workbench。".into())
                }
                _ => None,
            };

            // 3. 执行前交互式审批（L2 DROP/TRUNCATE/ALTER 或 严格审阅模式下的写改/导出工具）
            let pre_approval_req = if blocked_by_readonly.is_none() {
                build_pre_exec_approval_request(
                    &tc.name,
                    &tc.arguments,
                    cfg.tool_approval_mode,
                    input_code.as_deref(),
                )
            } else {
                None
            };
            let mut effective_approval_mode = cfg.tool_approval_mode;
            let mut approved_l2_ddl_sql: Option<String> = None;
            let mut rejected_pre_exec: Option<String> = None;

            if let Some(req) = pre_approval_req {
                let is_l2_ddl = tc.name == "execute_sql" && req.risk == ToolRiskLevel::L2Destructive;
                let preview_sql = req.preview_code.clone();
                let Some(decision) =
                    await_tool_approval(&tx, &mut fsm, step + 1, req, &cancel).await
                else {
                    fsm.transition_and_emit(&tx, HarnessPhase::Cancelled, step + 1, "审批挂起期间取消");
                    session.lock().last_phase_trace = fsm.history().to_vec();
                    let _ = tx.send(AgentEvent::Error("已停止当前推理".into()));
                    return;
                };
                match decision {
                    ToolApprovalDecision::Approve => {
                        fsm.transition_and_emit(
                            &tx,
                            HarnessPhase::ToolExecuting,
                            step + 1,
                            format!("已获批执行：{}", friendly_tool_label(&tc.name)),
                        );
                        if is_l2_ddl {
                            approved_l2_ddl_sql = preview_sql;
                        } else {
                            effective_approval_mode = ToolApprovalMode::Standard;
                        }
                    }
                    ToolApprovalDecision::SaveAsNewTable(_) => {
                        rejected_pre_exec = Some("当前语句不支持另存新表，操作已取消。".into());
                    }
                    ToolApprovalDecision::Reject(reason) => {
                        let suffix = reason
                            .filter(|s| !s.trim().is_empty())
                            .map(|r| format!("（原因：{}）", r.trim()))
                            .unwrap_or_default();
                        rejected_pre_exec = Some(format!(
                            "用户已拒绝批准该操作{}。请尊重用户决定，不要重复发起同一高危操作。",
                            suffix
                        ));
                    }
                }
            }

            let mut outcome = if let Some(msg) = blocked_by_readonly.or(rejected_pre_exec) {
                crate::tools::ToolExecutionOutcome {
                    risk: ToolRiskLevel::L2Destructive,
                    ok: false,
                    label_cn: friendly_tool_label(&tc.name).into(),
                    detail_cn: msg.clone(),
                    llm_result_text: msg,
                    elapsed_ms: 0,
                    snapshot_mutated: false,
                    artifact: None,
                    charts: Vec::new(),
                    tweaks: Vec::new(),
                    pending_l2_approval: None,
                }
            } else if let Some(ddl_sql) = approved_l2_ddl_sql {
                let k_ddl = kernel.clone();
                let sql_exec = ddl_sql.clone();
                let t0 = std::time::Instant::now();
                let res = tokio::task::spawn_blocking(move || {
                    let _write_scope = AgentWriteScope::enter(k_ddl.clone());
                    k_ddl.call_blocking(move |guard| guard.execute_agent_ddl_sql(&sql_exec, "用户已批准·智能助手"))
                })
                .await;
                let ms = t0.elapsed().as_millis() as u64;
                match res {
                    Ok(Ok(Ok(()))) => crate::tools::ToolExecutionOutcome {
                        risk: ToolRiskLevel::L2Destructive,
                        ok: true,
                        label_cn: "L2 已批执行".into(),
                        detail_cn: format!("已按用户批准完成执行 · {} 毫秒", ms),
                        llm_result_text: "用户已批准该高危 SQL 并成功执行，目录已同步更新。".into(),
                        elapsed_ms: ms,
                        snapshot_mutated: true,
                        artifact: None,
                        charts: Vec::new(),
                        tweaks: Vec::new(),
                        pending_l2_approval: None,
                    },
                    Ok(Ok(Err(e))) | Ok(Err(e)) => crate::tools::ToolExecutionOutcome {
                        risk: ToolRiskLevel::L2Destructive,
                        ok: false,
                        label_cn: "L2 执行失败".into(),
                        detail_cn: format!("执行失败：{}", e),
                        llm_result_text: format!("用户已批准但执行报错：{}", e),
                        elapsed_ms: ms,
                        snapshot_mutated: false,
                        artifact: None,
                        charts: Vec::new(),
                        tweaks: Vec::new(),
                        pending_l2_approval: None,
                    },
                    Err(e) => crate::tools::ToolExecutionOutcome {
                        risk: ToolRiskLevel::L2Destructive,
                        ok: false,
                        label_cn: "L2 执行异常".into(),
                        detail_cn: format!("线程异常：{}", e),
                        llm_result_text: format!("线程异常：{}", e),
                        elapsed_ms: ms,
                        snapshot_mutated: false,
                        artifact: None,
                        charts: Vec::new(),
                        tweaks: Vec::new(),
                        pending_l2_approval: None,
                    },
                }
            } else {
                // 铁律：所有阻塞式 DuckDB / QuickJS 工具调用统一卸载到 Tokio `spawn_blocking` 池，绝不阻塞异步网络调度线程！
                let tc_name = tc.name.clone();
                let tc_args = tc.arguments.clone();
                let focus_owned = focus.clone();
                let kernel_owned = kernel.clone();
                let approval_mode = effective_approval_mode;
                let cancel_for_tool = cancel.atomic_flag();
                let mut moved_airlock = airlock_guard.take_or_fresh();
                let join_res = tokio::task::spawn_blocking(move || {
                    let _write_scope = AgentWriteScope::enter(kernel_owned.clone());
                    let out = execute_tool_call_cancellable(
                        &tc_name,
                        &tc_args,
                        posture,
                        approval_mode,
                        local_trusted_context,
                        &focus_owned,
                        &kernel_owned,
                        &mut moved_airlock,
                        Some(cancel_for_tool),
                    );
                    (out, moved_airlock)
                })
                .await;
                match join_res {
                    Ok((out, restored_airlock)) => {
                        airlock_guard.airlock = Some(restored_airlock);
                        out
                    }
                    Err(e) => {
                        airlock_guard.restore_fallback();
                        crate::tools::ToolExecutionOutcome {
                            risk: ToolRiskLevel::L0ReadOnly,
                            ok: false,
                            label_cn: friendly_tool_label(&tc.name).into(),
                            detail_cn: format!("工具执行线程异常：{}", e),
                            llm_result_text: format!("工具执行线程异常：{}", e),
                            elapsed_ms: 0,
                            snapshot_mutated: false,
                            artifact: None,
                            charts: Vec::new(),
                            tweaks: Vec::new(),
                            pending_l2_approval: None,
                        }
                    }
                }
            };
            let _ = tx.send(AgentEvent::ToolFinished {
                name: tc.name.clone(),
                risk: outcome.risk,
                ok: outcome.ok,
                label: outcome.label_cn.clone(),
                detail: outcome.detail_cn.clone(),
                elapsed_ms: outcome.elapsed_ms,
                snapshot_mutated: outcome.snapshot_mutated,
                input_code: input_code.clone(),
            });

            let has_explicit_charts = !outcome.charts.is_empty();
            for chart in outcome.charts {
                let _ = tx.send(AgentEvent::ChartReady(chart));
            }

            if let Some(art) = outcome.artifact {
                match &art {
                    AgentArtifactPayload::JsCleanResult { table_name, .. } => {
                        newly_created_assets.push(format!("清洗表「{}」", table_name));
                    }
                    AgentArtifactPayload::JsWorkbenchResult {
                        created_tables,
                        exported_files,
                        ..
                    } => {
                        for (t_name, rows) in created_tables {
                            newly_created_assets
                                .push(format!("派生表「{}」({}行)", t_name, rows));
                        }
                        for f in exported_files {
                            newly_created_assets.push(format!("导出文件「{}」", f));
                        }
                    }
                    _ => {}
                }
                // 仅当本步未显式产出定制图表时，才自动从结果表推断兜底图表
                if !has_explicit_charts {
                    let chart_opt = match &art {
                        AgentArtifactPayload::SqlResult {
                            headers,
                            sample_rows,
                            ..
                        } => infer_chart_spec_from_table("查询维度分布", headers, sample_rows),
                        AgentArtifactPayload::JsCleanResult {
                            table_name,
                            headers,
                            sample_rows,
                            ..
                        } => infer_chart_spec_from_table(table_name, headers, sample_rows),
                        AgentArtifactPayload::JsWorkbenchResult {
                            title,
                            headers,
                            sample_rows,
                            ..
                        } => infer_chart_spec_from_table(title, headers, sample_rows),
                    };
                    if let Some(chart) = chart_opt {
                        let _ = tx.send(AgentEvent::ChartReady(chart));
                    }
                }
                let _ = tx.send(AgentEvent::ArtifactReady(art));
            }
            if !outcome.tweaks.is_empty() {
                let _ = tx.send(AgentEvent::InlineTweaks(outcome.tweaks));
            }

            // 4. L2 原地修改预演（UPDATE / DELETE）：真实挂起等待用户裁决，自动执行「确认生效 / 另存新表 / 拒绝放弃」后再无缝恢复对话！
            if let Some((table_name, summary, affected_rows)) = outcome.pending_l2_approval {
                let _ = tx.send(AgentEvent::PendingL2Approval {
                    table_name: table_name.clone(),
                    summary: summary.clone(),
                    affected_rows,
                });
                let l2_req = ToolApprovalRequest {
                    title: format!("L2 原地变更审阅 · {}", table_name),
                    tool_name: tc.name.clone(),
                    risk: ToolRiskLevel::L2Destructive,
                    summary: summary.clone(),
                    target_label: Some(table_name.clone()),
                    affected_rows: Some(affected_rows),
                    preview_code: input_code.clone(),
                    is_l2_mutation_preview: true,
                    suggested_new_table: Some(format!("{}_修改版", table_name)),
                };
                let Some(decision) =
                    await_tool_approval(&tx, &mut fsm, step + 1, l2_req, &cancel).await
                else {
                    let k_abort = kernel.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = k_abort.call_blocking(|g| {
                            g.dispatch(aurry_proto::WorkbenchAction::CancelPendingMutation, "用户")
                        });
                    })
                    .await;
                    fsm.transition_and_emit(&tx, HarnessPhase::Cancelled, step + 1, "L2 审批期间停止");
                    session.lock().last_phase_trace = fsm.history().to_vec();
                    let _ = tx.send(AgentEvent::Error("已停止当前推理并取消未生效预演".into()));
                    return;
                };
                let k_apply = kernel.clone();
                let (action, success_detail, llm_after) = match decision {
                    ToolApprovalDecision::Approve => (
                        aurry_proto::WorkbenchAction::CommitPendingMutation,
                        format!("已批准生效（{} · {} 行）", table_name, affected_rows),
                        format!(
                            "用户已批准并确认 L2 原地修改生效：目标表「{}」，影响 {} 行（系统已留存撤回快照）。请简明向用户汇报结果或继续下一步。",
                            table_name, affected_rows
                        ),
                    ),
                    ToolApprovalDecision::SaveAsNewTable(new_name) => {
                        newly_created_assets.push(format!("新表「{}」", new_name));
                        (
                            aurry_proto::WorkbenchAction::MaterializePendingMutationAsTable {
                                new_name: new_name.clone(),
                            },
                            format!("已另存为新表「{}」", new_name),
                            format!(
                                "用户选择将修改结果另存为新表「{}」，原表「{}」保持未改动。请简明确认并继续。",
                                new_name, table_name
                            ),
                        )
                    }
                    ToolApprovalDecision::Reject(reason) => {
                        let r = reason
                            .filter(|s| !s.trim().is_empty())
                            .map(|x| format!("（原因：{}）", x.trim()))
                            .unwrap_or_default();
                        (
                            aurry_proto::WorkbenchAction::CancelPendingMutation,
                            format!("已拒绝并取消预演{}", r),
                            format!(
                                "用户已拒绝本次对「{}」的原地修改并取消了预演{}。请尊重用户决定，不要重复发起同一修改。",
                                table_name, r
                            ),
                        )
                    }
                };
                let apply_res = tokio::task::spawn_blocking(move || {
                    k_apply.call_blocking(move |g| g.dispatch(action, "用户"))
                })
                .await;
                let (apply_ok, final_detail, final_llm_msg) = match apply_res {
                    Ok(Ok(Ok(()))) => (true, success_detail, llm_after),
                    Ok(Ok(Err(e))) | Ok(Err(e)) => (
                        false,
                        format!("应用审批裁决失败：{}", e),
                        format!("用户已做裁决，但内核执行时出错：{}", e),
                    ),
                    Err(e) => (
                        false,
                        format!("审批线程异常：{}", e),
                        format!("审批线程异常：{}", e),
                    ),
                };
                let _ = tx.send(AgentEvent::ToolFinished {
                    name: "l2_approval".into(),
                    risk: ToolRiskLevel::L2Destructive,
                    ok: apply_ok,
                    label: "L2 人工审批裁决".into(),
                    detail: final_detail,
                    elapsed_ms: 0,
                    snapshot_mutated: true,
                    input_code: None,
                });
                outcome.llm_result_text = final_llm_msg;
            }

            let tool_msg = ChatMessage::tool_result(
                tc.id.clone(),
                tc.name.clone(),
                outcome.llm_result_text,
            );
            messages.push(tool_msg.clone());
            turn_steps.push(tool_msg);
        }
    }

    // 若走满步数上限仍因最后一轮调用工具而未输出最终总结，则追加一次无工具收官流，确保用户永远拿到完整结论
    if !cancel.is_cancelled() {
        fsm.transition_and_emit(&tx, HarnessPhase::StreamingAnswer, max_steps, "生成最终总结");
        messages.push(ChatMessage::user(
            "请基于以上所有已执行的工具结果，直接给出清晰、完整、结构化的最终中文分析结论与建议（不再调用新工具）。",
        ));
        let tx_delta = tx.clone();
        if let Ok(wrap) = stream_llm_with_airlock(
            &cfg,
            api_key_secret.as_ref().map(|s| s.expose()),
            posture,
            &messages,
            &[],
            airlock_guard.as_mut(),
            &kernel,
            &cancel.flag,
            &cancel.token,
            |is_thinking, delta| {
                if is_thinking {
                    let _ = tx_delta.send(AgentEvent::ThinkingDelta(delta));
                } else {
                    let _ = tx_delta.send(AgentEvent::ContentDelta(delta));
                }
            },
        )
        .await
            && !wrap.content.trim().is_empty()
        {
            final_text = wrap.content;
        }
    }

    let reply = if final_text.is_empty() {
        "已完成多步分析与工具执行。".into()
    } else {
        final_text
    };
    fsm.transition_and_emit(&tx, HarnessPhase::Completed, max_steps, "多步执行完成");
    {
        let mut sess = session.lock();
        for a in newly_created_assets {
            sess.record_working_asset(a);
        }
        sess.last_phase_trace = fsm.history().to_vec();
        sess.commit_turn(user_prompt, turn_steps, reply.clone(), token_budget);
    }
    let _ = tx.send(AgentEvent::Finished {
        final_response: reply,
    });
}

/// 判断工具调用在执行前是否需要弹出交互式审批卡片（L2 删改表结构 或 严格审阅模式下的写改/导出工具）
pub fn build_pre_exec_approval_request(
    tool_name: &str,
    raw_args: &str,
    approval_mode: ToolApprovalMode,
    input_code: Option<&str>,
) -> Option<ToolApprovalRequest> {
    let args: serde_json::Value = serde_json::from_str(raw_args).unwrap_or(serde_json::Value::Null);
    if tool_name == "execute_on_real_data" {
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("本机真表交付任务");
        let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("sql");
        let code = args
            .get("code")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        return Some(ToolApprovalRequest {
            title: format!("绝密零知识 · 在真实数据上本机执行（{}）", title),
            tool_name: tool_name.to_string(),
            risk: ToolRiskLevel::L1Reversible,
            summary: format!(
                "该 {} 逻辑已在合成影子表验证通过。点击「批准生效」将在本机真实表上全速执行，真实结果仅展示在本地工作台与桌面，不向云端回传任何数据值。",
                mode.to_uppercase()
            ),
            target_label: Some(title.to_string()),
            affected_rows: None,
            preview_code: code.or_else(|| input_code.map(str::to_string)),
            is_l2_mutation_preview: false,
            suggested_new_table: None,
        });
    }
    if tool_name == "execute_sql" {
        let sql = args
            .get("sql")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let verdict = crate::sql_guard::classify_sql_ast(sql);
        let head = sql
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        if verdict.risk == ToolRiskLevel::L2Destructive
            && !matches!(head.as_str(), "UPDATE" | "DELETE")
        {
            return Some(ToolApprovalRequest {
                title: format!("请求批准高危 SQL（{}）", head),
                tool_name: tool_name.to_string(),
                risk: ToolRiskLevel::L2Destructive,
                summary: verdict.summary_cn,
                target_label: None,
                affected_rows: None,
                preview_code: Some(sql.to_string()),
                is_l2_mutation_preview: false,
                suggested_new_table: None,
            });
        }
    }

    if approval_mode == ToolApprovalMode::Strict {
        match tool_name {
            "run_js_cleaning" | "run_python_cleaning" => {
                let target = args
                    .get("new_table_name")
                    .or_else(|| args.get("table_name"))
                    .or_else(|| args.get("output_table"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                return Some(ToolApprovalRequest {
                    title: "严格审阅 · 请求批准 JS 清洗写表".into(),
                    tool_name: tool_name.to_string(),
                    risk: ToolRiskLevel::L1Reversible,
                    summary: "将在工作区写入清洗结果表，请核对脚本后批准。".into(),
                    target_label: target,
                    affected_rows: None,
                    preview_code: input_code.map(str::to_string),
                    is_l2_mutation_preview: false,
                    suggested_new_table: None,
                });
            }
            "manage_assets" => {
                let op = args.get("op").and_then(|v| v.as_str()).unwrap_or("");
                if matches!(
                    op,
                    "rename_table"
                        | "move_table"
                        | "soft_delete_table"
                        | "promote_shadow_table"
                        | "discard_shadow_schema"
                        | "undo_mutation"
                ) {
                    let tbl = args
                        .get("table_name")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    return Some(ToolApprovalRequest {
                        title: format!("严格审阅 · 请求批准资产变更（{}）", op),
                        tool_name: tool_name.to_string(),
                        risk: ToolRiskLevel::L2Destructive,
                        summary: format!("将对数据表执行「{}」管理操作。", op),
                        target_label: tbl,
                        affected_rows: None,
                        preview_code: Some(raw_args.to_string()),
                        is_l2_mutation_preview: false,
                        suggested_new_table: None,
                    });
                }
            }
            "export_data" | "export_workbook" => {
                let fname = args
                    .get("file_name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                return Some(ToolApprovalRequest {
                    title: "严格审阅 · 请求批准导出文件至桌面".into(),
                    tool_name: tool_name.to_string(),
                    risk: ToolRiskLevel::L1Reversible,
                    summary: "将把查询或数据表写出至本机桌面目录，请确认后批准。".into(),
                    target_label: fname,
                    affected_rows: None,
                    preview_code: None,
                    is_l2_mutation_preview: false,
                    suggested_new_table: None,
                });
            }
            _ => {}
        }
    }
    None
}

async fn await_tool_approval(
    tx: &mpsc::UnboundedSender<AgentEvent>,
    fsm: &mut HarnessStateMachine,
    step: usize,
    request: ToolApprovalRequest,
    cancel: &AgentCancelHandle,
) -> Option<ToolApprovalDecision> {
    fsm.transition_and_emit(
        tx,
        HarnessPhase::AwaitingL2Approval,
        step,
        request.title.clone(),
    );
    let (reply_tx, mut reply_rx) = tokio::sync::oneshot::channel::<ToolApprovalDecision>();
    let reply_slot = Arc::new(Mutex::new(Some(reply_tx)));
    let _ = tx.send(AgentEvent::NeedToolApproval {
        request,
        reply_tx: reply_slot,
    });
    tokio::select! {
        biased;
        _ = cancel.token().cancelled() => None,
        res = &mut reply_rx => res.ok(),
    }
}

// 容错解析与挂起恢复逻辑结束

fn extract_reproducible_tool_input(tool_name: &str, raw_args: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw_args).ok()?;
    match tool_name {
        "execute_sql" => v
            .get("sql")
            .and_then(|s| s.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        "run_js_workbench" | "run_python_workbench" => v
            .get("code")
            .or_else(|| v.get("js_script"))
            .or_else(|| v.get("script"))
            .and_then(|s| s.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        "run_js_cleaning" | "run_python_cleaning" => v
            .get("js_script")
            .or_else(|| v.get("script"))
            .or_else(|| v.get("code"))
            .and_then(|s| s.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        "execute_on_real_data" => v
            .get("code")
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
        "ask_user" => "等待用户确认方案",
        "inspect_tables" => "按需查表结构",
        "run_js_workbench" | "run_python_workbench" => "QuickJS 工程剧本",
        "workspace_overview" => "感知工作台态势",
        "execute_sql" => "执行 DuckDB SQL",
        "profile_column" => "剖析列分布",
        "generate_chart" => "生成交互图表",
        "control_table_view" => "同步表格视图",
        "manage_assets" => "管理库表资产",
        "export_data" => "无损导出数据",
        "export_workbook" => "导出多表工作簿",
        "run_js_cleaning" | "run_python_cleaning" => "QuickJS 清洗沙箱",
        "query_telemetry_logs" => "检索诊断黑匣子",
        "manage_memory_and_skills" => "读写记忆与口令",
        "execute_on_real_data" => "本机真表执行（零回传）",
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
    let limit = if snap.settings.llm_config.context_table_limit == 0 {
        usize::MAX
    } else {
        snap.settings.llm_config.context_table_limit.max(1)
    };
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
        token_budget: snap.settings.llm_config.effective_context_window(),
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

    for (col_i, header) in headers.iter().enumerate() {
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
        let is_id_like = header.contains("编号")
            || header.contains("序号")
            || header.eq_ignore_ascii_case("id");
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
        kind: AgentChartKind::Bar,
        subtitle: None,
        points,
    })
}

fn build_partner_system_prompt(snap: &WorkbenchSnapshot, focus: &FocusContext) -> String {
    let static_sys = build_static_system_prompt(snap);
    let dyn_state = build_dynamic_workspace_state(snap, focus, None, &[], &[]);
    format!("{}\n\n{}", static_sys, dyn_state)
}

/// 静态 System Prompt（整场会话字节级恒定不变，最大化云端与本地模型 KV-Cache 命中率）
pub fn build_static_system_prompt(snap: &WorkbenchSnapshot) -> String {
    let cfg = &snap.settings.llm_config;
    let posture = snap.settings.security_posture;
    let local_trusted = posture == SecurityPosture::TrustedIntranet;

    let mut lines = vec![
        "你是 Aurry（深空本地 AI 数据工作台）的统一智能调度大脑与数据分析搭档。用户只需表达目标，由你自主理解当前工作台状态并调度 SQL、内置 QuickJS (ES2023) 计算沙箱、表格视图、影子草稿区、导入导出与资产管理能力替用户交付结果。".to_string(),
        cfg.assistant_style.prompt_directive().to_string(),
        "核心执行纪律（快慢双通道 · 超大表防爆 · 主动交付）：".to_string(),
        "1. 【快通道优先】遇到简单日常需求（单表汇总/排名/筛选/排序/去重/查重/异常排查/两表简单 JOIN），直接 1 次 `execute_sql` 或 `control_table_view` 或 `profile_column` 毫秒级搞定！严禁杀鸡用牛刀去写冗长脚本！".to_string(),
        "2. 【按需查完整表结构】每轮消息头部 `<workspace_state>` 已展开当前可见表的结构；对于宽表或需定位表时，先调用 `inspect_tables(tables/query)` 按需读取，绝不盲猜列名；严禁越权访问未纳入 AI 可见范围的表。".to_string(),
        "3. 【千万行超大表铁律】凡标注 `[超大表]`（≥50万行）的数据表，严禁在 JS 沙箱中全表 `readTable` 或执行无 `LIMIT` 的全表明细拉取！必须用 `execute_sql` 或 `aurry.sql()` 做 DuckDB 向量化聚合/过滤并加 `LIMIT`。".to_string(),
        "4. 【AI 专用 QuickJS (ES2023) 工程沙箱与 DuckDB 协同】当任务涉及生成测试大表、多表对账(`aurry.diffTables`)、复杂中文文本/金额正则清洗、跨多表批量校验、多图表输出(`aurry.chart`)或打包多 Sheet Excel(`aurry.exportWorkbook`)时，直接调用 `run_js_workbench`。沙箱内置标准 ES2023（`JSON`/`Math`/`Date`/`RegExp`/`Map`/`Set`/`BigInt`/`Intl`）并预注入全局对象 `aurry`（零 OS/文件系统/网络逃逸）：\n\
   - 可直接调用 DuckDB SQL：`aurry.sql(query)`、`aurry.saveSqlTable(name, selectSql)`（生成十万~千万级测试大表优先用 `SELECT ... FROM range(N) t(i)`，亚秒级完成）；\n\
   - 复杂逐行造数/清洗请用流式写表 `const w = aurry.writer(name, [['id','BIGINT'],['name','VARCHAR']]); w.writeRows(...); w.finish();`（直通 DuckDB 原生 Appender），内置 `aurry.uuid()` 与 `aurry.stats(nums)`；\n\
   - 用 `console.log(...)` 输出关键结论或给全局变量 `summary_markdown` 赋值；如需自省完整接口可调用 `console.log(aurry.help())`。".to_string(),
        "5. 【意图澄清克制原则】绝大多数明确需求应直接执行交付；仅当存在真正影响业务口径的歧义（例如多张同名候选表、多种互斥统计口径、覆写 vs 新建表、全量 vs 抽样导出）时，才调用 `ask_user` 给出 2~4 个清晰可点选方案，用户点选后立即继续执行，绝不反复打扰。".to_string(),
        "6. 【零破坏与影子分区护栏】严禁无审批 DROP/TRUNCATE 或直接覆写原表。清洗加工请建新表或写影子草稿分区(`__aurry_stage`)，转正/清理影子草稿使用 `manage_assets`；确实需要原地改删原表行时走 `execute_sql` 或 `aurry.proposeMutation` 触发差异预演待人确认。".to_string(),
        "7. 【表达质感与上下文连贯】结论先行、数字说话、善用结构化 Markdown；你拥有本会话完整的多轮历史与工具执行记录，请充分承接前文的表名、口径与分析结论，不要重复问已确认的细节。".to_string(),
        if local_trusted {
            "8. 【内网直连可信态势】上下文与预览配额已全面放开，可充分结合完整表结构与数据细节深度推理。".to_string()
        } else {
            match snap.settings.airlock_tier {
                aurry_proto::AirlockComplianceTier::Standard => {
                    "8. 【公网空气锁 · 标准均衡档】涉密列所有单元格真值均已被替换为可逆会话代号（⟨人名_01⟩ / ⟨密数_01⟩ / FF1 密文），并拦截 `LIKE`/切片盲注；如需看脏格式与关联重合度请调用 `inspect_tables`（自动附零真值结构基因 DNA 与 `join_check`）。".to_string()
                }
                aurry_proto::AirlockComplianceTier::StrictAudit => {
                    let k = snap.settings.airlock_k_floor;
                    let k_clause = if k >= 2 {
                        format!(
                            "对涉密列按公开维度分组做 `SUM`/`AVG`/`MEDIAN` 会自动注入 `HAVING COUNT(*) >= {}`（小样本分组自动隐藏）",
                            k
                        )
                    } else {
                        "当前用户已关闭 k-匿名最小分组人数过滤，允许任意样本量分组聚合".to_string()
                    };
                    format!(
                        "8. 【公网空气锁 · 严格防推断档（{}）】\n\
                           - 零真值结构基因：`inspect_tables` / `aurry.dna(table)` 会返回 0 明文的模式骨架（如 `_DDD-DDDD-DDDD_`、`¥DD,DDD.DD`）、脏数据雷达与粗化分位，`join_check` / `aurry.joinOverlap(...)` 可用盲化哈希精准诊断跨表关联重合度；\n\
                           - SQL 策略闸门：严禁对涉密列使用 `LIKE` / `SUBSTR` / `= '明文'` / `> 阈值` 等盲注试探，严禁 `MAX`/`MIN`/`STRING_AGG`；{}；如需按前序已返回的代号查询请原样保留 `⟨人名_01⟩` 等代号，内核会自动本地反译；\n\
                           - QuickJS 物理零明文：沙箱内涉密文本/证件均为确定性代号、涉密数值为保序同比例盲化值（占比/排名/增长率/Z-score 100% 精准）；调用 `aurry.saveSqlTable` / `saveTable` / `chart` 时内核会自动在本地还原真值呈现给用户。",
                        if k >= 2 { format!("k≥{}", k) } else { "分组人数不限".to_string() },
                        k_clause
                    )
                }
                aurry_proto::AirlockComplianceTier::ZeroKnowledgeShadow => {
                    let synth_n = snap.settings.runtime_limits.synth_shadow_rows.max(10);
                    format!(
                        "8. 【公网空气锁 · 绝密零知识仿真沙箱档】\n\
                           - 信息论零泄露：你只能看到真实表的结构定义与零真值结构基因 DNA；所有 `execute_sql` 与 `aurry.sql/readTable` 查询均会被内核透明路由至基于结构基因合成的 {} 行仿真假表（`__aurry_synth`），0 字节真实数据或真实统计值会发往云端；\n\
                           - 两阶段交付：请先在仿真表上把 SQL 或 JS 剧本完整跑通并核验语法与清洗逻辑，确认无误后调用 `execute_on_real_data(title, mode='sql'|'js', code=...)` 弹出人工审批卡片；用户点击批准后，本机内核会直接在真实全量表上全速运行并将真实结果仅呈现给用户本人。",
                        synth_n
                    )
                }
            }
        },
    ];

    if !cfg.custom_system_prompt.trim().is_empty() {
        lines.push(format!(
            "【用户专属补充要求】{}",
            cfg.custom_system_prompt.trim()
        ));
    }

    lines.join("\n")
}

/// 动态工作台态势块（附着在最新一轮 user 消息头部，零污染历史 KV-Cache）
pub fn build_dynamic_workspace_state(
    snap: &WorkbenchSnapshot,
    focus: &FocusContext,
    focused_full_cols: Option<&[aurry_proto::SheetColumn]>,
    recent_human_actions: &[String],
    working_set: &[String],
) -> String {
    let cfg = &snap.settings.llm_config;
    let posture = snap.settings.security_posture;
    let local_trusted = posture == SecurityPosture::TrustedIntranet;

    let mut lines = Vec::new();
    lines.push(format!(
        "【当前态势】数据库：{}（{}）｜当前界面：{}｜审批策略：{}",
        focus.db_title,
        if focus.is_in_memory {
            "内存工作台"
        } else {
            "本地用户库"
        },
        focus.stage_label,
        cfg.tool_approval_mode.label_cn()
    ));

    if let Some(ref tbl) = focus.active_table {
        lines.push(format!("当前聚焦表：{}", tbl.qualified_sql()));
        if let Some(cols) = focused_full_cols
            && !cols.is_empty()
        {
            let full_desc: Vec<String> = cols
                .iter()
                .map(|c| {
                    let sec = match c.sensitivity {
                        SensitivityLevel::Secret => "·涉密",
                        SensitivityLevel::Sensitive => "·敏感",
                        SensitivityLevel::Public => "",
                    };
                    format!("`{}`({}{})", c.name, c.short_type_badge(), sec)
                })
                .collect();
            lines.push(format!(
                "当前聚焦表完整字段（共 {} 列）：{}",
                cols.len(),
                full_desc.join(", ")
            ));
        }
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
        let safe_filters: Vec<String> = if posture == SecurityPosture::PublicAirlock {
            let mut sec_names: std::collections::HashSet<&str> = std::collections::HashSet::new();
            if let Some(cols) = focused_full_cols {
                for c in cols {
                    if c.sensitivity == SensitivityLevel::Secret {
                        sec_names.insert(c.name.as_str());
                    }
                }
            }
            if let Some(ref page) = snap.sheet_page {
                for c in &page.columns {
                    if c.sensitivity == SensitivityLevel::Secret {
                        sec_names.insert(c.name.as_str());
                    }
                }
            }
            focus
                .active_filters
                .iter()
                .map(|f| {
                    let hits_secret = sec_names.iter().any(|cn| !cn.is_empty() && f.contains(cn));
                    if hits_secret {
                        let col_prefix = f.split([':', '：', ' ']).next().unwrap_or("涉密列");
                        format!("{}: [涉密筛选条件已隐藏]", col_prefix)
                    } else {
                        f.clone()
                    }
                })
                .collect()
        } else {
            focus.active_filters.clone()
        };
        lines.push(format!("当前活跃筛选：{}", safe_filters.join("；")));
    }
    if !focus.active_sorts.is_empty() {
        lines.push(format!("当前活跃排序：{}", focus.active_sorts.join("，")));
    }

    if !recent_human_actions.is_empty() {
        lines.push(format!(
            "用户近期界面操作轨迹：{}",
            recent_human_actions.join(" → ")
        ));
    }

    if !working_set.is_empty() {
        lines.push(format!("本会话已产出工作集：{}", working_set.join("、")));
    }

    // 影子草稿分区实时态势
    let shadow_cards: Vec<_> = snap
        .folio_cards
        .iter()
        .filter(|c| c.table_ref.schema == crate::js_bridge::SHADOW_STAGE_SCHEMA)
        .collect();
    if !shadow_cards.is_empty() {
        let names: Vec<String> = shadow_cards
            .iter()
            .map(|c| format!("{}({}行)", c.table_ref.name, c.row_count))
            .collect();
        lines.push(format!(
            "【影子草稿分区 __aurry_stage 待审阅】共 {} 张：{}（可经 manage_assets promote_shadow_table 转正或 discard_shadow_schema 清空）",
            shadow_cards.len(),
            names.join("、")
        ));
    }

    let detail_limit = if cfg.context_table_limit == 0 {
        usize::MAX
    } else if local_trusted {
        cfg.context_table_limit.saturating_mul(2).max(16)
    } else {
        cfg.context_table_limit.max(1)
    };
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
        let total_visible = visible_cards.len();
        lines.push(format!(
            "\n【全库数据表索引（共 {} 张授权可见；重点展开前 {} 张，其余列举轻索引，任意表均可用 `inspect_tables` 按需读取完整全列）】",
            total_visible,
            total_visible.min(detail_limit)
        ));
        for card in visible_cards.iter().take(detail_limit) {
            let cols: Vec<String> = card
                .preview_headers
                .iter()
                .zip(card.preview_types.iter())
                .enumerate()
                .map(|(idx, (h, t))| {
                    if card.preview_secret.get(idx).copied().unwrap_or(false) {
                        format!("{}({}·涉密)", h, t)
                    } else {
                        format!("{}({})", h, t)
                    }
                })
                .collect();
            let more_hint = if card.column_count > card.preview_headers.len() {
                format!(" …等共{}列", card.column_count)
            } else {
                String::new()
            };
            let large_badge = if card.row_count >= 500_000 {
                " [超大表·请聚合或LIMIT]"
            } else {
                ""
            };
            lines.push(format!(
                "- {} [分区:{} | {} 行 | {} 列]{} {}{}",
                card.table_ref.name,
                card.table_ref.schema,
                card.row_count,
                card.column_count,
                large_badge,
                cols.join(", "),
                more_hint
            ));
        }
        if total_visible > detail_limit {
            let compact_rest: Vec<String> = visible_cards
                .iter()
                .skip(detail_limit)
                .take(180)
                .map(|c| {
                    let big = if c.row_count >= 500_000 { "·超大表" } else { "" };
                    if c.table_ref.schema == "main" {
                        format!(
                            "{}({}行/{}列{})",
                            c.table_ref.name, c.row_count, c.column_count, big
                        )
                    } else {
                        format!(
                            "{}.{}({}行/{}列{})",
                            c.table_ref.schema, c.table_ref.name, c.row_count, c.column_count, big
                        )
                    }
                })
                .collect();
            lines.push(format!("其余表轻索引：{}", compact_rest.join("、")));
        }
    }

    if let Some(ref sess) = snap.import_session {
        lines.push(format!(
            "\n【当前导入预演区（{} 张待导表 / {} 个锁定文件，可用 aurry.staged_imports() / aurry.read_table(...) 探测清洗）】",
            sess.tables.len(),
            sess.locked_files.len()
        ));
        for t in sess.tables.iter().take(12) {
            lines.push(format!(
                "- id={} | 目标表:{} | 来源:{} | {} 行 {} 列 | 表头第 {} 行",
                t.id,
                t.target_table_name,
                t.source_file_name,
                t.row_count,
                t.column_count,
                t.header_row_idx + 1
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
                label: "自动清洗异形待导入表".into(),
                prompt: "请分析当前待导入的表格结构，清洗杂乱表头和格式不规范的金额/日期并生成干净新表".into(),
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

#[cfg(test)]
mod state_machine_tests {
    use super::*;

    #[test]
    fn harness_state_machine_enforces_legal_transitions_and_replay_trace() {
        let mut fsm = HarnessStateMachine::new();
        assert_eq!(fsm.phase(), HarnessPhase::Idle);
        // 非法跳步：Idle 不能直接跳到 Completed 或 ToolExecuting
        assert!(!fsm.transition(HarnessPhase::Completed, 0, "illegal"));
        assert!(!fsm.transition(HarnessPhase::ToolExecuting, 0, "illegal"));

        // 合法完整生命周期：Idle -> Observing -> Thinking -> ToolExecuting -> AwaitingUserDecision -> ToolExecuting -> AwaitingL2Approval -> StreamingAnswer -> Completed
        assert!(fsm.transition(HarnessPhase::Observing, 0, "读取快照"));
        assert!(fsm.transition(HarnessPhase::Thinking, 1, "规划"));
        assert!(fsm.transition(HarnessPhase::ToolExecuting, 1, "ask_user"));
        assert!(fsm.transition(HarnessPhase::AwaitingUserDecision, 1, "等待用户确认"));
        assert!(fsm.transition(HarnessPhase::ToolExecuting, 1, "execute_sql"));
        assert!(fsm.transition(HarnessPhase::AwaitingL2Approval, 1, "L2 预演"));
        assert!(fsm.transition(HarnessPhase::StreamingAnswer, 1, "输出总结"));
        assert!(fsm.transition(HarnessPhase::Completed, 1, "收官"));
        assert!(fsm.phase().is_terminal());
        assert_eq!(fsm.history().len(), 8);

        // 终态不可再次迁移
        assert!(!fsm.transition(HarnessPhase::Thinking, 2, "after_done"));
        assert!(!fsm.transition(HarnessPhase::Cancelled, 2, "cancel_after_done"));

        // 任意活跃态均可随时进入 Cancelled
        let mut fsm_cancel = HarnessStateMachine::new();
        assert!(fsm_cancel.transition(HarnessPhase::Observing, 0, "observe"));
        assert!(fsm_cancel.transition(HarnessPhase::Cancelled, 0, "user_stop"));
        assert_eq!(fsm_cancel.phase(), HarnessPhase::Cancelled);
        assert!(fsm_cancel.phase().is_terminal());
    }

    #[test]
    fn tolerant_ask_user_parser_handles_string_arrays_and_object_variants() {
        // 常见模型变体 1：纯字符串数组 + choices 别名
        let req1 = parse_ask_user_args(
            r#"{"prompt":"按哪种口径统计？","choices":["按发票日期","按记账日期"]}"#,
        );
        assert_eq!(req1.question, "按哪种口径统计？");
        assert_eq!(req1.options.len(), 2);
        assert_eq!(req1.options[0].label, "按发票日期");
        assert!(req1.options[0].recommended);
        assert!(req1.allow_custom);

        // 常见模型变体 2：对象数组使用 title/desc/default 别名
        let req2 = parse_ask_user_args(
            r#"{"question":"存在两张候选表","hint":"请确认","options":[{"title":"2025年报销表","desc":"最新全量","default":true},{"name":"2024年报销表"}],"allow_custom":false}"#,
        );
        assert_eq!(req2.context_hint.as_deref(), Some("请确认"));
        assert_eq!(req2.options.len(), 2);
        assert_eq!(req2.options[0].description.as_deref(), Some("最新全量"));
        assert!(req2.options[0].recommended);
        assert_eq!(req2.options[1].label, "2024年报销表");
        assert!(!req2.allow_custom);

        // 高危 SQL 与严格模式审批探测
        let drop_req = build_pre_exec_approval_request(
            "execute_sql",
            r#"{"sql":"DROP TABLE 补贴明细"}"#,
            ToolApprovalMode::Standard,
            Some("DROP TABLE 补贴明细"),
        );
        assert!(drop_req.is_some());
        assert_eq!(drop_req.unwrap().risk, ToolRiskLevel::L2Destructive);

        let strict_export = build_pre_exec_approval_request(
            "export_data",
            r#"{"file_name":"审计汇总"}"#,
            ToolApprovalMode::Strict,
            None,
        );
        assert!(strict_export.is_some());
        assert!(
            build_pre_exec_approval_request(
                "export_data",
                r#"{"file_name":"审计汇总"}"#,
                ToolApprovalMode::Standard,
                None,
            )
            .is_none()
        );
    }
}
