//! 大模型端点连通测试与多协议模型能力探测（OpenAI / Ollama / Gemini / Anthropic）。

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use aurry_core::KernelHandle;
use aurry_proto::{
    LlmConfig, LlmProbeReport, LlmProviderPreset, LlmWireFormat, ProbedModelInfo, SecurityPosture,
    format_token_count_short, infer_model_capabilities,
};
use serde_json::{Value, json};

use crate::airlock::{AirlockSession, check_endpoint_network_gate};
use crate::llm::{ChatMessage, stream_llm_with_airlock};

/// 偏好设置页「一键连通测试」（完整经过第一道网络铁闸与第四道出境记录，返回毫秒耗时）
pub async fn test_llm_connectivity(
    config: &LlmConfig,
    api_key: Option<&str>,
    posture: SecurityPosture,
    kernel: &KernelHandle,
) -> Result<(String, u64)> {
    let started = Instant::now();
    let cancel = AtomicBool::new(false);
    let cancel_token = tokio_util::sync::CancellationToken::new();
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
        &cancel_token,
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
    if is_ollama_endpoint(config)
        && !active_id.is_empty()
        && let Some(ol_info) =
            probe_ollama_model_detail(&client, base, &active_id, config.provider).await
    {
        active_model = ol_info.clone();
        if let Some(slot) = available_models
            .iter_mut()
            .find(|m| m.id.eq_ignore_ascii_case(&active_id))
        {
            *slot = ol_info;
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
            .filter(|n| (1024..=4_000_000).contains(n))
            .map(|n| n as u32);
        let api_out = item
            .get("max_completion_tokens")
            .or_else(|| item.get("max_output_tokens"))
            .or_else(|| {
                item.get("top_provider")
                    .and_then(|tp| tp.get("max_completion_tokens"))
            })
            .and_then(|v| v.as_u64())
            .filter(|n| (256..=500_000).contains(n))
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
            .filter(|n| (1024..=8_000_000).contains(n))
        {
            info.context_window = Some(in_lim as u32);
            info.source = "API 实测".to_string();
        }
        if let Some(out_lim) = item
            .get("outputTokenLimit")
            .and_then(|v| v.as_u64())
            .filter(|n| (256..=500_000).contains(n))
        {
            info.max_output_tokens = Some(out_lim as u32);
        }
        out.push(info);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurry_proto::LlmProviderPreset;

    #[test]
    fn llm_probe_parsers_extract_real_context_windows_and_capabilities() {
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
}

