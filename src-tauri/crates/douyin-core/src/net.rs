//! 统一网络代理客户端构建层（Phase 8.3）。
//!
//! 支持三种代理模式：
//! - `system`（默认）：跟随系统代理环境变量；
//! - `direct`：强制直连，忽略系统代理；
//! - `custom`：使用用户配置的 `http://`、`https://`、`socks5://` 或 `socks5h://` 代理。

use crate::config::NetworkConfig;
use crate::error::{CoreError, Result};
use std::time::Duration;
use url::Url;

pub fn normalize_network_mode(mode: &str) -> Result<String> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "" | "system" => Ok("system".to_string()),
        "direct" => Ok("direct".to_string()),
        "custom" => Ok("custom".to_string()),
        other => Err(CoreError::Config(format!(
            "不支持的网络代理模式 '{}'，仅支持 system（跟随系统）、direct（直连）或 custom（自定义代理）",
            other
        ))),
    }
}

/// 校验自定义代理地址，仅放行 `http://` / `https://` / `socks5://` / `socks5h://`。
pub fn validate_proxy_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Config("自定义代理模式下，代理地址不能为空".to_string()));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| CoreError::Config("代理地址格式无效，请使用如 http://127.0.0.1:7890 或 socks5://127.0.0.1:1080".to_string()))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h") {
        return Err(CoreError::Config(format!(
            "代理协议 '{}' 不受支持，仅允许 http://、https:// 或 socks5://",
            scheme
        )));
    }
    if parsed.host_str().is_none() {
        return Err(CoreError::Config("代理地址缺少主机名或 IP".to_string()));
    }
    Ok(trimmed.to_string())
}

/// 校验完整 `NetworkConfig` 合法性（保存配置前调用）。
pub fn validate_network_config(cfg: &NetworkConfig) -> Result<NetworkConfig> {
    let mode = normalize_network_mode(&cfg.mode)?;
    let proxy_url = if mode == "custom" {
        validate_proxy_url(&cfg.proxy_url)?
    } else {
        cfg.proxy_url.trim().to_string()
    };
    let mut out = cfg.clone();
    out.mode = mode;
    out.proxy_url = proxy_url;
    Ok(out)
}

/// 构造统一遵循 `NetworkConfig` 的 `reqwest::Client`。
pub fn build_http_client(
    net: &NetworkConfig,
    timeout: Duration,
) -> Result<reqwest::Client> {
    build_http_client_with_ua(net, timeout, None)
}

pub fn build_http_client_with_ua(
    net: &NetworkConfig,
    timeout: Duration,
    user_agent: Option<&str>,
) -> Result<reqwest::Client> {
    let mode = normalize_network_mode(&net.mode)?;
    let mut builder = reqwest::Client::builder().timeout(timeout);
    if let Some(ua) = user_agent.map(str::trim).filter(|s| !s.is_empty()) {
        builder = builder.user_agent(ua);
    }
    match mode.as_str() {
        "direct" => {
            builder = builder.no_proxy();
        }
        "custom" => {
            let proxy_url = validate_proxy_url(&net.proxy_url)?;
            let proxy = reqwest::Proxy::all(&proxy_url)
                .map_err(|e| CoreError::Config(format!("无效的代理地址：{}", e)))?;
            builder = builder.proxy(proxy);
        }
        _ => {}
    }
    builder
        .build()
        .map_err(|e| CoreError::Config(format!("初始化网络客户端失败：{}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_proxy_schemes_and_builds_clients() {
        assert!(validate_proxy_url("http://127.0.0.1:7890").is_ok());
        assert!(validate_proxy_url("https://proxy.example.com:8443").is_ok());
        assert!(validate_proxy_url("socks5://127.0.0.1:1080").is_ok());
        assert!(validate_proxy_url("socks5h://127.0.0.1:1080").is_ok());

        assert!(validate_proxy_url("").is_err());
        assert!(validate_proxy_url("ftp://127.0.0.1:21").is_err());
        assert!(validate_proxy_url("file:///etc/passwd").is_err());
        assert!(validate_proxy_url("127.0.0.1:7890").is_err());

        for mode in ["system", "direct"] {
            let cfg = NetworkConfig {
                mode: mode.into(),
                proxy_url: String::new(),
                ..Default::default()
            };
            assert!(build_http_client(&cfg, Duration::from_secs(10)).is_ok());
        }

        let custom = NetworkConfig {
            mode: "custom".into(),
            proxy_url: "socks5://127.0.0.1:1080".into(),
            ..Default::default()
        };
        assert!(build_http_client(&custom, Duration::from_secs(10)).is_ok());
    }
}
