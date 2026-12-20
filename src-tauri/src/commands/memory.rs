//! MemoryView 对应 IPC 服务与 Tauri 命令：只读概览、统一范围统计、热力图下钻、圈子预设、范围化心象与离线年度报告。

use crate::commands::{
    AvailableContactDto, BusiestDayDto, CommonShareDto, LatestNightDto, MonthlyDto, OriginalDto,
    ProfileDto, RankDto, StatsDataDto, StatsTotalsDto, StoryExportDirDto, TopicDto,
};
use crate::state::AppState;
use crate::story;
use douyin_core::ai::router::LlmRouter;
use douyin_core::config::save_config as core_save_config;
use douyin_core::db::{self, OverviewData};
use douyin_core::interactions::{
    self, DailyMemoryCardsReport, DailyNotificationPayload, InteractionAnalyticsReport,
};
use douyin_core::memories::{
    self, DualYearComparison, EpisodeItem, MemoryItem, UserFact,
};
use douyin_core::profiler;
use douyin_core::report;
use douyin_core::scopes::{self, ContactGroup, PersonRecord, ProfileScope};
use douyin_core::stats::{self, StatsFilter};

pub fn get_overview_impl(state: &AppState) -> Result<OverviewData, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    db::read_overview(&paths, cfg.privacy.include_groups).map_err(|e| e.to_user_message())
}

pub fn get_stats_impl(
    state: &AppState,
    year: Option<i32>,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<StatsDataDto, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(empty_stats(vec![]));
    };
    if !db::table_exists(&conn, "messages").map_err(|e| e.to_user_message())? {
        return Ok(empty_stats(vec![]));
    }
    let available_contacts = stats::list_available_contacts(&conn, cfg.privacy.include_groups)
        .map_err(|e| e.to_user_message())?
        .into_iter()
        .map(|c| AvailableContactDto {
            id: c.id,
            name: c.name,
            messages: c.messages,
            is_group: c.is_group,
            platform: c.platform,
            avatar_sha: c.avatar_sha,
            gender: c.gender,
        })
        .collect::<Vec<_>>();
    let contact_meta: std::collections::HashMap<String, (Option<String>, String)> =
        available_contacts
            .iter()
            .map(|c| (c.id.clone(), (c.avatar_sha.clone(), c.gender.clone())))
            .collect();

    let filter = StatsFilter {
        excluded_conv_ids: Vec::new(),
        year,
        since,
        until,
        conv_ids,
        include_groups: cfg.privacy.include_groups,
    };
    let rep = stats::compute(&conn, &filter).map_err(|e| e.to_user_message())?;

    Ok(StatsDataDto {
        monthly_top_contacts: rep.monthly_top_contacts,
        most_reciprocal_contacts: rep.most_reciprocal_contacts,
        top_stickers: stats::top_stickers(&conn, &filter).map_err(|e| e.to_user_message())?,
        totals: StatsTotalsDto {
            messages: rep.totals.messages,
            mine: rep.totals.mine,
            theirs: rep.totals.theirs,
            chars_mine: rep.totals.chars_mine,
            chars_theirs: rep.totals.chars_theirs,
            contacts: rep.totals.contacts,
            active_days: rep.totals.active_days,
            shares: rep.totals.shares,
            voice: rep.totals.voice,
            emoji: rep.totals.emoji,
            images: rep.totals.images,
            videos: rep.totals.videos,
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
        hours: rep.hours,
        late_night_ratio: rep.late_night_ratio,
        busiest_day: rep.busiest_day.map(|b| BusiestDayDto {
            date: b.date,
            count: b.count,
            contact: b.contact,
        }),
        latest_night: rep.latest_night.map(|n| LatestNightDto {
            time: n.time,
            date: n.date,
            contact: n.contact,
        }),
        contacts: rep
            .contacts
            .into_iter()
            .map(|c| {
                let (avatar_sha, gender) = contact_meta
                    .get(&c.conv_id)
                    .map(|(sha, g)| (sha.clone(), g.clone()))
                    .unwrap_or_else(|| (None, String::new()));
                RankDto {
                    id: c.conv_id,
                    name: c.name,
                    messages: c.messages,
                    mine: c.mine,
                    active_days: c.active_days,
                    reply_minutes: c
                        .my_reply_median
                        .map(|s| ((s as f64) / 60.0).round() as i64)
                        .unwrap_or(0),
                    is_group: c.is_group,
                    chars_mine: c.chars_mine,
                    chars_theirs: c.chars_theirs,
                    my_starts: c.my_starts,
                    their_starts: c.their_starts,
                    my_reply_median_secs: c.my_reply_median,
                    their_reply_median_secs: c.their_reply_median,
                    my_reply_samples: c.my_reply_samples,
                    their_reply_samples: c.their_reply_samples,
                    shares_sent: c.shares_sent,
                    shares_received: c.shares_received,
                    longest_streak: c.longest_streak,
                    avatar_sha,
                    gender,
                }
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
        common_shares: rep
            .common_shares
            .into_iter()
            .map(|v| CommonShareDto {
                item_id: v.item_id,
                title: v.title,
                author: v.author,
                topic: v.topic,
                count_mine: v.count_mine,
                count_theirs: v.count_theirs,
            })
            .collect(),
        available_contacts,
    })
}

fn empty_stats(available_contacts: Vec<AvailableContactDto>) -> StatsDataDto {
    StatsDataDto {
        monthly_top_contacts: vec![],
        most_reciprocal_contacts: vec![],
        top_stickers: vec![],
        totals: StatsTotalsDto {
            messages: 0,
            mine: 0,
            theirs: 0,
            chars_mine: 0,
            chars_theirs: 0,
            contacts: 0,
            active_days: 0,
            shares: 0,
            voice: 0,
            emoji: 0,
            images: 0,
            videos: 0,
        },
        monthly: vec![],
        heatmap: vec![vec![0; 24]; 7],
        hours: vec![0; 24],
        late_night_ratio: 0.0,
        busiest_day: None,
        latest_night: None,
        contacts: vec![],
        topics: vec![],
        authors: vec![],
        words: vec![],
        emoji: vec![],
        common_shares: vec![],
        available_contacts,
    }
}

pub fn get_slot_impl(
    state: &AppState,
    year: Option<i32>,
    weekday: u32,
    hour: u32,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<Vec<OriginalDto>, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    if !db::table_exists(&conn, "messages").map_err(|e| e.to_user_message())? {
        return Ok(vec![]);
    }
    let filter = StatsFilter {
        excluded_conv_ids: Vec::new(),
        year,
        since,
        until,
        conv_ids,
        include_groups: cfg.privacy.include_groups,
    };
    let rows = stats::slot_messages_filtered(&conn, &filter, weekday, hour, 30)
        .map_err(|e| e.to_user_message())?;
    Ok(rows
        .into_iter()
        .map(|m| OriginalDto {
            msg_id: m.msg_id,
            sender: m.sender,
            time: m.time,
            text: m.text,
            mine: m.mine,
            hit: None,
            conv_id: m.conv_id,
            platform: m.platform,
        })
        .collect())
}

pub fn get_profile_impl(
    state: &AppState,
    conv_ids: Option<Vec<String>>,
    year: Option<i32>,
) -> Result<ProfileDto, String> {
    get_profile_with_person_impl(state, conv_ids, year, None)
}

pub fn get_profile_with_person_impl(
    state: &AppState,
    conv_ids: Option<Vec<String>>,
    year: Option<i32>,
    person_id: Option<String>,
) -> Result<ProfileDto, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let scope = ProfileScope::from_input_with_person(
        conv_ids.as_deref(),
        person_id.as_deref(),
        year,
    );
    if scope.is_empty() {
        return Ok(ProfileDto {
            text: String::new(),
            manual_notes: String::new(),
            estimate: "请先选择至少一位联系人，再生成心象".to_string(),
            title: "未选择对象".to_string(),
            scope_type: "empty".to_string(),
            updated_at: None,
            exists: false,
        });
    }
    let paths = state.paths();
    let conn = db::open_readonly(&paths).map_err(|e| e.to_user_message())?;
    let title = scopes::resolve_scope_title_with_person(
        conn.as_ref(),
        &scope,
        person_id.as_deref(),
        cfg.privacy.include_groups,
    );
    let rec = scopes::load_scoped_profile(conn.as_ref(), &paths, &scope)
        .map_err(|e| e.to_user_message())?;
    let estimate = match profiler::estimate_scoped(&paths, Some(&cfg), conv_ids.as_deref(), year)
    {
        Ok(plan) if !plan.contacts.is_empty() => plan.summary(),
        _ => "当前筛选范围暂无聊天记录，导入或调整范围后可生成心象".to_string(),
    };
    match rec {
        Some(r) => Ok(ProfileDto {
            text: r.content_md,
            manual_notes: r.manual_notes,
            estimate,
            title: if r.title.is_empty() { title } else { r.title },
            scope_type: scope.scope_type.as_str().to_string(),
            updated_at: Some(r.updated_at),
            exists: true,
        }),
        None => Ok(ProfileDto {
            text: String::new(),
            manual_notes: String::new(),
            estimate,
            title,
            scope_type: scope.scope_type.as_str().to_string(),
            updated_at: None,
            exists: false,
        }),
    }
}

pub fn save_profile_impl(
    state: &AppState,
    text: String,
    manual_notes: Option<String>,
    conv_ids: Option<Vec<String>>,
    year: Option<i32>,
) -> Result<(), String> {
    save_profile_with_person_impl(state, text, manual_notes, conv_ids, year, None)
}

pub fn save_profile_with_person_impl(
    state: &AppState,
    text: String,
    manual_notes: Option<String>,
    conv_ids: Option<Vec<String>>,
    year: Option<i32>,
    person_id: Option<String>,
) -> Result<(), String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let scope = ProfileScope::from_input_with_person(
        conv_ids.as_deref(),
        person_id.as_deref(),
        year,
    );
    if scope.is_empty() {
        return Err("未选择聊天对象，无法保存心象".to_string());
    }
    let paths = state.paths();
    paths.ensure().map_err(|e| e.to_user_message())?;
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    let title = scopes::resolve_scope_title_with_person(
        Some(&conn),
        &scope,
        person_id.as_deref(),
        cfg.privacy.include_groups,
    );
    let (body, notes) = match manual_notes {
        Some(n) => (text, n),
        None => scopes::extract_body_and_manual(&text),
    };
    scopes::upsert_profile_record(&conn, &scope, &title, &body, &notes)
        .map_err(|e| e.to_user_message())?;
    if scope.is_all_time_global() {
        scopes::mirror_global_profile(&paths, &body, &notes)
            .map_err(|e| format!("心象已入库，但同步写入 my_profile.md 失败（可重试保存）：{}", e))?;
    }
    Ok(())
}

pub fn list_persons_impl(state: &AppState) -> Result<Vec<PersonRecord>, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    scopes::list_persons(&conn, cfg.privacy.include_groups).map_err(|e| e.to_user_message())
}

pub fn save_person_impl(
    state: &AppState,
    id: Option<String>,
    name: String,
    note: Option<String>,
    conv_ids: Vec<String>,
) -> Result<PersonRecord, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    scopes::save_person(
        &conn,
        id.as_deref(),
        &name,
        note.as_deref(),
        &conv_ids,
        cfg.privacy.include_groups,
    )
    .map_err(|e| e.to_user_message())
}

pub fn delete_person_impl(state: &AppState, id: String) -> Result<(), String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    scopes::delete_person(&conn, &id).map_err(|e| e.to_user_message())
}

pub fn list_contact_groups_impl(state: &AppState) -> Result<Vec<ContactGroup>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    scopes::list_contact_groups(&conn).map_err(|e| e.to_user_message())
}

pub fn save_contact_group_impl(
    state: &AppState,
    id: Option<String>,
    name: String,
    conv_ids: Vec<String>,
) -> Result<ContactGroup, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    scopes::save_contact_group(&conn, id.as_deref(), &name, &conv_ids)
        .map_err(|e| e.to_user_message())
}

pub fn delete_contact_group_impl(state: &AppState, id: String) -> Result<(), String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    scopes::delete_contact_group(&conn, &id).map_err(|e| e.to_user_message())
}

pub fn get_interaction_analytics_impl(
    state: &AppState,
    year: Option<i32>,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
    granularity: Option<String>,
) -> Result<InteractionAnalyticsReport, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let gran = granularity.as_deref().unwrap_or("week");
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        let mem = db::connect_in_memory().map_err(|e| e.to_user_message())?;
        return interactions::compute_interactions(&mem, &StatsFilter::default(), gran)
            .map_err(|e| e.to_user_message());
    };
    let filter = StatsFilter {
        excluded_conv_ids: Vec::new(),
        year,
        since,
        until,
        conv_ids,
        include_groups: cfg.privacy.include_groups,
    };
    interactions::compute_interactions(&conn, &filter, gran).map_err(|e| e.to_user_message())
}

pub fn get_period_messages_impl(
    state: &AppState,
    start_ts: i64,
    end_ts: i64,
    conv_ids: Option<Vec<String>>,
    limit: Option<usize>,
) -> Result<Vec<OriginalDto>, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    let filter = StatsFilter {
        excluded_conv_ids: Vec::new(),
        year: None,
        since: Some(start_ts),
        until: Some(end_ts),
        conv_ids,
        include_groups: cfg.privacy.include_groups,
    };
    let rows = interactions::period_messages(&conn, &filter, start_ts, end_ts, limit.unwrap_or(60))
        .map_err(|e| e.to_user_message())?;
    Ok(rows
        .into_iter()
        .map(|m| OriginalDto {
            msg_id: m.msg_id,
            sender: m.sender,
            time: m.time,
            text: m.text,
            mine: m.mine,
            hit: None,
            conv_id: m.conv_id,
            platform: m.platform,
        })
        .collect())
}

pub fn get_daily_memory_cards_impl(
    state: &AppState,
    conv_ids: Option<Vec<String>>,
    reference_date: Option<String>,
    fading_days: Option<i64>,
) -> Result<DailyMemoryCardsReport, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let effective_fading = fading_days.or(Some(cfg.notifications.fading_days));
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        let mem = db::connect_in_memory().map_err(|e| e.to_user_message())?;
        return interactions::get_daily_memory_cards(
            &mem,
            conv_ids,
            cfg.privacy.include_groups,
            reference_date.as_deref(),
            effective_fading,
        )
        .map_err(|e| e.to_user_message());
    };
    interactions::get_daily_memory_cards(
        &conn,
        conv_ids,
        cfg.privacy.include_groups,
        reference_date.as_deref(),
        effective_fading,
    )
    .map_err(|e| e.to_user_message())
}

pub fn check_daily_memory_notification_impl(
    state: &AppState,
    reference_date: Option<&str>,
) -> Result<Option<DailyNotificationPayload>, String> {
    if state.is_locked() {
        return Ok(None);
    }
    let cfg = state.load_config()?;
    if !cfg.notifications.daily_memory_enabled {
        return Ok(None);
    }
    let paths = state.paths();
    if !paths.db().exists() {
        return Ok(None);
    }
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    let payload = interactions::check_and_mark_daily_notification(
        &conn,
        &cfg.notifications,
        cfg.privacy.include_groups,
        reference_date,
    )
    .map_err(|e| e.to_user_message())?;
    if let Some(ref p) = payload {
        state.set_daily_reminder(p.clone());
    }
    Ok(payload)
}

pub fn take_pending_daily_reminder_impl(state: &AppState) -> Option<DailyNotificationPayload> {
    if state.is_locked() {
        return None;
    }
    state.take_daily_reminder()
}

pub fn list_memory_items_impl(
    state: &AppState,
    conv_ids: Option<Vec<String>>,
    category: Option<String>,
    status: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<MemoryItem>, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    memories::list_memory_items(
        &conn,
        conv_ids.as_deref(),
        category.as_deref(),
        status.as_deref(),
        cfg.privacy.include_groups,
        limit.unwrap_or(100),
    )
    .map_err(|e| e.to_user_message())
}

pub fn update_memory_item_status_impl(
    state: &AppState,
    id: String,
    status: String,
) -> Result<(), String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    memories::update_memory_item_status(&conn, &id, &status).map_err(|e| e.to_user_message())
}

pub fn delete_memory_item_impl(state: &AppState, id: String) -> Result<(), String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    memories::delete_memory_item(&conn, &id).map_err(|e| e.to_user_message())
}

pub async fn extract_memory_items_impl(state: &AppState, use_llm: bool) -> Result<usize, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    if use_llm {
        let router = LlmRouter::from_config(&cfg, Some(&paths));
        memories::extract_memory_items_with_router(
            &paths,
            &router,
            cfg.privacy.masking,
            cfg.privacy.include_groups,
            40,
        )
        .await
        .map_err(|e| e.to_user_message())
    } else {
        let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
        let inserted = memories::extract_memory_items_rule_based(&conn, cfg.privacy.include_groups)
            .map_err(|e| e.to_user_message())?;
        let _ = memories::build_episodes(&conn, cfg.privacy.include_groups);
        Ok(inserted)
    }
}

pub fn list_episodes_impl(
    state: &AppState,
    year: Option<i32>,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
    limit: Option<usize>,
) -> Result<Vec<EpisodeItem>, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    let filter = StatsFilter {
        excluded_conv_ids: Vec::new(),
        year,
        since,
        until,
        conv_ids,
        include_groups: cfg.privacy.include_groups,
    };
    memories::list_episodes(&conn, &filter, limit.unwrap_or(60)).map_err(|e| e.to_user_message())
}

pub fn compare_years_impl(
    state: &AppState,
    year_a: i32,
    year_b: i32,
    conv_ids: Option<Vec<String>>,
) -> Result<DualYearComparison, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        let mem = db::connect_in_memory().map_err(|e| e.to_user_message())?;
        return memories::compare_years(
            &mem,
            &paths,
            year_a,
            year_b,
            conv_ids.as_deref(),
            cfg.privacy.include_groups,
        )
        .map_err(|e| e.to_user_message());
    };
    memories::compare_years(
        &conn,
        &paths,
        year_a,
        year_b,
        conv_ids.as_deref(),
        cfg.privacy.include_groups,
    )
    .map_err(|e| e.to_user_message())
}

pub fn list_user_facts_impl(
    state: &AppState,
    conv_id: Option<String>,
    include_disabled: bool,
) -> Result<Vec<UserFact>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(vec![]);
    };
    memories::list_user_facts(&conn, conv_id.as_deref(), include_disabled)
        .map_err(|e| e.to_user_message())
}

pub fn save_user_fact_impl(
    state: &AppState,
    id: Option<String>,
    conv_id: Option<String>,
    content: String,
    source_session_id: Option<String>,
    enabled: Option<bool>,
) -> Result<UserFact, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    memories::save_user_fact(
        &conn,
        id.as_deref(),
        conv_id.as_deref(),
        &content,
        source_session_id.as_deref(),
        enabled.unwrap_or(true),
    )
    .map_err(|e| e.to_user_message())
}

pub fn toggle_user_fact_impl(
    state: &AppState,
    id: String,
    enabled: bool,
) -> Result<(), String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    memories::toggle_user_fact(&conn, &id, enabled).map_err(|e| e.to_user_message())
}

pub fn delete_user_fact_impl(state: &AppState, id: String) -> Result<(), String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let conn = db::connect(&paths).map_err(|e| e.to_user_message())?;
    memories::delete_user_fact(&conn, &id).map_err(|e| e.to_user_message())
}

pub fn get_report_impl(state: &AppState, year: i32) -> Result<String, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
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

pub fn get_story_export_dir_impl(state: &AppState) -> Result<StoryExportDirDto, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let default_dir = paths.reports();
    let custom_dir = cfg
        .export
        .story_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let effective_dir = paths
        .effective_reports_dir(custom_dir.as_deref())
        .display()
        .to_string();
    Ok(StoryExportDirDto {
        custom_dir,
        effective_dir,
        default_dir: default_dir.display().to_string(),
    })
}

pub fn set_story_export_dir_impl(
    state: &AppState,
    dir: Option<String>,
) -> Result<StoryExportDirDto, String> {
    state.ensure_unlocked()?;
    let mut cfg = state.load_config()?;
    let cleaned = dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref raw) = cleaned {
        let validated = story::validate_export_dir(raw)?;
        std::fs::create_dir_all(&validated)
            .map_err(|_| "无法访问或创建所选导出目录，请检查文件夹权限".to_string())?;
        cfg.export.story_dir = Some(validated.display().to_string());
    } else {
        cfg.export.story_dir = None;
    }
    let paths = state.paths();
    core_save_config(&cfg, &paths).map_err(|e| e.to_user_message())?;
    get_story_export_dir_impl(state)
}

pub fn export_report_impl(
    state: &AppState,
    year: i32,
    override_dir: Option<String>,
) -> Result<String, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    if douyin_core::media::locked(&paths) {
        return Err("应用已锁定".to_string());
    }
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Err("还没有聊天数据，无法导出拾光".to_string());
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
    let out_dir = story::resolve_export_dir(state, override_dir.as_deref())?;
    let saved = report::write_report_to_dir(&rep, &out_dir, None)
        .map_err(|e| e.to_user_message())?;
    Ok(saved.display().to_string())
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
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<StatsDataDto, String> {
    get_stats_impl(&state, year, conv_ids, since, until)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_slot(
    state: tauri::State<'_, AppState>,
    year: Option<i32>,
    weekday: u32,
    hour: u32,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<Vec<OriginalDto>, String> {
    get_slot_impl(&state, year, weekday, hour, conv_ids, since, until)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_profile(
    state: tauri::State<'_, AppState>,
    conv_ids: Option<Vec<String>>,
    year: Option<i32>,
    person_id: Option<String>,
) -> Result<ProfileDto, String> {
    get_profile_with_person_impl(&state, conv_ids, year, person_id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn save_profile(
    state: tauri::State<'_, AppState>,
    text: String,
    manual_notes: Option<String>,
    conv_ids: Option<Vec<String>>,
    year: Option<i32>,
    person_id: Option<String>,
) -> Result<(), String> {
    save_profile_with_person_impl(&state, text, manual_notes, conv_ids, year, person_id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_persons(state: tauri::State<'_, AppState>) -> Result<Vec<PersonRecord>, String> {
    list_persons_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn save_person(
    state: tauri::State<'_, AppState>,
    id: Option<String>,
    name: String,
    note: Option<String>,
    conv_ids: Vec<String>,
) -> Result<PersonRecord, String> {
    save_person_impl(&state, id, name, note, conv_ids)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn delete_person(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    delete_person_impl(&state, id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_contact_groups(state: tauri::State<'_, AppState>) -> Result<Vec<ContactGroup>, String> {
    list_contact_groups_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn save_contact_group(
    state: tauri::State<'_, AppState>,
    id: Option<String>,
    name: String,
    conv_ids: Vec<String>,
) -> Result<ContactGroup, String> {
    save_contact_group_impl(&state, id, name, conv_ids)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn delete_contact_group(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    delete_contact_group_impl(&state, id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_interaction_analytics(
    state: tauri::State<'_, AppState>,
    year: Option<i32>,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
    granularity: Option<String>,
) -> Result<InteractionAnalyticsReport, String> {
    get_interaction_analytics_impl(&state, year, conv_ids, since, until, granularity)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_period_messages(
    state: tauri::State<'_, AppState>,
    start_ts: i64,
    end_ts: i64,
    conv_ids: Option<Vec<String>>,
    limit: Option<usize>,
) -> Result<Vec<OriginalDto>, String> {
    get_period_messages_impl(&state, start_ts, end_ts, conv_ids, limit)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_daily_memory_cards(
    state: tauri::State<'_, AppState>,
    conv_ids: Option<Vec<String>>,
    reference_date: Option<String>,
    fading_days: Option<i64>,
) -> Result<DailyMemoryCardsReport, String> {
    get_daily_memory_cards_impl(&state, conv_ids, reference_date, fading_days)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn take_pending_daily_reminder(
    state: tauri::State<'_, AppState>,
) -> Option<DailyNotificationPayload> {
    take_pending_daily_reminder_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_memory_items(
    state: tauri::State<'_, AppState>,
    conv_ids: Option<Vec<String>>,
    category: Option<String>,
    status: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<MemoryItem>, String> {
    list_memory_items_impl(&state, conv_ids, category, status, limit)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn update_memory_item_status(
    state: tauri::State<'_, AppState>,
    id: String,
    status: String,
) -> Result<(), String> {
    update_memory_item_status_impl(&state, id, status)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn delete_memory_item(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    delete_memory_item_impl(&state, id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn extract_memory_items(
    state: tauri::State<'_, AppState>,
    use_llm: Option<bool>,
) -> Result<usize, String> {
    extract_memory_items_impl(&state, use_llm.unwrap_or(false)).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_episodes(
    state: tauri::State<'_, AppState>,
    year: Option<i32>,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
    limit: Option<usize>,
) -> Result<Vec<EpisodeItem>, String> {
    list_episodes_impl(&state, year, conv_ids, since, until, limit)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn compare_years(
    state: tauri::State<'_, AppState>,
    year_a: i32,
    year_b: i32,
    conv_ids: Option<Vec<String>>,
) -> Result<DualYearComparison, String> {
    compare_years_impl(&state, year_a, year_b, conv_ids)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_user_facts(
    state: tauri::State<'_, AppState>,
    conv_id: Option<String>,
    include_disabled: Option<bool>,
) -> Result<Vec<UserFact>, String> {
    list_user_facts_impl(&state, conv_id, include_disabled.unwrap_or(true))
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn save_user_fact(
    state: tauri::State<'_, AppState>,
    id: Option<String>,
    conv_id: Option<String>,
    content: String,
    source_session_id: Option<String>,
    enabled: Option<bool>,
) -> Result<UserFact, String> {
    save_user_fact_impl(&state, id, conv_id, content, source_session_id, enabled)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn toggle_user_fact(
    state: tauri::State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<(), String> {
    toggle_user_fact_impl(&state, id, enabled)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn delete_user_fact(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    delete_user_fact_impl(&state, id)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_report(state: tauri::State<'_, AppState>, year: i32) -> Result<String, String> {
    get_report_impl(&state, year)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_story_export_dir(state: tauri::State<'_, AppState>) -> Result<StoryExportDirDto, String> {
    get_story_export_dir_impl(&state)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn set_story_export_dir(
    state: tauri::State<'_, AppState>,
    dir: Option<String>,
) -> Result<StoryExportDirDto, String> {
    set_story_export_dir_impl(&state, dir)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn export_report(
    state: tauri::State<'_, AppState>,
    year: i32,
    dir: Option<String>,
) -> Result<String, String> {
    export_report_impl(&state, year, dir)
}

pub fn get_douyin_rituals_impl(
    state: &AppState,
    year: Option<i32>,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<stats::DouyinRituals, String> {
    state.ensure_unlocked()?;
    let cfg = state.load_config()?;
    let paths = state.paths();
    let Some(conn) = db::open_readonly(&paths).map_err(|e| e.to_user_message())? else {
        return Ok(stats::DouyinRituals::default());
    };
    if !db::table_exists(&conn, "messages").map_err(|e| e.to_user_message())? {
        return Ok(stats::DouyinRituals::default());
    }
    let filter = StatsFilter {
        excluded_conv_ids: Vec::new(),
        year,
        since,
        until,
        conv_ids,
        include_groups: cfg.privacy.include_groups,
    };
    stats::compute_rituals(&conn, &filter).map_err(|e| e.to_user_message())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn get_douyin_rituals(
    state: tauri::State<'_, AppState>,
    year: Option<i32>,
    conv_ids: Option<Vec<String>>,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<stats::DouyinRituals, String> {
    get_douyin_rituals_impl(&state, year, conv_ids, since, until)
}
