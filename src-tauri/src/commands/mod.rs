//! Tauri IPC 命令与前后端 DTO 契约（与 `frontend/src/api/types.ts` 严格一致）。

#[cfg(feature = "desktop")]
pub mod archive;
pub mod chat;
pub mod memory;
pub mod setup;
pub mod sync;
pub mod system;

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
pub struct NotificationConfigDto {
    pub daily_memory_enabled: bool,
    pub fading_days: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryExportDirDto {
    pub custom_dir: Option<String>,
    pub effective_dir: String,
    pub default_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfigDto {
    pub llm: LlmConfigDto,
    pub privacy: PrivacyConfigDto,
    pub embedding: EmbeddingConfigDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<NotificationConfigDto>,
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
    pub is_group: bool,
    pub chars_mine: i64,
    pub chars_theirs: i64,
    pub my_starts: i64,
    pub their_starts: i64,
    pub my_reply_median_secs: Option<i64>,
    pub their_reply_median_secs: Option<i64>,
    pub my_reply_samples: usize,
    pub their_reply_samples: usize,
    pub shares_sent: i64,
    pub shares_received: i64,
    pub longest_streak: i64,
    #[serde(default)]
    pub avatar_sha: Option<String>,
    #[serde(default)]
    pub gender: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsTotalsDto {
    pub messages: i64,
    pub mine: i64,
    pub theirs: i64,
    pub chars_mine: i64,
    pub chars_theirs: i64,
    pub contacts: i64,
    pub active_days: i64,
    pub shares: i64,
    pub voice: i64,
    pub emoji: i64,
    pub images: i64,
    pub videos: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusiestDayDto {
    pub date: String,
    pub count: i64,
    pub contact: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestNightDto {
    pub time: String,
    pub date: String,
    pub contact: String,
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
pub struct CommonShareDto {
    pub item_id: String,
    pub title: String,
    pub author: String,
    pub topic: String,
    pub count_mine: i64,
    pub count_theirs: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableContactDto {
    pub id: String,
    pub name: String,
    pub messages: i64,
    pub is_group: bool,
    pub platform: String,
    #[serde(default)]
    pub avatar_sha: Option<String>,
    #[serde(default)]
    pub gender: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsDataDto {
    pub monthly_top_contacts: Vec<douyin_core::stats::MonthlyLeader>,
    pub most_reciprocal_contacts: Vec<douyin_core::stats::ReciprocalContact>,
    pub top_stickers: Vec<String>,
    pub totals: StatsTotalsDto,
    pub monthly: Vec<MonthlyDto>,
    pub heatmap: Vec<Vec<i64>>,
    pub hours: Vec<i64>,
    pub late_night_ratio: f64,
    pub busiest_day: Option<BusiestDayDto>,
    pub latest_night: Option<LatestNightDto>,
    pub contacts: Vec<RankDto>,
    pub topics: Vec<TopicDto>,
    pub authors: Vec<(String, i64)>,
    pub words: Vec<(String, i64)>,
    pub emoji: Vec<(String, i64)>,
    pub common_shares: Vec<CommonShareDto>,
    pub available_contacts: Vec<AvailableContactDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginalDto {
    pub msg_id: String,
    pub sender: String,
    pub time: String,
    pub text: String,
    pub mine: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conv_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDto {
    pub text: String,
    pub manual_notes: String,
    pub estimate: String,
    pub title: String,
    pub scope_type: String,
    pub updated_at: Option<i64>,
    pub exists: bool,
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
    #[serde(rename_all = "camelCase")]
    Profile {
        #[serde(default)]
        conv_ids: Option<Vec<String>>,
        #[serde(default)]
        year: Option<i32>,
    },
}
