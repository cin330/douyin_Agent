//! 系统治理、应用锁、自定义数据存放位置、存储空间、网络代理、自检探针、定时同步与更新下载 IPC 命令（Phase 8）。

#[cfg(feature = "desktop")]
use crate::commands::TaskStartRequestDto;
use crate::state::AppState;
use douyin_core::config::{
    self, save_config as core_save_config, DataLocationChangeResult, DataLocationInfo,
};
use douyin_core::db;
use douyin_core::net;
use douyin_core::scheduler::{
    self, SyncRunRecord, SyncSchedule, SyncScheduleInput,
};
use douyin_core::security::{self, AppLockStatus, ForgotPasswordResetResult};
use douyin_core::system::{self, CacheCleanupResult, DiagnosticsReport, StorageUsageReport};
use douyin_core::updater;
#[cfg(feature = "desktop")]
use douyin_core::updater::{ReleaseAsset, UpdateDownloadProgress, UpdateDownloadResult};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSettingsDto {
    pub close_action: String,
    pub launch_on_startup: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSettingsDto {
    pub mode: String,
    pub proxy_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterSettingsDto {
    pub mirrors: Vec<String>,
    pub verify_sha256: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GovernanceSettingsDto {
    pub desktop: DesktopSettingsDto,
    pub network: NetworkSettingsDto,
    pub updater: UpdaterSettingsDto,
}

// ———— 自定义数据存放位置 ————

pub fn get_data_location_impl(state: &AppState) -> Result<DataLocationInfo, String> {
    state.ensure_unlocked()?;
    Ok(config::get_data_location_info(&state.paths()))
}

pub fn change_data_location_impl(
    state: &AppState,
    target_dir: String,
    migrate: bool,
) -> Result<DataLocationChangeResult, String> {
    state.ensure_unlocked()?;
    if state.tasks.has_active_background_task() {
        return Err("当前有后台同步、建库或心象任务正在运行，请等待完成后再更改数据存放位置".to_string());
    }
    let current = state.paths();
    let (new_paths, result) =
        config::change_data_dir(&current, &target_dir, migrate).map_err(|e| e.to_user_message())?;
    state.set_paths(new_paths);
    Ok(result)
}

pub fn reset_data_location_impl(
    state: &AppState,
    migrate: bool,
) -> Result<DataLocationChangeResult, String> {
    state.ensure_unlocked()?;
    if state.tasks.has_active_background_task() {
        return Err("当前有后台任务正在运行，请等待完成后再恢复默认数据存放位置".to_string());
    }
    let current = state.paths();
    let (new_paths, result) =
        config::reset_data_dir(&current, migrate).map_err(|e| e.to_user_message())?;
    state.set_paths(new_paths);
    Ok(result)
}

// ———— 本地应用锁 & Windows Hello ————

pub fn get_app_lock_status_impl(state: &AppState) -> Result<AppLockStatus, String> {
    let paths = state.paths();
    let cfg = state.load_config().unwrap_or_default();
    let configured = security::is_app_lock_configured(&paths);
    Ok(AppLockStatus {
        configured,
        locked: configured && state.is_locked(),
        auto_lock_minutes: cfg.security.auto_lock_minutes,
        windows_hello_enabled: cfg.security.windows_hello_enabled,
        windows_hello_supported: security::is_windows_hello_supported(),
    })
}

pub fn set_app_lock_password_impl(
    state: &AppState,
    current_password: Option<String>,
    new_password: String,
    auto_lock_minutes: Option<u32>,
    windows_hello_enabled: Option<bool>,
) -> Result<AppLockStatus, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    security::set_app_lock_password(&paths, current_password.as_deref(), &new_password)
        .map_err(|e| e.to_user_message())?;
    let mut cfg = state.load_config()?;
    if let Some(mins) = auto_lock_minutes {
        cfg.security.auto_lock_minutes = mins.min(240);
    }
    if let Some(hello) = windows_hello_enabled {
        cfg.security.windows_hello_enabled = hello && security::is_windows_hello_supported();
    }
    core_save_config(&cfg, &paths).map_err(|e| e.to_user_message())?;
    state.set_locked(false);
    get_app_lock_status_impl(state)
}

pub fn update_app_lock_settings_impl(
    state: &AppState,
    auto_lock_minutes: u32,
    windows_hello_enabled: bool,
) -> Result<AppLockStatus, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let mut cfg = state.load_config()?;
    cfg.security.auto_lock_minutes = auto_lock_minutes.min(240);
    cfg.security.windows_hello_enabled =
        windows_hello_enabled && security::is_windows_hello_supported();
    core_save_config(&cfg, &paths).map_err(|e| e.to_user_message())?;
    get_app_lock_status_impl(state)
}

pub fn disable_app_lock_impl(
    state: &AppState,
    current_password: String,
) -> Result<AppLockStatus, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    security::disable_app_lock(&paths, &current_password).map_err(|e| e.to_user_message())?;
    state.set_locked(false);
    get_app_lock_status_impl(state)
}

pub fn lock_app_impl(state: &AppState) -> Result<AppLockStatus, String> {
    let paths = state.paths();
    if !security::is_app_lock_configured(&paths) {
        return Err("尚未设置应用锁密码，请先在「模型设置 › 应用锁与安全」中启用".to_string());
    }
    state.set_locked(true);
    get_app_lock_status_impl(state)
}

pub fn unlock_app_with_password_impl(
    state: &AppState,
    password: String,
) -> Result<AppLockStatus, String> {
    let paths = state.paths();
    let ok = security::verify_app_lock_password(&paths, &password)
        .map_err(|e| e.to_user_message())?;
    if !ok {
        return Err("应用锁密码不正确，请重新输入".to_string());
    }
    state.set_locked(false);
    get_app_lock_status_impl(state)
}

pub fn unlock_app_with_windows_hello_impl(state: &AppState) -> Result<AppLockStatus, String> {
    let paths = state.paths();
    if !security::is_app_lock_configured(&paths) {
        state.set_locked(false);
        return get_app_lock_status_impl(state);
    }
    let cfg = state.load_config().unwrap_or_default();
    if !cfg.security.windows_hello_enabled {
        return Err("未开启 Windows Hello 解锁，请使用应用密码解锁".to_string());
    }
    let verified = security::verify_windows_hello("请验证身份以解锁栖语")
        .map_err(|e| e.to_user_message())?;
    if !verified {
        return Err("Windows Hello 验证已取消或未通过，可改用应用密码解锁".to_string());
    }
    state.set_locked(false);
    get_app_lock_status_impl(state)
}

pub fn forgot_app_lock_reset_impl(
    state: &AppState,
    confirmed: bool,
) -> Result<ForgotPasswordResetResult, String> {
    if !confirmed {
        return Err("请先确认「忘记密码安全重置」提示后再执行".to_string());
    }
    if state.tasks.has_active_background_task() {
        state.tasks.cancel_all();
    }
    let paths = state.paths();
    let res = security::forgot_password_reset(&paths).map_err(|e| e.to_user_message())?;
    state.set_locked(false);
    Ok(res)
}

// ———— 桌面行为、网络代理、更新镜像配置 ————

pub fn get_governance_settings_impl(state: &AppState) -> Result<GovernanceSettingsDto, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    Ok(GovernanceSettingsDto {
        desktop: DesktopSettingsDto {
            close_action: cfg.desktop.close_action,
            launch_on_startup: cfg.desktop.launch_on_startup,
        },
        network: NetworkSettingsDto {
            mode: cfg.network.mode,
            proxy_url: cfg.network.proxy_url,
        },
        updater: UpdaterSettingsDto {
            mirrors: cfg.updater.mirrors,
            verify_sha256: cfg.updater.verify_sha256,
        },
    })
}

pub fn save_governance_settings_impl(
    state: &AppState,
    dto: GovernanceSettingsDto,
) -> Result<GovernanceSettingsDto, String> {
    state.ensure_unlocked()?;
    let close_action = match dto.desktop.close_action.trim().to_ascii_lowercase().as_str() {
        "ask" => "ask".to_string(),
        "tray" => "tray".to_string(),
        "exit" => "exit".to_string(),
        other => {
            return Err(format!(
                "无效的关闭行为 '{}'，仅支持 ask / tray / exit",
                other
            ));
        }
    };

    let mut cfg = state.load_config()?;
    let validated_net = net::validate_network_config(&config::NetworkConfig {
        mode: dto.network.mode,
        proxy_url: dto.network.proxy_url,
        extra: cfg.network.extra.clone(),
    })
    .map_err(|e| e.to_user_message())?;

    let mut clean_mirrors = Vec::new();
    for m in dto.updater.mirrors {
        let trimmed = m.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized =
            updater::normalize_mirror_prefix(trimmed).map_err(|e| e.to_user_message())?;
        if !clean_mirrors.contains(&normalized) {
            clean_mirrors.push(normalized);
        }
    }

    if cfg.desktop.launch_on_startup != dto.desktop.launch_on_startup {
        security::sync_launch_on_startup(dto.desktop.launch_on_startup)
            .map_err(|e| e.to_user_message())?;
    }

    cfg.desktop.close_action = close_action;
    cfg.desktop.launch_on_startup = dto.desktop.launch_on_startup;
    cfg.network = validated_net;
    cfg.updater.mirrors = clean_mirrors;
    cfg.updater.verify_sha256 = dto.updater.verify_sha256;

    let paths = state.paths();
    core_save_config(&cfg, &paths).map_err(|e| e.to_user_message())?;
    get_governance_settings_impl(state)
}

// ———— 存储空间透视、缓存清理、诊断自检 ————

pub fn get_storage_usage_impl(state: &AppState) -> Result<StorageUsageReport, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let cfg = state.load_config().unwrap_or_default();
    Ok(system::get_storage_usage(&paths, &cfg))
}

pub fn clear_reclaimable_cache_impl(state: &AppState) -> Result<CacheCleanupResult, String> {
    state.ensure_unlocked()?;
    if state.tasks.has_active_background_task() {
        return Err("后台任务运行期间请勿清理临时缓存，请等待任务完成后再试".to_string());
    }
    let paths = state.paths();
    system::clear_reclaimable_cache(&paths).map_err(|e| e.to_user_message())
}

pub async fn run_diagnostics_impl(
    state: &AppState,
    shortcut_binding: Option<String>,
) -> Result<DiagnosticsReport, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let cfg = state.load_config().unwrap_or_default();
    Ok(system::run_diagnostics(&paths, &cfg, shortcut_binding.as_deref()).await)
}

// ———— 定时增量同步 & 同步记录 ————

pub fn list_sync_schedules_impl(state: &AppState) -> Result<Vec<SyncSchedule>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(Vec::new());
    };
    scheduler::list_schedules(&conn).map_err(|e| e.to_user_message())
}

pub fn save_sync_schedule_impl(
    state: &AppState,
    input: SyncScheduleInput,
) -> Result<SyncSchedule, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    scheduler::save_schedule(&conn, input).map_err(|e| e.to_user_message())
}

pub fn toggle_sync_schedule_impl(
    state: &AppState,
    id: String,
    enabled: bool,
) -> Result<bool, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    scheduler::toggle_schedule(&conn, &id, enabled).map_err(|e| e.to_user_message())
}

pub fn delete_sync_schedule_impl(state: &AppState, id: String) -> Result<bool, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    scheduler::delete_schedule(&conn, &id).map_err(|e| e.to_user_message())
}

pub fn list_sync_runs_impl(state: &AppState, limit: Option<usize>) -> Result<Vec<SyncRunRecord>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(Vec::new());
    };
    scheduler::list_sync_runs(&conn, limit.unwrap_or(20)).map_err(|e| e.to_user_message())
}

pub fn failed_conv_names_for_run_impl(state: &AppState, run_id: &str) -> Result<Vec<String>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(Vec::new());
    };
    scheduler::failed_conv_names_for_run(&conn, run_id).map_err(|e| e.to_user_message())
}

// ———— Tauri IPC 命令注册导出 ————

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_data_location(state: tauri::State<'_, AppState>) -> Result<DataLocationInfo, String> {
    get_data_location_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn change_data_location(
    state: tauri::State<'_, AppState>,
    target_dir: String,
    migrate: bool,
) -> Result<DataLocationChangeResult, String> {
    change_data_location_impl(&state, target_dir, migrate)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn reset_data_location(
    state: tauri::State<'_, AppState>,
    migrate: bool,
) -> Result<DataLocationChangeResult, String> {
    reset_data_location_impl(&state, migrate)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_app_lock_status(state: tauri::State<'_, AppState>) -> Result<AppLockStatus, String> {
    get_app_lock_status_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn set_app_lock_password(
    state: tauri::State<'_, AppState>,
    current_password: Option<String>,
    new_password: String,
    auto_lock_minutes: Option<u32>,
    windows_hello_enabled: Option<bool>,
) -> Result<AppLockStatus, String> {
    set_app_lock_password_impl(
        &state,
        current_password,
        new_password,
        auto_lock_minutes,
        windows_hello_enabled,
    )
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn update_app_lock_settings(
    state: tauri::State<'_, AppState>,
    auto_lock_minutes: u32,
    windows_hello_enabled: bool,
) -> Result<AppLockStatus, String> {
    update_app_lock_settings_impl(&state, auto_lock_minutes, windows_hello_enabled)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn disable_app_lock(
    state: tauri::State<'_, AppState>,
    current_password: String,
) -> Result<AppLockStatus, String> {
    disable_app_lock_impl(&state, current_password)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn lock_app(state: tauri::State<'_, AppState>) -> Result<AppLockStatus, String> {
    lock_app_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn unlock_app_with_password(
    state: tauri::State<'_, AppState>,
    password: String,
) -> Result<AppLockStatus, String> {
    unlock_app_with_password_impl(&state, password)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn unlock_app_with_windows_hello(
    state: tauri::State<'_, AppState>,
) -> Result<AppLockStatus, String> {
    unlock_app_with_windows_hello_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn forgot_app_lock_reset(
    state: tauri::State<'_, AppState>,
    confirmed: bool,
) -> Result<ForgotPasswordResetResult, String> {
    forgot_app_lock_reset_impl(&state, confirmed)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_governance_settings(
    state: tauri::State<'_, AppState>,
) -> Result<GovernanceSettingsDto, String> {
    get_governance_settings_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn save_governance_settings(
    state: tauri::State<'_, AppState>,
    settings: GovernanceSettingsDto,
) -> Result<GovernanceSettingsDto, String> {
    save_governance_settings_impl(&state, settings)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn apply_window_close_action(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    action: String,
    remember: bool,
) -> Result<(), String> {
    use tauri::Manager;
    let normalized = match action.trim().to_ascii_lowercase().as_str() {
        "tray" => "tray",
        "exit" => "exit",
        _ => return Err("无效的关闭操作，仅支持 tray 或 exit".to_string()),
    };
    if remember {
        if let Ok(mut cfg) = state.load_config() {
            cfg.desktop.close_action = normalized.to_string();
            let _ = core_save_config(&cfg, &state.paths());
        }
    }
    if normalized == "tray" {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.hide();
        }
    } else {
        state.tasks.cancel_all();
        app.exit(0);
    }
    Ok(())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn get_storage_usage(
    state: tauri::State<'_, AppState>,
) -> Result<StorageUsageReport, String> {
    get_storage_usage_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn clear_reclaimable_cache(
    state: tauri::State<'_, AppState>,
) -> Result<CacheCleanupResult, String> {
    clear_reclaimable_cache_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn run_diagnostics(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<DiagnosticsReport, String> {
    let binding = crate::quick::current_shortcut(&app);
    run_diagnostics_impl(&state, binding).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn download_update_installer(
    state: tauri::State<'_, AppState>,
    asset: ReleaseAsset,
    expected_sha256: Option<String>,
    on_progress: tauri::ipc::Channel<UpdateDownloadProgress>,
) -> Result<UpdateDownloadResult, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    if cfg.is_local_privacy_mode() {
        return Err("当前处于本地隐私模式，已禁止联网下载安装包".to_string());
    }
    let paths = state.paths();
    updater::download_and_verify_installer(
        &paths,
        &cfg.network,
        &cfg.updater,
        &asset,
        expected_sha256.as_deref(),
        move |p| {
            let _ = on_progress.send(p);
        },
    )
    .await
    .map_err(|e| e.to_user_message())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn launch_update_installer(
    state: tauri::State<'_, AppState>,
    file_path: String,
) -> Result<(), String> {
    state.ensure_unlocked()?;
    updater::launch_downloaded_installer(&state.paths(), &file_path)
        .map_err(|e| e.to_user_message())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_sync_schedules(state: tauri::State<'_, AppState>) -> Result<Vec<SyncSchedule>, String> {
    list_sync_schedules_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn save_sync_schedule(
    state: tauri::State<'_, AppState>,
    input: SyncScheduleInput,
) -> Result<SyncSchedule, String> {
    save_sync_schedule_impl(&state, input)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn toggle_sync_schedule(
    state: tauri::State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<bool, String> {
    toggle_sync_schedule_impl(&state, id, enabled)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn delete_sync_schedule(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<bool, String> {
    delete_sync_schedule_impl(&state, id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_sync_runs(
    state: tauri::State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<SyncRunRecord>, String> {
    list_sync_runs_impl(&state, limit)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn retry_sync_run_failed(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    run_id: String,
    on_progress: tauri::ipc::Channel<douyin_core::tasks::TaskProgressEvent>,
) -> Result<String, String> {
    let failed = failed_conv_names_for_run_impl(&state, &run_id)?;
    if failed.is_empty() {
        return Err("该次同步记录没有失败的会话需要重试".to_string());
    }
    crate::commands::sync::start_task(
        app,
        state,
        TaskStartRequestDto::Sync {
            ids: failed,
            incremental: true,
        },
        on_progress,
    )
    .await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn retry_sync_conversation(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    conv_name: String,
    on_progress: tauri::ipc::Channel<douyin_core::tasks::TaskProgressEvent>,
) -> Result<String, String> {
    let name = conv_name.trim().to_string();
    if name.is_empty() {
        return Err("会话名称不能为空".to_string());
    }
    crate::commands::sync::start_task(
        app,
        state,
        TaskStartRequestDto::Sync {
            ids: vec![name],
            incremental: true,
        },
        on_progress,
    )
    .await
}
