//! 系统治理工具：存储空间透视、可再生缓存安全清理、一键诊断自检探针（Phase 8.3）。

use crate::config::{AppConfig, Paths};
use crate::db;
use crate::error::Result;
use crate::llm::LlmClient;
use crate::net;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StorageCategoryUsage {
    pub id: String,
    pub label: String,
    pub description: String,
    pub path: String,
    pub bytes: u64,
    pub file_count: usize,
    pub reclaimable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StorageUsageReport {
    pub data_dir: String,
    pub total_bytes: u64,
    pub reclaimable_bytes: u64,
    pub categories: Vec<StorageCategoryUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CacheCleanupResult {
    pub removed_files: usize,
    pub freed_bytes: u64,
    pub remaining_reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticItem {
    pub id: String,
    pub title: String,
    /// "ok" | "warn" | "error"
    pub status: String,
    pub summary: String,
    pub detail: String,
    pub fix_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsReport {
    pub checked_at: i64,
    /// "ok" | "warn" | "error"
    pub overall: String,
    pub items: Vec<DiagnosticItem>,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn dir_stats(path: &Path) -> (u64, usize) {
    if !path.exists() {
        return (0, 0);
    }
    if path.is_file() {
        let len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        return (len, 1);
    }
    let mut bytes = 0u64;
    let mut files = 0usize;
    let Ok(rd) = fs::read_dir(path) else {
        return (0, 0);
    };
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            bytes += meta.len();
            files += 1;
        } else if meta.is_dir() {
            let (b, f) = dir_stats(&entry.path());
            bytes += b;
            files += f;
        }
    }
    (bytes, files)
}

fn db_stats(paths: &Paths) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut files = 0usize;
    for name in ["app.db", "app.db-wal", "app.db-shm"] {
        let p = paths.data.join(name);
        if p.is_file() {
            bytes += fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            files += 1;
        }
    }
    (bytes, files)
}

fn collect_reclaimable_targets(paths: &Paths) -> Vec<PathBuf> {
    let mut targets = Vec::new();

    // 1. 运行日志目录 <data>/logs/
    collect_files_under(&paths.logs(), &mut targets);

    // 2. 下载更新包临时目录 <data>/updates/
    collect_files_under(&paths.updates(), &mut targets);

    // 3. 采集器可再生中转与缓存子目录（严禁碰 browser_profile / profile 登录态！）
    for sub in ["exports", "tmp", "cache"] {
        collect_files_under(&paths.collector().join(sub), &mut targets);
    }

    // 4. 数据目录根级残留的 *.tmp 原子写中转文件
    if let Ok(rd) = fs::read_dir(&paths.data) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if name.ends_with(".tmp") {
                        targets.push(p);
                    }
                }
            }
        }
    }
    targets
}

fn collect_files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.is_dir() {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let p = entry.path();
        if meta.is_file() {
            out.push(p);
        } else if meta.is_dir() {
            collect_files_under(&p, out);
        }
    }
}

/// 精确统计 6 类磁盘占用与可安全清理的缓存空间。
pub fn get_storage_usage(paths: &Paths, cfg: &AppConfig) -> StorageUsageReport {
    let (db_bytes, db_files) = db_stats(paths);
    let (media_bytes, media_files) = dir_stats(&paths.media());

    let model_dir = cfg
        .embedding
        .model_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| paths.models());
    let (models_bytes, models_files) = dir_stats(&model_dir);

    let (collector_bytes, collector_files) = dir_stats(&paths.collector());

    let reports_dir = paths.effective_reports_dir(cfg.export.story_dir.as_deref());
    let (reports_bytes, reports_files) = dir_stats(&reports_dir);

    let (logs_bytes, logs_files) = dir_stats(&paths.logs());

    let reclaimable_bytes: u64 = collect_reclaimable_targets(paths)
        .iter()
        .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
        .sum();

    let categories = vec![
        StorageCategoryUsage {
            id: "db".into(),
            label: "主数据库与向量索引".into(),
            description: "app.db（聊天记录、心象、承诺与向量索引，受保护不可自动清理）".into(),
            path: paths.db().to_string_lossy().to_string(),
            bytes: db_bytes,
            file_count: db_files,
            reclaimable: false,
        },
        StorageCategoryUsage {
            id: "media".into(),
            label: "本地照片与表情包".into(),
            description: "SHA-256 去重缓存的图片与贴纸（受保护不可自动清理）".into(),
            path: paths.media().to_string_lossy().to_string(),
            bytes: media_bytes,
            file_count: media_files,
            reclaimable: false,
        },
        StorageCategoryUsage {
            id: "models".into(),
            label: "本地 Candle 向量模型".into(),
            description: "本地语义检索模型权重文件".into(),
            path: model_dir.to_string_lossy().to_string(),
            bytes: models_bytes,
            file_count: models_files,
            reclaimable: false,
        },
        StorageCategoryUsage {
            id: "collector".into(),
            label: "采集配置与中转缓存".into(),
            description: "浏览器登录态与采集导出中转文件（清理缓存时仅清中转文件，保留登录态）".into(),
            path: paths.collector().to_string_lossy().to_string(),
            bytes: collector_bytes,
            file_count: collector_files,
            reclaimable: true,
        },
        StorageCategoryUsage {
            id: "reports".into(),
            label: "拾光导出与离线报告".into(),
            description: "已导出的年度海报、分享图与离线 HTML 报告".into(),
            path: reports_dir.to_string_lossy().to_string(),
            bytes: reports_bytes,
            file_count: reports_files,
            reclaimable: false,
        },
        StorageCategoryUsage {
            id: "logs".into(),
            label: "运行日志与临时文件".into(),
            description: "诊断日志、更新包缓存与原子写临时文件（可安全一键清理）".into(),
            path: paths.logs().to_string_lossy().to_string(),
            bytes: logs_bytes,
            file_count: logs_files,
            reclaimable: true,
        },
    ];

    let total_bytes = categories.iter().map(|c| c.bytes).sum();
    StorageUsageReport {
        data_dir: paths.data.to_string_lossy().to_string(),
        total_bytes,
        reclaimable_bytes,
        categories,
    }
}

/// 一键安全清理可再生缓存（日志、更新包缓存、采集导出中转、`.tmp` 临时文件），
/// 严禁触碰 `app.db`、`config.yaml`、`raw_jsonl/`、`media/`、`my_profile.md` 或浏览器登录态。
pub fn clear_reclaimable_cache(paths: &Paths) -> Result<CacheCleanupResult> {
    let targets = collect_reclaimable_targets(paths);
    let mut removed_files = 0usize;
    let mut freed_bytes = 0u64;

    for file in targets {
        let len = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        if fs::remove_file(&file).is_ok() {
            removed_files += 1;
            freed_bytes += len;
        }
    }

    let remaining_reclaimable_bytes: u64 = collect_reclaimable_targets(paths)
        .iter()
        .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
        .sum();

    Ok(CacheCleanupResult {
        removed_files,
        freed_bytes,
        remaining_reclaimable_bytes,
    })
}

fn check_storage_and_db(paths: &Paths) -> DiagnosticItem {
    if let Err(e) = fs::create_dir_all(&paths.data) {
        return DiagnosticItem {
            id: "storage_db".into(),
            title: "数据目录读写与数据库完整性".into(),
            status: "error".into(),
            summary: "数据目录无法创建或访问".into(),
            detail: format!("目录：{}，原因：{}", paths.data.display(), e),
            fix_hint: "请在「模型设置 › 数据存放位置」切换到有读写权限的磁盘目录。".into(),
        };
    }

    let probe = paths
        .data
        .join(format!(".qiyu_diag_probe_{}.tmp", std::process::id()));
    if let Err(e) = fs::write(&probe, b"ok") {
        return DiagnosticItem {
            id: "storage_db".into(),
            title: "数据目录读写与数据库完整性".into(),
            status: "error".into(),
            summary: "数据目录不可写".into(),
            detail: format!("目录：{}，写入失败：{}", paths.data.display(), e),
            fix_hint: "请检查文件夹权限或杀毒软件拦截，也可更换自定义数据存放目录。".into(),
        };
    }
    let _ = fs::remove_file(&probe);

    if !paths.db().is_file() {
        return DiagnosticItem {
            id: "storage_db".into(),
            title: "数据目录读写与数据库完整性".into(),
            status: "ok".into(),
            summary: "数据目录读写正常（尚未导入聊天记录）".into(),
            detail: format!("当前数据目录：{}", paths.data.display()),
            fix_hint: "前往「记忆同步」导入聊天文件或采集抖音私信后即自动创建知识库。".into(),
        };
    }

    match db::open_readonly(paths) {
        Ok(Some(conn)) => {
            let check_res: std::result::Result<String, _> =
                conn.query_row("PRAGMA quick_check", [], |r| r.get(0));
            match check_res {
                Ok(s) if s.eq_ignore_ascii_case("ok") => DiagnosticItem {
                    id: "storage_db".into(),
                    title: "数据目录读写与数据库完整性".into(),
                    status: "ok".into(),
                    summary: "数据目录可写，app.db 完整性检查通过".into(),
                    detail: format!("数据库位置：{}", paths.db().display()),
                    fix_hint: String::new(),
                },
                Ok(other) => DiagnosticItem {
                    id: "storage_db".into(),
                    title: "数据目录读写与数据库完整性".into(),
                    status: "error".into(),
                    summary: "SQLite 完整性检查发现异常".into(),
                    detail: format!("PRAGMA quick_check 返回：{}", other),
                    fix_hint: "请立即备份 data/app.db，并尝试从原始 JSONL 重新导入建库。".into(),
                },
                Err(e) => DiagnosticItem {
                    id: "storage_db".into(),
                    title: "数据目录读写与数据库完整性".into(),
                    status: "error".into(),
                    summary: "无法执行数据库完整性检查".into(),
                    detail: e.to_string(),
                    fix_hint: "请确认没有其他进程长期锁定 app.db，或重启程序后再试。".into(),
                },
            }
        }
        Ok(None) => DiagnosticItem {
            id: "storage_db".into(),
            title: "数据目录读写与数据库完整性".into(),
            status: "ok".into(),
            summary: "数据目录可写（尚未建库）".into(),
            detail: format!("当前数据目录：{}", paths.data.display()),
            fix_hint: String::new(),
        },
        Err(e) => DiagnosticItem {
            id: "storage_db".into(),
            title: "数据目录读写与数据库完整性".into(),
            status: "error".into(),
            summary: "无法只读打开 app.db".into(),
            detail: e.to_user_message(),
            fix_hint: "请检查磁盘空间与文件权限，必要时更换数据存放目录。".into(),
        },
    }
}

fn find_candle_model_dir(paths: &Paths, cfg: &AppConfig) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(custom) = cfg.embedding.model_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(PathBuf::from(custom));
    }
    let slug = cfg.embedding.local_model.replace('/', "--");
    candidates.push(paths.models().join(&slug));
    candidates.push(paths.models().join("candle"));
    candidates.push(paths.bundled_models_dir().join("candle"));
    candidates.push(paths.bundled_models_dir().join(&slug));

    for dir in candidates {
        if dir.join("config.json").is_file() && dir.join("tokenizer.json").is_file() {
            return Some(dir);
        }
    }
    None
}

fn check_local_model(paths: &Paths, cfg: &AppConfig) -> DiagnosticItem {
    if cfg.embedding.provider != "local" {
        return DiagnosticItem {
            id: "local_model".into(),
            title: "本地 Candle 向量模型与精度".into(),
            status: "ok".into(),
            summary: format!("当前使用远程向量服务（{}）", cfg.embedding.model),
            detail: format!("服务地址：{}", cfg.embedding.base_url),
            fix_hint: String::new(),
        };
    }

    let precision = if cfg.embedding.precision.eq_ignore_ascii_case("int8") {
        "INT8"
    } else {
        "FP32"
    };

    if let Some(dir) = find_candle_model_dir(paths, cfg) {
        let has_fp32 = dir.join("model.safetensors").is_file();
        let has_int8 = dir.join("model_int8.safetensors").is_file()
            || dir.join("model.q8.safetensors").is_file()
            || dir.join("model.int8.safetensors").is_file();
        if has_fp32 || has_int8 {
            let detected = if has_int8 && precision == "INT8" {
                "INT8 量化权重就绪"
            } else if has_fp32 {
                "FP32 权重就绪"
            } else {
                "量化权重就绪"
            };
            return DiagnosticItem {
                id: "local_model".into(),
                title: "本地 Candle 向量模型与精度".into(),
                status: "ok".into(),
                summary: format!("{}（配置精度：{}，{}）", cfg.embedding.local_model, precision, detected),
                detail: format!("模型目录：{}", dir.display()),
                fix_hint: String::new(),
            };
        }
    }

    DiagnosticItem {
        id: "local_model".into(),
        title: "本地 Candle 向量模型与精度".into(),
        status: "warn".into(),
        summary: format!("尚未在本地找到 {} 权重文件（配置精度：{}）", cfg.embedding.local_model, precision),
        detail: format!("预期路径：{} 或内置 models/candle 目录", paths.models().display()),
        fix_hint: "首次「更新知识库」时会自动从镜像源下载，也可在「模型设置 › 本地向量模型」指定已有模型目录。".into(),
    }
}

fn check_collector_sidecar(paths: &Paths) -> DiagnosticItem {
    let sidecar_roots = [
        paths.root.join("collector-sidecar"),
        paths.root.join("resources").join("collector-sidecar"),
    ];

    for sidecar in &sidecar_roots {
        let py_dir = sidecar.join("python");
        if py_dir.is_dir() {
            #[cfg(target_os = "windows")]
            {
                let required = [
                    "python.exe",
                    "python312.dll",
                    "python3.dll",
                    "vcruntime140.dll",
                    "msvcp140.dll",
                ];
                let missing: Vec<&str> = required
                    .iter()
                    .copied()
                    .filter(|f| !py_dir.join(f).is_file())
                    .collect();
                if missing.is_empty() {
                    return DiagnosticItem {
                        id: "collector_sidecar".into(),
                        title: "采集 Sidecar Python 与运行库".into(),
                        status: "ok".into(),
                        summary: "独立采集 Python 运行时与核心 DLL 校验通过".into(),
                        detail: format!("运行时路径：{}", py_dir.display()),
                        fix_hint: String::new(),
                    };
                }
                return DiagnosticItem {
                    id: "collector_sidecar".into(),
                    title: "采集 Sidecar Python 与运行库".into(),
                    status: "error".into(),
                    summary: format!("采集运行时缺少 {} 个核心文件", missing.len()),
                    detail: format!("缺失：{}", missing.join(", ")),
                    fix_hint: "请重新运行安装包修复，或将安装目录加入安全软件白名单后重试。".into(),
                };
            }
            #[cfg(not(target_os = "windows"))]
            {
                return DiagnosticItem {
                    id: "collector_sidecar".into(),
                    title: "采集 Sidecar Python 与运行库".into(),
                    status: "ok".into(),
                    summary: "检测到采集 Sidecar 目录".into(),
                    detail: format!("路径：{}", py_dir.display()),
                    fix_hint: String::new(),
                };
            }
        }
    }

    // 开发环境回退检测 .venv 或系统 python
    let venv_py = if cfg!(target_os = "windows") {
        paths.root.join(".venv").join("Scripts").join("python.exe")
    } else {
        paths.root.join(".venv").join("bin").join("python")
    };
    if venv_py.is_file() {
        return DiagnosticItem {
            id: "collector_sidecar".into(),
            title: "采集 Sidecar Python 与运行库".into(),
            status: "ok".into(),
            summary: "检测到开发环境 .venv Python，可用于私信采集".into(),
            detail: format!("解释器：{}", venv_py.display()),
            fix_hint: String::new(),
        };
    }

    DiagnosticItem {
        id: "collector_sidecar".into(),
        title: "采集 Sidecar Python 与运行库".into(),
        status: "warn".into(),
        summary: "未检测到内置采集 Sidecar 运行时（仍可正常手动导入 JSONL 文件）".into(),
        detail: format!("已扫描根目录：{}", paths.root.display()),
        fix_hint: "如需自动采集抖音私信，请安装完整桌面发行版或在开发目录执行 uv sync。".into(),
    }
}

async fn check_network_and_llm(cfg: &AppConfig) -> DiagnosticItem {
    if let Err(e) = net::validate_network_config(&cfg.network) {
        return DiagnosticItem {
            id: "network_llm".into(),
            title: "网络代理与对话模型连通性".into(),
            status: "error".into(),
            summary: "网络代理配置无效".into(),
            detail: e.to_user_message(),
            fix_hint: "请前往「模型设置 › 网络代理」修正代理地址或切换为「跟随系统」。".into(),
        };
    }

    let proxy_label = match cfg.network.mode.as_str() {
        "direct" => "直连（忽略系统代理）".to_string(),
        "custom" => format!("自定义代理（{}）", cfg.network.proxy_url),
        _ => "跟随系统代理".to_string(),
    };

    if cfg.is_local_privacy_mode() && !crate::config::is_local_url(&cfg.llm.base_url) {
        return DiagnosticItem {
            id: "network_llm".into(),
            title: "网络代理与对话模型连通性".into(),
            status: "ok".into(),
            summary: "当前为本地隐私模式，已跳过云端模型联网探测".into(),
            detail: format!("代理策略：{}", proxy_label),
            fix_hint: String::new(),
        };
    }

    if !cfg.llm_ready() {
        return DiagnosticItem {
            id: "network_llm".into(),
            title: "网络代理与对话模型连通性".into(),
            status: "warn".into(),
            summary: "尚未配置对话模型 API Key".into(),
            detail: format!("当前接口：{} · 代理策略：{}", cfg.llm.base_url, proxy_label),
            fix_hint: "请在「模型设置 › 对话模型」填写 API Key 或切换至本地 Ollama。".into(),
        };
    }

    let client = LlmClient::new_with_network(cfg.llm.clone(), &cfg.network);
    match client.test_connection().await {
        Ok(msg) => DiagnosticItem {
            id: "network_llm".into(),
            title: "网络代理与对话模型连通性".into(),
            status: "ok".into(),
            summary: format!("对话模型连接正常（{}）", cfg.llm.model),
            detail: format!("{} · 代理策略：{}", msg, proxy_label),
            fix_hint: String::new(),
        },
        Err(e) => DiagnosticItem {
            id: "network_llm".into(),
            title: "网络代理与对话模型连通性".into(),
            status: "error".into(),
            summary: "对话模型连接失败".into(),
            detail: format!("{} · 代理策略：{}", e.to_user_message(), proxy_label),
            fix_hint: "请检查 API Key、接口地址或调整「网络代理」设置后重新测试。".into(),
        },
    }
}

fn check_global_shortcut(shortcut_binding: Option<&str>) -> DiagnosticItem {
    match shortcut_binding.map(str::trim).filter(|s| !s.is_empty()) {
        Some(key) => DiagnosticItem {
            id: "global_shortcut".into(),
            title: "随手帮回全局快捷键".into(),
            status: "ok".into(),
            summary: format!("已成功注册全局快捷键：{}", key),
            detail: "随时复制对方消息并按下快捷键即可唤起随手帮回浮窗。".into(),
            fix_hint: String::new(),
        },
        None => DiagnosticItem {
            id: "global_shortcut".into(),
            title: "随手帮回全局快捷键".into(),
            status: "warn".into(),
            summary: "全局快捷键当前未注册（可能与其他软件冲突或运行在非桌面环境）".into(),
            detail: "未检测到已激活的全局热键绑定。".into(),
            fix_hint: "可在「模型设置 › 随手帮回快捷键」更换一个未被占用的组合键。".into(),
        },
    }
}

/// 执行 5 项全链路诊断自检探针并返回分级结果与修复指引。
pub async fn run_diagnostics(
    paths: &Paths,
    cfg: &AppConfig,
    shortcut_binding: Option<&str>,
) -> DiagnosticsReport {
    let items = vec![
        check_storage_and_db(paths),
        check_local_model(paths, cfg),
        check_collector_sidecar(paths),
        check_network_and_llm(cfg).await,
        check_global_shortcut(shortcut_binding),
    ];
    let overall = if items.iter().any(|i| i.status == "error") {
        "error"
    } else if items.iter().any(|i| i.status == "warn") {
        "warn"
    } else {
        "ok"
    };
    DiagnosticsReport {
        checked_at: now_secs(),
        overall: overall.to_string(),
        items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn storage_usage_and_safe_cache_cleanup_preserve_user_data() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        paths.ensure().unwrap();

        // 构造受保护数据：app.db、media、collector/profile、config.yaml
        let conn = db::connect(&paths).unwrap();
        db::set_meta(&conn, "k", "v").unwrap();
        drop(conn);
        fs::create_dir_all(paths.media()).unwrap();
        fs::write(paths.media().join("pic.webp"), vec![1u8; 512]).unwrap();
        fs::create_dir_all(paths.collector().join("browser_profile")).unwrap();
        fs::write(paths.collector().join("browser_profile").join("Cookies"), vec![2u8; 256]).unwrap();
        fs::write(paths.config(), "privacy:\n  masking: true\n").unwrap();

        // 构造可清理缓存：logs、collector/exports、updates、*.tmp
        fs::write(paths.logs().join("desktop-panic.log"), vec![3u8; 1024]).unwrap();
        fs::create_dir_all(paths.collector().join("exports")).unwrap();
        fs::write(paths.collector().join("exports").join("tmp.jsonl"), vec![4u8; 2048]).unwrap();
        fs::create_dir_all(paths.updates()).unwrap();
        fs::write(paths.updates().join("old-setup.exe.part"), vec![5u8; 4096]).unwrap();
        fs::write(paths.data.join("leftover.tmp"), vec![6u8; 128]).unwrap();

        let cfg = AppConfig::default();
        let usage = get_storage_usage(&paths, &cfg);
        assert_eq!(usage.categories.len(), 6);
        assert!(usage.reclaimable_bytes >= 1024 + 2048 + 4096 + 128);

        let cleaned = clear_reclaimable_cache(&paths).unwrap();
        assert_eq!(cleaned.removed_files, 4);
        assert_eq!(cleaned.freed_bytes, 1024 + 2048 + 4096 + 128);
        assert_eq!(cleaned.remaining_reclaimable_bytes, 0);

        // 受保护数据完好无损
        assert!(paths.db().is_file());
        assert!(paths.config().is_file());
        assert!(paths.media().join("pic.webp").is_file());
        assert!(paths.collector().join("browser_profile").join("Cookies").is_file());
    }

    #[tokio::test]
    async fn run_diagnostics_returns_five_probes() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        paths.ensure().unwrap();
        let _ = db::connect(&paths).unwrap();
        let mut cfg = AppConfig::default();
        cfg.ai_mode = "local_privacy".into();

        let report = run_diagnostics(&paths, &cfg, Some("Ctrl+Alt+R")).await;
        assert_eq!(report.items.len(), 5);
        assert_eq!(report.items[0].id, "storage_db");
        assert_eq!(report.items[0].status, "ok");
        assert_eq!(report.items[4].id, "global_shortcut");
        assert_eq!(report.items[4].status, "ok");
    }
}
