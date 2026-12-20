use crate::{commands::ContactDto, state::AppState};
use douyin_core::{
    agent::{ask_stream, AskParams},
    db, quick_reply,
};
use std::{fs, sync::Mutex};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tokio_util::sync::CancellationToken;

const LABEL: &str = "quick-reply";
const DEFAULT: &str = "Ctrl+Alt+R";

#[derive(Default)]
pub struct Quick {
    binding: Mutex<Option<Shortcut>>,
    opening: Mutex<()>,
    active: Mutex<Option<Session>>,
}

struct Session {
    id: String,
    text: String,
    cancel: CancellationToken,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn bind(app: &AppHandle, key: &str, persist: bool) -> Result<(), String> {
    let shortcut = key
        .parse::<Shortcut>()
        .map_err(|_| "快捷键格式无效，请试用 Ctrl+Alt+R")?;
    if shortcut.mods.is_empty() {
        return Err("请包含 Ctrl、Alt 或 Shift 修饰键".into());
    }
    let quick = app.state::<Quick>();
    let mut old = quick.binding.lock().unwrap();
    if old.as_ref() == Some(&shortcut) {
        return Ok(());
    }
    let manager = app.global_shortcut();
    manager
        .register(shortcut)
        .map_err(|_| "快捷键被占用或系统拒绝注册，请改用其他组合")?;
    if persist {
        let state = app.state::<AppState>();
        let paths = state.paths();
        let dir = &paths.data;
        if fs::create_dir_all(dir)
            .and_then(|_| fs::write(dir.join("quick-shortcut.txt"), key))
            .is_err()
        {
            let _ = manager.unregister(shortcut);
            return Err("无法保存快捷键，请检查数据目录写入权限".into());
        }
    }
    if let Some(previous) = old.replace(shortcut) {
        let _ = manager.unregister(previous);
    }
    Ok(())
}

pub fn current_shortcut(app: &AppHandle) -> Option<String> {
    app.state::<Quick>()
        .binding
        .lock()
        .ok()
        .and_then(|g| g.map(|s| s.to_string()))
}

pub fn setup(app: &AppHandle) {
    let key = fs::read_to_string(
        app.state::<AppState>()
            .paths()
            .data
            .join("quick-shortcut.txt"),
    )
    .unwrap_or(DEFAULT.into());
    if bind(app, key.trim(), false).is_err() {
        crate::notify_safe(app, "随手帮回 · 快捷键不可用", "请在设置中更换快捷键。");
    }
}

#[tauri::command]
pub fn quick_shortcut(app: AppHandle, key: Option<String>) -> Result<Option<String>, String> {
    if let Some(key) = key {
        bind(&app, key.trim(), true)?;
    }
    let current = app
        .state::<Quick>()
        .binding
        .lock()
        .unwrap()
        .map(|s| s.to_string());
    Ok(current)
}

pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, key, event| {
            if event.state() != ShortcutState::Pressed
                || app.state::<Quick>().binding.lock().unwrap().as_ref() != Some(key)
            {
                return;
            }
            if app.state::<AppState>().is_locked() {
                crate::notify_safe(app, "栖语已锁定", "请先解锁主窗口后再使用随手帮回。");
                return;
            }
            // 避免在系统快捷键回调中同步访问剪贴板或构建 WebView。
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let quick = app.state::<Quick>();
                let Ok(_opening) = quick.opening.try_lock() else {
                    return;
                };
                if open(&app).is_err() {
                    clear(&app);
                    crate::notify_safe(&app, "随手帮回", "打开窗口失败，请重试。");
                }
            });
        })
        .build()
}

fn open(app: &AppHandle) -> tauri::Result<()> {
    // 唯一读取入口。首次加载由窗口主动取快照，重复唤起只发送无正文的通知。
    let text = app
        .clipboard()
        .read_text()
        .unwrap_or_default()
        .trim()
        .to_string();
    *app.state::<Quick>().active.lock().unwrap() = Some(Session {
        id: uuid::Uuid::new_v4().to_string(),
        text,
        cancel: CancellationToken::new(),
    });
    let w = if let Some(w) = app.get_webview_window(LABEL) {
        w.emit_to(LABEL, "quick-open", ())?;
        w
    } else {
        tauri::WebviewWindowBuilder::new(app, LABEL, tauri::WebviewUrl::App("index.html".into()))
            .visible(false)
            .title("随手帮回")
            .inner_size(510., 440.)
            .center()
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .build()?
    };
    w.show()?;
    w.set_focus()
}

pub fn clear(app: &AppHandle) {
    app.state::<Quick>().active.lock().unwrap().take();
}

fn guard(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("仅限随手帮回窗口".into());
    }
    Ok(())
}

#[tauri::command]
pub fn quick_snapshot(
    window: WebviewWindow,
    q: State<Quick>,
) -> Result<Option<(String, String)>, String> {
    guard(&window)?;
    Ok(q.active
        .lock()
        .unwrap()
        .as_ref()
        .map(|s| (s.id.clone(), s.text.clone())))
}

#[tauri::command]
pub async fn quick_contacts(
    window: WebviewWindow,
    app: AppHandle,
    id: String,
) -> Result<Vec<ContactDto>, String> {
    guard(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.ensure_unlocked()?;
        let text = app
            .state::<Quick>()
            .active
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| s.id == id)
            .map(|s| s.text.clone())
            .ok_or("已取消")?;
        let cfg = state.load_config()?;
        let paths = state.paths();
        let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
            return Ok(vec![]);
        };
        let emb = state.get_embedder(&cfg);
        quick_reply::recommend(&conn, emb.as_ref(), &text, chrono::Utc::now().timestamp())
            .map(|rows| {
                rows.into_iter()
                    .map(|(id, name)| ContactDto { id, name })
                    .collect()
            })
            .map_err(|e| e.to_user_message())
    })
    .await
    .map_err(|_| "读取联系人失败")?
}

#[tauri::command]
pub async fn quick_generate(
    window: WebviewWindow,
    state: State<'_, AppState>,
    q: State<'_, Quick>,
    id: String,
    contact: String,
) -> Result<String, String> {
    guard(&window)?;
    state.ensure_unlocked()?;
    let (question, cancel) = {
        let mut active = q.active.lock().unwrap();
        let s = active.as_mut().filter(|s| s.id == id).ok_or("已取消")?;
        s.cancel.cancel();
        s.cancel = CancellationToken::new();
        (s.text.clone(), s.cancel.clone())
    };
    if question.is_empty() || contact.is_empty() {
        return Err("请复制消息并选择联系人".into());
    }
    let cfg = state.load_config()?;
    let paths = state.paths();
    let req = AskParams {
        question,
        contacts: Some(vec![contact]),
        reply_in_style: true,
        // 空会话不写入问答历史。
        ..Default::default()
    };
    ask_stream(
        &paths,
        Some(&cfg),
        req,
        Some(state.get_embedder(&cfg)),
        None,
        Some(cancel),
        |_| {},
    )
    .await
    .map_err(|e| e.to_user_message())
}

#[tauri::command]
pub fn quick_finish(
    window: WebviewWindow,
    q: State<Quick>,
    id: String,
    text: Option<String>,
) -> Result<(), String> {
    guard(&window)?;
    let mut active = q.active.lock().unwrap();
    if !active.as_ref().is_some_and(|s| s.id == id) {
        return Err("本次回复已过期".into());
    }
    if let Some(text) = text {
        window
            .app_handle()
            .clipboard()
            .write_text(text)
            .map_err(|_| "无法写入剪贴板，请重试")?;
    }
    window.hide().map_err(|_| "无法隐藏窗口")?;
    active.take();
    Ok(())
}

#[test]
fn default_shortcut_is_ctrl_alt_r() {
    use tauri_plugin_global_shortcut::{Code, Modifiers};
    let shortcut = DEFAULT.parse::<Shortcut>().unwrap();
    assert_eq!(shortcut.mods, Modifiers::CONTROL | Modifiers::ALT);
    assert_eq!(shortcut.key, Code::KeyR);
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "需要 Windows 交互桌面，短暂注册测试快捷键"]
fn occupied_binding_keeps_old_shortcut() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::new(douyin_core::config::Paths::from_data_dir(dir.path()));
    let app = tauri::Builder::default()
        .any_thread()
        .manage(state)
        .manage(Quick::default())
        .plugin(plugin())
        .build(tauri::generate_context!())
        .unwrap();
    let handle = app.handle();
    let old = "Ctrl+Alt+Shift+F9";
    let occupied = "Ctrl+Alt+Shift+F10";
    let new = "Ctrl+Alt+Shift+F11";
    bind(handle, old, true).unwrap();
    handle.global_shortcut().register(occupied).unwrap();
    assert!(bind(handle, occupied, true).is_err());
    assert!(handle.global_shortcut().is_registered(old));
    let file = dir.path().join("quick-shortcut.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), old);
    bind(handle, new, true).unwrap();
    assert!(!handle.global_shortcut().is_registered(old));
    assert_eq!(fs::read_to_string(file).unwrap(), new);
    handle.global_shortcut().unregister_all().unwrap();
}
