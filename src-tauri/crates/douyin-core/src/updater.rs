//! 版本检查与更新指引（基于 GitHub Releases API，严格只读且仅在用户主动触发时联网）。
//!
//! - 不上传任何聊天数据、配置或设备标识；
//! - 仅向 `https://api.github.com/repos/<owner>/<repo>/releases/latest` 发起只读 GET 请求；
//! - 校验外链与下载地址仅允许 `https://` 及受信任的 GitHub 发布域名。

use crate::config::{NetworkConfig, Paths, UpdaterConfig};
use crate::error::{CoreError, Result};
use crate::net;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum_asset: Option<ReleaseAsset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    pub checked_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: f64,
    pub source_label: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDownloadResult {
    pub file_path: String,
    pub file_name: String,
    pub bytes: u64,
    pub sha256: String,
    pub verified: bool,
    pub source_label: String,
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
        path_lower == "/cin330"
            || path_lower == "/cin330/"
            || path_lower == "/cin330/douyin_agent"
            || path_lower.starts_with("/cin330/douyin_agent/")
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

fn pick_checksum_asset(assets: &[Value]) -> Option<ReleaseAsset> {
    assets.iter().find_map(|item| {
        let obj = item.as_object()?;
        let name = obj.get("name")?.as_str()?.trim().to_string();
        if !name.eq_ignore_ascii_case("SHA256SUMS.txt")
            && !name.eq_ignore_ascii_case("SHA256SUMS")
        {
            return None;
        }
        let download_url = obj
            .get("browser_download_url")?
            .as_str()?
            .trim()
            .to_string();
        if !is_safe_https_url(&download_url) {
            return None;
        }
        let size = obj.get("size").and_then(Value::as_u64).unwrap_or(0);
        Some(ReleaseAsset {
            name,
            size,
            download_url,
        })
    })
}

/// 解析标准 `SHA256SUMS.txt`（支持 `<hash>  <filename>` 或 `<hash> *<filename>` 格式）。
pub fn parse_sha256sums(content: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(hash_raw) = parts.next() else {
            continue;
        };
        let Some(name_raw) = parts.next() else {
            continue;
        };
        let hash = hash_raw.trim().to_ascii_lowercase();
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let name = name_raw.trim().trim_start_matches('*').trim();
        if !name.is_empty() {
            map.insert(name.to_string(), hash);
        }
    }
    map
}

/// 流式计算文件 SHA-256 十六进制摘要。
pub fn compute_file_sha256(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 校验本地文件是否匹配期望的 SHA-256 哈希。
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CoreError::Config("期望的 SHA-256 校验值格式无效".to_string()));
    }
    let actual = compute_file_sha256(path)?;
    if actual != expected {
        return Err(CoreError::Task(format!(
            "安装包 SHA-256 校验失败（期望 {}，实际 {}），已阻止运行并删除文件",
            &expected[..12],
            &actual[..12]
        )));
    }
    Ok(actual)
}

/// 校验并规范化国内 GitHub 加速镜像前缀（仅允许 `https://`）。
pub fn normalize_mirror_prefix(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed)
        .map_err(|_| CoreError::Config(format!("无效的镜像地址：{}", raw)))?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return Err(CoreError::Config(format!(
            "出于安全考虑，更新镜像仅允许 HTTPS 地址：{}",
            raw
        )));
    }
    Ok(trimmed.to_string())
}

/// 按用户配置的镜像列表生成候选下载源（镜像优先，官方直连保底）。
pub fn build_candidate_download_urls(
    official_url: &str,
    mirrors: &[String],
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for m in mirrors {
        let trimmed = m.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(parsed) = Url::parse(trimmed) {
            if matches!(parsed.scheme(), "https" | "http") {
                let host = parsed.host_str().unwrap_or("mirror").to_string();
                let candidate = format!("{}/{}", trimmed, official_url);
                out.push((format!("镜像 {}", host), candidate));
            }
        }
    }
    out.push(("GitHub 官方直连".to_string(), official_url.to_string()));
    out
}

fn sanitize_installer_filename(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(CoreError::Config("安装包文件名非法，已拒绝下载".to_string()));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.ends_with(".exe") && !lower.ends_with(".msi") {
        return Err(CoreError::Config(
            "仅支持下载 Windows 安装包（.exe / .msi）".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// 查询 GitHub Releases 最新版本并与当前版本进行语义化比较（兼容旧签名）。
pub async fn check_for_updates(
    api_base_override: Option<&str>,
    repo_override: Option<&str>,
    current_version_override: Option<&str>,
) -> Result<UpdateCheckResult> {
    check_for_updates_with_options(
        api_base_override,
        repo_override,
        current_version_override,
        &NetworkConfig::default(),
        &UpdaterConfig::default(),
    )
    .await
}

/// 按统一网络代理与镜像配置查询 GitHub Releases 最新版本，并自动解析 `SHA256SUMS.txt`。
pub async fn check_for_updates_with_options(
    api_base_override: Option<&str>,
    repo_override: Option<&str>,
    current_version_override: Option<&str>,
    net_cfg: &NetworkConfig,
    updater_cfg: &UpdaterConfig,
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

    let ua = format!("qiyu-desktop/{}", current);
    let client = net::build_http_client_with_ua(net_cfg, Duration::from_secs(15), Some(&ua))
        .map_err(|e| CoreError::Task(format!("初始化更新检查客户端失败：{}", e.to_user_message())))?;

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
            checksum_asset: None,
            expected_sha256: None,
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
    let assets_arr = body.get("assets").and_then(Value::as_array);
    let installer_asset = assets_arr.and_then(|arr| pick_installer_asset(arr));
    let checksum_asset = assets_arr.and_then(|arr| pick_checksum_asset(arr));

    // 若 Release 附带 SHA256SUMS.txt，尝试拉取解析对应安装包的预期 SHA-256
    let mut expected_sha256 = None;
    if let (Some(installer), Some(checksum)) = (&installer_asset, &checksum_asset) {
        for (_, cand_url) in build_candidate_download_urls(&checksum.download_url, &updater_cfg.mirrors) {
            if let Ok(resp) = client.get(&cand_url).send().await {
                if resp.status().is_success() {
                    if let Ok(text) = resp.text().await {
                        let map = parse_sha256sums(&text);
                        if let Some(hash) = map.get(&installer.name) {
                            expected_sha256 = Some(hash.clone());
                            break;
                        }
                    }
                }
            }
        }
    }

    Ok(UpdateCheckResult {
        current_version: current,
        latest_version: latest,
        has_update,
        release_name,
        release_notes,
        release_url,
        published_at,
        installer_asset,
        checksum_asset,
        expected_sha256,
        checked_at,
    })
}

/// 应用内流式下载安装包（支持镜像加速与失败自动回退官方直连），完成后校验 SHA-256。
pub async fn download_and_verify_installer<F>(
    paths: &Paths,
    net_cfg: &NetworkConfig,
    updater_cfg: &UpdaterConfig,
    asset: &ReleaseAsset,
    expected_sha256: Option<&str>,
    on_progress: F,
) -> Result<UpdateDownloadResult>
where
    F: FnMut(UpdateDownloadProgress),
{
    let safe_official = validate_release_url(&asset.download_url)?;
    let safe_mirrors: Vec<String> = updater_cfg
        .mirrors
        .iter()
        .filter_map(|m| normalize_mirror_prefix(m).ok())
        .collect();
    let candidates = build_candidate_download_urls(&safe_official, &safe_mirrors);
    download_installer_from_candidates(
        paths,
        net_cfg,
        &asset.name,
        asset.size,
        &candidates,
        expected_sha256,
        updater_cfg.verify_sha256,
        on_progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_installer_from_candidates<F>(
    paths: &Paths,
    net_cfg: &NetworkConfig,
    asset_name: &str,
    asset_size: u64,
    candidates: &[(String, String)],
    expected_sha256: Option<&str>,
    verify_sha256: bool,
    mut on_progress: F,
) -> Result<UpdateDownloadResult>
where
    F: FnMut(UpdateDownloadProgress),
{
    let safe_name = sanitize_installer_filename(asset_name)?;
    let updates_dir = paths.updates();
    fs::create_dir_all(&updates_dir)?;
    let target_path = updates_dir.join(&safe_name);
    let part_path = updates_dir.join(format!("{}.part", safe_name));

    let ua = format!("qiyu-desktop/{}", CURRENT_VERSION);
    let client = net::build_http_client_with_ua(net_cfg, Duration::from_secs(600), Some(&ua))
        .map_err(|e| CoreError::Task(format!("初始化下载客户端失败：{}", e.to_user_message())))?;

    let mut last_err = String::from("没有可用的下载源");
    for (label, url) in candidates {
        let _ = fs::remove_file(&part_path);
        on_progress(UpdateDownloadProgress {
            downloaded_bytes: 0,
            total_bytes: if asset_size > 0 { Some(asset_size) } else { None },
            percent: 0.0,
            source_label: label.clone(),
            status: format!("正在连接 {}…", label),
        });

        let resp = match client.get(url).send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                last_err = format!("{} 返回 HTTP {}", label, r.status().as_u16());
                continue;
            }
            Err(e) => {
                last_err = format!("{} 连接失败：{}", label, e);
                continue;
            }
        };

        let total = resp.content_length().or(if asset_size > 0 {
            Some(asset_size)
        } else {
            None
        });
        let mut file = File::create(&part_path)?;
        let mut hasher = Sha256::new();
        let mut downloaded = 0u64;
        let mut stream = resp.bytes_stream();
        let mut stream_ok = true;

        while let Some(chunk_res) = stream.next().await {
            match chunk_res {
                Ok(chunk) => {
                    file.write_all(&chunk)?;
                    hasher.update(&chunk);
                    downloaded += chunk.len() as u64;
                    let pct = total
                        .filter(|&t| t > 0)
                        .map(|t| ((downloaded as f64 / t as f64) * 100.0).clamp(0.0, 99.0))
                        .unwrap_or(0.0);
                    on_progress(UpdateDownloadProgress {
                        downloaded_bytes: downloaded,
                        total_bytes: total,
                        percent: pct,
                        source_label: label.clone(),
                        status: format!("正在通过 {} 下载…", label),
                    });
                }
                Err(e) => {
                    last_err = format!("{} 下载中断：{}", label, e);
                    stream_ok = false;
                    break;
                }
            }
        }
        drop(file);

        if !stream_ok {
            let _ = fs::remove_file(&part_path);
            continue;
        }

        let actual_sha256 = hex::encode(hasher.finalize());
        let mut verified = false;
        if let Some(expected) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
            if verify_sha256 {
                if !actual_sha256.eq_ignore_ascii_case(expected) {
                    let _ = fs::remove_file(&part_path);
                    last_err = format!(
                        "{} 下载文件 SHA-256 不匹配（期望 {}，实际 {}），已丢弃并尝试下一源",
                        label,
                        &expected[..expected.len().min(12)],
                        &actual_sha256[..12]
                    );
                    continue;
                }
                verified = true;
            }
        }

        if target_path.exists() {
            let _ = fs::remove_file(&target_path);
        }
        fs::rename(&part_path, &target_path)?;
        on_progress(UpdateDownloadProgress {
            downloaded_bytes: downloaded,
            total_bytes: Some(downloaded),
            percent: 100.0,
            source_label: label.clone(),
            status: if verified {
                "下载完成，SHA-256 校验通过".to_string()
            } else {
                "下载完成".to_string()
            },
        });

        return Ok(UpdateDownloadResult {
            file_path: target_path.to_string_lossy().to_string(),
            file_name: safe_name,
            bytes: downloaded,
            sha256: actual_sha256,
            verified,
            source_label: label.clone(),
        });
    }

    Err(CoreError::Task(format!(
        "安装包下载失败（所有候选源均不可用）：{}",
        last_err
    )))
}

/// 安全拉起位于 `<data>/updates/` 内已完成校验的安装包。
pub fn launch_downloaded_installer(paths: &Paths, file_path: &str) -> Result<()> {
    let updates_canon = fs::canonicalize(paths.updates())
        .map_err(|_| CoreError::Config("未找到更新缓存目录".to_string()))?;
    let target = PathBuf::from(file_path.trim());
    let target_canon = fs::canonicalize(&target)
        .map_err(|_| CoreError::Config("安装包文件不存在或已被移除".to_string()))?;
    if !target_canon.starts_with(&updates_canon) || !target_canon.is_file() {
        return Err(CoreError::Config(
            "安全拒绝：仅允许启动位于栖语更新缓存目录内的已下载安装器".to_string(),
        ));
    }
    let ext_ok = target_canon
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "exe" | "msi"))
        .unwrap_or(false);
    if !ext_ok {
        return Err(CoreError::Config("目标文件不是有效的 Windows 安装器".to_string()));
    }

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new(&target_canon)
            .spawn()
            .map_err(|e| CoreError::Task(format!("无法启动安装程序：{}", e)))?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(CoreError::Config(format!(
            "当前系统无法直接运行 Windows 安装包：{}",
            target_canon.display()
        )))
    }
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

    #[test]
    fn parse_sha256sums_and_mirror_candidates_work() {
        let hash = "a".repeat(64);
        let raw = format!(
            "# comment\n{}  qiyu_0.3.0_x64-setup.exe\n{} *douyin-agent-rs.exe\ninvalid-line\n",
            hash,
            "b".repeat(64)
        );
        let parsed = parse_sha256sums(&raw);
        assert_eq!(parsed.get("qiyu_0.3.0_x64-setup.exe"), Some(&hash));
        assert_eq!(parsed.get("douyin-agent-rs.exe"), Some(&"b".repeat(64)));

        let official =
            "https://github.com/cin330/douyin_Agent/releases/download/v0.3.0/qiyu_0.3.0_x64-setup.exe";
        let cands = build_candidate_download_urls(official, &["https://ghfast.top/".into()]);
        assert_eq!(cands.len(), 2);
        assert!(cands[0].1.starts_with("https://ghfast.top/https://github.com/"));
        assert_eq!(cands[1].1, official);
    }

    #[tokio::test]
    async fn download_installer_falls_back_from_bad_mirror_and_verifies_sha256() {
        let server = MockServer::start().await;
        let payload = b"synthetic-installer-payload-2026".to_vec();
        let expected_hash = hex::encode(Sha256::digest(&payload));

        Mock::given(method("GET"))
            .and(path("/mirror-broken/setup.exe"))
            .respond_with(ResponseTemplate::new(502))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/mirror-tampered/setup.exe"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"tampered-bytes".to_vec()))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/official/setup.exe"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.clone()))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let candidates = vec![
            (
                "镜像1".into(),
                format!("{}/mirror-broken/setup.exe", server.uri()),
            ),
            (
                "镜像2".into(),
                format!("{}/mirror-tampered/setup.exe", server.uri()),
            ),
            (
                "官方直连".into(),
                format!("{}/official/setup.exe", server.uri()),
            ),
        ];

        let mut progress_hits = 0usize;
        let res = download_installer_from_candidates(
            &paths,
            &NetworkConfig::default(),
            "qiyu_0.3.0_x64-setup.exe",
            payload.len() as u64,
            &candidates,
            Some(&expected_hash),
            true,
            |_| progress_hits += 1,
        )
        .await
        .unwrap();

        assert!(res.verified);
        assert_eq!(res.sha256, expected_hash);
        assert_eq!(res.source_label, "官方直连");
        assert!(progress_hits >= 2);
        assert!(Path::new(&res.file_path).is_file());
    }

    #[test]
    fn validate_release_url_allows_author_and_repo_only() {
        assert!(validate_release_url("https://github.com/cin330").is_ok());
        assert!(validate_release_url("https://github.com/cin330/").is_ok());
        assert!(validate_release_url("https://github.com/cin330/douyin_Agent").is_ok());
        assert!(validate_release_url("https://github.com/cin330/douyin_Agent/issues/new").is_ok());
        assert!(validate_release_url("https://github.com/cin330/douyin_Agent/releases/tag/v0.2.0").is_ok());
        assert!(validate_release_url("https://github.com/cin330evil/douyin_Agent").is_err());
        assert!(validate_release_url("https://github.com/cin330/other_repo").is_err());
        assert!(validate_release_url("https://evil.example.com/setup.exe").is_err());
    }
}
