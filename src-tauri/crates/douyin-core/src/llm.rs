//! OpenAI 兼容大模型客户端（基于 `reqwest` + SSE 流式解析 + 可选参数 400 自动降级重试）。

use crate::config::LlmConfig;
use crate::error::{CoreError, Result};
use crate::providers::{normalize_base_url, thinking_params};
use futures::StreamExt;
use regex::Regex;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
        }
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
    ("extra_body", &["thinking"]),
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

        if !dropped.contains("extra_body") {
            let extra = thinking_params(&self.cfg.base_url, self.cfg.thinking);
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

    pub async fn chat(&self, messages: &[ChatMessage], opts: ChatOptions) -> Result<String> {
        let resp = self.send_with_downgrade(messages, &opts, false).await?;
        let val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::Llm(format!("解析模型响应失败：{}", e)))?;
        let text = val
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(text)
    }

    pub async fn chat_json(
        &self,
        messages: &[ChatMessage],
        mut opts: ChatOptions,
    ) -> Result<Map<String, Value>> {
        opts.json_mode = true;
        let text = self.chat(messages, opts).await?;
        parse_json(&text)
    }

    /// 流式对话（SSE），每收到一段文本就回调 `on_delta`，支持 `CancellationToken` 实时中断。
    pub async fn stream_chat<F>(
        &self,
        messages: &[ChatMessage],
        opts: ChatOptions,
        cancel: Option<CancellationToken>,
        mut on_delta: F,
    ) -> Result<String>
    where
        F: FnMut(&str),
    {
        let resp = self.send_with_downgrade(messages, &opts, true).await?;
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut full = String::new();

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
                    return Ok(full);
                }
                if let Ok(val) = serde_json::from_str::<Value>(data) {
                    if let Some(delta) = val
                        .pointer("/choices/0/delta/content")
                        .and_then(Value::as_str)
                    {
                        if !delta.is_empty() {
                            full.push_str(delta);
                            on_delta(delta);
                        }
                    }
                }
            }
        }

        Ok(full)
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
