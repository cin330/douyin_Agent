//! OpenAI 兼容大模型客户端（基于 `reqwest` + SSE 流式解析 + Tool Calling + 可选参数 400 自动降级重试）。

use crate::config::LlmConfig;
use crate::error::{CoreError, Result};
use crate::providers::{normalize_base_url, thinking_params};
use futures::StreamExt;
use regex::Regex;
use reqwest::header::CONTENT_TYPE;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FunctionDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolDef {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionDef,
}

impl ToolDef {
    pub fn function(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: Value,
    ) -> Self {
        Self {
            kind: "function".to_string(),
            function: FunctionDef {
                name: name.into(),
                description: description.into(),
                parameters,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: Some(content.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(content.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: Some(content.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }
    pub fn assistant_tool_calls(
        content: Option<String>,
        reasoning_content: Option<String>,
        tool_calls: Vec<ToolCall>,
    ) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.filter(|s| !s.is_empty()),
            reasoning_content: reasoning_content.filter(|s| !s.is_empty()),
            tool_calls: Some(tool_calls),
            tool_call_id: None,
            name: None,
        }
    }
    pub fn tool(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(content.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

impl TokenUsage {
    pub fn from_json(val: &Value) -> Option<Self> {
        let u = val.get("usage")?.as_object()?;
        let prompt = u
            .get("prompt_tokens")
            .or_else(|| u.get("input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let completion = u
            .get("completion_tokens")
            .or_else(|| u.get("output_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total = u
            .get("total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(prompt.saturating_add(completion));
        if prompt == 0 && completion == 0 && total == 0 {
            return None;
        }
        Some(Self {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: total,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChatResponse {
    pub content: String,
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Clone, Default)]
pub struct StreamTurn {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    pub usage: Option<TokenUsage>,
}

pub const MAX_STREAM_RETRIES: usize = 3;
pub const CONTINUATION_PROMPT: &str =
    "上一段回复在传输中被中断，请严格从中断处接着往下写，不要重复已输出内容。";

#[derive(Debug, Clone, Copy)]
pub struct StreamRetryPolicy {
    pub max_retries: usize,
    pub base_delay_ms: u64,
}

impl Default for StreamRetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: MAX_STREAM_RETRIES,
            base_delay_ms: 300,
        }
    }
}

impl StreamRetryPolicy {
    /// 指数退避 + 轻量抖动，避免多请求同时雪崩重试。
    pub fn delay_for_attempt(&self, attempt: usize) -> Duration {
        let exp = 1u64.checked_shl(attempt.min(6) as u32).unwrap_or(64);
        let base = self.base_delay_ms.saturating_mul(exp);
        let jitter_span = (self.base_delay_ms / 2).max(1);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        let jitter = nanos % jitter_span;
        Duration::from_millis(base.saturating_add(jitter))
    }
}

/// 区分「账户余额/额度不足」（不可重试）与临时限流（可重试）。
pub fn is_insufficient_balance(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "insufficient_quota",
        "insufficient_balance",
        "insufficient balance",
        "quota exceeded",
        "exceeded your current quota",
        "out of credits",
        "credit balance",
        "billing_not_active",
        "余额不足",
        "额度不足",
        "额度已用完",
        "欠费",
    ];
    KEYWORDS.iter().any(|k| lower.contains(k) || body.contains(k))
}

/// 判定 HTTP 状态码是否属于可重试的瞬时故障（408 超时 / 非余额不足的 429 / 5xx）。
pub fn is_retryable_status(status: StatusCode, body: &str) -> bool {
    let code = status.as_u16();
    if code == 408 || (500..=599).contains(&code) {
        return true;
    }
    if code == 429 {
        return !is_insufficient_balance(body);
    }
    false
}

/// 构造流式断线续写消息链（`addContinuation`）：
/// 若中断前已推送部分正文 `carried`，将已生成片段作为 assistant 消息并附续写指令。
pub fn build_continuation_messages(
    base_messages: &[ChatMessage],
    carried: &str,
) -> Vec<ChatMessage> {
    if carried.is_empty() {
        return base_messages.to_vec();
    }
    let mut next = base_messages.to_vec();
    next.push(ChatMessage::assistant(carried.to_string()));
    next.push(ChatMessage::user(CONTINUATION_PROMPT));
    next
}

struct StreamAttemptError {
    err: CoreError,
    retryable: bool,
}

fn merge_usage(acc: Option<TokenUsage>, incoming: Option<TokenUsage>) -> Option<TokenUsage> {
    match (acc, incoming) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => Some(TokenUsage {
            prompt_tokens: a.prompt_tokens.saturating_add(b.prompt_tokens),
            completion_tokens: a.completion_tokens.saturating_add(b.completion_tokens),
            total_tokens: a.total_tokens.saturating_add(b.total_tokens),
        }),
    }
}

pub fn translate_reqwest_error(e: &reqwest::Error, base_url: &str) -> CoreError {
    if e.is_timeout() {
        CoreError::Llm("模型服务响应超时，请稍后再试".to_string())
    } else if e.is_connect() {
        CoreError::Llm(format!("连不上模型服务（{}），请检查网络和接口地址", base_url))
    } else {
        CoreError::Llm(format!("网络请求失败：{}", e))
    }
}

pub fn translate_status_error(status: u16, body: &str, model: &str) -> CoreError {
    match status {
        401 => CoreError::Llm("API Key 不对或已失效，请在「初始配置」里重新填写".to_string()),
        403 => CoreError::Llm(
            "没有权限调用这个模型：检查账号状态，有的服务商要先在控制台里开通模型".to_string(),
        ),
        404 => CoreError::Llm(format!(
            "找不到模型「{}」或接口地址不对：在「初始配置」点「获取模型列表」挑一个，并检查接口地址",
            model
        )),
        429 => CoreError::Llm(
            "请求太频繁或账户余额不足：检查余额；用中转站或免费额度的话，在「初始配置 → 高级」里把同时请求数调小"
                .to_string(),
        ),
        _ => {
            let preview: String = body.chars().take(200).collect();
            CoreError::Llm(format!("模型服务返回错误 {}：{}", status, preview))
        }
    }
}

const OPTIONAL_PARAMS: &[(&str, &[&str])] = &[
    (
        "response_format",
        &["response_format", "json_object", "json mode", "json_schema"],
    ),
    (
        "tools",
        &[
            "tools",
            "tool_choice",
            "function_call",
            "function calling",
            "does not support tools",
            "not support tool",
        ],
    ),
    ("stream_options", &["stream_options", "include_usage"]),
    ("extra_body", &["thinking", "enable_thinking"]),
    ("temperature", &["temperature"]),
    ("max_tokens", &["max_tokens"]),
];

fn rejected_param(status: StatusCode, body: &str, active_keys: &HashSet<&str>) -> Option<&'static str> {
    if status != StatusCode::BAD_REQUEST && status != StatusCode::UNPROCESSABLE_ENTITY {
        return None;
    }
    let lower = body.to_ascii_lowercase();
    for &(param, words) in OPTIONAL_PARAMS {
        if active_keys.contains(param) && words.iter().any(|w| lower.contains(w)) {
            return Some(param);
        }
    }
    None
}

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^```(?:json)?\s*|\s*```$").unwrap())
}

/// 解析模型返回的 JSON 对象（自动剥离 ```json 代码块）。
pub fn parse_json(raw: &str) -> Result<Map<String, Value>> {
    let cleaned = fence_re().replace_all(raw.trim(), "").trim().to_string();
    let parsed: Value = match serde_json::from_str(&cleaned) {
        Ok(v) => v,
        Err(_) => {
            let Some(start) = cleaned.find('{') else {
                return Err(CoreError::Llm("模型没有按要求返回 JSON".to_string()));
            };
            let Some(end) = cleaned.rfind('}') else {
                return Err(CoreError::Llm("模型没有按要求返回 JSON".to_string()));
            };
            if end <= start {
                return Err(CoreError::Llm("模型没有按要求返回 JSON".to_string()));
            }
            serde_json::from_str(&cleaned[start..=end])
                .map_err(|_| CoreError::Llm("模型没有按要求返回 JSON".to_string()))?
        }
    };
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(CoreError::Llm("模型返回的 JSON 不是对象".to_string())),
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChatOptions {
    pub max_tokens: Option<u32>,
    pub json_mode: bool,
    pub temperature: Option<f32>,
    pub tools: Option<Vec<ToolDef>>,
    pub tool_choice: Option<Value>,
    /// 按任务覆写思考模式开关；为 `None` 时沿用客户端 `cfg.thinking`
    pub thinking: Option<bool>,
}

pub struct LlmClient {
    pub cfg: LlmConfig,
    client: reqwest::Client,
    dropped: Mutex<HashSet<String>>,
}

impl LlmClient {
    pub fn new(cfg: LlmConfig) -> Self {
        Self::new_with_network(cfg, &crate::config::NetworkConfig::default())
    }

    pub fn new_with_network(cfg: LlmConfig, net: &crate::config::NetworkConfig) -> Self {
        let client = crate::net::build_http_client(net, Duration::from_secs(180))
            .unwrap_or_else(|_| {
                reqwest::Client::builder()
                    .timeout(Duration::from_secs(180))
                    .build()
                    .unwrap_or_default()
            });
        Self {
            cfg,
            client,
            dropped: Mutex::new(HashSet::new()),
        }
    }

    pub fn supports_tools(&self) -> bool {
        self.dropped
            .lock()
            .map(|g| !g.contains("tools"))
            .unwrap_or(true)
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", normalize_base_url(&self.cfg.base_url))
    }

    fn api_key(&self) -> &str {
        if self.cfg.api_key.trim().is_empty() {
            "not-needed"
        } else {
            self.cfg.api_key.trim()
        }
    }

    fn build_payload(
        &self,
        messages: &[ChatMessage],
        opts: &ChatOptions,
        stream: bool,
    ) -> (Map<String, Value>, HashSet<&'static str>) {
        let dropped = self.dropped.lock().map(|g| g.clone()).unwrap_or_default();
        let mut body = Map::new();
        let mut active = HashSet::new();

        body.insert("model".into(), Value::String(self.cfg.model.clone()));
        body.insert(
            "messages".into(),
            serde_json::to_value(messages).unwrap_or_else(|_| Value::Array(vec![])),
        );
        if stream {
            body.insert("stream".into(), Value::Bool(true));
            if !dropped.contains("stream_options") {
                body.insert("stream_options".into(), json!({ "include_usage": true }));
                active.insert("stream_options");
            }
        }

        let temp = opts.temperature.unwrap_or(self.cfg.temperature);
        if !dropped.contains("temperature") {
            body.insert("temperature".into(), json!(temp));
            active.insert("temperature");
        }

        if let Some(mt) = opts.max_tokens {
            if dropped.contains("max_tokens") {
                body.insert("max_completion_tokens".into(), json!(mt));
            } else {
                body.insert("max_tokens".into(), json!(mt));
                active.insert("max_tokens");
            }
        }

        if opts.json_mode && !dropped.contains("response_format") {
            body.insert("response_format".into(), json!({ "type": "json_object" }));
            active.insert("response_format");
        }

        if let Some(tools) = &opts.tools {
            if !tools.is_empty() && !dropped.contains("tools") {
                body.insert(
                    "tools".into(),
                    serde_json::to_value(tools).unwrap_or_else(|_| Value::Array(vec![])),
                );
                let tc = opts
                    .tool_choice
                    .clone()
                    .unwrap_or_else(|| Value::String("auto".to_string()));
                body.insert("tool_choice".into(), tc);
                active.insert("tools");
            }
        }

        if !dropped.contains("extra_body") {
            let thinking_on = opts.thinking.unwrap_or(self.cfg.thinking);
            let extra = thinking_params(&self.cfg.base_url, thinking_on);
            if !extra.is_empty() {
                for (k, v) in extra {
                    body.insert(k, v);
                }
                active.insert("extra_body");
            }
        }

        (body, active)
    }

    async fn send_with_downgrade_detailed(
        &self,
        messages: &[ChatMessage],
        opts: &ChatOptions,
        stream: bool,
    ) -> std::result::Result<reqwest::Response, StreamAttemptError> {
        let url = self.endpoint();
        let base_url = normalize_base_url(&self.cfg.base_url);
        loop {
            let (payload, active) = self.build_payload(messages, opts, stream);
            let resp = self
                .client
                .post(&url)
                .bearer_auth(self.api_key())
                .json(&payload)
                .send()
                .await
                .map_err(|e| StreamAttemptError {
                    retryable: e.is_timeout() || e.is_connect() || e.is_body() || e.is_request(),
                    err: translate_reqwest_error(&e, &base_url),
                })?;
            let status = resp.status();
            if status.is_success() {
                return Ok(resp);
            }
            let body = resp.text().await.unwrap_or_default();
            if let Some(param) = rejected_param(status, &body, &active) {
                let inserted = self
                    .dropped
                    .lock()
                    .map(|mut g| g.insert(param.to_string()))
                    .unwrap_or(false);
                if inserted {
                    continue;
                }
            }
            return Err(StreamAttemptError {
                retryable: is_retryable_status(status, &body),
                err: translate_status_error(status.as_u16(), &body, &self.cfg.model),
            });
        }
    }

    async fn send_with_downgrade(
        &self,
        messages: &[ChatMessage],
        opts: &ChatOptions,
        stream: bool,
    ) -> Result<reqwest::Response> {
        self.send_with_downgrade_detailed(messages, opts, stream)
            .await
            .map_err(|e| e.err)
    }

    pub async fn chat_with_usage(
        &self,
        messages: &[ChatMessage],
        opts: ChatOptions,
    ) -> Result<ChatResponse> {
        let resp = self.send_with_downgrade(messages, &opts, false).await?;
        let val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::Llm(format!("解析模型响应失败：{}", e)))?;
        let content = val
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let usage = TokenUsage::from_json(&val);
        Ok(ChatResponse { content, usage })
    }

    pub async fn chat(&self, messages: &[ChatMessage], opts: ChatOptions) -> Result<String> {
        Ok(self.chat_with_usage(messages, opts).await?.content)
    }

    pub async fn chat_json_with_usage(
        &self,
        messages: &[ChatMessage],
        mut opts: ChatOptions,
    ) -> Result<(Map<String, Value>, Option<TokenUsage>)> {
        opts.json_mode = true;
        let resp = self.chat_with_usage(messages, opts).await?;
        let parsed = parse_json(&resp.content)?;
        Ok((parsed, resp.usage))
    }

    pub async fn chat_json(
        &self,
        messages: &[ChatMessage],
        opts: ChatOptions,
    ) -> Result<Map<String, Value>> {
        Ok(self.chat_json_with_usage(messages, opts).await?.0)
    }

    /// 流式对话（SSE），同时支持正文增量、OpenAI `tool_calls` 增量解析、以及断线自动续写重试。
    /// 遇到可重试错误（408/非余额不足 429/5xx/流中途断开）时执行指数退避 + 抖动（最多 3 次），
    /// 若已推送部分正文则追加续写指令无缝拼接。
    pub async fn stream_chat_turn<F>(
        &self,
        messages: &[ChatMessage],
        opts: ChatOptions,
        cancel: Option<CancellationToken>,
        on_delta: F,
    ) -> Result<StreamTurn>
    where
        F: FnMut(&str),
    {
        self.stream_chat_turn_with_policy(
            messages,
            opts,
            cancel,
            StreamRetryPolicy::default(),
            on_delta,
        )
        .await
    }

    /// 可指定重试策略的流式对话入口（便于单元测试快速验证断线续写与退避行为）。
    pub async fn stream_chat_turn_with_policy<F>(
        &self,
        messages: &[ChatMessage],
        opts: ChatOptions,
        cancel: Option<CancellationToken>,
        policy: StreamRetryPolicy,
        mut on_delta: F,
    ) -> Result<StreamTurn>
    where
        F: FnMut(&str),
    {
        let mut combined = StreamTurn::default();
        let mut attempt = 0usize;

        loop {
            if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
                return Err(CoreError::Cancelled);
            }
            let req_messages = build_continuation_messages(messages, &combined.content);
            let mut req_opts = opts.clone();
            // 已经吐出部分正文后再续写时，关闭 tools 让模型专注把被截断的段落写完
            if !combined.content.is_empty() {
                req_opts.tools = None;
                req_opts.tool_choice = None;
            }

            let mut attempt_turn = StreamTurn::default();
            let res = self
                .stream_chat_turn_once(
                    &req_messages,
                    &req_opts,
                    cancel.clone(),
                    &mut attempt_turn,
                    &mut on_delta,
                )
                .await;

            combined.content.push_str(&attempt_turn.content);
            combined.reasoning.push_str(&attempt_turn.reasoning);
            combined.usage = merge_usage(combined.usage.take(), attempt_turn.usage.take());
            if attempt_turn.finish_reason.is_some() {
                combined.finish_reason = attempt_turn.finish_reason.take();
            }
            if !attempt_turn.tool_calls.is_empty() {
                combined.tool_calls = attempt_turn.tool_calls;
            }

            match res {
                Ok(()) => return Ok(combined),
                Err(attempt_err) => {
                    if matches!(attempt_err.err, CoreError::Cancelled) {
                        return Err(CoreError::Cancelled);
                    }
                    if !attempt_err.retryable || attempt >= policy.max_retries {
                        return Err(attempt_err.err);
                    }
                    let delay = policy.delay_for_attempt(attempt);
                    attempt += 1;
                    if let Some(ref token) = cancel {
                        tokio::select! {
                            _ = token.cancelled() => return Err(CoreError::Cancelled),
                            _ = tokio::time::sleep(delay) => {}
                        }
                    } else {
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        }
    }

    async fn stream_chat_turn_once<F>(
        &self,
        messages: &[ChatMessage],
        opts: &ChatOptions,
        cancel: Option<CancellationToken>,
        turn: &mut StreamTurn,
        on_delta: &mut F,
    ) -> std::result::Result<(), StreamAttemptError>
    where
        F: FnMut(&str),
    {
        let resp = self
            .send_with_downgrade_detailed(messages, opts, true)
            .await?;
        let is_json = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));

        if is_json {
            let val: Value = resp.json().await.map_err(|e| StreamAttemptError {
                retryable: false,
                err: CoreError::Llm(format!("解析模型响应失败：{}", e)),
            })?;
            if let Some(u) = TokenUsage::from_json(&val) {
                turn.usage = Some(u);
            }
            if let Some(c) = val
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
            {
                if !c.is_empty() {
                    let (cleaned, inline_calls) = extract_inline_tool_calls(c);
                    turn.content.push_str(&cleaned);
                    if !cleaned.is_empty() {
                        on_delta(&cleaned);
                    }
                    if turn.tool_calls.is_empty() && !inline_calls.is_empty() {
                        turn.tool_calls = inline_calls;
                    }
                }
            }
            if let Some(r) = val
                .pointer("/choices/0/message/reasoning_content")
                .and_then(Value::as_str)
            {
                turn.reasoning.push_str(r);
            }
            if let Some(fr) = val
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
            {
                turn.finish_reason = Some(fr.to_string());
            }
            if let Some(arr) = val
                .pointer("/choices/0/message/tool_calls")
                .and_then(Value::as_array)
            {
                for (i, item) in arr.iter().enumerate() {
                    let name = item
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{}", i));
                    let args = item
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_string();
                    turn.tool_calls.push(ToolCall {
                        id,
                        kind: "function".to_string(),
                        function: FunctionCall {
                            name,
                            arguments: args,
                        },
                    });
                }
            }
            return Ok(());
        }

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut tc_map: BTreeMap<usize, ToolCall> = BTreeMap::new();
        let mut dsml_filter = InlineToolStreamFilter::default();

        loop {
            let next_chunk = if let Some(ref token) = cancel {
                tokio::select! {
                    _ = token.cancelled() => return Err(StreamAttemptError {
                        retryable: false,
                        err: CoreError::Cancelled,
                    }),
                    item = stream.next() => item,
                }
            } else {
                stream.next().await
            };

            let Some(chunk_res) = next_chunk else {
                break;
            };
            let bytes = chunk_res.map_err(|e| StreamAttemptError {
                retryable: true,
                err: translate_reqwest_error(&e, &normalize_base_url(&self.cfg.base_url)),
            })?;
            buf.push_str(&String::from_utf8_lossy(&bytes));

            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..=pos);
                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data == "[DONE]" {
                    let rem = dsml_filter.flush();
                    if !rem.is_empty() {
                        on_delta(&rem);
                    }
                    turn.tool_calls = finalize_tool_calls(tc_map);
                    apply_inline_tool_fallback(&mut turn);
                    return Ok(());
                }
                if let Ok(val) = serde_json::from_str::<Value>(data) {
                    if let Some(u) = TokenUsage::from_json(&val) {
                        turn.usage = Some(u);
                    }
                    if let Some(fr) = val
                        .pointer("/choices/0/finish_reason")
                        .and_then(Value::as_str)
                    {
                        turn.finish_reason = Some(fr.to_string());
                    }
                    if let Some(delta) = val.pointer("/choices/0/delta") {
                        if let Some(r) = delta.get("reasoning_content").and_then(Value::as_str) {
                            turn.reasoning.push_str(r);
                        }
                        if let Some(content) = delta.get("content").and_then(Value::as_str) {
                            if !content.is_empty() {
                                turn.content.push_str(content);
                                let visible = dsml_filter.feed(content);
                                if !visible.is_empty() {
                                    on_delta(&visible);
                                }
                            }
                        }
                        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                            for (pos_i, tc) in calls.iter().enumerate() {
                                let idx = tc
                                    .get("index")
                                    .and_then(Value::as_u64)
                                    .map(|v| v as usize)
                                    .unwrap_or(pos_i);
                                let entry = tc_map.entry(idx).or_insert_with(|| ToolCall {
                                    id: String::new(),
                                    kind: "function".to_string(),
                                    function: FunctionCall::default(),
                                });
                                if let Some(id) = tc.get("id").and_then(Value::as_str) {
                                    if !id.is_empty() {
                                        entry.id = id.to_string();
                                    }
                                }
                                if let Some(k) = tc.get("type").and_then(Value::as_str) {
                                    if !k.is_empty() {
                                        entry.kind = k.to_string();
                                    }
                                }
                                if let Some(func) = tc.get("function") {
                                    if let Some(name) = func.get("name").and_then(Value::as_str) {
                                        if !name.is_empty() {
                                            entry.function.name.push_str(name);
                                        }
                                    }
                                    if let Some(args) =
                                        func.get("arguments").and_then(Value::as_str)
                                    {
                                        entry.function.arguments.push_str(args);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let rem = dsml_filter.flush();
        if !rem.is_empty() {
            on_delta(&rem);
        }
        turn.tool_calls = finalize_tool_calls(tc_map);
        apply_inline_tool_fallback(&mut turn);
        // 若流在未收到 [DONE] 且没有 finish_reason、没有 tool_calls 时提前 EOF 且已吐出部分正文，
        // 判定为传输中断，触发断线自动续写。
        if turn.finish_reason.is_none()
            && turn.tool_calls.is_empty()
            && !turn.content.is_empty()
        {
            return Err(StreamAttemptError {
                retryable: true,
                err: CoreError::Llm("流式响应意外中断，请重试".to_string()),
            });
        }
        Ok(())
    }

    /// 流式对话（SSE），每收到一段文本就回调 `on_delta`，支持 `CancellationToken` 实时中断。
    pub async fn stream_chat<F>(
        &self,
        messages: &[ChatMessage],
        opts: ChatOptions,
        cancel: Option<CancellationToken>,
        on_delta: F,
    ) -> Result<String>
    where
        F: FnMut(&str),
    {
        let turn = self.stream_chat_turn(messages, opts, cancel, on_delta).await?;
        Ok(turn.content)
    }

    /// 快速测试大模型连通性（发送极短请求）。
    pub async fn test_connection(&self) -> Result<String> {
        let reply = self
            .chat(
                &[ChatMessage::user("请回复 OK")],
                ChatOptions {
                    max_tokens: Some(16),
                    json_mode: false,
                    temperature: Some(0.0),
                    ..Default::default()
                },
            )
            .await?;
        Ok(format!(
            "连接成功（模型：{}，返回：{}）",
            self.cfg.model,
            reply.trim().chars().take(24).collect::<String>()
        ))
    }
}

fn finalize_tool_calls(map: BTreeMap<usize, ToolCall>) -> Vec<ToolCall> {
    map.into_iter()
        .filter_map(|(idx, mut tc)| {
            if tc.function.name.trim().is_empty() {
                return None;
            }
            if tc.id.is_empty() {
                tc.id = format!("call_{}", idx);
            }
            if tc.kind.is_empty() {
                tc.kind = "function".to_string();
            }
            if tc.function.arguments.trim().is_empty() {
                tc.function.arguments = "{}".to_string();
            }
            Some(tc)
        })
        .collect()
}

fn dsml_invoke_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?s)<\s*(?:\|\s*\|\s*|｜\s*|\|\s*)DSML(?:\s*\|\s*\||\s*｜|\s*\|)\s*invoke\s+name="([^"]+)"[^>]*>(.*?)</\s*(?:\|\s*\|\s*|｜\s*|\|\s*)DSML(?:\s*\|\s*\||\s*｜|\s*\|)\s*invoke\s*>"#,
        )
        .unwrap()
    })
}

fn dsml_param_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?s)<\s*(?:\|\s*\|\s*|｜\s*|\|\s*)DSML(?:\s*\|\s*\||\s*｜|\s*\|)\s*parameter\s+name="([^"]+)"(?:\s+string="(true|false)")?[^>]*>(.*?)</\s*(?:\|\s*\|\s*|｜\s*|\|\s*)DSML(?:\s*\|\s*\||\s*｜|\s*\|)\s*parameter\s*>"#,
        )
        .unwrap()
    })
}

fn dsml_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?s)<\s*(?:\|\s*\|\s*|｜\s*|\|\s*)DSML(?:\s*\|\s*\||\s*｜|\s*\|)\s*(?:function_)?calls[^>]*>.*?</\s*(?:\|\s*\|\s*|｜\s*|\|\s*)DSML(?:\s*\|\s*\||\s*｜|\s*\|)\s*(?:function_)?calls\s*>"#,
        )
        .unwrap()
    })
}

fn dsml_close_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?s)</\s*(?:(?:\|\s*\|\s*|｜\s*|\|\s*)DSML(?:\s*\|\s*\||\s*｜|\s*\|)\s*(?:function_)?calls|tool_call|function_calls)\s*>"#,
        )
        .unwrap()
    })
}

fn xml_tool_call_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?s)<tool_call>\s*(\{.*?\})\s*</tool_call>"#).unwrap())
}

/// 解析 DeepSeek DSML（如 `< | | DSML | | calls>` / `<｜DSML｜function_calls>`）或 `<tool_call>` 文本泄漏，
/// 返回去除原始标记后的正文与提取出的标准 `ToolCall` 列表。
pub fn extract_inline_tool_calls(content: &str) -> (String, Vec<ToolCall>) {
    if !content.contains("DSML") && !content.contains("<tool_call>") {
        return (content.to_string(), Vec::new());
    }
    let mut calls: Vec<ToolCall> = Vec::new();
    for (idx, cap) in dsml_invoke_re().captures_iter(content).enumerate() {
        let name = cap[1].trim().to_string();
        if name.is_empty() {
            continue;
        }
        let body = &cap[2];
        let mut args = Map::new();
        for pcap in dsml_param_re().captures_iter(body) {
            let pname = pcap[1].trim().to_string();
            let is_str = pcap.get(2).map(|m| m.as_str()) != Some("false");
            let raw_val = pcap[3].trim();
            let val = if !is_str {
                serde_json::from_str::<Value>(raw_val)
                    .unwrap_or_else(|_| Value::String(raw_val.to_string()))
            } else {
                Value::String(raw_val.to_string())
            };
            args.insert(pname, val);
        }
        calls.push(ToolCall {
            id: format!("dsml_call_{}", idx),
            kind: "function".to_string(),
            function: FunctionCall {
                name,
                arguments: Value::Object(args).to_string(),
            },
        });
    }
    if calls.is_empty() {
        for (idx, cap) in xml_tool_call_re().captures_iter(content).enumerate() {
            if let Ok(val) = serde_json::from_str::<Value>(&cap[1]) {
                if let Some(name) = val.get("name").and_then(Value::as_str).filter(|s| !s.is_empty())
                {
                    let arguments = match val.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                        None => "{}".to_string(),
                    };
                    calls.push(ToolCall {
                        id: format!("xml_call_{}", idx),
                        kind: "function".to_string(),
                        function: FunctionCall {
                            name: name.to_string(),
                            arguments,
                        },
                    });
                }
            }
        }
    }
    let cleaned = dsml_block_re().replace_all(content, "");
    let cleaned = dsml_invoke_re().replace_all(&cleaned, "");
    let cleaned = xml_tool_call_re().replace_all(&cleaned, "");
    (cleaned.trim().to_string(), calls)
}

fn apply_inline_tool_fallback(turn: &mut StreamTurn) {
    if !turn.content.contains("DSML") && !turn.content.contains("<tool_call>") {
        return;
    }
    let (cleaned, inline_calls) = extract_inline_tool_calls(&turn.content);
    turn.content = cleaned;
    if turn.tool_calls.is_empty() && !inline_calls.is_empty() {
        turn.tool_calls = inline_calls;
    }
}

/// 流式拦截器：避免 DeepSeek DSML / `<tool_call>` 原始标记在流式传输阶段直接吐给前端界面。
#[derive(Default)]
struct InlineToolStreamFilter {
    pending: String,
    suppressing: bool,
}

impl InlineToolStreamFilter {
    fn feed(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut out = String::new();
        loop {
            if self.suppressing {
                if let Some(m) = dsml_close_re().find(&self.pending) {
                    self.pending.drain(..m.end());
                    self.suppressing = false;
                    continue;
                }
                if self.pending.len() > 96 {
                    let keep_from = self
                        .pending
                        .char_indices()
                        .rev()
                        .nth(48)
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    self.pending.drain(..keep_from);
                }
                break;
            }
            let Some(lt) = self.pending.find('<') else {
                out.push_str(&self.pending);
                self.pending.clear();
                break;
            };
            if lt > 0 {
                out.push_str(&self.pending[..lt]);
                self.pending.drain(..lt);
            }
            let norm: String = self.pending[1..]
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '|' && *c != '｜')
                .take(24)
                .collect();
            if norm.starts_with("DSML")
                || norm.starts_with("tool_call>")
                || norm.starts_with("function_calls>")
            {
                self.suppressing = true;
                continue;
            }
            let maybe_prefix = self.pending.len() < 32
                && ("DSML".starts_with(&norm)
                    || "tool_call>".starts_with(&norm)
                    || "function_calls>".starts_with(&norm));
            if maybe_prefix {
                break;
            }
            out.push('<');
            self.pending.drain(..1);
        }
        out
    }

    fn flush(&mut self) -> String {
        if self.suppressing {
            self.pending.clear();
            self.suppressing = false;
            return String::new();
        }
        let rem = std::mem::take(&mut self.pending);
        if rem.contains("DSML") || rem.contains("<tool_call>") {
            extract_inline_tool_calls(&rem).0
        } else {
            rem
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DowngradeResponder {
        calls: AtomicUsize,
    }

    impl Respond for DowngradeResponder {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            if n == 0 && body.get("response_format").is_some() {
                return ResponseTemplate::new(400).set_body_json(json!({
                    "error": { "message": "response_format json_object is not supported" }
                }));
            }
            ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": "```json\n{\"ok\": true}\n```" } }]
            }))
        }
    }

    #[tokio::test]
    async fn llm_client_downgrades_rejected_params_and_parses_sse() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(DowngradeResponder {
                calls: AtomicUsize::new(0),
            })
            .mount(&server)
            .await;

        let mut cfg = LlmConfig::default();
        cfg.base_url = format!("{}/v1", server.uri());
        cfg.api_key = "sk-fake".to_string();
        cfg.model = "fake-model".to_string();

        let client = LlmClient::new(cfg);
        let obj = client
            .chat_json(&[ChatMessage::user("hi")], ChatOptions::default())
            .await
            .unwrap();
        assert_eq!(obj.get("ok"), Some(&Value::Bool(true)));
        assert!(client.dropped.lock().unwrap().contains("response_format"));
    }

    #[test]
    fn retry_classification_distinguishes_balance_and_transient_errors() {
        assert!(is_retryable_status(StatusCode::REQUEST_TIMEOUT, ""));
        assert!(is_retryable_status(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded"));
        assert!(!is_retryable_status(
            StatusCode::TOO_MANY_REQUESTS,
            "{\"error\":{\"code\":\"insufficient_quota\",\"message\":\"余额不足\"}}"
        ));
        assert!(is_retryable_status(StatusCode::BAD_GATEWAY, "bad gateway"));
        assert!(!is_retryable_status(StatusCode::UNAUTHORIZED, "bad key"));
    }

    #[tokio::test]
    async fn stream_auto_continues_after_midstream_eof_without_repeating() {
        struct InterruptionResponder {
            calls: AtomicUsize,
        }
        impl Respond for InterruptionResponder {
            fn respond(&self, req: &Request) -> ResponseTemplate {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                if n == 0 {
                    // 首段未发 [DONE] 且无 finish_reason，模拟流中途断开
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"第一半句，\"}}]}\n\n",
                        )
                } else {
                    // 第二次请求应携带续写指令与已生成片段
                    let msgs = body["messages"].as_array().unwrap();
                    let last_assistant = &msgs[msgs.len() - 2];
                    let last_user = &msgs[msgs.len() - 1];
                    assert_eq!(last_assistant["role"], "assistant");
                    assert_eq!(last_assistant["content"], "第一半句，");
                    assert_eq!(last_user["role"], "user");
                    assert!(last_user["content"].as_str().unwrap().contains("中断"));
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"接着写完第二半句。\"}}]}\n\ndata: [DONE]\n\n",
                        )
                }
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(InterruptionResponder {
                calls: AtomicUsize::new(0),
            })
            .mount(&server)
            .await;

        let mut cfg = LlmConfig::default();
        cfg.base_url = format!("{}/v1", server.uri());
        cfg.api_key = "sk-fake".to_string();
        cfg.model = "fake-model".to_string();

        let client = LlmClient::new(cfg);
        let mut streamed = String::new();
        let turn = client
            .stream_chat_turn_with_policy(
                &[ChatMessage::user("请写一句完整的话")],
                ChatOptions::default(),
                None,
                StreamRetryPolicy {
                    max_retries: 3,
                    base_delay_ms: 5,
                },
                |d| streamed.push_str(d),
            )
            .await
            .unwrap();
        assert_eq!(streamed, "第一半句，接着写完第二半句。");
        assert_eq!(turn.content, "第一半句，接着写完第二半句。");
    }

    #[tokio::test]
    async fn stream_does_not_retry_insufficient_balance_429() {
        let server = MockServer::start().await;
        let counter = std::sync::Arc::new(AtomicUsize::new(0));
        struct QuotaResponder(std::sync::Arc<AtomicUsize>);
        impl Respond for QuotaResponder {
            fn respond(&self, _req: &Request) -> ResponseTemplate {
                self.0.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(429).set_body_string("{\"error\":{\"message\":\"insufficient_quota: 账户余额不足\"}}")
            }
        }
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(QuotaResponder(counter.clone()))
            .mount(&server)
            .await;

        let mut cfg = LlmConfig::default();
        cfg.base_url = format!("{}/v1", server.uri());
        cfg.api_key = "sk-fake".to_string();
        cfg.model = "fake-model".to_string();
        let client = LlmClient::new(cfg);
        let res = client
            .stream_chat_turn_with_policy(
                &[ChatMessage::user("hi")],
                ChatOptions::default(),
                None,
                StreamRetryPolicy {
                    max_retries: 3,
                    base_delay_ms: 5,
                },
                |_| {},
            )
            .await;
        assert!(res.is_err());
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn parses_and_suppresses_deepseek_dsml_inline_tool_calls() {
        let raw = r#"< | | DSML | | calls>
< | | DSML | | invoke name="get_contact_stats">
< | | DSML | | parameter name="contacts" string="false">["虚构好友"]</ | | DSML | | parameter>
< | | DSML | | parameter name="since_date" string="true">2026-10-20</ | | DSML | | parameter>
< | | DSML | | parameter name="until_date" string="true">2026-11-20</ | | DSML | | parameter>
</ | | DSML | | invoke>
</ | | DSML | | calls>"#;
        let (cleaned, calls) = extract_inline_tool_calls(raw);
        assert!(cleaned.is_empty());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name, "get_contact_stats");
        let parsed: Value = serde_json::from_str(&calls[0].function.arguments).unwrap();
        assert_eq!(parsed["contacts"], json!(["虚构好友"]));
        assert_eq!(parsed["since_date"], "2026-10-20");
        assert_eq!(parsed["until_date"], "2026-11-20");

        let mut filter = InlineToolStreamFilter::default();
        let mut visible = String::new();
        for ch in format!("让我查一下{}", raw).chars() {
            visible.push_str(&filter.feed(&ch.to_string()));
        }
        visible.push_str(&filter.flush());
        assert_eq!(visible, "让我查一下");
    }
}
