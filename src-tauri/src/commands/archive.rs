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
        let conn = archive::open(&p)?;
        if p.data.join("collector/media/avatars").is_dir() {
            let missing: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM conversations WHERE coalesce(avatar_sha, '') = ''",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if missing > 0 {
                if let Ok(rw) = db::connect(&p) {
                    let _ = archive::hydrate_missing_avatars(&rw, &p);
                }
                return archive::list_archive_conversations(&archive::open(&p)?, &q);
            }
        }
        archive::list_archive_conversations(&conn, &q)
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

#[tauri::command]
pub async fn set_conversation_gender(
    state: tauri::State<'_, AppState>,
    conv_id: String,
    gender: String,
) -> Result<(), String> {
    state.ensure_unlocked()?;
    run(state.paths(), move |p| {
        archive::set_conversation_gender(&db::connect(&p)?, &conv_id, &gender)
    })
    .await
}

#[tauri::command]
pub async fn export_conversation_archive(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    conv_id: String,
    format: String,
    emoji_map: Option<std::collections::HashMap<String, String>>,
) -> Result<Option<String>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let fmt = if format.eq_ignore_ascii_case("md") || format.eq_ignore_ascii_case("markdown") {
        "md".to_string()
    } else {
        "html".to_string()
    };
    let ext = fmt.clone();
    let map = emoji_map.unwrap_or_default();
    let (default_name, bytes) = run(paths.clone(), move |p| {
        let conn = archive::open(&p)?;
        archive::export_conversation_archive(&conn, &p, &conv_id, &fmt, &map)
    })
    .await?;
    let label = if ext == "md" {
        "Markdown 文档"
    } else {
        "离线 HTML 网页"
    };
    let Some(target) = app
        .dialog()
        .file()
        .add_filter(label, &[ext.as_str()])
        .set_file_name(default_name)
        .blocking_save_file()
    else {
        return Ok(None);
    };
    let file = target
        .into_path()
        .map_err(|_| "请选择本地保存路径")?
        .with_extension(&ext);
    if media::locked(&paths) {
        return Err("403 应用已锁定".into());
    }
    std::fs::write(&file, &bytes).map_err(|_| "写入文件失败，请检查目录权限与剩余磁盘空间")?;
    Ok(Some(file.to_string_lossy().into_owned()))
}
