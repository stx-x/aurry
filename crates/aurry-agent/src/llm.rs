use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use aurry_core::{KernelEvent, KernelHandle};
use aurry_proto::{
    AirlockDiffReport, AirlockDiffSegment, AirlockTokenMapping, LlmConfig, LlmWireFormat,
    SecurityPosture,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

pub use crate::llm_probe::{probe_llm_endpoint_and_models, test_llm_connectivity};
use crate::llm_wire::{build_human_readable_audit_preview, role_tag_cn};
use crate::airlock::{
    AirlockMaskStats, AirlockSession, StreamingAirlockDecoder, build_diff_segment,
    check_endpoint_network_gate,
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
    cancel_token: &CancellationToken,
    mut on_delta: F,
) -> Result<LlmStreamOutput>
where
    F: FnMut(bool, String),
{
    let adapter = crate::llm_wire::wire_adapter_for(config.effective_wire_format());
    let endpoint = adapter.stream_endpoint(config);

    // ── 第一道铁闸：双域网络物理隔离与内网 CIDR 白名单硬核校验 ──
    if let Err(err) = check_endpoint_network_gate(&endpoint, posture, &config.intranet_cidr_whitelist)
    {
        let reason = format!("{}", err);
        let provider_lbl = config.provider.label_cn().to_string();
        let model_owned = config.model.clone();
        let endpoint_owned = endpoint.clone();
        let reason_owned = reason.clone();
        let kernel_evt = kernel.clone();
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
                kernel_evt.emit_event(KernelEvent::AuditAppended);
            },
            false,
        );
        return Err(err);
    }

    if config.active_requires_api_key() && api_key.is_none_or(|k| k.trim().is_empty()) {
        bail!(
            "尚未配置「{}」的 API Key，请先在右上角偏好设置中填写密钥后重试",
            config.active_display_name()
        );
    }

    // ── 第二 & 三道铁闸：全量出境消息经 FF1 + Aho-Corasick 零真值加密代号化（与单元边界预脱敏幂等衔接） ──
    let mut outbound_stats = AirlockMaskStats::default();
    let masked_msgs: Vec<ChatMessage> = messages
        .iter()
        .map(|m| ChatMessage {
            role: m.role.clone(),
            content: airlock.mask_outbound(&m.content, &mut outbound_stats),
            reasoning_content: m
                .reasoning_content
                .as_ref()
                .map(|r| airlock.mask_outbound(r, &mut outbound_stats)),
            tool_calls: m
                .tool_calls
                .iter()
                .map(|tc| ToolCallItem {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    arguments: airlock.mask_outbound(&tc.arguments, &mut outbound_stats),
                })
                .collect(),
            tool_call_id: m.tool_call_id.clone(),
            name: m.name.clone(),
        })
        .collect();

    // 汇总本次实际出境载荷中受保护的全部 FF1 密文与实体代号次数（含单元边界预脱敏）
    let mut wire_stats = AirlockMaskStats::default();
    for m in &masked_msgs {
        let c = airlock.count_masked_tokens_in_text(&m.content);
        wire_stats.fpe_count += c.fpe_count;
        wire_stats.entity_count += c.entity_count;
        for tc in &m.tool_calls {
            let ct = airlock.count_masked_tokens_in_text(&tc.arguments);
            wire_stats.fpe_count += ct.fpe_count;
            wire_stats.entity_count += ct.entity_count;
        }
    }
    let stats = AirlockMaskStats {
        fpe_count: outbound_stats.fpe_count.max(wire_stats.fpe_count),
        entity_count: outbound_stats.entity_count.max(wire_stats.entity_count),
    };

    // 仅在内存中为「脱敏对照」重建本地明文视口（绝不发往网络，绝不写入磁盘审计表）
    let local_plain_msgs: Vec<ChatMessage> = if airlock.is_enabled() {
        masked_msgs
            .iter()
            .map(|m| ChatMessage {
                role: m.role.clone(),
                content: airlock.unmask_inbound(&m.content),
                reasoning_content: None,
                tool_calls: m
                    .tool_calls
                    .iter()
                    .map(|tc| ToolCallItem {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        arguments: airlock.unmask_inbound(&tc.arguments),
                    })
                    .collect(),
                tool_call_id: m.tool_call_id.clone(),
                name: m.name.clone(),
            })
            .collect()
    } else {
        messages.to_vec()
    };

    let diff_mappings: Vec<AirlockTokenMapping> = airlock
        .snapshot_mappings()
        .into_iter()
        .filter(|m| {
            masked_msgs.iter().any(|msg| {
                msg.content.contains(&m.masked)
                    || msg
                        .tool_calls
                        .iter()
                        .any(|tc| tc.arguments.contains(&m.masked))
            })
        })
        .collect();
    let (before_preview, after_preview, segments) =
        build_focused_airlock_diff_segments(&local_plain_msgs, &masked_msgs, &diff_mappings);
    let (body, _fallback_preview) = adapter.build_payload(config, &masked_msgs, tools);
    let preview_str = after_preview.clone();
    let diff_report = AirlockDiffReport {
        before_preview,
        after_preview,
        fpe_count: stats.fpe_count,
        entity_count: stats.entity_count,
        mappings: diff_mappings,
        posture,
        segments,
    };

    // ── 第四道铁闸：异步写入 SHA-256 防篡改出境审计链（不阻塞 LLM 请求热路径） ──
    {
        let provider_lbl = config.provider.label_cn().to_string();
        let model_owned = config.model.clone();
        let endpoint_owned = endpoint.clone();
        let preview_owned = preview_str.clone();
        let fpe_n = stats.fpe_count;
        let ent_n = stats.entity_count;
        let kernel_evt = kernel.clone();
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
                kernel_evt.emit_event(KernelEvent::AuditAppended);
            },
            false,
        );
    }

    let mut last_err: Option<anyhow::Error> = None;
    let max_attempts = 3usize;
    for attempt in 0..max_attempts {
        if cancel.load(Ordering::Relaxed) || cancel_token.is_cancelled() {
            bail!("已按用户要求制止生成");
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

        let mut req = adapter.prepare_request(&client, &endpoint, api_key);

        req = req.json(&body);
        let send_res = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                bail!("已按用户要求制止生成");
            }
            r = req.send() => r,
        };
        let resp = match send_res {
            Ok(r) => r,
            Err(e) => {
                let err = anyhow!("连接模型接口失败（{}）：{}", config.provider.label_cn(), e);
                if attempt + 1 < max_attempts
                    && !cancel.load(Ordering::Relaxed)
                    && !cancel_token.is_cancelled()
                {
                    last_err = Some(err);
                    sleep_cancellable(500 * (attempt as u64 + 1), cancel_token).await?;
                    continue;
                }
                return Err(err);
            }
        };

        if !resp.status().is_success() {
            let code = resp.status();
            let err_body = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => bail!("已按用户要求制止生成"),
                t = resp.text() => t.unwrap_or_default(),
            };
            let brief: String = err_body.chars().take(360).collect();
            let err = anyhow!("模型接口返回错误 HTTP {}：{}", code.as_u16(), brief);
            // 仅对 429 / 502 / 503 / 504 临时网关抖动自动退避重试
            let retryable_status = matches!(code.as_u16(), 429 | 502 | 503 | 504);
            if retryable_status
                && attempt + 1 < max_attempts
                && !cancel.load(Ordering::Relaxed)
                && !cancel_token.is_cancelled()
            {
                last_err = Some(err);
                sleep_cancellable(700 * (attempt as u64 + 1), cancel_token).await?;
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
                parse_openai_sse(resp, airlock, stats.clone(), cancel, cancel_token, &mut tracked_delta).await
            }
            LlmWireFormat::Anthropic => {
                parse_anthropic_sse(resp, airlock, stats.clone(), cancel, cancel_token, &mut tracked_delta).await
            }
            LlmWireFormat::Gemini => {
                parse_gemini_sse(resp, airlock, stats.clone(), cancel, cancel_token, &mut tracked_delta).await
            }
        };

        match parse_res {
            Ok(mut out) => {
                out.airlock_diff = Some(diff_report);
                return Ok(out);
            }
            Err(e) => {
                // 若尚未吐出任何首字且非用户主动取消，自动切换 HTTP/1.1 透明重连，彻底消除偶发流中断
                if !emitted_any
                    && !cancel.load(Ordering::Relaxed)
                    && !cancel_token.is_cancelled()
                    && attempt + 1 < max_attempts
                {
                    last_err = Some(e);
                    sleep_cancellable(600 * (attempt as u64 + 1), cancel_token).await?;
                    continue;
                }
                return Err(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow!("连接模型接口失败")))
}

async fn sleep_cancellable(ms: u64, cancel_token: &CancellationToken) -> Result<()> {
    tokio::select! {
        biased;
        _ = cancel_token.cancelled() => bail!("已按用户要求制止生成"),
        _ = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
    }
}

/// 统一驱动 OpenAI / Anthropic / Gemini 三大 SSE 字节流（零重复样板，0ms 响应 CancellationToken 制止）
async fn drive_sse_stream<F>(
    resp: reqwest::Response,
    cancel: &AtomicBool,
    cancel_token: &CancellationToken,
    mut on_line: F,
) -> Result<()>
where
    F: FnMut(String) -> (bool, bool),
{
    let mut reader = SseLineReader::new();
    let mut byte_stream = resp.bytes_stream();
    let mut saw_done = false;
    let mut saw_finish = false;

    loop {
        if cancel.load(Ordering::Relaxed) || cancel_token.is_cancelled() {
            bail!("已按用户要求制止生成");
        }
        let next_item = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => bail!("已按用户要求制止生成"),
            item = byte_stream.next() => item,
        };
        let Some(chunk_res) = next_item else {
            break;
        };
        if cancel.load(Ordering::Relaxed) || cancel_token.is_cancelled() {
            bail!("已按用户要求制止生成");
        }
        let bytes = match chunk_res {
            Ok(b) => b,
            Err(e) => {
                if saw_done || saw_finish {
                    break;
                }
                return Err(anyhow!("读取流式响应中断：{}", e));
            }
        };
        reader.push_bytes(&bytes);
        while let Some(line) = reader.next_line() {
            let (d, f) = on_line(line);
            saw_done |= d;
            saw_finish |= f;
        }
        if saw_done {
            break;
        }
    }
    if let Some(tail_line) = reader.flush_remaining() {
        let _ = on_line(tail_line);
    }
    Ok(())
}

/// 同步构建焦点脱敏 Diff 片段（仅选取实际发生映射或最近若干轮）
pub(crate) fn build_focused_airlock_diff_segments(
    raw_msgs: &[ChatMessage],
    masked_msgs: &[ChatMessage],
    mappings: &[AirlockTokenMapping],
) -> (String, String, Vec<AirlockDiffSegment>) {
    const MAX_SEGMENTS: usize = 6;
    const MSG_WINDOW_CHARS: usize = 380;
    const ARGS_WINDOW_CHARS: usize = 240;

    let mut raw_segments: Vec<(String, String, String)> = Vec::new();
    for (raw_m, mask_m) in raw_msgs.iter().zip(masked_msgs.iter()) {
        let base_tag = match (raw_m.role.as_str(), raw_m.name.as_deref()) {
            ("tool", Some(tn)) => format!("工具回执 · {}", tn),
            _ => role_tag_cn(&raw_m.role)
                .trim_matches(['[', ']'])
                .to_string(),
        };
        if raw_m.content != mask_m.content {
            let (b_win, a_win) =
                extract_diff_centered_window(&raw_m.content, &mask_m.content, MSG_WINDOW_CHARS);
            raw_segments.push((base_tag, b_win, a_win));
        }
        for (raw_tc, mask_tc) in raw_m.tool_calls.iter().zip(mask_m.tool_calls.iter()) {
            if raw_tc.arguments != mask_tc.arguments {
                let (b_win, a_win) = extract_diff_centered_window(
                    &raw_tc.arguments,
                    &mask_tc.arguments,
                    ARGS_WINDOW_CHARS,
                );
                raw_segments.push((format!("工具参数 · {}", raw_tc.name), b_win, a_win));
            }
        }
    }

    // 仅保留最新 6 段高价值变更窗口，彻底根除多轮长对话下脱敏对照膨胀与渲染卡顿
    if raw_segments.len() > MAX_SEGMENTS {
        let drop_n = raw_segments.len() - MAX_SEGMENTS;
        raw_segments.drain(0..drop_n);
    }

    if raw_segments.is_empty() {
        let before = build_human_readable_audit_preview(raw_msgs);
        let after = build_human_readable_audit_preview(masked_msgs);
        let segs = if before.trim().is_empty() {
            Vec::new()
        } else {
            vec![build_diff_segment(
                "最近出境摘要",
                before.clone(),
                after.clone(),
                mappings,
            )]
        };
        (before, after, segs)
    } else {
        let before = raw_segments
            .iter()
            .map(|(tag, b, _)| format!("[{}] {}", tag, b))
            .collect::<Vec<_>>()
            .join("\n\n");
        let after = raw_segments
            .iter()
            .map(|(tag, _, a)| format!("[{}] {}", tag, a))
            .collect::<Vec<_>>()
            .join("\n\n");
        let segs = raw_segments
            .into_iter()
            .map(|(tag, b, a)| build_diff_segment(tag, b, a, mappings))
            .collect();
        (before, after, segs)
    }
}

#[cfg(test)]
pub(crate) fn build_focused_airlock_diff_pair(
    raw_msgs: &[ChatMessage],
    masked_msgs: &[ChatMessage],
) -> (String, String) {
    let (b, a, _) = build_focused_airlock_diff_segments(raw_msgs, masked_msgs, &[]);
    (b, a)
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
    cancel_token: &CancellationToken,
    on_delta: &mut F,
) -> Result<LlmStreamOutput>
where
    F: FnMut(bool, String),
{
    let mut raw_reasoning = String::new();
    let mut raw_content = String::new();
    let mut think_dec = StreamingAirlockDecoder::new();
    let mut content_dec = StreamingAirlockDecoder::new();
    let mut tc_acc: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut stream_err_msg: Option<String> = None;

    let process_line = |line: String| -> (bool, bool) {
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

    drive_sse_stream(resp, cancel, cancel_token, process_line).await?;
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
    cancel_token: &CancellationToken,
    on_delta: &mut F,
) -> Result<LlmStreamOutput>
where
    F: FnMut(bool, String),
{
    let mut raw_reasoning = String::new();
    let mut raw_content = String::new();
    let mut think_dec = StreamingAirlockDecoder::new();
    let mut content_dec = StreamingAirlockDecoder::new();
    let mut tc_acc: BTreeMap<usize, (String, String, String)> = BTreeMap::new();

    let process_line = |line: String| -> (bool, bool) {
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

    drive_sse_stream(resp, cancel, cancel_token, process_line).await?;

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
    cancel_token: &CancellationToken,
    on_delta: &mut F,
) -> Result<LlmStreamOutput>
where
    F: FnMut(bool, String),
{
    let mut raw_content = String::new();
    let mut content_dec = StreamingAirlockDecoder::new();
    let mut tool_calls = Vec::new();
    let mut tc_seq = 0usize;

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

    drive_sse_stream(resp, cancel, cancel_token, |line| (false, process_line(line))).await?;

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
    use aurry_proto::LlmProviderPreset;
    use serde_json::json;
    use crate::airlock::StreamingAirlockDecoder;
    use crate::llm_probe::{parse_gemini_models_json, parse_ollama_show_json, parse_ollama_tags_json, parse_openai_models_json};
    use crate::llm_wire::{build_anthropic_payload, build_gemini_payload, build_openai_payload, wire_adapter_for};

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

        // Anthropic 显式下发原生上限 + 协议适配器端点路由校验
        cfg.provider = LlmProviderPreset::Anthropic;
        cfg.base_url = "https://api.anthropic.com/v1/".into();
        cfg.model = "claude-sonnet-4-20250514".into();
        let adapter = wire_adapter_for(LlmWireFormat::Anthropic);
        assert_eq!(adapter.stream_endpoint(&cfg), "https://api.anthropic.com/v1/messages");
        let (ap, _) = build_anthropic_payload(&cfg, &[ChatMessage::user("hi")], &[]);
        assert!(ap["max_tokens"].as_u64().unwrap() >= 32_768);
    }
}
