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
use std::path::{Path, PathBuf};

pub const DATA_DIR_ENV: &str = "DOUYIN_AGENT_DATA_DIR";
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

    /// 默认路径解析：优先 `DOUYIN_AGENT_DATA_DIR`，否则取根目录下的 `data/`。
    pub fn resolve() -> Self {
        let root = detect_default_root();
        let data = match env::var_os(DATA_DIR_ENV) {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => root.join("data"),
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
pub struct EmbeddingConfig {
    pub provider: String,
    pub local_model: String,
    pub hf_endpoint: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub batch_size: usize,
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
            hf_endpoint: "https://hf-mirror.com".to_string(),
            base_url: "https://api.siliconflow.cn/v1".to_string(),
            api_key: String::new(),
            model: "BAAI/bge-m3".to_string(),
            batch_size: 16,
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
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            browser_channel: "auto".to_string(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct AppConfig {
    pub llm: LlmConfig,
    pub embedding: EmbeddingConfig,
    pub chunk: ChunkConfig,
    pub retrieval: RetrievalConfig,
    pub answer: AnswerConfig,
    pub profile: ProfileConfig,
    pub privacy: PrivacyConfig,
    pub collector: CollectorConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
    /// 保留用户或旧版配置中的未知顶层字段，避免升级丢失配置。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl AppConfig {
    pub fn llm_ready(&self) -> bool {
        !self.llm.api_key.trim().is_empty() || is_local_url(&self.llm.base_url)
    }

    pub fn embedding_ready(&self) -> bool {
        self.embedding.provider == "local"
            || !self.embedding.api_key.trim().is_empty()
            || is_local_url(&self.embedding.base_url)
    }

    pub fn is_ready(&self) -> bool {
        self.llm_ready() && self.embedding_ready()
    }

    /// 返回不含任何密钥的配置副本，用于导出或日志诊断。
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.llm.api_key.clear();
        copy.embedding.api_key.clear();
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

    // 1. 尝试托管 llm.api_key 与 embedding.api_key 到系统凭据管理器
    let llm_key_on_disk = persist_secret(
        paths,
        store,
        portable,
        "llm_api_key",
        cfg.llm.api_key.trim(),
    );
    let emb_key_on_disk = persist_secret(
        paths,
        store,
        portable,
        "embedding_api_key",
        cfg.embedding.api_key.trim(),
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

    // embedding 区块：将落盘版本中的 api_key 替换为实际需落盘的值（keyring 成功时为空）
    let mut emb_for_disk = cfg.embedding.clone();
    emb_for_disk.api_key = emb_key_on_disk;
    update_section(&mut root, "embedding", &emb_for_disk, &default.embedding)?;
    update_section(&mut root, "chunk", &cfg.chunk, &default.chunk)?;
    update_section(&mut root, "retrieval", &cfg.retrieval, &default.retrieval)?;
    update_section(&mut root, "answer", &cfg.answer, &default.answer)?;
    update_section(&mut root, "profile", &cfg.profile, &default.profile)?;
    update_section(&mut root, "privacy", &cfg.privacy, &default.privacy)?;
    update_section(&mut root, "collector", &cfg.collector, &default.collector)?;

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
        "# 抖音记忆助手配置。API Key 默认托管于系统凭据管理器；便携模式或回退时可写于此处。\n{}",
        body
    );

    let tmp = paths.config().with_extension("yaml.tmp");
    fs::write(&tmp, content.as_bytes())?;
    fs::rename(&tmp, paths.config())?;
    Ok(())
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
}
