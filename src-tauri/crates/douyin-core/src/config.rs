//! 路径与配置管理（兼容原 Python `core/config.py`，并接入系统凭据管理器 `keyring`）。
//!
//! - 优先尊重环境变量 `DOUYIN_AGENT_DATA_DIR`；
//! - 识别原安装目录、Tauri `resources/` 目录及仓库根目录下的 `data/` 与 `prompts/`；
//! - 默认将 `llm.api_key` 与远程 `embedding.api_key` 安全存入系统凭据管理器（Windows Credential Manager 等）；
//! - 兼容旧版 `data/config.yaml` 明文密钥、便携模式（`DOUYIN_AGENT_PORTABLE=1` 或 `<data>/.portable`）
//!   以及无凭据服务环境的自动回退；
//! - 保存配置时保留未识别 YAML 字段，原子写入；导出配置不包含任何密钥。

use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DATA_DIR_ENV: &str = "DOUYIN_AGENT_DATA_DIR";
pub const DATA_LOCATION_FILE_ENV: &str = "DOUYIN_AGENT_DATA_LOCATION_FILE";
pub const ROOT_DIR_ENV: &str = "DOUYIN_AGENT_ROOT_DIR";
pub const PORTABLE_ENV: &str = "DOUYIN_AGENT_PORTABLE";
pub const DISABLE_KEYRING_ENV: &str = "DOUYIN_AGENT_DISABLE_KEYRING";
pub const KEYRING_SERVICE: &str = "douyin-memory-agent";

/// 系统凭据存储抽象（默认使用 `keyring`，单元测试可注入内存或不可用实现）。
pub trait SecretStore: Send + Sync {
    fn get_secret(&self, account: &str) -> std::result::Result<Option<String>, String>;
    fn set_secret(&self, account: &str, secret: &str) -> std::result::Result<(), String>;
    fn delete_secret(&self, account: &str) -> std::result::Result<(), String>;
}

/// 基于 `keyring` crate 的系统凭据管理器实现（Windows 凭据管理器 / macOS Keychain / Linux Keyring）。
#[derive(Debug, Default, Clone, Copy)]
pub struct KeyringSecretStore;

impl SecretStore for KeyringSecretStore {
    fn get_secret(&self, account: &str) -> std::result::Result<Option<String>, String> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(pwd) => Ok(Some(pwd)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set_secret(&self, account: &str, secret: &str) -> std::result::Result<(), String> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account).map_err(|e| e.to_string())?;
        entry.set_password(secret).map_err(|e| e.to_string())
    }

    fn delete_secret(&self, account: &str) -> std::result::Result<(), String> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account).map_err(|e| e.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// 按数据目录路径生成独立的凭据账号名，避免多目录/测试环境互相串号。
fn secret_account(paths: &Paths, field: &str) -> String {
    let canonical = fs::canonicalize(&paths.data).unwrap_or_else(|_| paths.data.clone());
    let mut hasher = Sha1::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let tag = &hex::encode(hasher.finalize())[..12];
    format!("{}:{}", field, tag)
}

/// 判断是否启用便携模式或禁用系统凭据管理器。
pub fn is_portable_mode(paths: &Paths) -> bool {
    if env_truthy(PORTABLE_ENV) || env_truthy(DISABLE_KEYRING_ENV) {
        return true;
    }
    paths.data.join(".portable").exists()
}

fn env_truthy(name: &str) -> bool {
    env::var(name)
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

/// 项目及用户数据路径集合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub data: PathBuf,
    pub root: PathBuf,
}

impl Paths {
    /// 指定数据目录创建 Paths（自动定位 prompts 等资源根目录）。
    pub fn from_data_dir(data: impl Into<PathBuf>) -> Self {
        let data = data.into();
        let root = detect_root_dir(&data);
        Self { data, root }
    }

    /// 同时指定数据目录与资源根目录。
    pub fn new(data: impl Into<PathBuf>, root: impl Into<PathBuf>) -> Self {
        Self {
            data: data.into(),
            root: root.into(),
        }
    }

    /// 默认路径解析：优先 `DOUYIN_AGENT_DATA_DIR`，其次用户自定义数据目录指针，否则取根目录下的 `data/`。
    pub fn resolve() -> Self {
        let root = detect_default_root();
        let data = match env::var_os(DATA_DIR_ENV) {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => read_custom_data_dir(&root).unwrap_or_else(|| root.join("data")),
        };
        Self { data, root }
    }

    pub fn config(&self) -> PathBuf {
        self.data.join("config.yaml")
    }

    pub fn db(&self) -> PathBuf {
        self.data.join("app.db")
    }

    pub fn raw_jsonl(&self) -> PathBuf {
        self.data.join("raw_jsonl")
    }

    pub fn profile(&self) -> PathBuf {
        self.data.join("my_profile.md")
    }

    pub fn logs(&self) -> PathBuf {
        self.data.join("logs")
    }

    pub fn models(&self) -> PathBuf {
        self.data.join("models")
    }

    pub fn media(&self) -> PathBuf {
        self.data.join("media")
    }

    pub fn security(&self) -> PathBuf {
        self.data.join("security")
    }

    pub fn lock_config_file(&self) -> PathBuf {
        self.security().join("app_lock.json")
    }

    pub fn lock_state_file(&self) -> PathBuf {
        self.security().join("lock.state")
    }

    pub fn updates(&self) -> PathBuf {
        self.data.join("updates")
    }

    pub fn collector(&self) -> PathBuf {
        self.data.join("collector")
    }

    pub fn eval(&self) -> PathBuf {
        self.data.join("eval")
    }

    pub fn chat_history(&self) -> PathBuf {
        self.data.join("chat_history.json")
    }

    pub fn skills(&self) -> PathBuf {
        self.data.join("skills")
    }

    pub fn reports(&self) -> PathBuf {
        self.data.join("reports")
    }

    /// 解析实际生效的拾光导出目录（优先自定义路径，留空回退默认 `data/reports/`）。
    pub fn effective_reports_dir(&self, custom_dir: Option<&str>) -> PathBuf {
        custom_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.reports())
    }

    /// 定位 `prompts/` 目录（兼容开发根目录与 Tauri 打包后的 `resources/prompts/`）。
    pub fn prompts_dir(&self) -> PathBuf {
        let direct = self.root.join("prompts");
        if direct.is_dir() {
            return direct;
        }
        let res = self.root.join("resources").join("prompts");
        if res.is_dir() {
            return res;
        }
        direct
    }

    pub fn builtin_skills_dir(&self) -> PathBuf {
        self.prompts_dir().join("skills")
    }

    /// 定位预置模型目录（兼容 `<root>/models` 与 Tauri `<root>/resources/models`）。
    pub fn bundled_models_dir(&self) -> PathBuf {
        let direct = self.root.join("models");
        if direct.is_dir() {
            return direct;
        }
        let res = self.root.join("resources").join("models");
        if res.is_dir() {
            return res;
        }
        direct
    }

    /// 确保常用子目录存在。
    pub fn ensure(&self) -> Result<&Self> {
        for dir in [
            &self.data,
            &self.raw_jsonl(),
            &self.logs(),
            &self.collector(),
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(self)
    }
}

fn looks_like_root(dir: &Path) -> bool {
    dir.join("prompts").is_dir() || dir.join("resources").join("prompts").is_dir()
}

fn detect_default_root() -> PathBuf {
    if let Some(v) = env::var_os(ROOT_DIR_ENV) {
        let p = PathBuf::from(v);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    // 已安装桌面端优先绑定自身安装目录（exe 同级含 prompts/ 或 resources/prompts/），
    // 防止在仓库或其他目录命令行启动安装版时被当前工作目录劫持 data/ 与预置模型路径。
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            if looks_like_root(parent) {
                return parent.to_path_buf();
            }
        }
    }
    if let Ok(cwd) = env::current_dir() {
        for ancestor in cwd.ancestors() {
            if looks_like_root(ancestor) {
                return ancestor.to_path_buf();
            }
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            for ancestor in parent.ancestors() {
                if looks_like_root(ancestor) {
                    return ancestor.to_path_buf();
                }
            }
            return parent.to_path_buf();
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn detect_root_dir(data: &Path) -> PathBuf {
    if let Some(parent) = data.parent() {
        if looks_like_root(parent) {
            return parent.to_path_buf();
        }
    }
    detect_default_root()
}

fn default_llm_base_url() -> String {
    "https://api.deepseek.com".to_string()
}
fn default_llm_model() -> String {
    "deepseek-flash".to_string()
}
fn default_llm_temperature() -> f32 {
    0.3
}
fn default_max_concurrency() -> usize {
    8
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub thinking: bool,
    pub temperature: f32,
    pub max_concurrency: usize,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: default_llm_base_url(),
            api_key: String::new(),
            model: default_llm_model(),
            thinking: false,
            temperature: default_llm_temperature(),
            max_concurrency: default_max_concurrency(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FastLlmConfig {
    /// 默认关闭，保持旧版单模型完全兼容；开启后由路由自动承担视频归类、画像窗口提炼等轻量任务
    pub enabled: bool,
    /// 留空时默认沿用主模型 `llm.base_url`
    pub base_url: String,
    /// 托管于系统凭据管理器；留空且 `base_url` 与主模型相同时沿用主模型 Key
    pub api_key: String,
    pub model: String,
    pub thinking: bool,
    pub temperature: f32,
    pub max_concurrency: usize,
    /// 默认关闭：禁止低成本批量任务在快速模型失败时默认回退到昂贵主力模型
    pub fallback_to_main: bool,
    /// 即使显式开启回退，单次任务也受最大回退次数限制，防止无限走主力模型
    pub max_fallbacks: usize,
    /// 是否允许跨服务商回退（默认关闭，防止未经同意把数据切往其他服务商）
    pub allow_cross_provider_fallback: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for FastLlmConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            thinking: false,
            temperature: 0.1,
            max_concurrency: 4,
            fallback_to_main: false,
            max_fallbacks: 3,
            allow_cross_provider_fallback: false,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RerankerConfig {
    /// 默认关闭；远程精排会将脱敏后的候选记忆发给外部服务，需用户显式启用
    pub enabled: bool,
    /// 供应商协议："api"（BGE-reranker-v2-m3 / SiliconFlow / OpenAI 兼容 /rerank）或 "jina"
    pub provider: String,
    pub base_url: String,
    /// 托管于系统凭据管理器
    pub api_key: String,
    pub model: String,
    pub candidate_count: usize,
    pub top_n: usize,
    pub timeout_ms: u64,
    /// 失败/超时时的回退策略："original_ranking"
    pub fallback: String,
    /// 发送给远程精排服务前强制脱敏（默认 true）
    pub require_masking: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for RerankerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "api".to_string(),
            base_url: "https://api.siliconflow.cn/v1".to_string(),
            api_key: String::new(),
            model: "BAAI/bge-reranker-v2-m3".to_string(),
            candidate_count: 20,
            top_n: 6,
            timeout_ms: 3000,
            fallback: "original_ranking".to_string(),
            require_masking: true,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EmbeddingConfig {
    pub provider: String,
    pub local_model: String,
    /// 推理精度预留字段："fp32"（默认）或后续 Phase 1.5 的 "int8"
    pub precision: String,
    pub hf_endpoint: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub batch_size: usize,
    /// 本地向量模型空闲释放超时时间（秒）；默认 300 秒（5 分钟），设为 0 表示常驻不自动释放
    pub idle_timeout_secs: u64,
    /// 可选自定义本地模型目录（留空则使用默认缓存目录）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_dir: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for EmbeddingConfig {
    fn default() -> Self {
        Self {
            provider: "local".to_string(),
            local_model: "BAAI/bge-small-zh-v1.5".to_string(),
            precision: "fp32".to_string(),
            hf_endpoint: "https://hf-mirror.com".to_string(),
            base_url: "https://api.siliconflow.cn/v1".to_string(),
            api_key: String::new(),
            model: "BAAI/bge-m3".to_string(),
            batch_size: 16,
            idle_timeout_secs: 300,
            model_dir: None,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ChunkConfig {
    pub gap_minutes: i64,
    pub max_chars: usize,
    pub overlap_messages: usize,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            gap_minutes: 30,
            max_chars: 400,
            overlap_messages: 2,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RetrievalConfig {
    pub vector_k: usize,
    pub keyword_k: usize,
    pub final_k: usize,
    pub rrf_k: usize,
    /// Small-to-Big：送给大模型前，围绕命中块前后各补全的相邻消息条数
    pub context_expand_messages: usize,
    /// 纯向量命中且无关键词命中时的最低余弦相似度阈值（用于过滤明显噪声）
    pub min_vector_score: f32,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for RetrievalConfig {
    fn default() -> Self {
        Self {
            vector_k: 20,
            keyword_k: 20,
            final_k: 8,
            rrf_k: 60,
            context_expand_messages: 4,
            min_vector_score: 0.28,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AnswerConfig {
    pub temperature: f32,
    pub disabled_skills: Vec<String>,
    pub history_turns: usize,
    pub history_chars: usize,
    /// 是否启用 Agentic 本地工具调用（模型不支持时自动降级为增强单轮 RAG）
    pub agent_tools: bool,
    /// 单次问答允许的最大本地工具调用轮次
    pub max_tool_rounds: usize,
    /// 上下文自动压缩预算（估算 Token 数，默认 12,000，超过 75% 触发历史摘要压缩）
    pub context_budget_tokens: usize,
    /// 单次工具结果最大字符预算（0 表示按上下文窗口 20% 自动限幅在 2,000–12,000）
    pub result_budget_chars: usize,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for AnswerConfig {
    fn default() -> Self {
        Self {
            temperature: 0.7,
            disabled_skills: Vec::new(),
            history_turns: 8,
            history_chars: 8000,
            agent_tools: true,
            max_tool_rounds: 3,
            context_budget_tokens: 12_000,
            result_budget_chars: 0,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProfileConfig {
    pub top_contacts: usize,
    pub window_chars: usize,
    pub owner_samples: usize,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ProfileConfig {
    fn default() -> Self {
        Self {
            top_contacts: 20,
            window_chars: 12000,
            owner_samples: 200,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PrivacyConfig {
    pub masking: bool,
    pub include_groups: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            masking: true,
            include_groups: false,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CollectorConfig {
    pub browser_channel: String,
    /// 采集后端："sidecar"（默认，Python + Playwright）、"webview2_isolated"（实验性独立 WebView2 窗口）或 "edge_cdp"（备选 Edge CDP）
    pub backend: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            browser_channel: "auto".to_string(),
            backend: "sidecar".to_string(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct McpConfig {
    /// 允许本地只读 MCP 访问的会话 ID 白名单（为空时拒绝返回任何数据）
    pub allowed_conv_ids: Vec<String>,
    /// 允许本地只读 MCP 访问的人物 ID 白名单（自动展开为该人物名下的平台会话）
    pub allowed_person_ids: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NotificationConfig {
    /// 每日「那年今日 / 渐淡提醒」托盘通知开关（默认关闭，用户主动开启后生效）
    pub daily_memory_enabled: bool,
    /// 渐淡提醒天数阈值（历史高频对象最近 N 天未联系时提醒，默认 30 天）
    pub fading_days: i64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            daily_memory_enabled: false,
            fading_days: 30,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct ExportConfig {
    /// 自定义拾光（海报 PNG / 离线 HTML / AI 脱敏分享图）导出目录；留空则使用默认 `<data>/reports/`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub story_dir: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DesktopConfig {
    /// 关闭主窗口行为："ask"（每次询问）| "tray"（最小化到系统托盘）| "exit"（直接退出）
    pub close_action: String,
    /// 是否随系统登录自动启动（Windows 写入当前用户 HKCU\...\Run，无需管理员权限）
    pub launch_on_startup: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            close_action: "ask".to_string(),
            launch_on_startup: false,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NetworkConfig {
    /// 网络代理模式："system"（跟随系统代理，默认）| "direct"（强制直连）| "custom"（自定义代理）
    pub mode: String,
    /// 自定义代理 URL（仅支持 http:// / https:// / socks5:// / socks5h://）
    pub proxy_url: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            mode: "system".to_string(),
            proxy_url: String::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UpdaterConfig {
    /// 可选国内 GitHub 加速镜像前缀列表（按序测速，失败自动回退官方直连）
    pub mirrors: Vec<String>,
    /// 当 Release 提供 SHA256SUMS.txt 时强制校验安装包 SHA-256 哈希
    pub verify_sha256: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            mirrors: Vec::new(),
            verify_sha256: true,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SecurityConfig {
    /// 空闲自动锁定分钟数（0 表示仅手动锁定；常见 5 / 15 / 30）
    pub auto_lock_minutes: u32,
    /// Windows 平台可选开启 Windows Hello 解锁（失败自动回退应用密码）
    pub windows_hello_enabled: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            auto_lock_minutes: 0,
            windows_hello_enabled: false,
            extra: BTreeMap::new(),
        }
    }
}

fn default_ai_mode() -> String {
    "balanced".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    /// 用户级 AI 模式预设："light" | "balanced"（默认）| "deep" | "local_privacy"
    pub ai_mode: String,
    pub llm: LlmConfig,
    pub fast_llm: FastLlmConfig,
    pub embedding: EmbeddingConfig,
    pub reranker: RerankerConfig,
    pub chunk: ChunkConfig,
    pub retrieval: RetrievalConfig,
    pub answer: AnswerConfig,
    pub profile: ProfileConfig,
    pub privacy: PrivacyConfig,
    pub collector: CollectorConfig,
    pub notifications: NotificationConfig,
    pub mcp: McpConfig,
    pub export: ExportConfig,
    pub desktop: DesktopConfig,
    pub network: NetworkConfig,
    pub updater: UpdaterConfig,
    pub security: SecurityConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
    /// 保留用户或旧版配置中的未知顶层字段，避免升级丢失配置。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            ai_mode: default_ai_mode(),
            llm: LlmConfig::default(),
            fast_llm: FastLlmConfig::default(),
            embedding: EmbeddingConfig::default(),
            reranker: RerankerConfig::default(),
            chunk: ChunkConfig::default(),
            retrieval: RetrievalConfig::default(),
            answer: AnswerConfig::default(),
            profile: ProfileConfig::default(),
            privacy: PrivacyConfig::default(),
            collector: CollectorConfig::default(),
            notifications: NotificationConfig::default(),
            mcp: McpConfig::default(),
            export: ExportConfig::default(),
            desktop: DesktopConfig::default(),
            network: NetworkConfig::default(),
            updater: UpdaterConfig::default(),
            security: SecurityConfig::default(),
            owner_id: None,
            extra: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    pub fn is_local_privacy_mode(&self) -> bool {
        self.ai_mode.eq_ignore_ascii_case("local_privacy")
    }

    pub fn llm_ready(&self) -> bool {
        if self.is_local_privacy_mode() && !is_local_url(&self.llm.base_url) {
            return false;
        }
        !self.llm.api_key.trim().is_empty() || is_local_url(&self.llm.base_url)
    }

    /// 解析生效的快速模型配置；未启用、缺少模型名或本地隐私模式下指向远端时返回 `None`。
    pub fn effective_fast_llm(&self) -> Option<LlmConfig> {
        if !self.fast_llm.enabled || self.fast_llm.model.trim().is_empty() {
            return None;
        }
        let base_url = if self.fast_llm.base_url.trim().is_empty() {
            self.llm.base_url.trim().to_string()
        } else {
            self.fast_llm.base_url.trim().to_string()
        };
        if self.is_local_privacy_mode() && !is_local_url(&base_url) {
            return None;
        }
        let same_provider =
            crate::providers::normalize_base_url(&base_url)
                == crate::providers::normalize_base_url(&self.llm.base_url);
        let api_key = if !self.fast_llm.api_key.trim().is_empty() {
            self.fast_llm.api_key.trim().to_string()
        } else if same_provider {
            self.llm.api_key.trim().to_string()
        } else {
            String::new()
        };
        if api_key.is_empty() && !is_local_url(&base_url) {
            return None;
        }
        Some(LlmConfig {
            base_url,
            api_key,
            model: self.fast_llm.model.trim().to_string(),
            thinking: self.fast_llm.thinking,
            temperature: self.fast_llm.temperature,
            max_concurrency: self.fast_llm.max_concurrency.max(1),
            extra: self.fast_llm.extra.clone(),
        })
    }

    pub fn fast_llm_ready(&self) -> bool {
        self.effective_fast_llm().is_some()
    }

    pub fn reranker_ready(&self) -> bool {
        if !self.reranker.enabled || self.reranker.model.trim().is_empty() {
            return false;
        }
        if self.reranker.provider.eq_ignore_ascii_case("off") {
            return false;
        }
        let local = is_local_url(&self.reranker.base_url);
        if self.is_local_privacy_mode() && !local {
            return false;
        }
        !self.reranker.api_key.trim().is_empty() || local
    }

    pub fn embedding_ready(&self) -> bool {
        if self.embedding.provider == "local" {
            return true;
        }
        if self.is_local_privacy_mode() && !is_local_url(&self.embedding.base_url) {
            return false;
        }
        !self.embedding.api_key.trim().is_empty() || is_local_url(&self.embedding.base_url)
    }

    pub fn is_ready(&self) -> bool {
        self.llm_ready() && self.embedding_ready()
    }

    /// 返回不含任何密钥的配置副本，用于导出或日志诊断。
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.llm.api_key.clear();
        copy.fast_llm.api_key.clear();
        copy.embedding.api_key.clear();
        copy.reranker.api_key.clear();
        copy
    }
}

pub fn is_local_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("localhost") || lower.contains("127.0.0.1")
}

/// 导出不含任何密钥的安全 YAML 字符串（供「导出配置」使用）。
pub fn export_redacted_yaml(cfg: &AppConfig) -> Result<String> {
    let safe = cfg.redacted();
    let val = serde_yaml::to_value(&safe)?;
    Ok(serde_yaml::to_string(&val)?)
}

/// 读取 `data/config.yaml`，并结合系统凭据管理器补全密钥（兼容旧版明文密钥与便携模式）。
pub fn load_config(paths: &Paths) -> Result<AppConfig> {
    load_config_with_store(paths, &KeyringSecretStore)
}

pub fn load_config_with_store(paths: &Paths, store: &dyn SecretStore) -> Result<AppConfig> {
    let path = paths.config();
    let mut cfg = match fs::read_to_string(&path) {
        Ok(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                AppConfig::default()
            } else {
                serde_yaml::from_str::<AppConfig>(trimmed)?
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => AppConfig::default(),
        Err(e) => return Err(CoreError::Io(e)),
    };

    if !is_portable_mode(paths) {
        // YAML 里已有旧版明文 Key 时直接平滑兼容使用；为空时从系统凭据管理器读取
        if cfg.llm.api_key.trim().is_empty() {
            let acc = secret_account(paths, "llm_api_key");
            if let Ok(Some(secret)) = store.get_secret(&acc) {
                if !secret.trim().is_empty() {
                    cfg.llm.api_key = secret;
                }
            }
        }
        if cfg.embedding.api_key.trim().is_empty() {
            let acc = secret_account(paths, "embedding_api_key");
            if let Ok(Some(secret)) = store.get_secret(&acc) {
                if !secret.trim().is_empty() {
                    cfg.embedding.api_key = secret;
                }
            }
        }
        if cfg.fast_llm.api_key.trim().is_empty() {
            let acc = secret_account(paths, "fast_llm_api_key");
            if let Ok(Some(secret)) = store.get_secret(&acc) {
                if !secret.trim().is_empty() {
                    cfg.fast_llm.api_key = secret;
                }
            }
        }
        if cfg.reranker.api_key.trim().is_empty() {
            let acc = secret_account(paths, "reranker_api_key");
            if let Ok(Some(secret)) = store.get_secret(&acc) {
                if !secret.trim().is_empty() {
                    cfg.reranker.api_key = secret;
                }
            }
        }
    }

    Ok(cfg)
}

/// 原子保存配置：优先将密钥写入系统凭据管理器，磁盘 `config.yaml` 不留明文密钥；
/// 便携模式或无凭据服务时自动回退至 `config.yaml`，并始终保留未识别字段。
pub fn save_config(cfg: &AppConfig, paths: &Paths) -> Result<()> {
    save_config_with_store(cfg, paths, &KeyringSecretStore)
}

pub fn save_config_with_store(
    cfg: &AppConfig,
    paths: &Paths,
    store: &dyn SecretStore,
) -> Result<()> {
    paths.ensure()?;
    let default = AppConfig::default();
    let portable = is_portable_mode(paths);

    // 1. 尝试托管 llm / fast_llm / embedding / reranker 密钥到系统凭据管理器
    let llm_key_on_disk = persist_secret(
        paths,
        store,
        portable,
        "llm_api_key",
        cfg.llm.api_key.trim(),
    );
    let fast_llm_key_on_disk = persist_secret(
        paths,
        store,
        portable,
        "fast_llm_api_key",
        cfg.fast_llm.api_key.trim(),
    );
    let emb_key_on_disk = persist_secret(
        paths,
        store,
        portable,
        "embedding_api_key",
        cfg.embedding.api_key.trim(),
    );
    let reranker_key_on_disk = persist_secret(
        paths,
        store,
        portable,
        "reranker_api_key",
        cfg.reranker.api_key.trim(),
    );

    // 2. 读取磁盘已有映射，确保不会丢弃未识别字段
    let mut root = match fs::read_to_string(paths.config()) {
        Ok(s) => match serde_yaml::from_str::<serde_yaml::Mapping>(&s) {
            Ok(map) => map,
            Err(_) => serde_yaml::Mapping::new(),
        },
        Err(_) => serde_yaml::Mapping::new(),
    };

    for (k, v) in &cfg.extra {
        root.insert(Value::String(k.clone()), v.clone());
    }

    // llm 区块：使用 keyring 成功托管时，磁盘不写明文 api_key
    let mut llm_map = serde_yaml::Mapping::new();
    llm_map.insert(
        Value::String("base_url".into()),
        Value::String(cfg.llm.base_url.clone()),
    );
    llm_map.insert(
        Value::String("model".into()),
        Value::String(cfg.llm.model.clone()),
    );
    if !llm_key_on_disk.is_empty() {
        llm_map.insert(
            Value::String("api_key".into()),
            Value::String(llm_key_on_disk),
        );
    }
    if cfg.llm.thinking != default.llm.thinking {
        llm_map.insert(Value::String("thinking".into()), Value::Bool(cfg.llm.thinking));
    }
    if (cfg.llm.temperature - default.llm.temperature).abs() > f32::EPSILON {
        llm_map.insert(
            Value::String("temperature".into()),
            serde_yaml::to_value(cfg.llm.temperature)?,
        );
    }
    if cfg.llm.max_concurrency != default.llm.max_concurrency {
        llm_map.insert(
            Value::String("max_concurrency".into()),
            Value::Number((cfg.llm.max_concurrency as u64).into()),
        );
    }
    for (k, v) in &cfg.llm.extra {
        llm_map.insert(Value::String(k.clone()), v.clone());
    }
    root.insert(Value::String("llm".into()), Value::Mapping(llm_map));

    // fast_llm / embedding / reranker 区块：keyring 成功托管时落盘 api_key 为空
    if cfg.ai_mode != default.ai_mode {
        root.insert(
            Value::String("ai_mode".into()),
            Value::String(cfg.ai_mode.clone()),
        );
    } else {
        root.remove(Value::String("ai_mode".into()));
    }

    let mut fast_for_disk = cfg.fast_llm.clone();
    fast_for_disk.api_key = fast_llm_key_on_disk;
    update_section(&mut root, "fast_llm", &fast_for_disk, &default.fast_llm)?;

    let mut emb_for_disk = cfg.embedding.clone();
    emb_for_disk.api_key = emb_key_on_disk;
    update_section(&mut root, "embedding", &emb_for_disk, &default.embedding)?;

    let mut reranker_for_disk = cfg.reranker.clone();
    reranker_for_disk.api_key = reranker_key_on_disk;
    update_section(&mut root, "reranker", &reranker_for_disk, &default.reranker)?;

    update_section(&mut root, "chunk", &cfg.chunk, &default.chunk)?;
    update_section(&mut root, "retrieval", &cfg.retrieval, &default.retrieval)?;
    update_section(&mut root, "answer", &cfg.answer, &default.answer)?;
    update_section(&mut root, "profile", &cfg.profile, &default.profile)?;
    update_section(&mut root, "privacy", &cfg.privacy, &default.privacy)?;
    update_section(&mut root, "collector", &cfg.collector, &default.collector)?;
    update_section(&mut root, "notifications", &cfg.notifications, &default.notifications)?;
    update_section(&mut root, "mcp", &cfg.mcp, &default.mcp)?;
    update_section(&mut root, "export", &cfg.export, &default.export)?;
    update_section(&mut root, "desktop", &cfg.desktop, &default.desktop)?;
    update_section(&mut root, "network", &cfg.network, &default.network)?;
    update_section(&mut root, "updater", &cfg.updater, &default.updater)?;
    update_section(&mut root, "security", &cfg.security, &default.security)?;

    if let Some(owner) = &cfg.owner_id {
        root.insert(
            Value::String("owner_id".into()),
            Value::String(owner.clone()),
        );
    } else {
        root.remove(Value::String("owner_id".into()));
    }

    let body = serde_yaml::to_string(&Value::Mapping(root))?;
    let content = format!(
        "# 栖语配置。API Key 默认托管于系统凭据管理器；便携模式或回退时可写于此处。\n{}",
        body
    );

    let tmp = paths.config().with_extension("yaml.tmp");
    fs::write(&tmp, content.as_bytes())?;
    fs::rename(&tmp, paths.config())?;
    Ok(())
}

/// 清除当前数据目录已保存的全部模型 API 密钥（同时移除系统凭据管理器与 `config.yaml` 中的明文密钥）。
pub fn clear_all_saved_secrets(paths: &Paths) -> Result<()> {
    clear_all_saved_secrets_with_store(paths, &KeyringSecretStore)
}

pub fn clear_all_saved_secrets_with_store(paths: &Paths, store: &dyn SecretStore) -> Result<()> {
    for field in [
        "llm_api_key",
        "fast_llm_api_key",
        "embedding_api_key",
        "reranker_api_key",
    ] {
        let acc = secret_account(paths, field);
        let _ = store.delete_secret(&acc);
    }
    let mut cfg = load_config_with_store(paths, store)?;
    cfg.llm.api_key.clear();
    cfg.fast_llm.api_key.clear();
    cfg.embedding.api_key.clear();
    cfg.reranker.api_key.clear();
    save_config_with_store(&cfg, paths, store)
}

// ———— 自定义数据存放位置（引导指针 + 安全迁移）————

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct DataLocationPointer {
    custom_data_dir: Option<String>,
    updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DataLocationInfo {
    pub current_dir: String,
    pub default_dir: String,
    pub custom_dir: Option<String>,
    pub env_overridden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DataLocationChangeResult {
    pub current_dir: String,
    pub previous_dir: String,
    pub migrated_files: usize,
    pub migrated_bytes: u64,
    pub requires_restart: bool,
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// 返回保存自定义数据目录引导配置的文件路径。
pub fn data_location_pointer_file(root: &Path) -> PathBuf {
    if let Some(v) = env::var_os(DATA_LOCATION_FILE_ENV) {
        let p = PathBuf::from(v);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    #[cfg(target_os = "windows")]
    if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local_app_data);
        if !base.as_os_str().is_empty() {
            return base.join("DouyinAgent").join("data_location.json");
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = env::var_os("HOME") {
        let base = PathBuf::from(home);
        if !base.as_os_str().is_empty() {
            return base
                .join("Library")
                .join("Application Support")
                .join("DouyinAgent")
                .join("data_location.json");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = env::var_os("XDG_CONFIG_HOME") {
            let base = PathBuf::from(xdg);
            if !base.as_os_str().is_empty() {
                return base.join("DouyinAgent").join("data_location.json");
            }
        }
        if let Some(home) = env::var_os("HOME") {
            let base = PathBuf::from(home);
            if !base.as_os_str().is_empty() {
                return base
                    .join(".config")
                    .join("DouyinAgent")
                    .join("data_location.json");
            }
        }
    }
    root.join(".data_location.json")
}

fn validate_custom_data_dir_path(raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Config("数据存放目录不能为空".to_string()));
    }
    let path = PathBuf::from(trimmed);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(CoreError::Config(
            "数据存放目录不能包含上级路径引用（..）".to_string(),
        ));
    }
    if !path.is_absolute() {
        return Err(CoreError::Config(
            "请选择绝对路径作为自定义数据存放位置".to_string(),
        ));
    }
    Ok(path)
}

fn read_custom_data_dir_from(pointer_file: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(pointer_file).ok()?;
    let parsed: DataLocationPointer = serde_json::from_str(&raw).ok()?;
    let dir = parsed.custom_data_dir?;
    validate_custom_data_dir_path(&dir).ok()
}

pub fn read_custom_data_dir(root: &Path) -> Option<PathBuf> {
    let pointer = data_location_pointer_file(root);
    read_custom_data_dir_from(&pointer)
}

fn write_data_location_pointer(pointer_file: &Path, custom_dir: Option<&Path>) -> Result<()> {
    match custom_dir {
        Some(dir) => {
            if let Some(parent) = pointer_file.parent() {
                fs::create_dir_all(parent)?;
            }
            let payload = DataLocationPointer {
                custom_data_dir: Some(dir.to_string_lossy().to_string()),
                updated_at: now_unix_secs(),
            };
            let body = serde_json::to_string_pretty(&payload)?;
            let tmp = pointer_file.with_extension("json.tmp");
            fs::write(&tmp, body.as_bytes())?;
            fs::rename(&tmp, pointer_file)?;
        }
        None => {
            if pointer_file.exists() {
                fs::remove_file(pointer_file)?;
            }
        }
    }
    Ok(())
}

/// 查询当前数据存放位置、默认目录与自定义配置状态。
pub fn get_data_location_info(paths: &Paths) -> DataLocationInfo {
    get_data_location_info_with_pointer(paths, &data_location_pointer_file(&paths.root))
}

pub fn get_data_location_info_with_pointer(
    paths: &Paths,
    pointer_file: &Path,
) -> DataLocationInfo {
    let env_overridden = env::var_os(DATA_DIR_ENV)
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let default_dir = paths.root.join("data");
    let custom_dir = read_custom_data_dir_from(pointer_file)
        .map(|p| p.to_string_lossy().to_string());
    DataLocationInfo {
        current_dir: paths.data.to_string_lossy().to_string(),
        default_dir: default_dir.to_string_lossy().to_string(),
        custom_dir,
        env_overridden,
    }
}

fn probe_dir_writable(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let probe = dir.join(format!(".qiyu_write_probe_{}.tmp", std::process::id()));
    fs::write(&probe, b"ok").map_err(|e| {
        CoreError::Config(format!(
            "目标目录不可写（{}）：{}",
            dir.display(),
            e
        ))
    })?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(usize, u64)> {
    let mut files = 0usize;
    let mut bytes = 0u64;
    if !src.is_dir() {
        return Ok((0, 0));
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.ends_with(".tmp")
            || name_str.ends_with("-wal")
            || name_str.ends_with("-shm")
            || name_str.starts_with(".qiyu_write_probe_")
        {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if meta.is_dir() {
            let (f, b) = copy_dir_recursive(&from, &to)?;
            files += f;
            bytes += b;
        } else if meta.is_file() {
            let copied = fs::copy(&from, &to)?;
            files += 1;
            bytes += copied;
        }
    }
    Ok((files, bytes))
}

fn migrate_user_data_files(
    old_paths: &Paths,
    new_paths: &Paths,
    store: &dyn SecretStore,
) -> Result<(usize, u64)> {
    // 迁移前先用旧路径读出完整配置（包含托管于系统凭据管理器中的密钥）
    let had_config = old_paths.config().exists();
    let loaded_cfg = if had_config {
        Some(load_config_with_store(old_paths, store)?)
    } else {
        None
    };

    new_paths.ensure()?;
    let mut files = 0usize;
    let mut bytes = 0u64;

    // 1. 先复制 .portable 标记，保证后续 save_config 遵循原便携模式策略
    let old_portable = old_paths.data.join(".portable");
    if old_portable.is_file() {
        let copied = fs::copy(&old_portable, new_paths.data.join(".portable"))?;
        files += 1;
        bytes += copied;
    }

    // 2. 数据库使用 SQLite Online Backup API 完整快照，安全兼容 WAL 模式
    if old_paths.db().is_file() {
        crate::db::backup_to(&old_paths.db(), &new_paths.db())?;
        let db_len = fs::metadata(new_paths.db()).map(|m| m.len()).unwrap_or(0);
        files += 1;
        bytes += db_len;
    }

    // 3. 复制单文件资产
    for single in [
        "config.yaml",
        "my_profile.md",
        "chat_history.json",
        "quick-shortcut.txt",
    ] {
        let src = old_paths.data.join(single);
        if src.is_file() {
            let copied = fs::copy(&src, new_paths.data.join(single))?;
            files += 1;
            bytes += copied;
        }
    }

    // 4. 递归复制用户数据目录
    for subdir in [
        "raw_jsonl",
        "collector",
        "skills",
        "reports",
        "models",
        "media",
        "security",
        "eval",
    ] {
        let src = old_paths.data.join(subdir);
        if src.is_dir() {
            let (f, b) = copy_dir_recursive(&src, &new_paths.data.join(subdir))?;
            files += f;
            bytes += b;
        }
    }

    // 5. 为新路径重新托管密钥（因为 keyring 账号名按数据目录路径哈希隔离）
    if let Some(cfg) = loaded_cfg {
        save_config_with_store(&cfg, new_paths, store)?;
    }

    Ok((files, bytes))
}

/// 修改自定义数据存放位置（可选将现有数据安全迁移至新目录），并更新引导指针文件。
pub fn change_data_dir(
    current: &Paths,
    target_dir: &str,
    migrate: bool,
) -> Result<(Paths, DataLocationChangeResult)> {
    let pointer = data_location_pointer_file(&current.root);
    change_data_dir_with_store_and_pointer(current, target_dir, migrate, &KeyringSecretStore, &pointer)
}

pub fn change_data_dir_with_store_and_pointer(
    current: &Paths,
    target_dir: &str,
    migrate: bool,
    store: &dyn SecretStore,
    pointer_file: &Path,
) -> Result<(Paths, DataLocationChangeResult)> {
    let target = validate_custom_data_dir_path(target_dir)?;
    probe_dir_writable(&target)?;

    let old_canon = fs::canonicalize(&current.data).unwrap_or_else(|_| current.data.clone());
    let new_canon = fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
    if old_canon == new_canon {
        return Err(CoreError::Config(
            "所选目录与当前数据存放位置相同，无需更改".to_string(),
        ));
    }
    if migrate && (new_canon.starts_with(&old_canon) || old_canon.starts_with(&new_canon)) {
        return Err(CoreError::Config(
            "启用数据迁移时，目标目录不能是当前数据目录的子目录或父目录，请另选独立文件夹"
                .to_string(),
        ));
    }

    let new_paths = Paths::new(target.clone(), current.root.clone());
    let (migrated_files, migrated_bytes) = if migrate {
        migrate_user_data_files(current, &new_paths, store)?
    } else {
        new_paths.ensure()?;
        (0, 0)
    };

    let default_dir = current.root.join("data");
    let default_canon = fs::canonicalize(&default_dir).unwrap_or(default_dir);
    if new_canon == default_canon {
        write_data_location_pointer(pointer_file, None)?;
    } else {
        write_data_location_pointer(pointer_file, Some(&target))?;
    }

    let result = DataLocationChangeResult {
        current_dir: new_paths.data.to_string_lossy().to_string(),
        previous_dir: current.data.to_string_lossy().to_string(),
        migrated_files,
        migrated_bytes,
        requires_restart: false,
    };
    Ok((new_paths, result))
}

/// 恢复默认数据存放位置（`<root>/data`），可选迁移当前数据回去。
pub fn reset_data_dir(
    current: &Paths,
    migrate: bool,
) -> Result<(Paths, DataLocationChangeResult)> {
    let pointer = data_location_pointer_file(&current.root);
    reset_data_dir_with_store_and_pointer(current, migrate, &KeyringSecretStore, &pointer)
}

pub fn reset_data_dir_with_store_and_pointer(
    current: &Paths,
    migrate: bool,
    store: &dyn SecretStore,
    pointer_file: &Path,
) -> Result<(Paths, DataLocationChangeResult)> {
    let default_dir = current.root.join("data");
    let old_canon = fs::canonicalize(&current.data).unwrap_or_else(|_| current.data.clone());
    let def_canon = fs::canonicalize(&default_dir).unwrap_or_else(|_| default_dir.clone());

    if old_canon == def_canon {
        write_data_location_pointer(pointer_file, None)?;
        return Ok((
            current.clone(),
            DataLocationChangeResult {
                current_dir: current.data.to_string_lossy().to_string(),
                previous_dir: current.data.to_string_lossy().to_string(),
                migrated_files: 0,
                migrated_bytes: 0,
                requires_restart: false,
            },
        ));
    }

    change_data_dir_with_store_and_pointer(
        current,
        &default_dir.to_string_lossy(),
        migrate,
        store,
        pointer_file,
    )
}

/// 若系统凭据管理器可用且非便携模式，将密钥存入凭据管理器并返回空字符串（不写明文到磁盘）；
/// 否则返回原始密钥以回退保存到 `config.yaml`。
fn persist_secret(
    paths: &Paths,
    store: &dyn SecretStore,
    portable: bool,
    field: &str,
    value: &str,
) -> String {
    if portable {
        return value.to_string();
    }
    let acc = secret_account(paths, field);
    if value.is_empty() {
        let _ = store.delete_secret(&acc);
        return String::new();
    }
    match store.set_secret(&acc, value) {
        Ok(()) => String::new(),
        Err(_) => value.to_string(),
    }
}

fn update_section<T: Serialize + PartialEq>(
    root: &mut serde_yaml::Mapping,
    key: &str,
    value: &T,
    default: &T,
) -> Result<()> {
    let k = Value::String(key.to_string());
    if value == default {
        root.remove(&k);
    } else {
        let mut val = serde_yaml::to_value(value)?;
        let def_val = serde_yaml::to_value(default)?;
        if let (Value::Mapping(cur), Value::Mapping(def)) = (&mut val, &def_val) {
            cur.retain(|fk, fv| def.get(fk) != Some(fv));
            if cur.is_empty() {
                root.remove(&k);
                return Ok(());
            }
        }
        root.insert(k, val);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tempfile::tempdir;

    #[derive(Default)]
    struct MemorySecretStore {
        map: Mutex<HashMap<String, String>>,
    }

    impl SecretStore for MemorySecretStore {
        fn get_secret(&self, account: &str) -> std::result::Result<Option<String>, String> {
            Ok(self.map.lock().unwrap().get(account).cloned())
        }
        fn set_secret(&self, account: &str, secret: &str) -> std::result::Result<(), String> {
            self.map
                .lock()
                .unwrap()
                .insert(account.to_string(), secret.to_string());
            Ok(())
        }
        fn delete_secret(&self, account: &str) -> std::result::Result<(), String> {
            self.map.lock().unwrap().remove(account);
            Ok(())
        }
    }

    struct FailingSecretStore;
    impl SecretStore for FailingSecretStore {
        fn get_secret(&self, _: &str) -> std::result::Result<Option<String>, String> {
            Err("no keyring service".into())
        }
        fn set_secret(&self, _: &str, _: &str) -> std::result::Result<(), String> {
            Err("no keyring service".into())
        }
        fn delete_secret(&self, _: &str) -> std::result::Result<(), String> {
            Err("no keyring service".into())
        }
    }

    #[test]
    fn keyring_stores_secrets_off_disk_and_migrates_legacy_plaintext() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let store = MemorySecretStore::default();

        // 1. 旧版明文 config.yaml + 未知字段平滑读取
        fs::write(
            paths.config(),
            "llm:\n  base_url: https://api.deepseek.com\n  model: deepseek-flash\n  api_key: sk-legacy-key\n  custom_llm_flag: true\ncustom_top: 你好世界\nembedding:\n  provider: api\n  api_key: sk-emb-key\nprivacy:\n  masking: false\n",
        )
        .unwrap();

        let mut cfg = load_config_with_store(&paths, &store).unwrap();
        assert_eq!(cfg.llm.api_key, "sk-legacy-key");
        assert_eq!(cfg.embedding.api_key, "sk-emb-key");
        assert!(!cfg.privacy.masking);
        assert!(cfg.extra.contains_key("custom_top"));
        assert!(cfg.llm.extra.contains_key("custom_llm_flag"));

        // 2. 保存后密钥迁入凭据管理器，磁盘 YAML 不含明文密钥，同时保留未知字段
        cfg.privacy.include_groups = true;
        save_config_with_store(&cfg, &paths, &store).unwrap();

        let raw_yaml = fs::read_to_string(paths.config()).unwrap();
        assert!(!raw_yaml.contains("sk-legacy-key"));
        assert!(!raw_yaml.contains("sk-emb-key"));

        // 3. 重新读取可从凭据管理器完整恢复密钥与未知字段
        let reloaded = load_config_with_store(&paths, &store).unwrap();
        assert_eq!(reloaded.llm.api_key, "sk-legacy-key");
        assert_eq!(reloaded.embedding.api_key, "sk-emb-key");
        assert!(reloaded.privacy.include_groups);
        assert_eq!(
            reloaded.extra.get("custom_top"),
            Some(&Value::String("你好世界".into()))
        );
        assert_eq!(
            reloaded.llm.extra.get("custom_llm_flag"),
            Some(&Value::Bool(true))
        );

        // 4. 导出配置绝不含密钥
        let exported = export_redacted_yaml(&reloaded).unwrap();
        assert!(!exported.contains("sk-legacy-key"));
        assert!(!exported.contains("sk-emb-key"));
    }

    #[test]
    fn fallback_and_portable_mode_store_keys_in_yaml() {
        // 无凭据服务环境回退
        let dir1 = tempdir().unwrap();
        let paths1 = Paths::from_data_dir(dir1.path());
        let mut cfg = AppConfig::default();
        cfg.llm.api_key = "sk-fallback".into();
        save_config_with_store(&cfg, &paths1, &FailingSecretStore).unwrap();
        let yaml1 = fs::read_to_string(paths1.config()).unwrap();
        assert!(yaml1.contains("sk-fallback"));
        let loaded1 = load_config_with_store(&paths1, &FailingSecretStore).unwrap();
        assert_eq!(loaded1.llm.api_key, "sk-fallback");

        // 便携模式（.portable 标记文件）不写入凭据管理器
        let dir2 = tempdir().unwrap();
        let paths2 = Paths::from_data_dir(dir2.path());
        fs::write(paths2.data.join(".portable"), "").unwrap();
        let mem = MemorySecretStore::default();
        cfg.llm.api_key = "sk-portable".into();
        save_config_with_store(&cfg, &paths2, &mem).unwrap();
        assert!(mem.map.lock().unwrap().is_empty());
        let loaded2 = load_config_with_store(&paths2, &mem).unwrap();
        assert_eq!(loaded2.llm.api_key, "sk-portable");
    }

    #[test]
    fn fast_llm_and_reranker_secrets_isolate_providers_and_respect_local_privacy() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let store = MemorySecretStore::default();

        let mut cfg = AppConfig::default();
        cfg.llm.base_url = "https://api.deepseek.com".into();
        cfg.llm.api_key = "sk-main-only".into();
        cfg.llm.model = "deepseek-reasoner".into();

        // 同厂商：未单独填 fast_llm.api_key 时可继承主模型密钥
        cfg.fast_llm.enabled = true;
        cfg.fast_llm.model = "deepseek-chat".into();
        let eff_same = cfg.effective_fast_llm().expect("同厂商应自动继承密钥");
        assert_eq!(eff_same.api_key, "sk-main-only");
        assert_eq!(eff_same.base_url, "https://api.deepseek.com");

        // 跨厂商：未填 fast_llm.api_key 时绝不沿用主模型密钥
        cfg.fast_llm.base_url = "https://dashscope.aliyuncs.com/compatible-mode/v1".into();
        assert!(cfg.effective_fast_llm().is_none());

        // 填入独立 fast_llm & reranker 密钥并落盘，应走系统凭据管理器且不写明文
        cfg.fast_llm.api_key = "sk-fast-secret".into();
        cfg.reranker.enabled = true;
        cfg.reranker.api_key = "sk-rerank-secret".into();
        assert!(cfg.fast_llm_ready());
        assert!(cfg.reranker_ready());

        save_config_with_store(&cfg, &paths, &store).unwrap();
        let yaml = fs::read_to_string(paths.config()).unwrap();
        assert!(!yaml.contains("sk-main-only"));
        assert!(!yaml.contains("sk-fast-secret"));
        assert!(!yaml.contains("sk-rerank-secret"));

        let reloaded = load_config_with_store(&paths, &store).unwrap();
        assert_eq!(reloaded.fast_llm.api_key, "sk-fast-secret");
        assert_eq!(reloaded.reranker.api_key, "sk-rerank-secret");

        let exported = export_redacted_yaml(&reloaded).unwrap();
        assert!(!exported.contains("sk-fast-secret"));
        assert!(!exported.contains("sk-rerank-secret"));

        // local_privacy 模式禁止远端 LLM / Fast LLM / Reranker
        let mut priv_cfg = reloaded;
        priv_cfg.ai_mode = "local_privacy".into();
        assert!(!priv_cfg.llm_ready());
        assert!(!priv_cfg.fast_llm_ready());
        assert!(!priv_cfg.reranker_ready());
    }

    #[test]
    fn custom_data_dir_migrates_db_secrets_and_rejects_nested_dir() {
        let root_tmp = tempdir().unwrap();
        let old_dir = root_tmp.path().join("data");
        let new_dir = tempdir().unwrap();
        let pointer_file = root_tmp.path().join("data_location.json");
        let store = MemorySecretStore::default();

        let old_paths = Paths::new(&old_dir, root_tmp.path());
        old_paths.ensure().unwrap();

        // 写入配置（密钥托管于 store）、SQLite 数据库与用户画像
        let mut cfg = AppConfig::default();
        cfg.llm.api_key = "sk-migrate-key".into();
        cfg.desktop.close_action = "tray".into();
        cfg.network.mode = "custom".into();
        cfg.network.proxy_url = "http://127.0.0.1:7890".into();
        cfg.updater.mirrors = vec!["https://ghfast.top".into()];
        cfg.security.auto_lock_minutes = 15;
        save_config_with_store(&cfg, &old_paths, &store).unwrap();
        fs::write(old_paths.profile(), "# 我的心象").unwrap();
        fs::write(old_paths.raw_jsonl().join("sample.jsonl"), "{}\n").unwrap();
        let conn = crate::db::connect(&old_paths).unwrap();
        crate::db::set_meta(&conn, "test_marker", "migrated_ok").unwrap();
        drop(conn);

        // 拒绝迁入自身子目录
        let nested = old_dir.join("sub");
        assert!(change_data_dir_with_store_and_pointer(
            &old_paths,
            &nested.to_string_lossy(),
            true,
            &store,
            &pointer_file
        )
        .is_err());

        // 拒绝包含 .. 穿越
        assert!(change_data_dir_with_store_and_pointer(
            &old_paths,
            &format!("{}/../escape", new_dir.path().display()),
            false,
            &store,
            &pointer_file
        )
        .is_err());

        // 正常迁移至新目录
        let (new_paths, res) = change_data_dir_with_store_and_pointer(
            &old_paths,
            &new_dir.path().to_string_lossy(),
            true,
            &store,
            &pointer_file,
        )
        .unwrap();
        assert!(res.migrated_files >= 3);
        assert!(res.migrated_bytes > 0);
        assert_eq!(new_paths.data, new_dir.path());
        assert_eq!(read_custom_data_dir_from(&pointer_file), Some(new_dir.path().to_path_buf()));

        // 验证新目录的 DB、画像、4个新配置段以及系统凭据管理器密钥全部完整保留
        let new_conn = crate::db::open_readonly(&new_paths).unwrap().unwrap();
        assert_eq!(
            crate::db::get_meta(&new_conn, "test_marker").unwrap().as_deref(),
            Some("migrated_ok")
        );
        drop(new_conn);
        assert_eq!(fs::read_to_string(new_paths.profile()).unwrap(), "# 我的心象");
        let reloaded = load_config_with_store(&new_paths, &store).unwrap();
        assert_eq!(reloaded.llm.api_key, "sk-migrate-key");
        assert_eq!(reloaded.desktop.close_action, "tray");
        assert_eq!(reloaded.network.proxy_url, "http://127.0.0.1:7890");
        assert_eq!(reloaded.updater.mirrors, vec!["https://ghfast.top".to_string()]);
        assert_eq!(reloaded.security.auto_lock_minutes, 15);

        // 验证清空全部密钥
        clear_all_saved_secrets_with_store(&new_paths, &store).unwrap();
        let after_clear = load_config_with_store(&new_paths, &store).unwrap();
        assert!(after_clear.llm.api_key.is_empty());

        // 恢复默认目录会清理引导指针文件
        let (reset_paths, _) =
            reset_data_dir_with_store_and_pointer(&new_paths, false, &store, &pointer_file)
                .unwrap();
        assert_eq!(reset_paths.data, old_dir);
        assert!(!pointer_file.exists());
    }
}
