//! SyncView 对应 IPC 服务与 Tauri 命令：登录、会话列表、文件选择与后台任务（同步/导入/建库/画像）。

use crate::commands::{ContactDto, TaskStartRequestDto};
use crate::state::AppState;
use douyin_core::build::{build as core_build, BuildOptions, ProgressCallback};
use douyin_core::collector;
use douyin_core::config::{AppConfig, Paths};
use douyin_core::db;
use douyin_core::embedder::Embedder;
use douyin_core::error::CoreError;
use douyin_core::loader::import_paths;
use douyin_core::profiler::build_profile;
use douyin_core::tasks::TaskProgressEvent;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

pub async fn login_impl(state: &AppState, cookie: Option<String>) -> Result<(), String> {
    if let Some(raw) = cookie.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        collector::import_cookies_via_worker(&state.paths, raw, None)
            .await
            .map_err(|e| e.to_user_message())?;
        return Ok(());
    }
    let out = collector::run_worker(
        &state.paths,
        &["login".to_string()],
        None,
        |_| {},
        |_| {},
    )
    .await
    .map_err(|e| e.to_user_message())?;
    if let Some(fatal) = out.fatal_hint {
        return Err(fatal);
    }
    if out.exit_code != 0 {
        return Err(out.failure_message(&format!("扫码登录未完成（退出码 {}）", out.exit_code)));
    }
    Ok(())
}

fn merge_with_db_conversations(
    state: &AppState,
    primary: Vec<collector::CollectorConversation>,
) -> Vec<ContactDto> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for c in primary {
        if seen.insert(c.name.clone()) {
            out.push(ContactDto {
                id: c.id,
                name: c.name,
            });
        }
    }

    if let Ok(Some(conn)) = db::open_readonly(&state.paths) {
        if db::table_exists(&conn, "conversations").unwrap_or(false) {
            if let Ok(mut stmt) =
                conn.prepare("SELECT id, name FROM conversations ORDER BY msg_count DESC")
            {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok(ContactDto {
                        id: r.get(0)?,
                        name: r.get(1)?,
                    })
                }) {
                    for c in rows.flatten() {
                        if seen.insert(c.name.clone()) {
                            out.push(c);
                        }
                    }
                }
            }
        }
    }
    out
}

/// 仅合并本地缓存（`conversations.json`）与 SQLite 已导入会话（不触发外部采集进程）。
pub fn list_cached_conversations_impl(state: &AppState) -> Result<Vec<ContactDto>, String> {
    let cached = collector::cached_conversations(&state.paths);
    Ok(merge_with_db_conversations(state, cached))
}

/// 主动调用采集器 `worker.py list --out` 拉取实时抖音会话列表，并与本地库去重合并。
/// 失败时返回明确中文错误，前端保持原有列表不丢失并提示重试。
pub async fn list_conversations_impl(state: &AppState) -> Result<Vec<ContactDto>, String> {
    let fresh = collector::refresh_conversations(&state.paths, None)
        .await
        .map_err(|e| e.to_user_message())?;
    Ok(merge_with_db_conversations(state, fresh))
}

type EmitFn = Arc<Mutex<Box<dyn FnMut(TaskProgressEvent) + Send>>>;

fn format_remaining_secs(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let s = seconds.ceil() as u64;
    if s < 60 {
        Some(format!("约 {} 秒", s))
    } else {
        let m = s / 60;
        let rem = s % 60;
        if rem == 0 {
            Some(format!("约 {} 分钟", m))
        } else {
            Some(format!("约 {} 分 {} 秒", m, rem))
        }
    }
}

fn stage_to_phase(stage: &str) -> Option<&'static str> {
    if stage.contains("向量") {
        Some("embedding")
    } else if stage.contains("关键词") || stage.contains("索引") {
        Some("fts_ready")
    } else if stage.contains("视频") {
        Some("imported")
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn push_progress_ext(
    emit: &EmitFn,
    tid: &str,
    status: &str,
    step: &str,
    progress: f64,
    hint: Option<String>,
    speed: Option<String>,
    remaining: Option<String>,
    done: Option<usize>,
    total: Option<usize>,
    phase: Option<&str>,
) {
    if let Ok(mut f) = emit.lock() {
        f(TaskProgressEvent {
            task_id: tid.to_string(),
            status: status.to_string(),
            step: step.to_string(),
            progress: progress.clamp(0.0, 100.0),
            hint,
            speed,
            remaining,
            done,
            total,
            phase: phase.map(str::to_string),
        });
    }
}

fn push_progress(
    emit: &EmitFn,
    tid: &str,
    status: &str,
    step: &str,
    progress: f64,
    hint: Option<String>,
    phase: Option<&str>,
) {
    push_progress_ext(
        emit, tid, status, step, progress, hint, None, None, None, None, phase,
    );
}

#[derive(Default)]
struct StageSpeedTracker {
    stage: String,
    started_at: Option<Instant>,
    start_done: usize,
}

impl StageSpeedTracker {
    fn observe(&mut self, stage: &str, done: usize, total: usize, now: Instant) -> (Option<String>, Option<String>) {
        if self.stage != stage || done < self.start_done || self.started_at.is_none() {
            self.stage = stage.to_string();
            self.started_at = Some(now);
            self.start_done = 0;
        }
        let elapsed = self
            .started_at
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        if elapsed < 0.05 || done == 0 {
            return (None, None);
        }
        let rate = done as f64 / elapsed;
        if !rate.is_finite() || rate <= 0.0 {
            return (None, None);
        }
        let unit = if stage.contains("视频") {
            "个视频/秒"
        } else {
            "个片段/秒"
        };
        let speed = Some(format!("{:.1} {}", rate, unit));
        let remaining = if total > done {
            format_remaining_secs((total - done) as f64 / rate)
        } else {
            None
        };
        (speed, remaining)
    }
}

fn make_stage_cb(emit: EmitFn, tid: String, base: f64, span: f64) -> ProgressCallback {
    let tracker = Arc::new(Mutex::new(StageSpeedTracker::default()));
    Arc::new(move |stage: &str, d: usize, t: usize| {
        let pct = if t > 0 {
            base + span * (d as f64 / t as f64)
        } else {
            (base + span * 0.8).min(98.0)
        };
        let (speed, remaining) = tracker
            .lock()
            .map(|mut tr| tr.observe(stage, d, t, Instant::now()))
            .unwrap_or((None, None));
        let phase = stage_to_phase(stage);
        let hint = match phase {
            Some("fts_ready") => Some("关键词索引已就绪，现在即可查看统计与关键词检索".to_string()),
            Some("embedding") => {
                Some("后台向量构建中，已完成部分语义检索，可继续浏览记忆空间".to_string())
            }
            _ => None,
        };
        push_progress_ext(
            &emit,
            &tid,
            "running",
            &format!("{} ({}/{})", stage, d, t),
            pct,
            hint,
            speed,
            remaining,
            if t > 0 { Some(d) } else { None },
            if t > 0 { Some(t) } else { None },
            phase,
        );
    })
}

async fn execute_task(
    req: TaskStartRequestDto,
    paths: Paths,
    cfg: AppConfig,
    embedder: Arc<dyn Embedder>,
    cancel: CancellationToken,
    tid: String,
    emit: EmitFn,
) -> Result<(), CoreError> {
    match req {
        TaskStartRequestDto::Sync { ids, incremental } => {
            if ids.is_empty() {
                return Err(CoreError::Collector(
                    "请至少选择一个要同步的会话".to_string(),
                ));
            }
            push_progress(
                &emit,
                &tid,
                "running",
                "正在采集抖音私信…",
                10.0,
                None,
                Some("importing"),
            );
            let cached = collector::cached_conversations(&paths);
            let names: Vec<String> = ids
                .iter()
                .map(|id| {
                    cached
                        .iter()
                        .find(|c| &c.id == id || &c.name == id)
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| id.clone())
                })
                .collect();

            // 1. 先执行 extract 拉取抖音消息到本地采集库
            let extract_args = collector::build_extract_args(&names, incremental);
            let extract_out = collector::run_worker(
                &paths,
                &extract_args,
                Some(cancel.clone()),
                |_| {},
                |_| {},
            )
            .await?;
            let latest_hint = extract_out.hints.last().cloned();

            if let Some(fatal) = extract_out.fatal_hint.clone() {
                return Err(CoreError::Collector(fatal));
            }
            if extract_out.exit_code != 0 {
                return Err(CoreError::Collector(extract_out.failure_message(
                    &format!("采集子进程异常退出（退出码 {}）", extract_out.exit_code),
                )));
            }

            // 2. 再执行 export 导出 ChatLab JSONL 到 raw_jsonl/
            push_progress(
                &emit,
                &tid,
                "running",
                "正在导出 ChatLab 聊天记录…",
                42.0,
                latest_hint.clone(),
                Some("importing"),
            );
            let export_args = collector::build_export_args(&names, &paths.raw_jsonl());
            let export_out = collector::run_worker(
                &paths,
                &export_args,
                Some(cancel.clone()),
                |_| {},
                |_| {},
            )
            .await?;
            if let Some(fatal) = export_out.fatal_hint.clone() {
                return Err(CoreError::Collector(fatal));
            }
            if export_out.exit_code != 0 {
                return Err(CoreError::Collector(export_out.failure_message(
                    &format!("导出聊天记录失败（退出码 {}）", export_out.exit_code),
                )));
            }

            push_progress(
                &emit,
                &tid,
                "running",
                "正在导入新采集的消息…",
                55.0,
                export_out.hints.last().cloned().or(latest_hint),
                Some("importing"),
            );
            let raw_dir = paths.raw_jsonl();
            let _ = import_paths(&[raw_dir], &paths, Some(&cfg), false)?;
            push_progress(
                &emit,
                &tid,
                "running",
                "消息导入完成，正在更新索引与向量…",
                65.0,
                Some("已可浏览统计，后台继续建立检索索引".to_string()),
                Some("imported"),
            );
            let cb = make_stage_cb(Arc::clone(&emit), tid.clone(), 68.0, 30.0);
            core_build(
                &paths,
                Some(&cfg),
                BuildOptions {
                    rebuild: false,
                    classify_videos: true,
                    embedder: Some(embedder),
                    llm: None,
                    router: None,
                    cancel: Some(cancel),
                    on_progress: Some(cb),
                },
            )
            .await?;
            Ok(())
        }
        TaskStartRequestDto::Import { paths: raw_paths } => {
            push_progress(
                &emit,
                &tid,
                "running",
                "正在导入聊天文件…",
                15.0,
                None,
                Some("importing"),
            );
            let targets: Vec<PathBuf> = raw_paths.into_iter().map(PathBuf::from).collect();
            let (reports, _) = import_paths(&targets, &paths, Some(&cfg), true)?;
            let first_err = reports.iter().find_map(|r| r.error.clone());
            if let Some(err) = first_err {
                if reports.iter().all(|r| r.error.is_some()) {
                    return Err(CoreError::Import(err));
                }
                push_progress(
                    &emit,
                    &tid,
                    "running",
                    "消息导入完成，正在建立索引…",
                    45.0,
                    Some(err),
                    Some("imported"),
                );
            } else {
                push_progress(
                    &emit,
                    &tid,
                    "running",
                    "消息导入完成，正在建立索引…",
                    45.0,
                    Some("已可浏览统计，后台继续建立检索索引".to_string()),
                    Some("imported"),
                );
            }
            let cb = make_stage_cb(Arc::clone(&emit), tid.clone(), 48.0, 50.0);
            core_build(
                &paths,
                Some(&cfg),
                BuildOptions {
                    embedder: Some(embedder),
                    cancel: Some(cancel),
                    on_progress: Some(cb),
                    ..Default::default()
                },
            )
            .await?;
            Ok(())
        }
        TaskStartRequestDto::Build => {
            push_progress(
                &emit,
                &tid,
                "running",
                "正在检查知识库与更新索引…",
                10.0,
                None,
                Some("imported"),
            );
            let cb = make_stage_cb(Arc::clone(&emit), tid.clone(), 12.0, 86.0);
            core_build(
                &paths,
                Some(&cfg),
                BuildOptions {
                    embedder: Some(embedder),
                    cancel: Some(cancel),
                    on_progress: Some(cb),
                    ..Default::default()
                },
            )
            .await?;
            Ok(())
        }
        TaskStartRequestDto::Profile => {
            push_progress(
                &emit,
                &tid,
                "running",
                "正在分析聊天记录并生成心象…",
                10.0,
                None,
                None,
            );
            let cb = make_stage_cb(Arc::clone(&emit), tid.clone(), 12.0, 86.0);
            build_profile(&paths, Some(&cfg), None, Some(cancel), Some(cb)).await?;
            Ok(())
        }
    }
}

pub fn spawn_task<F>(
    state: &AppState,
    req: TaskStartRequestDto,
    emit: F,
) -> Result<String, String>
where
    F: FnMut(TaskProgressEvent) + Send + 'static,
{
    let cfg = state.load_config()?;
    let embedder = state.get_embedder(&cfg);
    let paths = state.paths.clone();
    let tasks = state.tasks.clone();
    let (task_id, cancel) = tasks.begin_exclusive().map_err(|e| e.to_user_message())?;
    let tid = task_id.clone();
    let emit_fn: EmitFn = Arc::new(Mutex::new(Box::new(emit)));

    tokio::spawn(async move {
        let is_indexing = !matches!(req, TaskStartRequestDto::Profile);
        let result = execute_task(
            req,
            paths,
            cfg,
            embedder,
            cancel,
            tid.clone(),
            Arc::clone(&emit_fn),
        )
        .await;
        match result {
            Ok(()) => push_progress(
                &emit_fn,
                &tid,
                "done",
                "任务已完成",
                100.0,
                None,
                if is_indexing { Some("ready") } else { None },
            ),
            Err(CoreError::Cancelled) => {
                push_progress(&emit_fn, &tid, "cancelled", "任务已取消", 0.0, None, None)
            }
            Err(e) => push_progress(
                &emit_fn,
                &tid,
                "error",
                "任务失败",
                0.0,
                Some(e.to_user_message()),
                None,
            ),
        }
        tasks.finish(&tid);
    });

    Ok(task_id)
}

pub fn cancel_task_impl(state: &AppState, task_id: String) -> Result<(), String> {
    state.tasks.cancel(&task_id);
    Ok(())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn login(
    state: tauri::State<'_, AppState>,
    cookie: Option<String>,
) -> Result<(), String> {
    login_impl(&state, cookie).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn list_conversations(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<ContactDto>, String> {
    list_conversations_impl(&state).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn choose_files(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("ChatLab 聊天记录", &["jsonl", "json"])
        .pick_files(move |files| {
            let paths = files
                .unwrap_or_default()
                .into_iter()
                .filter_map(|f| f.into_path().ok())
                .map(|p| p.display().to_string())
                .collect();
            let _ = tx.send(paths);
        });
    rx.await.map_err(|_| "文件选择已取消".to_string())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn start_task(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    req: TaskStartRequestDto,
    on_progress: tauri::ipc::Channel<TaskProgressEvent>,
) -> Result<String, String> {
    use tauri_plugin_notification::NotificationExt;
    let task_label = match &req {
        TaskStartRequestDto::Sync { .. } => "记忆同步与建库",
        TaskStartRequestDto::Import { .. } => "文件导入与建库",
        TaskStartRequestDto::Build => "知识库索引更新",
        TaskStartRequestDto::Profile => "心象生成",
    };
    spawn_task(&state, req, move |ev| {
        if ev.status == "done" {
            let _ = app
                .notification()
                .builder()
                .title(format!("栖语 · {}已完成", task_label))
                .body("可回到记忆空间查看最新结果。")
                .show();
        } else if ev.status == "error" {
            let reason = ev
                .hint
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("请打开主窗口查看详细提示并重试。");
            let _ = app
                .notification()
                .builder()
                .title(format!("栖语 · {}未完成", task_label))
                .body(reason)
                .show();
        }
        let _ = on_progress.send(ev);
    })
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn cancel_task(state: tauri::State<'_, AppState>, task_id: String) -> Result<(), String> {
    cancel_task_impl(&state, task_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn speed_tracker_formats_rate_and_remaining_accurately() {
        let mut tracker = StageSpeedTracker::default();
        let t0 = Instant::now();
        assert_eq!(tracker.observe("向量化", 0, 500, t0), (None, None));
        let (speed, remaining) = tracker.observe("向量化", 200, 500, t0 + Duration::from_secs(4));
        assert_eq!(speed.as_deref(), Some("50.0 个片段/秒"));
        assert_eq!(remaining.as_deref(), Some("约 6 秒"));
        assert_eq!(stage_to_phase("关键词索引"), Some("fts_ready"));
        assert_eq!(stage_to_phase("向量化"), Some("embedding"));
        assert_eq!(format_remaining_secs(125.0).as_deref(), Some("约 2 分 5 秒"));
    }
}
