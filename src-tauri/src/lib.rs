//! Tauri v2 应用入口、单实例防多开、系统托盘、窗口关闭保护与 IPC 命令注册。
//!
//! 命令的业务逻辑与 DTO 独立于 `desktop` feature，可在无系统 GTK/WebKit 头文件的环境下编译测试。

pub mod commands;
#[cfg(feature = "desktop")]
mod quick;
pub mod state;
#[cfg(feature = "desktop")]
mod story;
mod story_files;

#[cfg(feature = "desktop")]
fn install_panic_log(logs: std::path::PathBuf) {
    use std::io::Write;

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // 异常正文和完整路径可能含私信、凭据或用户名，只记录源码文件名和位置。
        let (file, line, column) = info
            .location()
            .map(|loc| {
                let name = loc.file().rsplit(['/', '\\']).next().unwrap_or("unknown");
                (name, loc.line(), loc.column())
            })
            .unwrap_or(("unknown", 0, 0));
        if std::fs::create_dir_all(&logs).is_ok() {
            if let Ok(mut log) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(logs.join("desktop-panic.log"))
            {
                let _ = writeln!(
                    log,
                    "{} version={} build={} panic at {file}:{line}:{column}",
                    chrono::Utc::now().to_rfc3339(),
                    env!("CARGO_PKG_VERSION"),
                    option_env!("GITHUB_SHA").unwrap_or("local"),
                );
            }
        }
        previous(info);
    }));
}

#[cfg(feature = "desktop")]
pub(crate) fn notify_safe(app: &tauri::AppHandle, title: &str, body: &str) {
    use tauri_plugin_notification::NotificationExt;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = app.notification().builder().title(title).body(body).show();
    }));
}

#[cfg(feature = "desktop")]
fn show_main_window(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[cfg(feature = "desktop")]
pub fn run() {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use tauri::{Emitter, Manager};

    let state = state::AppState::resolve();
    install_panic_log(state.paths.logs());
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // 二次启动时唤醒已有主窗口，防止重复打开争夺数据库和浏览器登录态
            show_main_window(app);
        }))
        .manage(quick::Quick::default())
        .plugin(quick::plugin())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .manage(state)
        .on_window_event(|window, event| {
            if window.label() == "quick-reply" {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    quick::clear(window.app_handle());
                }
                return;
            }
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                if let Some(w) = window.app_handle().get_webview_window("quick-reply") {
                    let _ = w.destroy();
                }
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let state = window.app_handle().state::<state::AppState>();
                if state.tasks.has_active_background_task() {
                    // 后台采集/导入/建库/画像进行中：隐藏到系统托盘，避免直接杀进程导致数据不完整
                    api.prevent_close();
                    let _ = window.hide();
                    notify_safe(
                        window.app_handle(),
                        "栖语仍在后台运行",
                        "当前有同步或建库任务未完成，窗口已隐藏至系统托盘，完成后将通知您。",
                    );
                }
            }
        })
        .setup(|app| {
            quick::setup(app.handle());
            let show = MenuItem::with_id(app, "show", "打开栖语", true, None::<&str>)?;
            let daily = MenuItem::with_id(app, "daily_memory", "今日记忆提醒", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出程序", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &daily, &quit])?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("栖语")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main_window(app),
                    "daily_memory" => {
                        show_main_window(app);
                        let state = app.state::<state::AppState>();
                        if let Some(payload) = state.peek_daily_reminder() {
                            let _ = app.emit("open-daily-memory", &payload);
                        } else if let Ok(cards) =
                            commands::memory::get_daily_memory_cards_impl(&state, None, None, None)
                        {
                            if let Some(first) = cards.on_this_day.first() {
                                let payload = douyin_core::interactions::DailyNotificationPayload {
                                    date: cards.reference_date,
                                    title: "栖语 · 今日记忆提醒".to_string(),
                                    body: String::new(),
                                    card_id: first.id.clone(),
                                    conv_id: first.conv_id.clone(),
                                    start_ts: first.start_ts,
                                    end_ts: first.end_ts,
                                    drawer_title: format!(
                                        "那年今日 · {}（{}年前 · {}）",
                                        first.date, first.years_ago, first.contact_name
                                    ),
                                };
                                let _ = app.emit("open-daily-memory", &payload);
                            } else if let Some(first) = cards.fading_contacts.first() {
                                let payload = douyin_core::interactions::DailyNotificationPayload {
                                    date: cards.reference_date,
                                    title: "栖语 · 今日记忆提醒".to_string(),
                                    body: String::new(),
                                    card_id: first.id.clone(),
                                    conv_id: first.conv_id.clone(),
                                    start_ts: first.last_window_start_ts,
                                    end_ts: first.last_window_end_ts,
                                    drawer_title: format!(
                                        "上次与 {} 的对话（{}）",
                                        first.contact_name, first.last_date
                                    ),
                                };
                                let _ = app.emit("open-daily-memory", &payload);
                            }
                        }
                    }
                    "quit" => {
                        let state = app.state::<state::AppState>();
                        state.tasks.cancel_all();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _tray = tray_builder.build(app)?;

            // 后台定期回收空闲超时的本地 Candle 向量模型权重，降低桌面端常驻内存占用
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_secs(30));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    ticker.tick().await;
                    let state = app_handle.state::<state::AppState>();
                    let _ = state.evict_idle_embedder();
                }
            });

            // 每日记忆托盘提醒巡检（仅当用户在设置中主动开启时生效，隐藏正文，同一天不重复推送）
            let reminder_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1800));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    ticker.tick().await;
                    let state = reminder_handle.state::<state::AppState>();
                    if let Ok(Some(payload)) =
                        commands::memory::check_daily_memory_notification_impl(&state, None)
                    {
                        notify_safe(&reminder_handle, &payload.title, &payload.body);
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            story::story_directory,
            story::mask_story_lines,
            story::choose_story_directory,
            story::export_story,
            commands::archive::list_archive_conversations,
            commands::archive::list_archive_messages,
            commands::archive::get_conversation_day_counts,
            commands::archive::search_archive_messages,
            commands::archive::locate_message_context,
            commands::archive::list_media_wall,
            commands::archive::read_media,
            commands::archive::save_media,
            commands::archive::list_excluded_conversations,
            commands::archive::set_conversation_excluded,

            quick::quick_shortcut,
            quick::quick_snapshot,
            quick::quick_contacts,
            quick::quick_generate,
            quick::quick_finish,
            commands::memory::get_overview,
            commands::setup::get_config,
            commands::setup::save_config,
            commands::setup::test_llm_connection,
            commands::setup::list_models,
            commands::setup::check_update,
            commands::setup::open_release_url,
            commands::memory::get_stats,
            commands::memory::get_slot,
            commands::memory::get_profile,
            commands::memory::save_profile,
            commands::memory::list_contact_groups,
            commands::memory::save_contact_group,
            commands::memory::delete_contact_group,
            commands::memory::list_persons,
            commands::memory::save_person,
            commands::memory::delete_person,
            commands::memory::get_interaction_analytics,
            commands::memory::get_period_messages,
            commands::memory::get_daily_memory_cards,
            commands::memory::take_pending_daily_reminder,
            commands::memory::list_memory_items,
            commands::memory::update_memory_item_status,
            commands::memory::delete_memory_item,
            commands::memory::extract_memory_items,
            commands::memory::list_episodes,
            commands::memory::compare_years,
            commands::memory::list_user_facts,
            commands::memory::save_user_fact,
            commands::memory::toggle_user_fact,
            commands::memory::delete_user_fact,
            commands::memory::get_report,
            commands::memory::export_report,
            commands::chat::list_sessions,
            commands::chat::delete_session,
            commands::chat::get_chunk_context,
            commands::chat::ask_stream,
            commands::sync::login,
            commands::sync::list_conversations,
            commands::sync::choose_files,
            commands::sync::start_task,
            commands::sync::cancel_task,
        ])
        .run(tauri::generate_context!())
        .expect("启动栖语桌面窗口失败");
}
