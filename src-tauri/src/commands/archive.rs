use crate::state::AppState;
use douyin_core::{
    archive::{self, Conversation, Day, Message, Query},
    config::Paths,
    db,
    error::Result as CoreResult,
    media,
};
use tauri_plugin_dialog::DialogExt;

async fn run<T: Send + 'static>(
    paths: Paths,
    f: impl FnOnce(Paths) -> CoreResult<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if media::locked(&paths) {
            return Err("403 应用已锁定".to_string());
        }
        f(paths).map_err(|e| e.to_user_message())
    })
    .await
    .map_err(|_| "档案读取失败，请重试".to_string())?
}

#[tauri::command]
pub async fn list_archive_conversations(
    state: tauri::State<'_, AppState>,
    q: Query,
) -> Result<Vec<Conversation>, String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::list_archive_conversations(&archive::open(&p)?, &q)
    })
    .await
}
#[tauri::command]
pub async fn list_archive_messages(
    state: tauri::State<'_, AppState>,
    q: Query,
) -> Result<Vec<Message>, String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::list_archive_messages(&archive::open(&p)?, &q)
    })
    .await
}
#[tauri::command]
pub async fn get_conversation_day_counts(
    state: tauri::State<'_, AppState>,
    q: Query,
) -> Result<Vec<Day>, String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::get_conversation_day_counts(&archive::open(&p)?, &q)
    })
    .await
}
#[tauri::command]
pub async fn search_archive_messages(
    state: tauri::State<'_, AppState>,
    q: Query,
) -> Result<Vec<Message>, String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::search_archive_messages(&archive::open(&p)?, &q)
    })
    .await
}
#[tauri::command]
pub async fn locate_message_context(
    state: tauri::State<'_, AppState>,
    q: Query,
) -> Result<Vec<Message>, String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::locate_message_context(&archive::open(&p)?, &q)
    })
    .await
}
#[tauri::command]
pub async fn list_media_wall(
    state: tauri::State<'_, AppState>,
    q: Query,
) -> Result<Vec<Message>, String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::list_media_wall(&archive::open(&p)?, &q)
    })
    .await
}

#[tauri::command]
pub async fn list_excluded_conversations(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<Conversation>, String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::list_excluded_conversations(&archive::open(&p)?)
    })
    .await
}
#[tauri::command]
pub async fn set_conversation_excluded(
    state: tauri::State<'_, AppState>,
    conv_id: String,
    excluded: bool,
    reason: Option<String>,
) -> Result<(), String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::set_conversation_excluded(
            &db::connect(&p)?,
            &conv_id,
            excluded,
            &reason.unwrap_or_default(),
        )
    })
    .await
}
#[tauri::command]
pub async fn read_media(
    state: tauri::State<'_, AppState>,
    sha: String,
) -> Result<tauri::ipc::Response, String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        Ok(tauri::ipc::Response::new(media::read(&p, &sha)?.0))
    })
    .await
}
#[tauri::command]
pub async fn save_media(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    sha: String,
) -> Result<bool, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let (bytes, ext) = run(paths.clone(), move |p| media::read(&p, &sha)).await?;
    let Some(target) = app
        .dialog()
        .file()
        .add_filter("图片", &[ext])
        .set_file_name(format!("图片.{ext}"))
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let file = target
        .into_path()
        .map_err(|_| "请选择本地目录")?
        .with_extension(ext);
    if media::locked(&paths) {
        return Err("403 应用已锁定".into());
    }
    use std::io::Write;
    std::fs::File::create_new(file)
        .and_then(|mut f| f.write_all(&bytes))
        .map_err(|_| "请换一个未使用的文件名并检查目录权限")?;
    Ok(true)
}
