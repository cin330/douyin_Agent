//! 版本检查与更新指引（基于 GitHub Releases API，严格只读且仅在用户主动触发时联网）。
//!
//! - 不上传任何聊天数据、配置或设备标识；
//! - 仅向 `https://api.github.com/repos/<owner>/<repo>/releases/latest` 发起只读 GET 请求；
//! - 校验外链与下载地址仅允许 `https://` 及受信任的 GitHub 发布域名。

use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_GITHUB_REPO: &str = "cin330/douyin_Agent";
pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";
pub const DEFAULT_RELEASES_URL: &str = "https://github.com/cin330/douyin_Agent/releases";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAsset {
    pub name: String,
    pub size: u64,
    pub download_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub published_at: Option<String>,
    pub installer_asset: Option<ReleaseAsset>,
    pub checked_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

/// 解析 `v0.2.1` / `0.2.1` / `0.3.0-beta.1` 等语义化版本号。
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (
            c,
            if p.trim().is_empty() {
                None
            } else {
                Some(p.trim().to_string())
            },
        ),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

/// 比较 `latest` 是否严格高于 `current`（同主/次/修订号时，正式版高于预发布版）。
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (parse_semver(current), parse_semver(latest)) else {
        return false;
    };
    let cur_num = (cur.major, cur.minor, cur.patch);
    let lat_num = (lat.major, lat.minor, lat.patch);
    if lat_num != cur_num {
        return lat_num > cur_num;
    }
    match (cur.pre, lat.pre) {
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (Some(a), Some(b)) => b > a,
        (None, None) => false,
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn is_safe_https_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    parsed.scheme() == "https" && parsed.host_str().is_some()
}

/// 校验允许由系统浏览器打开的发布页/下载链接，仅放行本项目 GitHub 域名及 Release 资产域名。
pub fn validate_release_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed)
        .map_err(|_| CoreError::Config("无效的更新链接地址".to_string()))?;
    if parsed.scheme() != "https" {
        return Err(CoreError::Config("出于安全考虑，仅支持打开 HTTPS 更新链接".to_string()));
    }
    let host = parsed
        .host_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let allowed = if host == "github.com" {
        let path_lower = parsed.path().to_ascii_lowercase();
        path_lower.starts_with("/cin330/douyin_agent")
    } else {
        host == "objects.githubusercontent.com"
            || host == "release-assets.githubusercontent.com"
            || host == "github-releases.githubusercontent.com"
    };
    if !allowed {
        return Err(CoreError::Config(
            "该链接不属于栖语官方 GitHub 发布域名，已拒绝打开".to_string(),
        ));
    }
    Ok(parsed.to_string())
}

/// 使用系统默认浏览器打开经过白名单校验的官方发布或下载链接。
pub fn open_external_release_url(raw: &str) -> Result<()> {
    let safe_url = validate_release_url(raw)?;
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer.exe");
        c.arg(&safe_url);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(&safe_url);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(&safe_url);
        c
    };
    cmd.spawn()
        .map_err(|e| CoreError::Task(format!("无法拉起系统浏览器打开链接：{}", e)))?;
    Ok(())
}

fn pick_installer_asset(assets: &[Value]) -> Option<ReleaseAsset> {
    let parsed: Vec<ReleaseAsset> = assets
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let name = obj.get("name")?.as_str()?.trim().to_string();
            let download_url = obj
                .get("browser_download_url")?
                .as_str()?
                .trim()
                .to_string();
            if name.is_empty() || !is_safe_https_url(&download_url) {
                return None;
            }
            let size = obj.get("size").and_then(Value::as_u64).unwrap_or(0);
            Some(ReleaseAsset {
                name,
                size,
                download_url,
            })
        })
        .collect();

    // 优先选择 Windows NSIS 安装包（*-setup.exe），排除独立 CLI 可执行文件
    parsed
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with("-setup.exe"))
        .or_else(|| {
            parsed.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                (lower.ends_with(".exe") || lower.ends_with(".msi"))
                    && !lower.contains("douyin-agent-rs")
            })
        })
        .cloned()
}

/// 查询 GitHub Releases 最新版本并与当前版本进行语义化比较。
pub async fn check_for_updates(
    api_base_override: Option<&str>,
    repo_override: Option<&str>,
    current_version_override: Option<&str>,
) -> Result<UpdateCheckResult> {
    let current = current_version_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(CURRENT_VERSION)
        .trim_start_matches(['v', 'V'])
        .to_string();
    let repo = repo_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GITHUB_REPO);
    let api_base = api_base_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GITHUB_API_BASE)
        .trim_end_matches('/');
    let url = format!("{}/repos/{}/releases/latest", api_base, repo);
    let fallback_release_url = format!("https://github.com/{}/releases", repo);
    let checked_at = now_secs();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(format!("qiyu-desktop/{}", current))
        .build()
        .map_err(|e| CoreError::Task(format!("初始化更新检查客户端失败：{}", e)))?;

    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| {
            CoreError::Task(format!(
                "无法连接到更新服务器（GitHub Releases），请检查网络或代理设置后重试：{}",
                e
            ))
        })?;

    let status = resp.status();
    if status.as_u16() == 404 {
        return Ok(UpdateCheckResult {
            current_version: current.clone(),
            latest_version: current,
            has_update: false,
            release_name: "暂无正式发布版".to_string(),
            release_notes: "当前仓库尚未发布带标签的正式 Release，可前往发布页查看最新构建。".to_string(),
            release_url: fallback_release_url,
            published_at: None,
            installer_asset: None,
            checked_at,
        });
    }
    if status.as_u16() == 403 || status.as_u16() == 429 {
        return Err(CoreError::Task(
            "GitHub 接口访问频率受限，请稍后再试，或直接打开 Releases 页面查看。".to_string(),
        ));
    }
    if !status.is_success() {
        return Err(CoreError::Task(format!(
            "检查更新失败：服务器返回 HTTP {}，请稍后重试。",
            status.as_u16()
        )));
    }

    let body: Value = resp
        .json()
        .await
        .map_err(|e| CoreError::Task(format!("解析更新信息失败：{}", e)))?;

    let raw_tag = body
        .get("tag_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let latest = if raw_tag.is_empty() {
        current.clone()
    } else {
        raw_tag.trim_start_matches(['v', 'V']).to_string()
    };
    let has_update = is_newer_version(&current, &latest);

    let release_name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("栖语 v{}", latest));
    let release_notes = body
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let release_url = body
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| is_safe_https_url(u))
        .map(str::to_string)
        .unwrap_or(fallback_release_url);
    let published_at = body
        .get("published_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let installer_asset = body
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|arr| pick_installer_asset(arr));

    Ok(UpdateCheckResult {
        current_version: current,
        latest_version: latest,
        has_update,
        release_name,
        release_notes,
        release_url,
        published_at,
        installer_asset,
        checked_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease() {
        assert!(is_newer_version("0.2.0", "v0.2.1"));
        assert!(is_newer_version("0.2.0", "0.3.0"));
        assert!(is_newer_version("0.2.0-beta.1", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer_version("0.2.1", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "invalid"));
    }

    #[test]
    fn release_url_validation_allows_only_official_https_hosts() {
        assert!(validate_release_url("https://github.com/cin330/douyin_Agent/releases").is_ok());
        assert!(
            validate_release_url(
                "https://github.com/cin330/douyin_Agent/releases/download/v0.3.0/qiyu_0.3.0_x64-setup.exe"
            )
            .is_ok()
        );
        assert!(validate_release_url("https://objects.githubusercontent.com/some-asset").is_ok());
        assert!(validate_release_url("http://github.com/cin330/douyin_Agent/releases").is_err());
        assert!(validate_release_url("https://github.com/other/repo/releases").is_err());
        assert!(validate_release_url("https://evil.example.com/setup.exe").is_err());
    }

    #[tokio::test]
    async fn check_for_updates_detects_newer_release_and_picks_setup_exe() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/cin330/douyin_Agent/releases/latest"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "tag_name": "v0.3.0",
                "name": "栖语 v0.3.0",
                "body": "- 新增检查更新与公告弹框\n- 跨平台人物合并",
                "html_url": "https://github.com/cin330/douyin_Agent/releases/tag/v0.3.0",
                "published_at": "2026-12-21T10:00:00Z",
                "assets": [
                    {
                        "name": "douyin-agent-rs-windows-x86_64.exe",
                        "size": 12000000,
                        "browser_download_url": "https://github.com/cin330/douyin_Agent/releases/download/v0.3.0/douyin-agent-rs-windows-x86_64.exe"
                    },
                    {
                        "name": "qiyu_0.3.0_x64-setup.exe",
                        "size": 85000000,
                        "browser_download_url": "https://github.com/cin330/douyin_Agent/releases/download/v0.3.0/qiyu_0.3.0_x64-setup.exe"
                    }
                ]
            })))
            .mount(&server)
            .await;

        let res = check_for_updates(Some(&server.uri()), None, Some("0.2.0"))
            .await
            .unwrap();
        assert!(res.has_update);
        assert_eq!(res.current_version, "0.2.0");
        assert_eq!(res.latest_version, "0.3.0");
        assert_eq!(res.release_name, "栖语 v0.3.0");
        assert!(res.release_notes.contains("检查更新"));
        let asset = res.installer_asset.expect("should pick setup.exe");
        assert_eq!(asset.name, "qiyu_0.3.0_x64-setup.exe");
        assert_eq!(asset.size, 85_000_000);
    }

    #[tokio::test]
    async fn check_for_updates_handles_up_to_date_and_404_gracefully() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/cin330/douyin_Agent/releases/latest"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let res = check_for_updates(Some(&server.uri()), None, Some("0.2.0"))
            .await
            .unwrap();
        assert!(!res.has_update);
        assert_eq!(res.latest_version, "0.2.0");
        assert_eq!(res.release_url, DEFAULT_RELEASES_URL);
    }
}
