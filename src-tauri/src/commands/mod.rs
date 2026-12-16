//! Tauri IPC 命令与前后端 DTO 契约（与 `frontend/src/api/types.ts` 严格一致）。

pub mod chat;
pub mod memory;
pub mod setup;
pub mod sync;

use serde::{Deserialize, Serialize};

/// 安全派发后台异步任务：桌面模式下始终提交到 Tauri 管理的 Tokio 运行时，
/// 防止同步线程调用 `tokio::spawn` 触发 `no reactor running` panic 导致闪退。
pub(crate) fn spawn_bg<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    #[cfg(feature = "desktop")]
    {
        let _ = tauri::async_runtime::spawn(fut);
    }
    #[cfg(not(feature = "desktop"))]
    {
        tokio::spawn(fut);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmConfigDto {
    pub base_url: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_key: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyConfigDto {
    pub masking: bool,
    pub include_groups: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingConfigDto {
    pub model: String,
    pub directory: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfigDto {
    pub llm: LlmConfigDto,
    pub privacy: PrivacyConfigDto,
    pub embedding: EmbeddingConfigDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactDto {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankDto {
    pub id: String,
    pub name: String,
    pub messages: i64,
    pub mine: i64,
    pub active_days: i64,
    pub reply_minutes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsTotalsDto {
    pub messages: i64,
    pub contacts: i64,
    pub active_days: i64,
    pub shares: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthlyDto {
    pub month: String,
    pub mine: i64,
    pub theirs: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicDto {
    pub name: String,
    pub sent: i64,
    pub received: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsDataDto {
    pub totals: StatsTotalsDto,
    pub monthly: Vec<MonthlyDto>,
    pub heatmap: Vec<Vec<i64>>,
    pub contacts: Vec<RankDto>,
    pub topics: Vec<TopicDto>,
    pub authors: Vec<(String, i64)>,
    pub words: Vec<(String, i64)>,
    pub emoji: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginalDto {
    pub sender: String,
    pub time: String,
    pub text: String,
    pub mine: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hit: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDto {
    pub text: String,
    pub estimate: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskRequestDto {
    pub session_id: String,
    pub question: String,
    #[serde(default)]
    pub contacts: Option<Vec<String>>,
    #[serde(default)]
    pub since_ts: Option<i64>,
    #[serde(default)]
    pub until_ts: Option<i64>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub reply_in_style: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TaskStartRequestDto {
    Sync {
        ids: Vec<String>,
        incremental: bool,
    },
    Import {
        paths: Vec<String>,
    },
    Build,
    Profile,
}
