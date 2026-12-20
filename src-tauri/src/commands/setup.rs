//! SetupView 对应 IPC 服务与 Tauri 命令：配置读写、模型列表拉取、连通性测试。

use crate::commands::{
    AppConfigDto, ConnectionTestResult, EmbeddingConfigDto, LlmConfigDto, NotificationConfigDto,
    PrivacyConfigDto,
};
use crate::state::AppState;
use douyin_core::config::{save_config as core_save_config, LlmConfig};
use douyin_core::llm::LlmClient;
use douyin_core::providers::find_models_with_network;
use douyin_core::updater::{self, UpdateCheckResult};

pub fn get_config_impl(state: &AppState) -> Result<AppConfigDto, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let has_key = !cfg.llm.api_key.trim().is_empty();
    Ok(AppConfigDto {
        llm: LlmConfigDto {
            base_url: cfg.llm.base_url,
            model: cfg.llm.model,
            api_key: None,
            has_key: Some(has_key),
        },
        privacy: PrivacyConfigDto {
            masking: cfg.privacy.masking,
            include_groups: cfg.privacy.include_groups,
        },
        embedding: EmbeddingConfigDto {
            model: cfg.embedding.local_model,
            directory: cfg.embedding.model_dir.unwrap_or_default(),
        },
        notifications: Some(NotificationConfigDto {
            daily_memory_enabled: cfg.notifications.daily_memory_enabled,
            fading_days: cfg.notifications.fading_days.max(1),
        }),
    })
}

pub fn save_config_impl(state: &AppState, dto: AppConfigDto) -> Result<(), String> {
    state.ensure_unlocked()?;
    let mut cfg = state.load_config()?;
    cfg.llm.base_url = dto.llm.base_url.trim().to_string();
    cfg.llm.model = dto.llm.model.trim().to_string();
    if let Some(key) = dto.llm.api_key {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            cfg.llm.api_key = trimmed.to_string();
        } else if dto.llm.has_key != Some(true) {
            cfg.llm.api_key.clear();
        }
    } else if dto.llm.has_key == Some(false) {
        cfg.llm.api_key.clear();
    }

    cfg.privacy.masking = dto.privacy.masking;
    cfg.privacy.include_groups = dto.privacy.include_groups;
    if !dto.embedding.model.trim().is_empty() {
        cfg.embedding.local_model = dto.embedding.model.trim().to_string();
    }
    let dir = dto.embedding.directory.trim();
    cfg.embedding.model_dir = if dir.is_empty() {
        None
    } else {
        Some(dir.to_string())
    };
    if let Some(notif) = dto.notifications {
        cfg.notifications.daily_memory_enabled = notif.daily_memory_enabled;
        cfg.notifications.fading_days = notif.fading_days.clamp(7, 365);
    }

    let paths = state.paths();
    core_save_config(&cfg, &paths).map_err(|e| e.to_user_message())
}

fn resolve_llm_config(state: &AppState, dto: &LlmConfigDto) -> Result<LlmConfig, String> {
    let stored = state.load_config()?;
    let mut llm = stored.llm;
    if !dto.base_url.trim().is_empty() {
        llm.base_url = dto.base_url.trim().to_string();
    }
    if !dto.model.trim().is_empty() {
        llm.model = dto.model.trim().to_string();
    }
    if let Some(key) = dto.api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        llm.api_key = key.to_string();
    }
    Ok(llm)
}

pub async fn test_llm_connection_impl(
    state: &AppState,
    dto: LlmConfigDto,
) -> Result<ConnectionTestResult, String> {
    state.ensure_unlocked()?;
    let stored = state.load_config()?;
    let llm_cfg = resolve_llm_config(state, &dto)?;
    let client = LlmClient::new_with_network(llm_cfg, &stored.network);
    match client.test_connection().await {
        Ok(msg) => Ok(ConnectionTestResult {
            ok: true,
            message: msg,
        }),
        Err(e) => Ok(ConnectionTestResult {
            ok: false,
            message: e.to_user_message(),
        }),
    }
}

pub async fn list_models_impl(state: &AppState, dto: LlmConfigDto) -> Result<Vec<String>, String> {
    state.ensure_unlocked()?;
    let stored = state.load_config()?;
    let llm_cfg = resolve_llm_config(state, &dto)?;
    let (_, models) = find_models_with_network(&llm_cfg.base_url, &llm_cfg.api_key, &stored.network)
        .await
        .map_err(|e| e.to_user_message())?;
    Ok(models)
}

pub async fn check_update_impl(state: &AppState) -> Result<UpdateCheckResult, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    if cfg.is_local_privacy_mode() {
        return Err(
            "当前处于本地隐私模式，已禁止联网检查更新；请手动访问 GitHub Releases 页面查看新版本。"
                .to_string(),
        );
    }
    updater::check_for_updates_with_options(None, None, None, &cfg.network, &cfg.updater)
        .await
        .map_err(|e| e.to_user_message())
}

pub fn open_release_url_impl(url: String) -> Result<(), String> {
    updater::open_external_release_url(&url).map_err(|e| e.to_user_message())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn check_update(state: tauri::State<'_, AppState>) -> Result<UpdateCheckResult, String> {
    check_update_impl(&state).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn open_release_url(url: String) -> Result<(), String> {
    open_release_url_impl(url)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_config(state: tauri::State<'_, AppState>) -> Result<AppConfigDto, String> {
    get_config_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn save_config(state: tauri::State<'_, AppState>, cfg: AppConfigDto) -> Result<(), String> {
    save_config_impl(&state, cfg)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn test_llm_connection(
    state: tauri::State<'_, AppState>,
    cfg: LlmConfigDto,
) -> Result<ConnectionTestResult, String> {
    test_llm_connection_impl(&state, cfg).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn list_models(
    state: tauri::State<'_, AppState>,
    cfg: LlmConfigDto,
) -> Result<Vec<String>, String> {
    list_models_impl(&state, cfg).await
}
