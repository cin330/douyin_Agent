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
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(180))
            .build()
            .unwrap_or_default();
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

    async fn send_with_downgrade(
        &self,
        messages: &[ChatMessage],
        opts: &ChatOptions,
        stream: bool,
    ) -> Result<reqwest::Response> {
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
                .map_err(|e| translate_reqwest_error(&e, &base_url))?;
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
            return Err(translate_status_error(
                status.as_u16(),
                &body,
                &self.cfg.model,
            ));
        }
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

    /// 流式对话（SSE），同时支持正文增量与 OpenAI `tool_calls` 增量解析。
    /// 若服务端直接返回非流式 `application/json`（部分中转站带 tools 时会忽略 stream），也会自动兼容解析。
    pub async fn stream_chat_turn<F>(
        &self,
        messages: &[ChatMessage],
        opts: ChatOptions,
        cancel: Option<CancellationToken>,
        mut on_delta: F,
    ) -> Result<StreamTurn>
    where
        F: FnMut(&str),
    {
        let resp = self.send_with_downgrade(messages, &opts, true).await?;
        let is_json = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));

        if is_json {
            let val: Value = resp
                .json()
                .await
                .map_err(|e| CoreError::Llm(format!("解析模型响应失败：{}", e)))?;
            let mut turn = StreamTurn::default();
            if let Some(u) = TokenUsage::from_json(&val) {
                turn.usage = Some(u);
            }
            if let Some(c) = val
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
            {
                if !c.is_empty() {
                    turn.content.push_str(c);
                    on_delta(c);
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
            return Ok(turn);
        }

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut turn = StreamTurn::default();
        let mut tc_map: BTreeMap<usize, ToolCall> = BTreeMap::new();

        loop {
            let next_chunk = if let Some(ref token) = cancel {
                tokio::select! {
                    _ = token.cancelled() => return Err(CoreError::Cancelled),
                    item = stream.next() => item,
                }
            } else {
                stream.next().await
            };

            let Some(chunk_res) = next_chunk else {
                break;
            };
            let bytes = chunk_res.map_err(|e| {
                translate_reqwest_error(&e, &normalize_base_url(&self.cfg.base_url))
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
                    turn.tool_calls = finalize_tool_calls(tc_map);
                    return Ok(turn);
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
                                on_delta(content);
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

        turn.tool_calls = finalize_tool_calls(tc_map);
        Ok(turn)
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
}
