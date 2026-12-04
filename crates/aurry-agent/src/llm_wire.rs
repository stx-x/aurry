//! 大模型线缆协议适配器（LlmWireAdapter）：
//! 按协议统一封装端点拼装、鉴权请求头、能力驱动的请求体组装（输出上限 / 思考预算 / 工具定义）。
//! 新增协议或供应商只需实现 [`LlmWireAdapter`]，无需在流式主循环里散落分支判断。

use aurry_proto::{LlmConfig, LlmProviderPreset, LlmWireFormat, ReasoningEffort};
use serde_json::{Value, json};

use crate::llm::{ChatMessage, ToolDefinition};

pub(crate) trait LlmWireAdapter: Sync {
    /// 构建流式对话端点（不含敏感 query key，用于第一道网络铁闸校验与审计日志）
    fn stream_endpoint(&self, config: &LlmConfig) -> String;

    /// 构建携带协议头与鉴权的 POST 请求
    fn prepare_request(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        api_key: Option<&str>,
    ) -> reqwest::RequestBuilder;

    /// 按模型能力组装请求体（输出上限、推理预算、工具定义）
    fn build_payload(
        &self,
        config: &LlmConfig,
        msgs: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> (Value, String);
}

pub(crate) struct OpenAiWireAdapter;
pub(crate) struct AnthropicWireAdapter;
pub(crate) struct GeminiWireAdapter;

static OPENAI_ADAPTER: OpenAiWireAdapter = OpenAiWireAdapter;
static ANTHROPIC_ADAPTER: AnthropicWireAdapter = AnthropicWireAdapter;
static GEMINI_ADAPTER: GeminiWireAdapter = GeminiWireAdapter;

pub(crate) fn wire_adapter_for(fmt: LlmWireFormat) -> &'static dyn LlmWireAdapter {
    match fmt {
        LlmWireFormat::OpenAiCompat => &OPENAI_ADAPTER,
        LlmWireFormat::Anthropic => &ANTHROPIC_ADAPTER,
        LlmWireFormat::Gemini => &GEMINI_ADAPTER,
    }
}

impl LlmWireAdapter for OpenAiWireAdapter {
    fn stream_endpoint(&self, config: &LlmConfig) -> String {
        let base = config.base_url.trim().trim_end_matches('/');
        format!("{}/chat/completions", base)
    }

    fn prepare_request(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        api_key: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let mut r = client
            .post(endpoint)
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

    fn build_payload(
        &self,
        config: &LlmConfig,
        msgs: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> (Value, String) {
        build_openai_payload(config, msgs, tools)
    }
}

impl LlmWireAdapter for AnthropicWireAdapter {
    fn stream_endpoint(&self, config: &LlmConfig) -> String {
        let base = config.base_url.trim().trim_end_matches('/');
        format!("{}/messages", base)
    }

    fn prepare_request(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        api_key: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let mut r = client
            .post(endpoint)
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

    fn build_payload(
        &self,
        config: &LlmConfig,
        msgs: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> (Value, String) {
        build_anthropic_payload(config, msgs, tools)
    }
}

impl LlmWireAdapter for GeminiWireAdapter {
    fn stream_endpoint(&self, config: &LlmConfig) -> String {
        let base = config.base_url.trim().trim_end_matches('/');
        format!("{}/models/{}:streamGenerateContent?alt=sse", base, config.model.trim())
    }

    fn prepare_request(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        api_key: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let full_url = if let Some(k) = api_key
            && !k.trim().is_empty()
        {
            format!("{}&key={}", endpoint, k.trim())
        } else {
            endpoint.to_string()
        };
        client
            .post(full_url)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header("Cache-Control", "no-cache")
    }

    fn build_payload(
        &self,
        config: &LlmConfig,
        msgs: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> (Value, String) {
        build_gemini_payload(config, msgs, tools)
    }
}

pub(crate) fn build_openai_payload(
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

pub(crate) fn build_anthropic_payload(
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

pub(crate) fn build_gemini_payload(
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

pub(crate) fn build_human_readable_audit_preview(msgs: &[ChatMessage]) -> String {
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

pub(crate) fn role_tag_cn(role: &str) -> &str {
    match role {
        "system" => "[系统上下文]",
        "user" => "[用户]",
        "assistant" => "[模型]",
        "tool" => "[工具回执]",
        other => other,
    }
}
