//! ChatView 对应 IPC 服务与 Tauri 命令：多会话管理、流式问答与引用原文抽屉。

use crate::commands::{AskRequestDto, OriginalDto};
use crate::state::AppState;
use douyin_core::agent::{ask_stream as core_ask_stream, AskParams, StreamEvent};
use douyin_core::chatlog::{self, ChatSession};
use douyin_core::db;
use douyin_core::retriever::get_chunk_context as core_chunk_context;

pub fn list_sessions_impl(state: &AppState) -> Result<Vec<ChatSession>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    chatlog::migrate_legacy_chat_history(&conn, &paths).map_err(|e| e.to_user_message())?;
    chatlog::list_sessions(&conn).map_err(|e| e.to_user_message())
}

pub fn delete_session_impl(state: &AppState, session_id: String) -> Result<(), String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    chatlog::delete_session(&conn, &session_id).map_err(|e| e.to_user_message())
}

pub fn get_chunk_context_impl(
    state: &AppState,
    chunk_id: String,
    before: usize,
    after: usize,
) -> Result<Vec<OriginalDto>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    let rows = core_chunk_context(&conn, &chunk_id, before, after)
        .map_err(|e| e.to_user_message())?;
    Ok(rows
        .into_iter()
        .map(|m| OriginalDto {
            msg_id: m.msg_id,
            sender: m.sender,
            time: m.time,
            text: m.text,
            mine: m.mine,
            hit: Some(m.hit),
            conv_id: Some(m.conv_id),
            platform: None,
        })
        .collect())
}

pub fn spawn_ask_stream<F>(
    state: &AppState,
    req: AskRequestDto,
    mut emit: F,
) -> Result<String, String>
where
    F: FnMut(StreamEvent) + Send + 'static,
{
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let embedder = state.get_embedder(&cfg);
    let paths = state.paths();
    let tasks = state.tasks.clone();
    let (task_id, cancel) = tasks.begin_cancellable().map_err(|e| e.to_user_message())?;
    let tid = task_id.clone();

    let params = AskParams {
        session_id: req.session_id,
        question: req.question,
        contacts: req.contacts,
        since_ts: req.since_ts,
        until_ts: req.until_ts,
        enabled_skills: if req.skills.is_empty() {
            None
        } else {
            Some(req.skills)
        },
        reply_in_style: req.reply_in_style,
    };

    crate::commands::spawn_bg(async move {
        let mut terminated = false;
        let mut safe_emit = |ev: StreamEvent| {
            if terminated {
                return;
            }
            if matches!(ev, StreamEvent::Done { .. } | StreamEvent::Error { .. }) {
                terminated = true;
            }
            emit(ev);
        };

        let res = core_ask_stream(
            &paths,
            Some(&cfg),
            params,
            Some(embedder),
            None,
            Some(cancel),
            &mut safe_emit,
        )
        .await;
        match res {
            Err(e) => safe_emit(StreamEvent::Error {
                message: e.to_user_message(),
            }),
            Ok(_) => safe_emit(StreamEvent::Error {
                message: "问答意外中止，请重试".to_string(),
            }),
        }
        tasks.finish(&tid);
    });

    Ok(task_id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_sessions(state: tauri::State<'_, AppState>) -> Result<Vec<ChatSession>, String> {
    list_sessions_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn delete_session(
    state: tauri::State<'_, AppState>,
    session_id: String,
) -> Result<(), String> {
    delete_session_impl(&state, session_id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_chunk_context(
    state: tauri::State<'_, AppState>,
    chunk_id: String,
    before: Option<usize>,
    after: Option<usize>,
) -> Result<Vec<OriginalDto>, String> {
    get_chunk_context_impl(&state, chunk_id, before.unwrap_or(0), after.unwrap_or(0))
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn ask_stream(
    state: tauri::State<'_, AppState>,
    req: AskRequestDto,
    on_event: tauri::ipc::Channel<StreamEvent>,
) -> Result<String, String> {
    spawn_ask_stream(&state, req, move |ev| {
        let _ = on_event.send(ev);
    })
}
