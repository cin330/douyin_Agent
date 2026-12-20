//! 大模型服务商预设、地址规范化、思考开关参数与模型列表发现（与原 `core/providers.py` 一致）。

use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderPreset {
    pub name: &'static str,
    pub base_url: &'static str,
    pub model: &'static str,
    pub site: &'static str,
    pub note: &'static str,
}

pub const PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        name: "DeepSeek（推荐）",
        base_url: "https://api.deepseek.com",
        model: "deepseek-flash",
        site: "https://platform.deepseek.com",
        note: "便宜，中文好，新用户先用这个",
    },
    ProviderPreset {
        name: "通义千问（阿里云百炼）",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        model: "qwen-plus",
        site: "https://bailian.console.aliyun.com",
        note: "qwen-plus 性价比高；新账号有免费额度",
    },
    ProviderPreset {
        name: "智谱 GLM",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        model: "",
        site: "https://open.bigmodel.cn",
        note: "名字带 flash 的模型便宜或免费",
    },
    ProviderPreset {
        name: "Kimi（月之暗面）",
        base_url: "https://api.moonshot.cn/v1",
        model: "",
        site: "https://platform.moonshot.cn",
        note: "",
    },
    ProviderPreset {
        name: "豆包（火山方舟）",
        base_url: "https://ark.cn-beijing.volces.com/api/v3",
        model: "",
        site: "https://console.volcengine.com/ark",
        note: "模型要先在方舟控制台里开通才能调用",
    },
    ProviderPreset {
        name: "本地 Ollama（数据不出电脑）",
        base_url: "http://localhost:11434/v1",
        model: "",
        site: "https://ollama.com",
        note: "先装好 Ollama 并下载模型，不需要 Key；电脑配置低的话回答会很慢",
    },
];

pub fn normalize_base_url(raw: &str) -> String {
    let mut url = raw.trim().trim_end_matches('/').to_string();
    for suffix in ["/chat/completions", "/completions", "/models"] {
        if url.to_ascii_lowercase().ends_with(suffix) {
            let new_len = url.len() - suffix.len();
            url.truncate(new_len);
            url = url.trim_end_matches('/').to_string();
        }
    }
    if !url.is_empty() && !url.contains("://") {
        url = format!("https://{}", url);
    }
    url
}

pub fn candidates(raw: &str) -> Vec<String> {
    let url = normalize_base_url(raw);
    if url.is_empty() {
        return Vec::new();
    }
    if let Ok(parsed) = Url::parse(&url) {
        if parsed.path().is_empty() || parsed.path() == "/" {
            return vec![url.clone(), format!("{}/v1", url)];
        }
    }
    vec![url]
}

fn host_of(base_url: &str) -> String {
    Url::parse(&normalize_base_url(base_url))
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_ascii_lowercase()))
        .unwrap_or_default()
}

fn host_matches(host: &str, domains: &[&str]) -> bool {
    domains
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{}", d)))
}

/// 按厂商域名返回关闭/开启思考模式的附加请求字段；未知中转站返回空。
pub fn thinking_params(base_url: &str, on: bool) -> Map<String, Value> {
    let host = host_of(base_url);
    let mut out = Map::new();
    if host_matches(&host, &["deepseek.com", "bigmodel.cn", "volces.com"]) {
        out.insert(
            "thinking".to_string(),
            json!({ "type": if on { "enabled" } else { "disabled" } }),
        );
    } else if host_matches(&host, &["aliyuncs.com", "siliconflow.cn", "siliconflow.com"]) {
        out.insert("enable_thinking".to_string(), Value::Bool(on));
    }
    out
}

#[derive(Deserialize)]
struct ModelsResp {
    data: Option<Vec<ModelEntry>>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

/// 请求 `/models` 接口列出可用模型名。
pub async fn list_models(base_url: &str, api_key: &str) -> Result<Vec<String>> {
    list_models_with_network(base_url, api_key, &crate::config::NetworkConfig::default()).await
}

/// 按统一网络代理配置请求 `/models` 接口列出可用模型名。
pub async fn list_models_with_network(
    base_url: &str,
    api_key: &str,
    net: &crate::config::NetworkConfig,
) -> Result<Vec<String>> {
    let normalized = normalize_base_url(base_url);
    let url = format!("{}/models", normalized);
    let key = if api_key.trim().is_empty() {
        "not-needed"
    } else {
        api_key.trim()
    };
    let client = crate::net::build_http_client(net, std::time::Duration::from_secs(30))
        .map_err(|e| CoreError::Llm(e.to_user_message()))?;

    let resp = client
        .get(&url)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|e| crate::llm::translate_reqwest_error(&e, &normalized))?;

    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(CoreError::Llm(
            "这个地址列不出模型：可能地址不对，也可能对方不支持列出模型，那样的话直接填模型名"
                .to_string(),
        ));
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(crate::llm::translate_status_error(
            status.as_u16(),
            &body,
            "",
        ));
    }

    let parsed: ModelsResp = resp
        .json()
        .await
        .map_err(|e| CoreError::Llm(format!("解析模型列表失败：{}", e)))?;
    let ids: BTreeSet<String> = parsed
        .data
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.id)
        .filter(|id| !id.is_empty())
        .collect();
    Ok(ids.into_iter().collect())
}

/// 获取模型列表，若只填了域名会自动尝试补 `/v1`。
pub async fn find_models(base_url: &str, api_key: &str) -> Result<(String, Vec<String>)> {
    find_models_with_network(base_url, api_key, &crate::config::NetworkConfig::default()).await
}

pub async fn find_models_with_network(
    base_url: &str,
    api_key: &str,
    net: &crate::config::NetworkConfig,
) -> Result<(String, Vec<String>)> {
    let cands = candidates(base_url);
    if cands.is_empty() {
        return Err(CoreError::Llm("请先填写大模型接口地址".to_string()));
    }
    let mut errors = Vec::new();
    for url in cands {
        match list_models_with_network(&url, api_key, net).await {
            Ok(models) => return Ok((url, models)),
            Err(e) => errors.push(e),
        }
    }
    // 优先返回非 404 的错误（例如 /v1 地址对了但 Key 错）
    if let Some(err) = errors
        .iter()
        .find(|e| !e.to_string().contains("这个地址列不出模型"))
    {
        return Err(CoreError::Llm(err.to_string()));
    }
    Err(errors
        .into_iter()
        .next()
        .unwrap_or_else(|| CoreError::Llm("获取模型列表失败".to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_normalization_and_thinking_params_match_python() {
        assert_eq!(
            normalize_base_url("api.deepseek.com/chat/completions/"),
            "https://api.deepseek.com"
        );
        assert_eq!(
            candidates("https://relay.example.com"),
            vec![
                "https://relay.example.com".to_string(),
                "https://relay.example.com/v1".to_string()
            ]
        );
        assert!(thinking_params("https://api.deepseek.com", false).contains_key("thinking"));
        assert!(
            thinking_params("https://dashscope.aliyuncs.com/compatible-mode/v1", false)
                .contains_key("enable_thinking")
        );
        assert!(thinking_params("https://relay.example.com/v1", false).is_empty());
    }
}
