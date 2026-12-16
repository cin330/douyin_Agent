//! MemoryView 对应 IPC 服务与 Tauri 命令：只读概览、精确统计、热力图下钻、画像与离线年度报告。

use crate::commands::{
    MonthlyDto, OriginalDto, ProfileDto, RankDto, StatsDataDto, StatsTotalsDto, TopicDto,
};
use crate::state::AppState;
use douyin_core::db::{self, OverviewData};
use douyin_core::profiler;
use douyin_core::report;
use douyin_core::stats::{self, StatsFilter};
use std::fs;

pub fn get_overview_impl(state: &AppState) -> Result<OverviewData, String> {
    let cfg = state.load_config()?;
    db::read_overview(&state.paths, cfg.privacy.include_groups).map_err(|e| e.to_user_message())
}

pub fn get_stats_impl(state: &AppState, year: Option<i32>) -> Result<StatsDataDto, String> {
    let cfg = state.load_config()?;
    let Some(conn) = db::open_readonly(&state.paths).map_err(|e| e.to_user_message())? else {
        return Ok(empty_stats());
    };
    if !db::table_exists(&conn, "messages").map_err(|e| e.to_user_message())? {
        return Ok(empty_stats());
    }
    let rep = stats::compute(
        &conn,
        &StatsFilter {
            year,
            include_groups: cfg.privacy.include_groups,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_user_message())?;

    Ok(StatsDataDto {
        totals: StatsTotalsDto {
            messages: rep.totals.messages,
            contacts: rep.totals.contacts,
            active_days: rep.totals.active_days,
            shares: rep.totals.shares,
        },
        monthly: rep
            .monthly
            .into_iter()
            .map(|m| MonthlyDto {
                month: m.month,
                mine: m.mine,
                theirs: m.theirs,
            })
            .collect(),
        heatmap: rep.heatmap,
        contacts: rep
            .contacts
            .into_iter()
            .map(|c| RankDto {
                id: c.conv_id,
                name: c.name,
                messages: c.messages,
                mine: c.mine,
                active_days: c.active_days,
                reply_minutes: c
                    .my_reply_median
                    .map(|s| ((s as f64) / 60.0).round() as i64)
                    .unwrap_or(0),
            })
            .collect(),
        topics: rep
            .share_topics
            .into_iter()
            .map(|t| TopicDto {
                name: t.topic,
                sent: t.sent,
                received: t.received,
            })
            .collect(),
        authors: rep.share_authors_top,
        words: rep.words_top,
        emoji: rep.emoji_top,
    })
}

fn empty_stats() -> StatsDataDto {
    StatsDataDto {
        totals: StatsTotalsDto {
            messages: 0,
            contacts: 0,
            active_days: 0,
            shares: 0,
        },
        monthly: vec![],
        heatmap: vec![vec![0; 24]; 7],
        contacts: vec![],
        topics: vec![],
        authors: vec![],
        words: vec![],
        emoji: vec![],
    }
}

pub fn get_slot_impl(
    state: &AppState,
    year: Option<i32>,
    weekday: u32,
    hour: u32,
) -> Result<Vec<OriginalDto>, String> {
    let cfg = state.load_config()?;
    let Some(conn) = db::open_readonly(&state.paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    if !db::table_exists(&conn, "messages").map_err(|e| e.to_user_message())? {
        return Ok(vec![]);
    }
    let rows = stats::slot_messages(
        &conn,
        year,
        weekday,
        hour,
        cfg.privacy.include_groups,
        30,
    )
    .map_err(|e| e.to_user_message())?;
    Ok(rows
        .into_iter()
        .map(|m| OriginalDto {
            sender: m.sender,
            time: m.time,
            text: m.text,
            mine: m.mine,
            hit: None,
        })
        .collect())
}

pub fn get_profile_impl(state: &AppState) -> Result<ProfileDto, String> {
    let cfg = state.load_config()?;
    let text = fs::read_to_string(state.paths.profile()).unwrap_or_default();
    let estimate = match profiler::estimate(&state.paths, Some(&cfg)) {
        Ok(plan) if !plan.contacts.is_empty() => plan.summary(),
        _ => "暂无聊天记录，导入并建库后可生成画像".to_string(),
    };
    Ok(ProfileDto { text, estimate })
}

pub fn save_profile_impl(state: &AppState, text: String) -> Result<(), String> {
    state.paths.ensure().map_err(|e| e.to_user_message())?;
    let tmp = state.paths.profile().with_extension("md.tmp");
    fs::write(&tmp, text.as_bytes()).map_err(|e| format!("保存画像失败：{}", e))?;
    fs::rename(&tmp, state.paths.profile()).map_err(|e| format!("保存画像失败：{}", e))?;
    Ok(())
}

pub fn get_report_impl(state: &AppState, year: i32) -> Result<String, String> {
    let cfg = state.load_config()?;
    let Some(conn) = db::open_readonly(&state.paths).map_err(|e| e.to_user_message())? else {
        return Err("还没有聊天数据，请先导入或同步聊天记录".to_string());
    };
    let rep = stats::compute(
        &conn,
        &StatsFilter {
            year: Some(year),
            include_groups: cfg.privacy.include_groups,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_user_message())?;
    Ok(report::render_html(&rep, None))
}

pub fn export_report_impl(state: &AppState, year: i32) -> Result<(), String> {
    let cfg = state.load_config()?;
    let Some(conn) = db::open_readonly(&state.paths).map_err(|e| e.to_user_message())? else {
        return Err("还没有聊天数据，无法导出年度报告".to_string());
    };
    let rep = stats::compute(
        &conn,
        &StatsFilter {
            year: Some(year),
            include_groups: cfg.privacy.include_groups,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_user_message())?;
    report::write_report(&rep, &state.paths, None).map_err(|e| e.to_user_message())?;
    Ok(())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_overview(state: tauri::State<'_, AppState>) -> Result<OverviewData, String> {
    get_overview_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_stats(
    state: tauri::State<'_, AppState>,
    year: Option<i32>,
) -> Result<StatsDataDto, String> {
    get_stats_impl(&state, year)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_slot(
    state: tauri::State<'_, AppState>,
    year: Option<i32>,
    weekday: u32,
    hour: u32,
) -> Result<Vec<OriginalDto>, String> {
    get_slot_impl(&state, year, weekday, hour)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_profile(state: tauri::State<'_, AppState>) -> Result<ProfileDto, String> {
    get_profile_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn save_profile(state: tauri::State<'_, AppState>, text: String) -> Result<(), String> {
    save_profile_impl(&state, text)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_report(state: tauri::State<'_, AppState>, year: i32) -> Result<String, String> {
    get_report_impl(&state, year)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn export_report(state: tauri::State<'_, AppState>, year: i32) -> Result<(), String> {
    export_report_impl(&state, year)
}
