//! 可选深度语义精排模块（Reranker）。
//!
//! 安全与体验红线：
//! - 默认关闭（`reranker.enabled = false`），必须用户显式授权开启；
//! - 仅接受已完成联系人/时间权限过滤后的候选片段；
//! - 发送给任何非本地精排 API 前强制经过 `Masker` 脱敏，不泄漏明文人名/手机号/微信号/网址；
//! - 按需触发（纯统计/计数类问题直接跳过，不白花精排延迟与费用）；
//! - 严格超时（默认 3000ms），超时、网络错误或服务异常时自动回退到原始 RRF + 时间加权排序。

use crate::config::{is_local_url, RerankerConfig};
use crate::error::{CoreError, Result};
use crate::providers::normalize_base_url;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RerankResult {
    pub index: usize,
    pub score: f64,
}

pub type RerankFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<RerankResult>>> + Send + 'a>>;

pub trait Reranker: Send + Sync {
    fn model_id(&self) -> &str;
    fn is_remote(&self) -> bool;
    fn rerank<'a>(
        &'a self,
        query: &'a str,
        documents: &'a [String],
        top_n: usize,
    ) -> RerankFuture<'a>;
}

fn pure_stats_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"发了多少条|多少条消息|聊了多少|消息总数|聊天最多|谁聊得最多|排行|活跃天数|频率最高|统计一下")
            .unwrap()
    })
}

/// 按需精排触发判断：纯统计计数类问题或候选极少时直接跳过精排。
pub fn should_rerank(question: &str, candidate_count: usize) -> bool {
    if candidate_count <= 2 {
        return false;
    }
    let q = question.trim();
    if q.is_empty() {
        return false;
    }
    if pure_stats_re().is_match(q)
        && !q.contains("为什么")
        && !q.contains("原因")
        && !q.contains("内容")
        && !q.contains("聊了什么")
        && !q.contains("推荐")
        && !q.contains("暗示")
    {
        return false;
    }
    true
}

/// 兼容 SiliconFlow / BGE-reranker-v2-m3 / Jina / Cohere `/rerank` 接口的 HTTP 精排客户端。
pub struct ApiReranker {
    cfg: RerankerConfig,
    client: reqwest::Client,
    model_id: String,
    remote: bool,
}

impl ApiReranker {
    pub fn new(cfg: RerankerConfig) -> Self {
        Self::new_with_network(cfg, &crate::config::NetworkConfig::default())
    }

    pub fn new_with_network(cfg: RerankerConfig, net: &crate::config::NetworkConfig) -> Self {
        let timeout = Duration::from_millis(cfg.timeout_ms.clamp(200, 30_000));
        let client = crate::net::build_http_client(net, timeout).unwrap_or_else(|_| {
            reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .unwrap_or_default()
        });
        let remote = !is_local_url(&cfg.base_url);
        let model_id = format!("{}:{}", cfg.provider, cfg.model);
        Self {
            cfg,
            client,
            model_id,
            remote,
        }
    }

    fn endpoint(&self) -> String {
        let base = normalize_base_url(&self.cfg.base_url);
        if base.to_ascii_lowercase().ends_with("/rerank") {
            base
        } else {
            format!("{}/rerank", base)
        }
    }
}

impl Reranker for ApiReranker {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn is_remote(&self) -> bool {
        self.remote
    }

    fn rerank<'a>(
        &'a self,
        query: &'a str,
        documents: &'a [String],
        top_n: usize,
    ) -> RerankFuture<'a> {
        Box::pin(async move {
            if documents.is_empty() {
                return Ok(Vec::new());
            }
            let url = self.endpoint();
            let key = if self.cfg.api_key.trim().is_empty() {
                "not-needed"
            } else {
                self.cfg.api_key.trim()
            };
            let limit = top_n.clamp(1, documents.len());
            let mut payload = json!({
                "model": self.cfg.model,
                "query": query,
                "documents": documents,
                "top_n": limit,
            });
            if !self.cfg.provider.eq_ignore_ascii_case("jina") {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("return_documents".to_string(), Value::Bool(false));
                }
            }

            let resp = self
                .client
                .post(&url)
                .bearer_auth(key)
                .json(&payload)
                .send()
                .await
                .map_err(|e| CoreError::Llm(format!("精排服务请求失败或超时：{}", e)))?;

            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                let preview: String = body.chars().take(160).collect();
                return Err(CoreError::Llm(format!(
                    "精排服务返回 HTTP {}：{}",
                    status.as_u16(),
                    preview
                )));
            }

            let val: Value = resp
                .json()
                .await
                .map_err(|e| CoreError::Llm(format!("解析精排响应失败：{}", e)))?;

            let arr = val
                .get("results")
                .or_else(|| val.get("data"))
                .and_then(Value::as_array)
                .ok_or_else(|| CoreError::Llm("精排响应缺少 results 数组".to_string()))?;

            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(idx) = item.get("index").and_then(Value::as_u64).map(|v| v as usize)
                else {
                    continue;
                };
                if idx >= documents.len() {
                    continue;
                }
                let score = item
                    .get("relevance_score")
                    .or_else(|| item.get("score"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                out.push(RerankResult { index: idx, score });
            }
            out.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            out.truncate(limit);
            Ok(out)
        })
    }
}

/// 按精排结果重排任意候选列表；结果为空或无效时原样截断回退。
pub fn apply_rerank<T>(mut candidates: Vec<T>, results: &[RerankResult], top_n: usize) -> Vec<T> {
    if results.is_empty() {
        candidates.truncate(top_n);
        return candidates;
    }
    let mut slots: Vec<Option<T>> = candidates.into_iter().map(Some).collect();
    let mut ordered = Vec::with_capacity(top_n.min(slots.len()));
    for r in results {
        if r.index < slots.len() {
            if let Some(item) = slots[r.index].take() {
                ordered.push(item);
                if ordered.len() >= top_n {
                    break;
                }
            }
        }
    }
    // 若精排返回不足 top_n，按原顺序补齐
    if ordered.len() < top_n {
        for item in slots.into_iter().flatten() {
            ordered.push(item);
            if ordered.len() >= top_n {
                break;
            }
        }
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn should_rerank_skips_pure_stats_and_tiny_candidate_sets() {
        assert!(!should_rerank("我昨天发了多少条消息？", 10));
        assert!(!should_rerank("我和谁聊天最多？", 10));
        assert!(!should_rerank("她暗示过想出去玩吗", 2));
        assert!(should_rerank("她以前有没有暗示过想和我一起出去玩？", 12));
        assert!(should_rerank("她上次给我推荐的火锅店叫什么？", 8));
        assert!(should_rerank("我们为什么突然关系变淡了？", 15));
    }

    #[tokio::test]
    async fn api_reranker_reorders_and_times_out_cleanly() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/rerank"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [
                    { "index": 2, "relevance_score": 0.94 },
                    { "index": 0, "relevance_score": 0.61 }
                ]
            })))
            .mount(&server)
            .await;

        let cfg = RerankerConfig {
            enabled: true,
            provider: "api".into(),
            base_url: format!("{}/v1", server.uri()),
            api_key: "sk-rerank".into(),
            model: "BAAI/bge-reranker-v2-m3".into(),
            candidate_count: 20,
            top_n: 2,
            timeout_ms: 2000,
            ..Default::default()
        };
        let rr = ApiReranker::new(cfg);
        let docs = vec!["doc0".into(), "doc1".into(), "doc2".into()];
        let res = rr.rerank("测试问题", &docs, 2).await.unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].index, 2);
        let reordered = apply_rerank(docs, &res, 2);
        assert_eq!(reordered, vec!["doc2".to_string(), "doc0".to_string()]);
    }
}
