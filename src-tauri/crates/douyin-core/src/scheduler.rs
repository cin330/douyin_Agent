//! 定时增量同步计划、同步执行记录与单会话失败重试（Phase 8.2）。
//!
//! - 所有表均通过 `db::SCHEMA` 的 `CREATE TABLE IF NOT EXISTS` 增量迁移；
//! - 单次批量同步按会话独立采集、导出、导入并逐条落库到 `sync_attempts`，部分会话因网络抖动失败时不影响其余会话；
//! - 支持「仅重试失败会话」与「单条重试」，避免重复拉取已成功的会话。

use crate::build::{build as core_build, BuildOptions, ProgressCallback};
use crate::collector;
use crate::config::{AppConfig, Paths};
use crate::db;
use crate::embedder::Embedder;
use crate::error::{CoreError, Result};
use crate::loader::import_paths;
use chrono::{Datelike, Duration as ChronoDuration, Local, NaiveTime, TimeZone};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncSchedule {
    pub id: String,
    pub name: String,
    pub conv_names: Vec<String>,
    /// "daily" | "weekly"
    pub frequency: String,
    /// 0..=23
    pub hour: u32,
    /// 仅 weekly 生效：1 = 周一 .. 7 = 周日
    pub weekday: Option<u32>,
    pub enabled: bool,
    pub auto_build: bool,
    pub last_run_at: Option<i64>,
    pub next_run_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncScheduleInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub conv_names: Vec<String>,
    pub frequency: String,
    pub hour: u32,
    #[serde(default)]
    pub weekday: Option<u32>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_build: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncAttemptRecord {
    pub id: String,
    pub run_id: String,
    pub conv_name: String,
    /// "ok" | "failed" | "cancelled"
    pub status: String,
    pub added_messages: i64,
    pub error_message: String,
    pub finished_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncRunRecord {
    pub id: String,
    pub schedule_id: Option<String>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    /// "running" | "ok" | "partial" | "failed" | "cancelled"
    pub status: String,
    pub total_convs: i64,
    pub ok_convs: i64,
    pub failed_convs: i64,
    pub summary: String,
    pub attempts: Vec<SyncAttemptRecord>,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn normalize_frequency(raw: &str) -> Result<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "daily" => Ok("daily".to_string()),
        "weekly" => Ok("weekly".to_string()),
        other => Err(CoreError::Config(format!(
            "不支持的定时频率 '{}'，仅支持 daily（每天）或 weekly（每周）",
            other
        ))),
    }
}

/// 按本机时区计算严格晚于 `now_ts` 的下一次计划执行 Unix 秒时间戳。
pub fn compute_next_run_at(
    frequency: &str,
    hour: u32,
    weekday: Option<u32>,
    now_ts: i64,
) -> i64 {
    let clamped_hour = hour.min(23);
    let now_dt = Local
        .timestamp_opt(now_ts, 0)
        .single()
        .unwrap_or_else(Local::now);
    let target_time = NaiveTime::from_hms_opt(clamped_hour, 0, 0).unwrap();
    let is_weekly = frequency.eq_ignore_ascii_case("weekly");
    let target_wd = weekday.unwrap_or(1).clamp(1, 7);

    // 从今天起最多向前扫描 14 天，找到第一个严格晚于 now_dt 且命中日期/星期条件的整点
    for day_offset in 0..=14i64 {
        let date = now_dt.date_naive() + ChronoDuration::days(day_offset);
        if is_weekly && date.weekday().number_from_monday() != target_wd {
            continue;
        }
        let naive = date.and_time(target_time);
        let candidate = match Local.from_local_datetime(&naive).earliest() {
            Some(dt) => dt.timestamp(),
            None => continue,
        };
        if candidate > now_ts {
            return candidate;
        }
    }
    now_ts + 86400
}

pub fn list_schedules(conn: &Connection) -> Result<Vec<SyncSchedule>> {
    if !db::table_exists(conn, "sync_schedules")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, name, conv_names_json, frequency, hour, weekday, enabled, auto_build, \
         last_run_at, next_run_at, updated_at \
         FROM sync_schedules ORDER BY enabled DESC, next_run_at ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        let names_json: String = r.get(2)?;
        let conv_names: Vec<String> = serde_json::from_str(&names_json).unwrap_or_default();
        Ok(SyncSchedule {
            id: r.get(0)?,
            name: r.get(1)?,
            conv_names,
            frequency: r.get(3)?,
            hour: r.get::<_, i64>(4)?.clamp(0, 23) as u32,
            weekday: r.get::<_, Option<i64>>(5)?.map(|v| v.clamp(1, 7) as u32),
            enabled: r.get::<_, i64>(6)? != 0,
            auto_build: r.get::<_, i64>(7)? != 0,
            last_run_at: r.get(8)?,
            next_run_at: r.get(9)?,
            updated_at: r.get(10)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn save_schedule(conn: &Connection, input: SyncScheduleInput) -> Result<SyncSchedule> {
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err(CoreError::Config("请填写定时同步计划名称".to_string()));
    }
    let mut dedup = BTreeSet::new();
    let mut conv_names = Vec::new();
    for item in input.conv_names {
        let s = item.trim().to_string();
        if !s.is_empty() && dedup.insert(s.clone()) {
            conv_names.push(s);
        }
    }
    if conv_names.is_empty() {
        return Err(CoreError::Config("定时同步计划至少需要包含 1 个会话".to_string()));
    }

    let frequency = normalize_frequency(&input.frequency)?;
    let hour = input.hour.min(23);
    let weekday = if frequency == "weekly" {
        Some(input.weekday.unwrap_or(1).clamp(1, 7))
    } else {
        None
    };

    let now = now_secs();
    let id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("sched-{}", &Uuid::new_v4().simple().to_string()[..12]));

    let prev_last_run: Option<i64> = conn
        .query_row(
            "SELECT last_run_at FROM sync_schedules WHERE id = ?1",
            params![&id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    let next_run_at = compute_next_run_at(&frequency, hour, weekday, now);
    let conv_names_json = serde_json::to_string(&conv_names)?;

    conn.execute(
        "INSERT INTO sync_schedules \
         (id, name, conv_names_json, frequency, hour, weekday, enabled, auto_build, last_run_at, next_run_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(id) DO UPDATE SET \
           name = excluded.name, \
           conv_names_json = excluded.conv_names_json, \
           frequency = excluded.frequency, \
           hour = excluded.hour, \
           weekday = excluded.weekday, \
           enabled = excluded.enabled, \
           auto_build = excluded.auto_build, \
           next_run_at = excluded.next_run_at, \
           updated_at = excluded.updated_at",
        params![
            &id,
            &name,
            &conv_names_json,
            &frequency,
            hour as i64,
            weekday.map(|v| v as i64),
            if input.enabled { 1 } else { 0 },
            if input.auto_build { 1 } else { 0 },
            prev_last_run,
            next_run_at,
            now
        ],
    )?;

    Ok(SyncSchedule {
        id,
        name,
        conv_names,
        frequency,
        hour,
        weekday,
        enabled: input.enabled,
        auto_build: input.auto_build,
        last_run_at: prev_last_run,
        next_run_at,
        updated_at: now,
    })
}

pub fn toggle_schedule(conn: &Connection, id: &str, enabled: bool) -> Result<bool> {
    let now = now_secs();
    let row: Option<(String, i64, Option<i64>)> = conn
        .query_row(
            "SELECT frequency, hour, weekday FROM sync_schedules WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((freq, hour, weekday)) = row else {
        return Ok(false);
    };
    let next_run = compute_next_run_at(
        &freq,
        hour.clamp(0, 23) as u32,
        weekday.map(|v| v.clamp(1, 7) as u32),
        now,
    );
    conn.execute(
        "UPDATE sync_schedules SET enabled = ?1, next_run_at = ?2, updated_at = ?3 WHERE id = ?4",
        params![if enabled { 1 } else { 0 }, next_run, now, id],
    )?;
    Ok(true)
}

pub fn delete_schedule(conn: &Connection, id: &str) -> Result<bool> {
    let affected = conn.execute("DELETE FROM sync_schedules WHERE id = ?1", params![id])?;
    Ok(affected > 0)
}

/// 查询当前时刻已经到期且处于启用状态的定时计划。
pub fn due_schedules(conn: &Connection, now_ts: i64) -> Result<Vec<SyncSchedule>> {
    Ok(list_schedules(conn)?
        .into_iter()
        .filter(|s| s.enabled && s.next_run_at <= now_ts)
        .collect())
}

/// 标记计划已调度执行，并推进 `last_run_at` 与下一次 `next_run_at`。
pub fn mark_schedule_dispatched(conn: &Connection, schedule: &SyncSchedule, now_ts: i64) -> Result<()> {
    let next_run = compute_next_run_at(&schedule.frequency, schedule.hour, schedule.weekday, now_ts);
    conn.execute(
        "UPDATE sync_schedules SET last_run_at = ?1, next_run_at = ?2, updated_at = ?1 WHERE id = ?3",
        params![now_ts, next_run, &schedule.id],
    )?;
    Ok(())
}

pub fn create_sync_run(
    conn: &Connection,
    schedule_id: Option<&str>,
    total_convs: usize,
) -> Result<String> {
    let run_id = format!("run-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let now = now_secs();
    conn.execute(
        "INSERT INTO sync_runs \
         (id, schedule_id, started_at, finished_at, status, total_convs, ok_convs, failed_convs, summary) \
         VALUES (?1, ?2, ?3, NULL, 'running', ?4, 0, 0, '')",
        params![&run_id, schedule_id, now, total_convs as i64],
    )?;
    Ok(run_id)
}

pub fn record_sync_attempt(
    conn: &Connection,
    run_id: &str,
    conv_name: &str,
    status: &str,
    added_messages: i64,
    error_message: &str,
) -> Result<SyncAttemptRecord> {
    let id = format!("att-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let now = now_secs();
    conn.execute(
        "INSERT INTO sync_attempts \
         (id, run_id, conv_name, status, added_messages, error_message, finished_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![&id, run_id, conv_name, status, added_messages, error_message, now],
    )?;
    Ok(SyncAttemptRecord {
        id,
        run_id: run_id.to_string(),
        conv_name: conv_name.to_string(),
        status: status.to_string(),
        added_messages,
        error_message: error_message.to_string(),
        finished_at: now,
    })
}

pub fn finish_sync_run(
    conn: &Connection,
    run_id: &str,
    status: &str,
    ok_convs: usize,
    failed_convs: usize,
    summary: &str,
) -> Result<()> {
    let now = now_secs();
    conn.execute(
        "UPDATE sync_runs \
         SET finished_at = ?1, status = ?2, ok_convs = ?3, failed_convs = ?4, summary = ?5 \
         WHERE id = ?6",
        params![
            now,
            status,
            ok_convs as i64,
            failed_convs as i64,
            summary,
            run_id
        ],
    )?;
    Ok(())
}

pub fn list_sync_runs(conn: &Connection, limit: usize) -> Result<Vec<SyncRunRecord>> {
    if !db::table_exists(conn, "sync_runs")? {
        return Ok(Vec::new());
    }
    let lim = limit.clamp(1, 100) as i64;
    let mut stmt = conn.prepare(
        "SELECT id, schedule_id, started_at, finished_at, status, total_convs, ok_convs, failed_convs, summary \
         FROM sync_runs ORDER BY started_at DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![lim], |r| {
        Ok(SyncRunRecord {
            id: r.get(0)?,
            schedule_id: r.get(1)?,
            started_at: r.get(2)?,
            finished_at: r.get(3)?,
            status: r.get(4)?,
            total_convs: r.get(5)?,
            ok_convs: r.get(6)?,
            failed_convs: r.get(7)?,
            summary: r.get(8)?,
            attempts: Vec::new(),
        })
    })?;
    let mut runs = Vec::new();
    for row in rows {
        runs.push(row?);
    }

    if db::table_exists(conn, "sync_attempts")? {
        let mut att_stmt = conn.prepare(
            "SELECT id, run_id, conv_name, status, added_messages, error_message, finished_at \
             FROM sync_attempts WHERE run_id = ?1 ORDER BY finished_at ASC",
        )?;
        for run in &mut runs {
            let att_rows = att_stmt.query_map(params![&run.id], |r| {
                Ok(SyncAttemptRecord {
                    id: r.get(0)?,
                    run_id: r.get(1)?,
                    conv_name: r.get(2)?,
                    status: r.get(3)?,
                    added_messages: r.get(4)?,
                    error_message: r.get(5)?,
                    finished_at: r.get(6)?,
                })
            })?;
            for a in att_rows {
                run.attempts.push(a?);
            }
        }
    }
    Ok(runs)
}

/// 提取某次同步记录中失败的会话名称列表（去重），供「仅重试失败会话」使用。
pub fn failed_conv_names_for_run(conn: &Connection, run_id: &str) -> Result<Vec<String>> {
    if !db::table_exists(conn, "sync_attempts")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT conv_name FROM sync_attempts WHERE run_id = ?1 AND status != 'ok' ORDER BY finished_at ASC",
    )?;
    let rows = stmt.query_map(params![run_id], |r| r.get::<_, String>(0))?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for row in rows {
        let name = row?;
        if seen.insert(name.clone()) {
            out.push(name);
        }
    }
    Ok(out)
}

/// 逐会话执行采集 → 导出 → 导入并记录 `sync_runs` / `sync_attempts`，
/// 任一会话因网络或临时限流失败时自动隔离，不阻断其他会话，全部完成后按需增量建库。
#[allow(clippy::too_many_arguments)]
pub async fn run_tracked_sync_batch<F>(
    paths: &Paths,
    cfg: &AppConfig,
    embedder: Arc<dyn Embedder>,
    schedule_id: Option<&str>,
    conv_names: &[String],
    incremental: bool,
    auto_build: bool,
    cancel: CancellationToken,
    mut on_step: F,
    build_progress: Option<ProgressCallback>,
) -> Result<SyncRunRecord>
where
    F: FnMut(&str, f64, Option<String>, Option<&str>),
{
    if conv_names.is_empty() {
        return Err(CoreError::Collector("请至少选择一个要同步的会话".to_string()));
    }

    let conn = db::connect(paths)?;
    let run_id = create_sync_run(&conn, schedule_id, conv_names.len())?;
    drop(conn);

    let total = conv_names.len();
    let mut ok_convs = 0usize;
    let mut failed_convs = 0usize;
    let mut total_added = 0i64;
    let mut attempts = Vec::with_capacity(total);
    let mut cancelled = false;

    for (idx, conv_name) in conv_names.iter().enumerate() {
        if cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        let base_pct = 8.0 + (idx as f64 / total as f64) * 58.0;
        on_step(
            &format!("正在同步会话 ({}/{})：{}", idx + 1, total, conv_name),
            base_pct,
            None,
            Some("importing"),
        );

        let single_res = sync_single_conversation(paths, cfg, conv_name, incremental, cancel.clone()).await;
        match single_res {
            Ok(added) => {
                ok_convs += 1;
                total_added += added;
                if let Ok(c) = db::connect(paths) {
                    if let Ok(att) = record_sync_attempt(&c, &run_id, conv_name, "ok", added, "") {
                        attempts.push(att);
                    }
                }
            }
            Err(CoreError::Cancelled) => {
                cancelled = true;
                if let Ok(c) = db::connect(paths) {
                    if let Ok(att) =
                        record_sync_attempt(&c, &run_id, conv_name, "cancelled", 0, "用户已取消")
                    {
                        attempts.push(att);
                    }
                }
                break;
            }
            Err(e) => {
                failed_convs += 1;
                let msg = e.to_user_message();
                if let Ok(c) = db::connect(paths) {
                    if let Ok(att) =
                        record_sync_attempt(&c, &run_id, conv_name, "failed", 0, &msg)
                    {
                        attempts.push(att);
                    }
                }
                on_step(
                    &format!("会话「{}」同步失败，已跳过继续其余会话", conv_name),
                    base_pct + 4.0,
                    Some(msg),
                    Some("importing"),
                );
            }
        }
    }

    if !cancelled && ok_convs > 0 && auto_build {
        on_step(
            "同步完成，正在更新索引与向量…",
            68.0,
            Some(format!("成功同步 {} 个会话，新增 {} 条消息", ok_convs, total_added)),
            Some("imported"),
        );
        if let Err(e) = core_build(
            paths,
            Some(cfg),
            BuildOptions {
                rebuild: false,
                classify_videos: true,
                embedder: Some(embedder),
                llm: None,
                router: None,
                cancel: Some(cancel.clone()),
                on_progress: build_progress,
            },
        )
        .await
        {
            if matches!(e, CoreError::Cancelled) {
                cancelled = true;
            } else {
                let summary = format!(
                    "同步成功 {}/{} 个会话（新增 {} 条），但增量建库失败：{}",
                    ok_convs,
                    total,
                    total_added,
                    e.to_user_message()
                );
                if let Ok(c) = db::connect(paths) {
                    let _ = finish_sync_run(&c, &run_id, "partial", ok_convs, failed_convs, &summary);
                }
                return Err(e);
            }
        }
    }

    let status = if cancelled {
        "cancelled"
    } else if failed_convs == 0 {
        "ok"
    } else if ok_convs > 0 {
        "partial"
    } else {
        "failed"
    };
    let summary = if cancelled {
        format!("同步已取消（已完成 {}/{} 个会话，新增 {} 条）", ok_convs, total, total_added)
    } else if failed_convs == 0 {
        format!("全部 {} 个会话同步成功，新增 {} 条消息", ok_convs, total_added)
    } else if ok_convs > 0 {
        format!(
            "部分完成：{} 个成功（新增 {} 条），{} 个失败（可在同步记录中仅重试失败会话）",
            ok_convs, total_added, failed_convs
        )
    } else {
        format!("本次 {} 个会话均未同步成功，请检查登录状态或网络后重试", failed_convs)
    };

    if let Ok(c) = db::connect(paths) {
        let _ = finish_sync_run(&c, &run_id, status, ok_convs, failed_convs, &summary);
    }

    if cancelled {
        return Err(CoreError::Cancelled);
    }
    if ok_convs == 0 && failed_convs > 0 {
        let first_err = attempts
            .iter()
            .find(|a| !a.error_message.is_empty())
            .map(|a| a.error_message.clone())
            .unwrap_or(summary);
        return Err(CoreError::Collector(first_err));
    }

    Ok(SyncRunRecord {
        id: run_id,
        schedule_id: schedule_id.map(str::to_string),
        started_at: now_secs(),
        finished_at: Some(now_secs()),
        status: status.to_string(),
        total_convs: total as i64,
        ok_convs: ok_convs as i64,
        failed_convs: failed_convs as i64,
        summary,
        attempts,
    })
}

async fn sync_single_conversation(
    paths: &Paths,
    cfg: &AppConfig,
    conv_name: &str,
    incremental: bool,
    cancel: CancellationToken,
) -> Result<i64> {
    let names = vec![conv_name.to_string()];
    let extract_args = collector::build_extract_args(&names, incremental);
    let extract_out = collector::run_worker(paths, &extract_args, Some(cancel.clone()), |_| {}, |_| {}).await?;
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    if extract_out.fatal_hint.is_some() || extract_out.exit_code != 0 {
        return Err(CoreError::Collector(extract_out.failure_message(&format!(
            "会话「{}」采集异常退出（退出码 {}）",
            conv_name, extract_out.exit_code
        ))));
    }

    let export_args = collector::build_export_args(&names, &paths.raw_jsonl());
    let export_out = collector::run_worker(paths, &export_args, Some(cancel.clone()), |_| {}, |_| {}).await?;
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    if export_out.fatal_hint.is_some() || export_out.exit_code != 0 {
        return Err(CoreError::Collector(export_out.failure_message(&format!(
            "会话「{}」导出聊天记录失败（退出码 {}）",
            conv_name, export_out.exit_code
        ))));
    }

    let exported_files: Vec<PathBuf> = export_out
        .events
        .iter()
        .filter(|evt| evt.get("event").and_then(|v| v.as_str()) == Some("exported"))
        .filter_map(|evt| evt.get("file").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    if exported_files.is_empty() {
        return Ok(0);
    }

    let (reports, _) = import_paths(&exported_files, paths, Some(cfg), false)?;
    if let Some(err) = reports.iter().find_map(|r| r.error.clone()) {
        if reports.iter().all(|r| r.error.is_some()) {
            return Err(CoreError::Import(err));
        }
    }
    let added: i64 = reports.iter().map(|r| r.added as i64).sum();
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn compute_next_run_at_strictly_in_future_for_daily_and_weekly() {
        let now = 1_767_240_000i64;
        let daily = compute_next_run_at("daily", 22, None, now);
        assert!(daily > now);
        assert!(daily - now <= 86400);

        let weekly = compute_next_run_at("weekly", 9, Some(7), now);
        assert!(weekly > now);
        assert!(weekly - now <= 7 * 86400);
        let wd = Local
            .timestamp_opt(weekly, 0)
            .single()
            .unwrap()
            .weekday()
            .number_from_monday();
        assert_eq!(wd, 7);
    }

    #[test]
    fn schedule_crud_and_run_attempt_retry_filtering() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let conn = db::connect(&paths).unwrap();

        let saved = save_schedule(
            &conn,
            SyncScheduleInput {
                id: None,
                name: "每晚同步挚友".into(),
                conv_names: vec!["小王".into(), "小李".into(), "小王".into()],
                frequency: "daily".into(),
                hour: 22,
                weekday: None,
                enabled: true,
                auto_build: true,
            },
        )
        .unwrap();
        assert_eq!(saved.conv_names, vec!["小王".to_string(), "小李".to_string()]);
        assert_eq!(list_schedules(&conn).unwrap().len(), 1);

        // 模拟到期查询
        let due = due_schedules(&conn, saved.next_run_at + 1).unwrap();
        assert_eq!(due.len(), 1);
        mark_schedule_dispatched(&conn, &saved, saved.next_run_at + 1).unwrap();
        assert!(due_schedules(&conn, saved.next_run_at + 1).unwrap().is_empty());

        // 模拟一次部分失败的同步记录
        let run_id = create_sync_run(&conn, Some(&saved.id), 2).unwrap();
        record_sync_attempt(&conn, &run_id, "小王", "ok", 18, "").unwrap();
        record_sync_attempt(&conn, &run_id, "小李", "failed", 0, "网络超时").unwrap();
        finish_sync_run(&conn, &run_id, "partial", 1, 1, "1 成功 1 失败").unwrap();

        let runs = list_sync_runs(&conn, 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "partial");
        assert_eq!(runs[0].attempts.len(), 2);

        // 仅重试失败会话应只返回「小李」，绝不重复拉取「小王」
        let failed = failed_conv_names_for_run(&conn, &run_id).unwrap();
        assert_eq!(failed, vec!["小李".to_string()]);

        assert!(toggle_schedule(&conn, &saved.id, false).unwrap());
        assert!(delete_schedule(&conn, &saved.id).unwrap());
        assert!(list_schedules(&conn).unwrap().is_empty());
    }
}
