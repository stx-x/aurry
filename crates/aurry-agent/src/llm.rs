use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use aurry_core::KernelHandle;
use aurry_proto::{
    AirlockDiffReport, LlmConfig, LlmProbeReport, LlmProviderPreset, LlmWireFormat,
    ProbedModelInfo, ReasoningEffort, SecurityPosture, format_token_count_short,
    infer_model_capabilities,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::airlock::{
    AirlockMaskStats, AirlockSession, StreamingAirlockDecoder, check_endpoint_network_gate,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallItem {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    /// DeepSeek-R1 / QwQ 思考链内容（多轮工具调用时完整回放）
    pub reasoning_content: Option<String>,
    pub tool_calls: Vec<ToolCallItem>,
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: content.into(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant(
        content: String,
        reasoning_content: Option<String>,
        tool_calls: Vec<ToolCallItem>,
    ) -> Self {
        Self {
            role: "assistant".into(),
            content,
            reasoning_content,
            tool_calls,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn tool_result(call_id: String, tool_name: String, content: String) -> Self {
        Self {
            role: "tool".into(),
            content,
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id),
            name: Some(tool_name),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LlmStreamOutput {
    pub reasoning: String,
    pub content: String,
    pub tool_calls: Vec<ToolCallItem>,
    pub airlock_stats: AirlockMaskStats,
    pub airlock_diff: Option<AirlockDiffReport>,
}

/// 经由四道涉密铁闸发起流式大模型推理（覆盖 OpenAI 兼容 / DeepSeek-R1 / Claude / Gemini / Ollama / 内网 vLLM）
#[allow(clippy::too_many_arguments)]
pub async fn stream_llm_with_airlock<F>(
    config: &LlmConfig,
    api_key: Option<&str>,
    posture: SecurityPosture,
    messages: &[ChatMessage],
    tools: &[ToolDefinition],
    airlock: &mut AirlockSession,
    kernel: &KernelHandle,
    cancel: &AtomicBool,
    mut on_delta: F,
) -> Result<LlmStreamOutput>
where
    F: FnMut(bool, String),
{
    let base = config.base_url.trim().trim_end_matches('/');
    let endpoint = match config.effective_wire_format() {
        LlmWireFormat::OpenAiCompat => format!("{}/chat/completions", base),
        LlmWireFormat::Anthropic => format!("{}/messages", base),
        LlmWireFormat::Gemini => {
            format!("{}/models/{}:streamGenerateContent?alt=sse", base, config.model.trim())
        }
    };

    // ── 第一道铁闸：双域网络物理隔离与内网 CIDR 白名单硬核校验 ──
    if let Err(err) = check_endpoint_network_gate(&endpoint, posture, &config.intranet_cidr_whitelist)
    {
        let reason = format!("{}", err);
        let provider_lbl = config.provider.label_cn().to_string();
        let model_owned = config.model.clone();
        let endpoint_owned = endpoint.clone();
        let reason_owned = reason.clone();
        kernel.fire_and_forget(
            move |k| {
                let _ = k.record_airlock_audit(
                    &provider_lbl,
                    &model_owned,
                    posture,
                    &endpoint_owned,
                    true,
                    Some(&reason_owned),
                    0,
                    0,
                    "已在建立网络连接前物理阻断，0 字节出境",
                );
            },
            false,
        );
        return Err(err);
    }

    if config.provider.requires_api_key() && api_key.is_none_or(|k| k.trim().is_empty()) {
        bail!(
            "尚未配置「{}」的 API Key，请先在右上角偏好设置中填写密钥后重试",
            config.provider.label_cn()
        );
    }

    // ── 第二 & 三道铁闸：全量出境消息经 FF1 + Aho-Corasick 零真值加密代号化 ──
    let mut stats = AirlockMaskStats::default();
    let masked_msgs: Vec<ChatMessage> = messages
        .iter()
        .map(|m| ChatMessage {
            role: m.role.clone(),
            content: airlock.mask_outbound(&m.content, &mut stats),
            reasoning_content: m
                .reasoning_content
                .as_ref()
                .map(|r| airlock.mask_outbound(r, &mut stats)),
            tool_calls: m
                .tool_calls
                .iter()
                .map(|tc| ToolCallItem {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    arguments: airlock.mask_outbound(&tc.arguments, &mut stats),
                })
                .collect(),
            tool_call_id: m.tool_call_id.clone(),
            name: m.name.clone(),
        })
        .collect();

    let (before_preview, after_preview) =
        build_focused_airlock_diff_pair(messages, &masked_msgs);
    let (body, _fallback_preview) = match config.effective_wire_format() {
        LlmWireFormat::OpenAiCompat => build_openai_payload(config, &masked_msgs, tools),
        LlmWireFormat::Anthropic => build_anthropic_payload(config, &masked_msgs, tools),
        LlmWireFormat::Gemini => build_gemini_payload(config, &masked_msgs, tools),
    };
    let preview_str = after_preview.clone();
    let diff_mappings = airlock
        .snapshot_mappings()
        .into_iter()
        .filter(|m| {
            messages.iter().any(|msg| {
                msg.content.contains(&m.original)
                    || msg
                        .tool_calls
                        .iter()
                        .any(|tc| tc.arguments.contains(&m.original))
            }) || masked_msgs.iter().any(|msg| {
                msg.content.contains(&m.masked)
                    || msg
                        .tool_calls
                        .iter()
                        .any(|tc| tc.arguments.contains(&m.masked))
            })
        })
        .collect();
    let diff_report = AirlockDiffReport {
        before_preview,
        after_preview,
        fpe_count: stats.fpe_count,
        entity_count: stats.entity_count,
        mappings: diff_mappings,
        posture,
    };

    // ── 第四道铁闸：异步写入 SHA-256 防篡改出境审计链（不阻塞 LLM 请求热路径） ──
    {
        let provider_lbl = config.provider.label_cn().to_string();
        let model_owned = config.model.clone();
        let endpoint_owned = endpoint.clone();
        let preview_owned = preview_str.clone();
        let fpe_n = stats.fpe_count;
        let ent_n = stats.entity_count;
        kernel.fire_and_forget(
            move |k| {
                let _ = k.record_airlock_audit(
                    &provider_lbl,
                    &model_owned,
                    posture,
                    &endpoint_owned,
                    false,
                    None,
                    fpe_n,
                    ent_n,
                    &preview_owned,
                );
            },
            false,
        );
    }

    let mut last_err: Option<anyhow::Error> = None;
    let max_attempts = 3usize;
    for attempt in 0..max_attempts {
        if cancel.load(Ordering::Relaxed) {
            bail!("已按用户要求停止生成");
        }
        // 第 1 次走默认协议协商；若遇代理/网关 HTTP/2 RST_STREAM 或分块流中断，重试自动降级为 HTTP/1.1 直连并开启 TCP 保活
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(120))
            .tcp_keepalive(Some(Duration::from_secs(20)))
            .pool_idle_timeout(Duration::from_secs(30));
        if attempt >= 1 {
            builder = builder.http1_only();
        }
        let client = builder
            .build()
            .map_err(|e| anyhow!("初始化 HTTP 客户端失败：{}", e))?;

        let mut req = match config.effective_wire_format() {
            LlmWireFormat::OpenAiCompat => {
                let mut r = client
                    .post(&endpoint)
                    .header("Content-Type", "application/json")
                    .header("Accept", "text/event-stream")
                    .header("Cache-Control", "no-cache");
                if let Some(k) = api_key
                    && !k.trim().is_empty()
                {
                    r = r.bearer_auth(k.trim());
                }
                r
            }
            LlmWireFormat::Anthropic => {
                let mut r = client
                    .post(&endpoint)
                    .header("Content-Type", "application/json")
                    .header("Accept", "text/event-stream")
                    .header("Cache-Control", "no-cache")
                    .header("anthropic-version", "2023-06-01");
                if let Some(k) = api_key
                    && !k.trim().is_empty()
                {
                    r = r.header("x-api-key", k.trim());
                }
                r
            }
            LlmWireFormat::Gemini => {
                let full_url = if let Some(k) = api_key
                    && !k.trim().is_empty()
                {
                    format!("{}&key={}", endpoint, k.trim())
                } else {
                    endpoint.clone()
                };
                client
                    .post(full_url)
                    .header("Content-Type", "application/json")
                    .header("Accept", "text/event-stream")
                    .header("Cache-Control", "no-cache")
            }
        };

        req = req.json(&body);
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                let err = anyhow!("连接模型接口失败（{}）：{}", config.provider.label_cn(), e);
                if attempt + 1 < max_attempts && !cancel.load(Ordering::Relaxed) {
                    last_err = Some(err);
                    tokio::time::sleep(Duration::from_millis(500 * (attempt as u64 + 1))).await;
                    continue;
                }
                return Err(err);
            }
        };

        if !resp.status().is_success() {
            let code = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            let brief: String = err_body.chars().take(360).collect();
            let err = anyhow!("模型接口返回错误 HTTP {}：{}", code.as_u16(), brief);
            // 仅对 429 / 502 / 503 / 504 临时网关抖动自动退避重试
            let retryable_status = matches!(code.as_u16(), 429 | 502 | 503 | 504);
            if retryable_status && attempt + 1 < max_attempts && !cancel.load(Ordering::Relaxed) {
                last_err = Some(err);
                tokio::time::sleep(Duration::from_millis(700 * (attempt as u64 + 1))).await;
                continue;
            }
            return Err(err);
        }

        let mut emitted_any = false;
        let mut tracked_delta = |is_think: bool, chunk: String| {
            if !chunk.is_empty() {
                emitted_any = true;
            }
            on_delta(is_think, chunk);
        };

        let parse_res = match config.effective_wire_format() {
            LlmWireFormat::OpenAiCompat => {
                parse_openai_sse(resp, airlock, stats.clone(), cancel, &mut tracked_delta).await
            }
            LlmWireFormat::Anthropic => {
                parse_anthropic_sse(resp, airlock, stats.clone(), cancel, &mut tracked_delta).await
            }
            LlmWireFormat::Gemini => {
                parse_gemini_sse(resp, airlock, stats.clone(), cancel, &mut tracked_delta).await
            }
        };

        match parse_res {
            Ok(mut out) => {
                out.airlock_diff = Some(diff_report);
                return Ok(out);
            }
            Err(e) => {
                // 若尚未吐出任何首字且非用户主动取消，自动切换 HTTP/1.1 透明重连，彻底消除偶发流中断
                if !emitted_any && !cancel.load(Ordering::Relaxed) && attempt + 1 < max_attempts {
                    last_err = Some(e);
                    tokio::time::sleep(Duration::from_millis(600 * (attempt as u64 + 1))).await;
                    continue;
                }
                return Err(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow!("连接模型接口失败")))
}

/// 偏好设置页「一键连通测试」（完整经过第一道网络铁闸与第四道出境记录，返回毫秒耗时）
pub async fn test_llm_connectivity(
    config: &LlmConfig,
    api_key: Option<&str>,
    posture: SecurityPosture,
    kernel: &KernelHandle,
) -> Result<(String, u64)> {
    let started = Instant::now();
    let cancel = AtomicBool::new(false);
    let mut airlock = AirlockSession::new(posture, &[], &[]);
    let msgs = vec![ChatMessage::user("请仅回复：连通正常")];
    let out = stream_llm_with_airlock(
        config,
        api_key,
        posture,
        &msgs,
        &[],
        &mut airlock,
        kernel,
        &cancel,
        |_, _| {},
    )
    .await?;
    let ms = started.elapsed().as_millis() as u64;
    let reply = out.content.trim();
    let summary = if reply.is_empty() {
        format!("{} ({}) 连通成功", config.provider.label_cn(), config.model)
    } else {
        let brief: String = reply.chars().take(28).collect();
        format!("连通成功（{}）：{}", config.model, brief)
    };
    Ok((summary, ms))
}

/// 偏好设置页「一键探测模型与能力」：
/// 1. 严格经过第一道网络铁闸（绝不绕过离线熔断/内网白名单）；
/// 2. 按协议真实探测可用模型清单与上下文窗口元数据（Ollama `/api/tags`+`/api/show`、Gemini `/v1beta/models`、OpenAI/Anthropic `/models`）；
/// 3. 同步执行轻量流式握手测延迟；即便当前手填模型名有误，只要拉到模型清单仍会返回供用户一键点选。
pub async fn probe_llm_endpoint_and_models(
    config: &LlmConfig,
    api_key: Option<&str>,
    posture: SecurityPosture,
    kernel: &KernelHandle,
) -> Result<LlmProbeReport> {
    let base = config.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        bail!("请先填写接口地址 (Base URL)");
    }
    check_endpoint_network_gate(base, posture, &config.intranet_cidr_whitelist)?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| anyhow!("初始化探测 HTTP 客户端失败：{}", e))?;

    let probe_started = Instant::now();
    let discovered = discover_models_by_protocol(&client, config, api_key).await;

    // 若用户已填模型名，同时测真实对话流式连通与首字延迟；若拉到模型清单但当前模型名报错，保留清单并提示用户点选
    let conn_res = test_llm_connectivity(config, api_key, posture, kernel).await;
    let latency_ms = match &conn_res {
        Ok((_, ms)) => *ms,
        Err(_) => probe_started.elapsed().as_millis() as u64,
    };

    let mut available_models = discovered.unwrap_or_default();
    let active_id = config.model.trim().to_string();

    // 找到或构造当前激活模型的能力画像
    let mut active_model = available_models
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(&active_id))
        .cloned()
        .unwrap_or_else(|| infer_model_capabilities(&active_id, config.provider));

    // 若为 Ollama，额外调 `/api/show` 获取当前模型精确 `context_length` 与原生能力
    if is_ollama_endpoint(config) && !active_id.is_empty() {
        if let Some(ol_info) = probe_ollama_model_detail(&client, base, &active_id, config.provider).await {
            active_model = ol_info.clone();
            if let Some(slot) = available_models
                .iter_mut()
                .find(|m| m.id.eq_ignore_ascii_case(&active_id))
            {
                *slot = ol_info;
            }
        }
    }

    // 排序：当前模型置顶，其余按字母序去重
    available_models.sort_by(|a, b| {
        let a_cur = a.id.eq_ignore_ascii_case(&active_id);
        let b_cur = b.id.eq_ignore_ascii_case(&active_id);
        b_cur.cmp(&a_cur).then_with(|| a.id.cmp(&b.id))
    });
    available_models.dedup_by(|a, b| a.id.eq_ignore_ascii_case(&b.id));

    match conn_res {
        Ok(_) => {
            let ctx_lbl = format_token_count_short(
                active_model.context_window.unwrap_or(128_000) as usize,
            );
            let list_note = if available_models.is_empty() {
                String::new()
            } else {
                format!(" · 发现 {} 个可用模型", available_models.len())
            };
            let summary = format!(
                "连通成功（{} · 上下文 {} [{}]{}）",
                active_model.id, ctx_lbl, active_model.source, list_note
            );
            Ok(LlmProbeReport {
                latency_ms,
                summary,
                active_model,
                available_models,
            })
        }
        Err(conn_err) => {
            if !available_models.is_empty() {
                let summary = format!(
                    "已拉取 {} 个可用模型（当前模型「{}」握手未通过，请从下方列表直接点选正确模型）",
                    available_models.len(),
                    active_id
                );
                Ok(LlmProbeReport {
                    latency_ms,
                    summary,
                    active_model,
                    available_models,
                })
            } else {
                Err(conn_err)
            }
        }
    }
}

fn is_ollama_endpoint(config: &LlmConfig) -> bool {
    config.provider == LlmProviderPreset::Ollama
        || config.base_url.contains(":11434")
        || config.base_url.to_ascii_lowercase().contains("ollama")
}

fn ollama_root_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    trimmed
        .strip_suffix("/v1")
        .or_else(|| trimmed.strip_suffix("/api"))
        .unwrap_or(trimmed)
        .to_string()
}

async fn discover_models_by_protocol(
    client: &reqwest::Client,
    config: &LlmConfig,
    api_key: Option<&str>,
) -> Option<Vec<ProbedModelInfo>> {
    let base = config.base_url.trim().trim_end_matches('/');
    if is_ollama_endpoint(config) {
        let tags_url = format!("{}/api/tags", ollama_root_url(base));
        if let Ok(resp) = client.get(&tags_url).send().await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
        {
            let list = parse_ollama_tags_json(&val, config.provider);
            if !list.is_empty() {
                return Some(list);
            }
        }
    }

    match config.effective_wire_format() {
        LlmWireFormat::OpenAiCompat => {
            let url = if base.ends_with("/models") {
                base.to_string()
            } else {
                format!("{}/models", base)
            };
            let mut req = client.get(&url);
            if let Some(k) = api_key
                && !k.trim().is_empty()
            {
                req = req.bearer_auth(k.trim());
            }
            let resp = req.send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val = resp.json::<Value>().await.ok()?;
            Some(parse_openai_models_json(&val, config.provider))
        }
        LlmWireFormat::Anthropic => {
            let url = if base.ends_with("/models") {
                base.to_string()
            } else {
                format!("{}/models", base)
            };
            let mut req = client.get(&url).header("anthropic-version", "2023-06-01");
            if let Some(k) = api_key
                && !k.trim().is_empty()
            {
                req = req.header("x-api-key", k.trim());
            }
            let resp = req.send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val = resp.json::<Value>().await.ok()?;
            Some(parse_openai_models_json(&val, config.provider))
        }
        LlmWireFormat::Gemini => {
            let url = if let Some(k) = api_key
                && !k.trim().is_empty()
            {
                format!("{}/models?key={}", base, k.trim())
            } else {
                format!("{}/models", base)
            };
            let resp = client.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val = resp.json::<Value>().await.ok()?;
            Some(parse_gemini_models_json(&val, config.provider))
        }
    }
}

async fn probe_ollama_model_detail(
    client: &reqwest::Client,
    base_url: &str,
    model_id: &str,
    provider: LlmProviderPreset,
) -> Option<ProbedModelInfo> {
    let url = format!("{}/api/show", ollama_root_url(base_url));
    let resp = client
        .post(&url)
        .json(&json!({ "name": model_id }))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    Some(parse_ollama_show_json(model_id, &val, provider))
}

pub(crate) fn parse_openai_models_json(
    val: &Value,
    provider: LlmProviderPreset,
) -> Vec<ProbedModelInfo> {
    let Some(arr) = val.get("data").and_then(|d| d.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(200) {
        let Some(id) = item.get("id").and_then(|s| s.as_str()).map(str::trim) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let mut info = infer_model_capabilities(id, provider);
        // 支持 vLLM / OpenRouter / LiteLLM / 新网关在 `/models` 返回的真实上下文窗口字段
        let api_ctx = item
            .get("context_length")
            .or_else(|| item.get("max_model_len"))
            .or_else(|| item.get("context_window"))
            .or_else(|| item.get("input_token_limit"))
            .and_then(|v| v.as_u64())
            .filter(|&n| n >= 1024 && n <= 4_000_000)
            .map(|n| n as u32);
        let api_out = item
            .get("max_completion_tokens")
            .or_else(|| item.get("max_output_tokens"))
            .or_else(|| {
                item.get("top_provider")
                    .and_then(|tp| tp.get("max_completion_tokens"))
            })
            .and_then(|v| v.as_u64())
            .filter(|&n| n >= 256 && n <= 500_000)
            .map(|n| n as u32);
        if let Some(c) = api_ctx {
            info.context_window = Some(c);
            info.source = "API 实测".to_string();
        }
        if let Some(o) = api_out {
            info.max_output_tokens = Some(o);
        }
        out.push(info);
    }
    out
}

pub(crate) fn parse_ollama_tags_json(
    val: &Value,
    provider: LlmProviderPreset,
) -> Vec<ProbedModelInfo> {
    let Some(arr) = val.get("models").and_then(|d| d.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item
                .get("name")
                .or_else(|| item.get("model"))
                .and_then(|s| s.as_str())
                .map(str::trim)?;
            if name.is_empty() {
                return None;
            }
            let mut info = infer_model_capabilities(name, provider);
            info.source = "Ollama 列表".to_string();
            Some(info)
        })
        .collect()
}

pub(crate) fn parse_ollama_show_json(
    model_id: &str,
    val: &Value,
    provider: LlmProviderPreset,
) -> ProbedModelInfo {
    let mut info = infer_model_capabilities(model_id, provider);
    if let Some(mi) = val.get("model_info").and_then(|m| m.as_object()) {
        for (k, v) in mi {
            if k.ends_with(".context_length")
                && let Some(n) = v.as_u64()
                && (1024..=4_000_000).contains(&n)
            {
                info.context_window = Some(n as u32);
                info.source = "Ollama 实测".to_string();
                break;
            }
        }
    }
    if let Some(caps) = val.get("capabilities").and_then(|c| c.as_array()) {
        let cap_strs: Vec<&str> = caps.iter().filter_map(|x| x.as_str()).collect();
        if !cap_strs.is_empty() {
            info.supports_tools = cap_strs.iter().any(|&c| c.eq_ignore_ascii_case("tools"));
            info.supports_reasoning = cap_strs
                .iter()
                .any(|&c| c.eq_ignore_ascii_case("thinking"));
        }
    }
    info
}

pub(crate) fn parse_gemini_models_json(
    val: &Value,
    provider: LlmProviderPreset,
) -> Vec<ProbedModelInfo> {
    let Some(arr) = val.get("models").and_then(|d| d.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(120) {
        let Some(raw_name) = item.get("name").and_then(|s| s.as_str()) else {
            continue;
        };
        // 仅保留支持 generateContent 的对话模型，跳过 embedding/imagen 等
        let supports_gen = item
            .get("supportedGenerationMethods")
            .and_then(|m| m.as_array())
            .map(|ms| {
                ms.iter()
                    .any(|x| x.as_str() == Some("generateContent"))
            })
            .unwrap_or(true);
        if !supports_gen {
            continue;
        }
        let id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
        if id.is_empty() {
            continue;
        }
        let mut info = infer_model_capabilities(id, provider);
        if let Some(in_lim) = item
            .get("inputTokenLimit")
            .and_then(|v| v.as_u64())
            .filter(|&n| n >= 1024 && n <= 8_000_000)
        {
            info.context_window = Some(in_lim as u32);
            info.source = "API 实测".to_string();
        }
        if let Some(out_lim) = item
            .get("outputTokenLimit")
            .and_then(|v| v.as_u64())
            .filter(|&n| n >= 256 && n <= 500_000)
        {
            info.max_output_tokens = Some(out_lim as u32);
        }
        out.push(info);
    }
    out
}

fn build_openai_payload(
    config: &LlmConfig,
    msgs: &[ChatMessage],
    tools: &[ToolDefinition],
) -> (Value, String) {
    let json_msgs: Vec<Value> = msgs
        .iter()
        .map(|m| {
            let mut obj = serde_json::Map::new();
            obj.insert("role".into(), json!(m.role));
            obj.insert("content".into(), json!(m.content));
            if let Some(ref rc) = m.reasoning_content
                && !rc.is_empty()
            {
                obj.insert("reasoning_content".into(), json!(rc));
            }
            if !m.tool_calls.is_empty() {
                let tcs: Vec<Value> = m
                    .tool_calls
                    .iter()
                    .map(|tc| {
                        json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": tc.arguments,
                            }
                        })
                    })
                    .collect();
                obj.insert("tool_calls".into(), Value::Array(tcs));
            }
            if let Some(ref tid) = m.tool_call_id {
                obj.insert("tool_call_id".into(), json!(tid));
            }
            if let Some(ref nm) = m.name {
                obj.insert("name".into(), json!(nm));
            }
            Value::Object(obj)
        })
        .collect();

    let mut payload = json!({
        "model": config.model.trim(),
        "messages": json_msgs,
        "stream": true,
    });

    let model_lower = config.model.to_ascii_lowercase();
    let is_openai_reasoning_series = model_lower.starts_with("o1")
        || model_lower.starts_with("o3")
        || model_lower.starts_with("o4")
        || model_lower.starts_with("gpt-5");
    let is_deepseek_reasoner = model_lower.contains("reasoner");

    // 显式下发输出上限（"不限"= 模型原生最大输出）；OpenAI 推理系列只接受 max_completion_tokens
    let max_out = config.effective_max_output_tokens();
    if is_openai_reasoning_series {
        payload["max_completion_tokens"] = json!(max_out);
    } else {
        payload["max_tokens"] = json!(max_out);
    }

    // 思考深度透传：OpenAI 推理系列传 reasoning_effort；通义千问/硅基流动传 enable_thinking
    if is_openai_reasoning_series {
        if let Some(effort_str) = config.reasoning_effort.openai_str() {
            payload["reasoning_effort"] = json!(effort_str);
        }
    } else if config.provider == LlmProviderPreset::Qwen
        || config.base_url.to_ascii_lowercase().contains("siliconflow")
    {
        payload["enable_thinking"] = json!(config.reasoning_effort != ReasoningEffort::Off);
    }

    // 推理专用模型不传 temperature，其余模型精准透传用户设定温度
    if !is_deepseek_reasoner && !is_openai_reasoning_series {
        payload["temperature"] = json!(config.temperature.clamp(0.0, 2.0));
    }

    if !tools.is_empty() {
        let tdefs: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        payload["tools"] = Value::Array(tdefs);
        payload["tool_choice"] = json!("auto");
    }

    let preview = build_human_readable_audit_preview(msgs);
    (payload, preview)
}

fn build_anthropic_payload(
    config: &LlmConfig,
    msgs: &[ChatMessage],
    tools: &[ToolDefinition],
) -> (Value, String) {
    let mut system_parts = Vec::new();
    let mut anth_msgs = Vec::new();

    for m in msgs {
        if m.role == "system" {
            system_parts.push(m.content.clone());
        } else if m.role == "user" {
            anth_msgs.push(json!({ "role": "user", "content": m.content }));
        } else if m.role == "assistant" {
            let mut blocks = Vec::new();
            if !m.content.is_empty() {
                blocks.push(json!({ "type": "text", "text": m.content }));
            }
            for tc in &m.tool_calls {
                let input_val: Value =
                    serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                blocks.push(json!({
                    "type": "tool_use",
                    "id": tc.id,
                    "name": tc.name,
                    "input": input_val,
                }));
            }
            if !blocks.is_empty() {
                anth_msgs.push(json!({ "role": "assistant", "content": blocks }));
            }
        } else if m.role == "tool" {
            anth_msgs.push(json!({
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                }]
            }));
        }
    }

    // Anthropic 协议强制要求 max_tokens："不限"时取模型原生最大输出
    let max_out = config.effective_max_output_tokens();
    let mut payload = if let Some(budget) = config.reasoning_effort.anthropic_budget_tokens() {
        json!({
            "model": config.model.trim(),
            "max_tokens": max_out.max(budget + 1024),
            "temperature": 1.0,
            "thinking": {
                "type": "enabled",
                "budget_tokens": budget,
            },
            "stream": true,
            "messages": anth_msgs,
        })
    } else {
        json!({
            "model": config.model.trim(),
            "max_tokens": max_out,
            "temperature": config.temperature.clamp(0.0, 1.0),
            "stream": true,
            "messages": anth_msgs,
        })
    };
    if !system_parts.is_empty() {
        payload["system"] = json!(system_parts.join("\n\n"));
    }
    if !tools.is_empty() {
        let tdefs: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect();
        payload["tools"] = Value::Array(tdefs);
    }

    let preview = build_human_readable_audit_preview(msgs);
    (payload, preview)
}

fn build_gemini_payload(
    config: &LlmConfig,
    msgs: &[ChatMessage],
    tools: &[ToolDefinition],
) -> (Value, String) {
    let mut sys_parts = Vec::new();
    let mut contents = Vec::new();

    for m in msgs {
        if m.role == "system" {
            sys_parts.push(m.content.clone());
        } else if m.role == "user" {
            contents.push(json!({
                "role": "user",
                "parts": [{ "text": m.content }]
            }));
        } else if m.role == "assistant" {
            let mut parts = Vec::new();
            if !m.content.is_empty() {
                parts.push(json!({ "text": m.content }));
            }
            for tc in &m.tool_calls {
                let args: Value = serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                parts.push(json!({
                    "functionCall": {
                        "name": tc.name,
                        "args": args,
                    }
                }));
            }
            if !parts.is_empty() {
                contents.push(json!({ "role": "model", "parts": parts }));
            }
        } else if m.role == "tool" {
            contents.push(json!({
                "role": "user",
                "parts": [{
                    "functionResponse": {
                        "name": m.name.clone().unwrap_or_else(|| "tool".into()),
                        "response": { "result": m.content }
                    }
                }]
            }));
        }
    }

    let mut gen_cfg = json!({
        "temperature": config.temperature.clamp(0.0, 2.0),
        "maxOutputTokens": config.effective_max_output_tokens(),
    });
    let gemini_budget = config.reasoning_effort.gemini_budget_tokens();
    if gemini_budget > 0 || config.model.to_ascii_lowercase().contains("2.5") {
        gen_cfg["thinkingConfig"] = json!({ "thinkingBudget": gemini_budget });
    }
    let mut payload = json!({
        "contents": contents,
        "generationConfig": gen_cfg,
    });
    if !sys_parts.is_empty() {
        payload["systemInstruction"] = json!({
            "parts": [{ "text": sys_parts.join("\n\n") }]
        });
    }
    if !tools.is_empty() {
        let decls: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        payload["tools"] = json!([{ "functionDeclarations": decls }]);
    }

    let preview = build_human_readable_audit_preview(msgs);
    (payload, preview)
}

fn build_human_readable_audit_preview(msgs: &[ChatMessage]) -> String {
    let mut lines = Vec::new();
    for m in msgs.iter().rev().take(4).rev() {
        if m.content.trim().is_empty() && m.tool_calls.is_empty() {
            continue;
        }
        let tag = role_tag_cn(&m.role);
        let snippet: String = m.content.chars().take(420).collect();
        lines.push(format!("{} {}", tag, snippet));
    }
    lines.join("\n")
}

fn role_tag_cn(role: &str) -> &str {
    match role {
        "system" => "[系统上下文]",
        "user" => "[用户]",
        "assistant" => "[模型]",
        "tool" => "[工具回执]",
        other => other,
    }
}

/// 精准聚焦实际发生脱敏替换的消息与文本窗口（绝不再因前 420 字符静态模板截断而造成前后相同）
pub(crate) fn build_focused_airlock_diff_pair(
    raw_msgs: &[ChatMessage],
    masked_msgs: &[ChatMessage],
) -> (String, String) {
    let mut before_parts = Vec::new();
    let mut after_parts = Vec::new();

    for (raw_m, mask_m) in raw_msgs.iter().zip(masked_msgs.iter()) {
        let tag = role_tag_cn(&raw_m.role);
        if raw_m.content != mask_m.content {
            let (b_win, a_win) = extract_diff_centered_window(&raw_m.content, &mask_m.content, 960);
            before_parts.push(format!("{} {}", tag, b_win));
            after_parts.push(format!("{} {}", tag, a_win));
        }
        for (raw_tc, mask_tc) in raw_m.tool_calls.iter().zip(mask_m.tool_calls.iter()) {
            if raw_tc.arguments != mask_tc.arguments {
                let (b_win, a_win) =
                    extract_diff_centered_window(&raw_tc.arguments, &mask_tc.arguments, 480);
                before_parts.push(format!("[工具参数·{}] {}", raw_tc.name, b_win));
                after_parts.push(format!("[工具参数·{}] {}", mask_tc.name, a_win));
            }
        }
    }

    if before_parts.is_empty() {
        // 本次调用确实未命中任何涉密/敏感真值，展示最近用户与工具摘要
        let before = build_human_readable_audit_preview(raw_msgs);
        let after = build_human_readable_audit_preview(masked_msgs);
        (before, after)
    } else {
        (before_parts.join("\n\n"), after_parts.join("\n\n"))
    }
}

fn extract_diff_centered_window(before: &str, after: &str, max_chars: usize) -> (String, String) {
    let b_chars: Vec<char> = before.chars().collect();
    let a_chars: Vec<char> = after.chars().collect();
    let first_diff = b_chars
        .iter()
        .zip(a_chars.iter())
        .position(|(x, y)| x != y)
        .unwrap_or(0);
    let start = first_diff.saturating_sub(56);
    let b_end = (start + max_chars).min(b_chars.len());
    let a_end = (start + max_chars).min(a_chars.len());

    let mut b_out = String::new();
    let mut a_out = String::new();
    if start > 0 {
        b_out.push('…');
        a_out.push('…');
    }
    b_out.extend(&b_chars[start..b_end]);
    a_out.extend(&a_chars[start..a_end]);
    if b_end < b_chars.len() {
        b_out.push('…');
    }
    if a_end < a_chars.len() {
        a_out.push('…');
    }
    (b_out, a_out)
}

/// UTF-8 跨分包安全 SSE 行缓冲器：
/// 在字节层累积完整行（以 ASCII `0x0A` `\n` 为界）后再做 UTF-8 解码，
/// 彻底杜绝 HTTP/TLS 网络分片将 3 字节汉字（如「月份」）腰斩为 `份`（U+FFFD）！
struct SseLineReader {
    buf: Vec<u8>,
}

impl SseLineReader {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(4096),
        }
    }

    fn push_bytes(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    fn next_line(&mut self) -> Option<String> {
        let nl = self.buf.iter().position(|&b| b == b'\n')?;
        let line_bytes: Vec<u8> = self.buf.drain(..=nl).collect();
        let trimmed = match line_bytes.strip_suffix(b"\r\n") {
            Some(s) => s,
            None => line_bytes.strip_suffix(b"\n").unwrap_or(&line_bytes),
        };
        Some(String::from_utf8_lossy(trimmed).into_owned())
    }

    fn flush_remaining(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let rest = std::mem::take(&mut self.buf);
        let trimmed = rest.strip_suffix(b"\r").unwrap_or(&rest);
        let s = String::from_utf8_lossy(trimmed).into_owned();
        if s.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

async fn parse_openai_sse<F>(
    resp: reqwest::Response,
    airlock: &AirlockSession,
    stats: AirlockMaskStats,
    cancel: &AtomicBool,
    on_delta: &mut F,
) -> Result<LlmStreamOutput>
where
    F: FnMut(bool, String),
{
    let mut byte_stream = resp.bytes_stream();
    let mut reader = SseLineReader::new();
    let mut raw_reasoning = String::new();
    let mut raw_content = String::new();
    let mut think_dec = StreamingAirlockDecoder::new();
    let mut content_dec = StreamingAirlockDecoder::new();
    let mut tc_acc: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut saw_done = false;
    let mut saw_finish_reason = false;
    let mut stream_err_msg: Option<String> = None;

    let mut process_line = |line: String| -> (bool, bool) {
        let line = line.trim();
        let Some(data) = line.strip_prefix("data:") else {
            return (false, false);
        };
        let data = data.trim();
        if data.is_empty() {
            return (false, false);
        }
        if data == "[DONE]" {
            return (true, true);
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return (false, false);
        };
        if let Some(err_obj) = v.get("error")
            && !err_obj.is_null()
        {
            let msg = err_obj
                .get("message")
                .and_then(|m| m.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| err_obj.to_string());
            stream_err_msg = Some(msg);
            return (false, false);
        }
        let Some(choice0) = v.get("choices").and_then(|c| c.get(0)) else {
            return (false, false);
        };
        let finished = choice0
            .get("finish_reason")
            .and_then(|x| x.as_str())
            .is_some_and(|s| !s.is_empty());
        let Some(delta) = choice0.get("delta") else {
            return (false, finished);
        };

        if let Some(rc) = delta.get("reasoning_content").and_then(|x| x.as_str())
            && !rc.is_empty()
        {
            raw_reasoning.push_str(rc);
            let decoded = think_dec.push_chunk(rc, airlock);
            if !decoded.is_empty() {
                on_delta(true, decoded);
            }
        }
        if let Some(txt) = delta.get("content").and_then(|x| x.as_str())
            && !txt.is_empty()
        {
            raw_content.push_str(txt);
            let decoded = content_dec.push_chunk(txt, airlock);
            if !decoded.is_empty() {
                on_delta(false, decoded);
            }
        }
        if let Some(tcs) = delta.get("tool_calls").and_then(|x| x.as_array()) {
            for tc in tcs {
                let idx = tc.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                let entry = tc_acc
                    .entry(idx)
                    .or_insert_with(|| (format!("call_{}", idx), String::new(), String::new()));
                if let Some(id) = tc.get("id").and_then(|x| x.as_str())
                    && !id.is_empty()
                {
                    entry.0 = id.to_string();
                }
                if let Some(fn_obj) = tc.get("function") {
                    if let Some(nm) = fn_obj.get("name").and_then(|x| x.as_str()) {
                        entry.1.push_str(nm);
                    }
                    if let Some(args) = fn_obj.get("arguments").and_then(|x| x.as_str()) {
                        entry.2.push_str(args);
                    }
                }
            }
        }
        (false, finished)
    };

    while let Some(chunk_res) = byte_stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            bail!("已按用户要求停止生成");
        }
        let bytes = match chunk_res {
            Ok(b) => b,
            Err(e) => {
                // 很多代理/网关在发出 `[DONE]` 或 `finish_reason` 后直接断开 TCP 而不发末尾 0-chunk；
                // 此时数据已 100% 完整，直接平滑收尾，不再误报「读取流式响应中断」！
                if saw_done || saw_finish_reason {
                    break;
                }
                return Err(anyhow!("读取流式响应中断：{}", e));
            }
        };
        reader.push_bytes(&bytes);
        while let Some(line) = reader.next_line() {
            let (d, f) = process_line(line);
            saw_done |= d;
            saw_finish_reason |= f;
        }
        if saw_done {
            break;
        }
    }
    if let Some(tail_line) = reader.flush_remaining() {
        let _ = process_line(tail_line);
    }
    if let Some(err_msg) = stream_err_msg
        && raw_content.is_empty()
        && tc_acc.is_empty()
    {
        bail!("模型流式返回错误：{}", err_msg);
    }

    let tail_r = think_dec.flush(airlock);
    if !tail_r.is_empty() {
        on_delta(true, tail_r);
    }
    let tail_c = content_dec.flush(airlock);
    if !tail_c.is_empty() {
        on_delta(false, tail_c);
    }

    let tool_calls: Vec<ToolCallItem> = tc_acc
        .into_values()
        .filter(|(_, nm, _)| !nm.is_empty())
        .map(|(id, name, raw_args)| ToolCallItem {
            id,
            name,
            arguments: airlock.unmask_inbound(&raw_args),
        })
        .collect();

    Ok(LlmStreamOutput {
        reasoning: airlock.unmask_inbound(&raw_reasoning),
        content: airlock.unmask_inbound(&raw_content),
        tool_calls,
        airlock_stats: stats,
        airlock_diff: None,
    })
}

async fn parse_anthropic_sse<F>(
    resp: reqwest::Response,
    airlock: &AirlockSession,
    stats: AirlockMaskStats,
    cancel: &AtomicBool,
    on_delta: &mut F,
) -> Result<LlmStreamOutput>
where
    F: FnMut(bool, String),
{
    let mut byte_stream = resp.bytes_stream();
    let mut reader = SseLineReader::new();
    let mut raw_reasoning = String::new();
    let mut raw_content = String::new();
    let mut think_dec = StreamingAirlockDecoder::new();
    let mut content_dec = StreamingAirlockDecoder::new();
    let mut tc_acc: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut saw_message_stop = false;
    let mut saw_stop_reason = false;

    let mut process_line = |line: String| -> (bool, bool) {
        let line = line.trim();
        let Some(data) = line.strip_prefix("data:") else {
            return (false, false);
        };
        let Ok(v) = serde_json::from_str::<Value>(data.trim()) else {
            return (false, false);
        };
        let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
        match kind {
            "message_stop" => {
                return (true, true);
            }
            "message_delta" => {
                let stopped = v
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(|s| s.as_str())
                    .is_some_and(|s| !s.is_empty());
                return (false, stopped);
            }
            "content_block_start" => {
                let idx = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                if let Some(cb) = v.get("content_block")
                    && cb.get("type").and_then(|x| x.as_str()) == Some("tool_use")
                {
                    let id = cb
                        .get("id")
                        .and_then(|x| x.as_str())
                        .unwrap_or("tool_0")
                        .to_string();
                    let name = cb
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    tc_acc.insert(idx, (id, name, String::new()));
                }
            }
            "content_block_delta" => {
                let idx = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                if let Some(delta) = v.get("delta") {
                    match delta.get("type").and_then(|x| x.as_str()).unwrap_or("") {
                        "thinking_delta" => {
                            if let Some(t) = delta.get("thinking").and_then(|x| x.as_str()) {
                                raw_reasoning.push_str(t);
                                let d = think_dec.push_chunk(t, airlock);
                                if !d.is_empty() {
                                    on_delta(true, d);
                                }
                            }
                        }
                        "text_delta" => {
                            if let Some(t) = delta.get("text").and_then(|x| x.as_str()) {
                                raw_content.push_str(t);
                                let d = content_dec.push_chunk(t, airlock);
                                if !d.is_empty() {
                                    on_delta(false, d);
                                }
                            }
                        }
                        "input_json_delta" => {
                            if let Some(pj) = delta.get("partial_json").and_then(|x| x.as_str())
                                && let Some(entry) = tc_acc.get_mut(&idx)
                            {
                                entry.2.push_str(pj);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        (false, false)
    };

    while let Some(chunk_res) = byte_stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            bail!("已按用户要求停止生成");
        }
        let bytes = match chunk_res {
            Ok(b) => b,
            Err(e) => {
                if saw_message_stop || saw_stop_reason {
                    break;
                }
                return Err(anyhow!("读取流式响应中断：{}", e));
            }
        };
        reader.push_bytes(&bytes);
        while let Some(line) = reader.next_line() {
            let (ms, sr) = process_line(line);
            saw_message_stop |= ms;
            saw_stop_reason |= sr;
        }
        if saw_message_stop {
            break;
        }
    }
    if let Some(tail_line) = reader.flush_remaining() {
        let _ = process_line(tail_line);
    }

    let tail_r = think_dec.flush(airlock);
    if !tail_r.is_empty() {
        on_delta(true, tail_r);
    }
    let tail_c = content_dec.flush(airlock);
    if !tail_c.is_empty() {
        on_delta(false, tail_c);
    }

    let tool_calls: Vec<ToolCallItem> = tc_acc
        .into_values()
        .filter(|(_, nm, _)| !nm.is_empty())
        .map(|(id, name, raw_args)| ToolCallItem {
            id,
            name,
            arguments: airlock.unmask_inbound(if raw_args.is_empty() { "{}" } else { &raw_args }),
        })
        .collect();

    Ok(LlmStreamOutput {
        reasoning: airlock.unmask_inbound(&raw_reasoning),
        content: airlock.unmask_inbound(&raw_content),
        tool_calls,
        airlock_stats: stats,
        airlock_diff: None,
    })
}

async fn parse_gemini_sse<F>(
    resp: reqwest::Response,
    airlock: &AirlockSession,
    stats: AirlockMaskStats,
    cancel: &AtomicBool,
    on_delta: &mut F,
) -> Result<LlmStreamOutput>
where
    F: FnMut(bool, String),
{
    let mut byte_stream = resp.bytes_stream();
    let mut reader = SseLineReader::new();
    let mut raw_content = String::new();
    let mut content_dec = StreamingAirlockDecoder::new();
    let mut tool_calls = Vec::new();
    let mut tc_seq = 0usize;
    let mut saw_finish_reason = false;

    let mut process_line = |line: String| -> bool {
        let line = line.trim();
        let Some(data) = line.strip_prefix("data:") else {
            return false;
        };
        let Ok(v) = serde_json::from_str::<Value>(data.trim()) else {
            return false;
        };
        let Some(cand0) = v.get("candidates").and_then(|c| c.get(0)) else {
            return false;
        };
        let finished = cand0
            .get("finishReason")
            .and_then(|x| x.as_str())
            .is_some_and(|s| !s.is_empty());
        let Some(parts) = cand0
            .get("content")
            .and_then(|ct| ct.get("parts"))
            .and_then(|p| p.as_array())
        else {
            return finished;
        };
        for part in parts {
            if let Some(txt) = part.get("text").and_then(|x| x.as_str())
                && !txt.is_empty()
            {
                raw_content.push_str(txt);
                let d = content_dec.push_chunk(txt, airlock);
                if !d.is_empty() {
                    on_delta(false, d);
                }
            }
            if let Some(fc) = part.get("functionCall")
                && let Some(nm) = fc.get("name").and_then(|x| x.as_str())
            {
                tc_seq += 1;
                let args_str = fc
                    .get("args")
                    .map(|a| a.to_string())
                    .unwrap_or_else(|| "{}".to_string());
                tool_calls.push(ToolCallItem {
                    id: format!("gemini_call_{}", tc_seq),
                    name: nm.to_string(),
                    arguments: airlock.unmask_inbound(&args_str),
                });
            }
        }
        finished
    };

    while let Some(chunk_res) = byte_stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            bail!("已按用户要求停止生成");
        }
        let bytes = match chunk_res {
            Ok(b) => b,
            Err(e) => {
                if saw_finish_reason {
                    break;
                }
                return Err(anyhow!("读取流式响应中断：{}", e));
            }
        };
        reader.push_bytes(&bytes);
        while let Some(line) = reader.next_line() {
            saw_finish_reason |= process_line(line);
        }
    }
    if let Some(tail_line) = reader.flush_remaining() {
        let _ = process_line(tail_line);
    }

    let tail_c = content_dec.flush(airlock);
    if !tail_c.is_empty() {
        on_delta(false, tail_c);
    }

    Ok(LlmStreamOutput {
        reasoning: String::new(),
        content: airlock.unmask_inbound(&raw_content),
        tool_calls,
        airlock_stats: stats,
        airlock_diff: None,
    })
}

#[cfg(test)]
mod airlock_diff_tests {
    use super::*;
    use crate::airlock::StreamingAirlockDecoder;

    #[test]
    fn focused_airlock_diff_captures_late_tool_secret_rows_and_never_matches_plaintext() {
        let mut airlock = AirlockSession::new(SecurityPosture::PublicAirlock, &[], &[]);
        airlock.register_entities(&[
            ("姓名".into(), "王建国".into()),
            ("住址".into(), "杭州市西湖区文三路199号".into()),
        ]);

        // 模拟真实对话：系统提示词超长（>1000 字符），涉密数据位于尾部 tool 返回消息中
        let long_system = "你是 Aurry 本地数据工作台的智能数据分析助手。".repeat(45);
        let tool_plain = "{\"table\":\"涉密补贴台账\",\"rows\":[\n  [\"王建国\", \"33010619850612341X\", \"13812345678\", \"杭州市西湖区文三路199号\", \"6222021202001234567\"]\n]}".to_string();
        let raw_msgs = vec![
            ChatMessage::system(long_system),
            ChatMessage::user("核对涉密补贴台账中的异常记录"),
            ChatMessage {
                role: "tool".into(),
                content: tool_plain,
                reasoning_content: None,
                tool_calls: Vec::new(),
                tool_call_id: Some("call_1".into()),
                name: Some("execute_sql".into()),
            },
        ];

        let mut masked_msgs = Vec::with_capacity(raw_msgs.len());
        let mut stats = AirlockMaskStats::default();
        for m in &raw_msgs {
            let mc = airlock.mask_outbound(&m.content, &mut stats);
            let mut m2 = m.clone();
            m2.content = mc;
            masked_msgs.push(m2);
        }

        assert!(
            stats.fpe_count + stats.entity_count >= 5,
            "应当命中姓名、身份证、手机、住址、银行卡: {stats:?}"
        );
        let (before, after) = build_focused_airlock_diff_pair(&raw_msgs, &masked_msgs);
        assert_ne!(before, after, "本地明文与出境密文绝不能完全一致");
        assert!(before.contains("王建国"));
        assert!(before.contains("33010619850612341X"));
        assert!(before.contains("13812345678"));
        assert!(!after.contains("王建国"), "出境密文不得泄漏姓名: {after}");
        assert!(
            !after.contains("33010619850612341X"),
            "出境密文不得泄漏身份证: {after}"
        );
        assert!(!after.contains("13812345678"), "出境密文不得泄漏手机号: {after}");
        assert!(
            !after.contains("杭州市西湖区文三路199号"),
            "出境密文不得泄漏住址: {after}"
        );

        // 流式还原 100% 精确一致
        let mut dec = StreamingAirlockDecoder::new();
        let mut restored = String::new();
        for ch in after.chars() {
            let mut buf = [0u8; 4];
            restored.push_str(&dec.push_chunk(ch.encode_utf8(&mut buf), &airlock));
        }
        restored.push_str(&dec.flush(&airlock));
        assert_eq!(restored, before);
    }

    #[test]
    fn sse_line_reader_reassembles_bytewise_split_chinese_utf8_without_fffd() {
        let payload = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"2026年各月份、各省份补贴份额明细表 🚀\"}}]}\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"共计 128 份台账记录\"}}]}\n",
            "data: [DONE]"
        );
        let mut reader = SseLineReader::new();
        let mut lines = Vec::new();
        // 极端逐字节切分（强制把每个 3 字节汉字和 4 字节 Emoji 全部腰斩）
        for &b in payload.as_bytes() {
            reader.push_bytes(&[b]);
            while let Some(line) = reader.next_line() {
                lines.push(line);
            }
        }
        if let Some(tail) = reader.flush_remaining() {
            lines.push(tail);
        }

        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("2026年各月份、各省份补贴份额明细表 🚀"));
        assert!(lines[1].contains("共计 128 份台账记录"));
        assert_eq!(lines[2], "data: [DONE]");
        for l in &lines {
            assert!(
                !l.contains('\u{FFFD}'),
                "逐字节跨包切分绝对不能产生 U+FFFD 非法替代字符: {l}"
            );
        }
    }

    #[test]
    fn llm_probe_parsers_extract_real_context_windows_and_capabilities() {
        // 1. OpenAI / vLLM / OpenRouter `/models`
        let openai_json = serde_json::json!({
            "data": [
                { "id": "deepseek-reasoner", "context_length": 131072, "max_completion_tokens": 16384 },
                { "id": "qwen3-32b-local", "max_model_len": 40960 },
                { "id": "gpt-4o" }
            ]
        });
        let openai_models = parse_openai_models_json(&openai_json, LlmProviderPreset::OpenAi);
        assert_eq!(openai_models.len(), 3);
        assert_eq!(openai_models[0].context_window, Some(131072));
        assert_eq!(openai_models[0].max_output_tokens, Some(16384));
        assert_eq!(openai_models[0].source, "API 实测");
        assert!(openai_models[0].supports_reasoning);
        assert_eq!(openai_models[1].context_window, Some(40960));
        assert_eq!(openai_models[2].context_window, Some(128_000));

        // 2. Ollama `/api/tags` + `/api/show`
        let tags_json = serde_json::json!({
            "models": [
                { "name": "qwen2.5:14b" },
                { "model": "deepseek-r1:32b" }
            ]
        });
        let tags = parse_ollama_tags_json(&tags_json, LlmProviderPreset::Ollama);
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].id, "qwen2.5:14b");
        assert_eq!(tags[1].id, "deepseek-r1:32b");

        let show_json = serde_json::json!({
            "model_info": {
                "qwen2.context_length": 65536
            },
            "capabilities": ["completion", "tools", "thinking"]
        });
        let shown = parse_ollama_show_json("qwen2.5:14b", &show_json, LlmProviderPreset::Ollama);
        assert_eq!(shown.context_window, Some(65536));
        assert_eq!(shown.source, "Ollama 实测");
        assert!(shown.supports_tools);
        assert!(shown.supports_reasoning);

        // 3. Gemini `/v1beta/models`（跳过非 generateContent 模型）
        let gemini_json = serde_json::json!({
            "models": [
                {
                    "name": "models/gemini-2.5-pro",
                    "supportedGenerationMethods": ["generateContent"],
                    "inputTokenLimit": 1048576,
                    "outputTokenLimit": 65536
                },
                {
                    "name": "models/text-embedding-004",
                    "supportedGenerationMethods": ["embedContent"],
                    "inputTokenLimit": 2048
                }
            ]
        });
        let gem = parse_gemini_models_json(&gemini_json, LlmProviderPreset::Gemini);
        assert_eq!(gem.len(), 1);
        assert_eq!(gem[0].id, "gemini-2.5-pro");
        assert_eq!(gem[0].context_window, Some(1_048_576));
        assert_eq!(gem[0].max_output_tokens, Some(65536));
        assert_eq!(gem[0].source, "API 实测");
    }

    #[test]
    fn llm_config_adaptive_context_window_and_history_budget() {
        let mut cfg = LlmConfig::default();
        assert_eq!(cfg.max_output_tokens, 0, "默认不限制单次输出长度");
        cfg.provider = LlmProviderPreset::DeepSeek;
        cfg.model = "deepseek-chat".into();
        cfg.context_window_tokens = 0; // 自动识别
        assert_eq!(cfg.effective_context_window(), 128_000);
        // 历史预算应按真实窗口扣除输出预留后 70% 动态分配，远高于旧版 22K 硬编码
        let auto_budget = cfg.effective_history_token_budget();
        assert!(auto_budget >= 75_000 && auto_budget <= 100_000, "got {auto_budget}");

        // 用户显式指定 32K 时严格遵守上限（扣减输出预留后按 70% 分配）
        cfg.context_window_tokens = 32_768;
        assert_eq!(cfg.effective_context_window(), 32_768);
        let small_budget = cfg.effective_history_token_budget();
        assert!(
            small_budget >= 16_000 && small_budget < 24_000,
            "got {small_budget}"
        );

        // Gemini 1M 模型自动释放百万级上下文 (2^20 = 1,048,576)
        cfg.provider = LlmProviderPreset::Gemini;
        cfg.model = "gemini-2.5-pro".into();
        cfg.context_window_tokens = 0;
        assert_eq!(cfg.effective_context_window(), 1_048_576);
    }

    /// "不限"输出必须显式下发模型原生上限，而不是省略字段（部分网关缺省值偏低）
    #[test]
    fn unlimited_output_sends_model_native_max_explicitly() {
        let mut cfg = LlmConfig::default();
        assert_eq!(cfg.max_output_tokens, 0);

        cfg.provider = LlmProviderPreset::DeepSeek;
        cfg.model = "deepseek-chat".into();
        let (p, _) = build_openai_payload(&cfg, &[ChatMessage::user("hi")], &[]);
        assert_eq!(p["max_tokens"], json!(8_192));

        cfg.model = "deepseek-reasoner".into();
        let (p, _) = build_openai_payload(&cfg, &[ChatMessage::user("hi")], &[]);
        assert_eq!(p["max_tokens"], json!(65_536));

        // OpenAI 推理系列只接受 max_completion_tokens
        cfg.provider = LlmProviderPreset::OpenAi;
        cfg.model = "o3-mini".into();
        let (p, _) = build_openai_payload(&cfg, &[ChatMessage::user("hi")], &[]);
        assert!(p.get("max_tokens").is_none());
        assert_eq!(p["max_completion_tokens"], json!(32_768));

        // 用户手动指定时严格使用手动值
        cfg.max_output_tokens = 4_000;
        let (p, _) = build_openai_payload(&cfg, &[ChatMessage::user("hi")], &[]);
        assert_eq!(p["max_completion_tokens"], json!(4_000));

        // Gemini 显式下发 maxOutputTokens
        cfg.max_output_tokens = 0;
        cfg.provider = LlmProviderPreset::Gemini;
        cfg.model = "gemini-2.5-pro".into();
        let (p, _) = build_gemini_payload(&cfg, &[ChatMessage::user("hi")], &[]);
        assert_eq!(p["generationConfig"]["maxOutputTokens"], json!(65_536));
    }
}
