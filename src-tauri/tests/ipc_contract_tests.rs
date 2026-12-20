//! Tauri IPC 命令服务层与前后端 JSON 契约测试（验证与 `frontend/src/api/types.ts` 一致）。

use douyin_agent_desktop_lib::commands::{
    chat, memory, setup, sync, AppConfigDto, AskRequestDto, EmbeddingConfigDto, LlmConfigDto,
    NotificationConfigDto, PrivacyConfigDto,
};
use douyin_agent_desktop_lib::state::AppState;
use douyin_core::agent::StreamEvent;
use douyin_core::config::Paths;
use douyin_core::loader::import_paths;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

#[tokio::test]
async fn ipc_config_overview_stats_profile_and_sessions_match_frontend_contract() {
    let dir = tempdir().unwrap();
    // 禁用系统凭据管理器写入，防止单元测试污染本机凭据库
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let state = AppState::new(paths.clone());

    // 1. save_config 与 get_config（保留密钥且不回传明文 apiKey）
    setup::save_config_impl(
        &state,
        AppConfigDto {
            llm: LlmConfigDto {
                base_url: "https://api.deepseek.com".into(),
                model: "deepseek-flash".into(),
                api_key: Some("sk-secret-demo".into()),
                has_key: Some(true),
            },
            privacy: PrivacyConfigDto {
                masking: true,
                include_groups: false,
            },
            embedding: EmbeddingConfigDto {
                model: "BAAI/bge-small-zh-v1.5".into(),
                directory: String::new(),
            },
            notifications: None,
        },
    )
    .unwrap();

    let cfg_dto = setup::get_config_impl(&state).unwrap();
    assert_eq!(cfg_dto.llm.has_key, Some(true));
    assert!(cfg_dto.llm.api_key.is_none());

    // 再次保存时不传 apiKey 但 hasKey=true，应保留原有密钥
    setup::save_config_impl(
        &state,
        AppConfigDto {
            llm: LlmConfigDto {
                base_url: "https://api.deepseek.com".into(),
                model: "deepseek-v4".into(),
                api_key: None,
                has_key: Some(true),
            },
            privacy: PrivacyConfigDto {
                masking: false,
                include_groups: false,
            },
            embedding: EmbeddingConfigDto {
                model: "BAAI/bge-small-zh-v1.5".into(),
                directory: String::new(),
            },
            notifications: None,
        },
    )
    .unwrap();
    let stored = state.load_config().unwrap();
    assert_eq!(stored.llm.api_key, "sk-secret-demo");
    assert_eq!(stored.llm.model, "deepseek-v4");

    // 2. 导入虚构聊天并检查 get_overview / get_stats / list_conversations / get_report JSON 形态
    let file = dir.path().join("demo.jsonl");
    fs::write(
        &file,
        concat!(
            r#"{"_type":"header","meta":{"platform":"douyin","type":"private","name":"与林小夏的对话","convId":"c1","ownerId":"u0"}}"#,
            "\n",
            r#"{"_type":"message","platformMessageId":"1","sender":"u0","timestamp":1767240000,"type":0,"content":"新年快乐呀"}"#,
            "\n",
            r#"{"_type":"message","platformMessageId":"2","sender":"u1","timestamp":1767240180,"type":0,"content":"同乐同乐！"}"#,
            "\n"
        ),
    )
    .unwrap();
    import_paths(&[file], &paths, None, false).unwrap();

    let ov = memory::get_overview_impl(&state).unwrap();
    let ov_json = serde_json::to_value(&ov).unwrap();
    assert_eq!(ov_json["messages"], 2);
    assert_eq!(ov_json["conversations"], 1);
    assert!(ov_json.get("builtAt").is_some());

    let st = memory::get_stats_impl(&state, None, None, None, None).unwrap();
    let st_json = serde_json::to_value(&st).unwrap();
    assert_eq!(st_json["totals"]["messages"], 2);
    assert_eq!(st_json["totals"]["activeDays"], 1);
    assert_eq!(st_json["contacts"][0]["replyMinutes"], 0);
    assert_eq!(st_json["contacts"][0]["name"], "林小夏");
    assert_eq!(st_json["availableContacts"].as_array().unwrap().len(), 1);

    // 未登录且无采集缓存时，会话列表为空（不把仅导入的本地联系人误当作可同步会话）
    let convs_empty = sync::list_conversations_impl(&state).await.unwrap();
    assert!(convs_empty.is_empty());

    // 写入采集缓存（含逗号群名）后应完整保留原名称
    paths.ensure().unwrap();
    fs::write(
        paths.collector().join("conversations.json"),
        r#"{"discovered_at":1767240200,"items":[{"nickname":"散步搭子,二组","time":"刚刚"},{"nickname":"林小夏","time":"昨天"}]}"#,
    )
    .unwrap();
    let convs = sync::list_conversations_impl(&state).await.unwrap();
    assert_eq!(convs.len(), 2);
    assert_eq!(convs[0].name, "散步搭子,二组");
    assert_eq!(convs[1].name, "林小夏");

    // 3. 画像保存与读取（全员全时段兼容旧版 my_profile.md 镜像）
    memory::save_profile_impl(&state, "# 测试画像".into(), Some("备注A".into()), None, None)
        .unwrap();
    let prof = memory::get_profile_impl(&state, None, None).unwrap();
    assert_eq!(prof.text, "# 测试画像");
    assert_eq!(prof.manual_notes, "备注A");
    assert!(prof.exists);
    assert!(fs::read_to_string(paths.profile()).unwrap().contains("备注A"));

    // 4. 会话列表与删除（含损坏旧历史返回错误且不写迁移标记）
    fs::write(paths.chat_history(), "{invalid json").unwrap();
    assert!(chat::list_sessions_impl(&state).is_err());
    fs::remove_file(paths.chat_history()).unwrap();

    let sessions = chat::list_sessions_impl(&state).unwrap();
    assert!(sessions.is_empty());
    chat::delete_session_impl(&state, "non-existent".into()).unwrap();
}

#[tokio::test]
async fn ipc_ask_stream_emits_exactly_one_error_when_db_fails() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    // 制造 app.db 为目录，触发早期数据库打开错误
    fs::create_dir_all(paths.db()).unwrap();
    let state = AppState::new(paths);

    let events: Arc<Mutex<Vec<StreamEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let _tid = chat::spawn_ask_stream(
        &state,
        AskRequestDto {
            session_id: "sess-err".into(),
            question: "测试流式错误处理".into(),
            contacts: None,
            since_ts: None,
            until_ts: None,
            skills: vec![],
            reply_in_style: false,
        },
        move |ev| {
            sink.lock().unwrap().push(ev);
        },
    )
    .unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if !events.lock().unwrap().is_empty() || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let got = events.lock().unwrap();
    let dones = got
        .iter()
        .filter(|e| matches!(e, StreamEvent::Done { .. }))
        .count();
    let errs = got
        .iter()
        .filter(|e| matches!(e, StreamEvent::Error { .. }))
        .count();
    assert_eq!((dones, errs), (0, 1));
}

#[test]
fn ipc_phase1_scoped_stats_slot_groups_and_profiles_acceptance() {
    use chrono::{Datelike, Local, TimeZone, Timelike};
    use douyin_agent_desktop_lib::commands::TaskStartRequestDto;

    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let state = AppState::new(paths.clone());

    let conn = douyin_core::db::connect(&paths).unwrap();
    conn.execute_batch(
        "INSERT INTO conversations(id, name, type, msg_count) VALUES
            ('c_a', '小满', 'private', 3),
            ('c_b', '小满', 'private', 2),
            ('c_c', '圈外人', 'private', 1);",
    )
    .unwrap();
    let ts2025 = Local
        .with_ymd_and_hms(2025, 6, 15, 21, 0, 0)
        .earliest()
        .unwrap()
        .timestamp();
    let ts2024 = Local
        .with_ymd_and_hms(2024, 6, 15, 21, 0, 0)
        .earliest()
        .unwrap()
        .timestamp();
    let mut batch = String::new();
    for (id, cid, is_me, ts, content) in [
        ("m1", "c_a", 0, ts2025, "A的2025消息1"),
        ("m2", "c_a", 1, ts2025, "我秒回A"),
        ("m3", "c_a", 1, ts2024, "A的2024旧消息"),
        ("m4", "c_b", 0, ts2025, "B的2025消息"),
        ("m5", "c_b", 1, ts2024, "B的2024旧消息"),
        ("m6", "c_c", 0, ts2025, "C的2025圈外消息"),
    ] {
        batch.push_str(&format!(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) \
             VALUES ('{}', '{}', 'u', '对方', {}, {}, 0, 'text', '{}');\n",
            id, cid, is_me, ts, content
        ));
    }
    conn.execute_batch(&batch).unwrap();
    drop(conn);

    // 1. 圈子保存与重载
    let group = memory::save_contact_group_impl(
        &state,
        None,
        "同名好友圈".into(),
        vec!["c_b".into(), "c_a".into()],
    )
    .unwrap();
    assert_eq!(group.conv_ids, vec!["c_a", "c_b"]);
    assert_eq!(memory::list_contact_groups_impl(&state).unwrap().len(), 1);

    // 2. A + B · 2025 统计与原话下钻
    let st_a = memory::get_stats_impl(&state, Some(2025), Some(vec!["c_a".into()]), None, None).unwrap();
    let st_b = memory::get_stats_impl(&state, Some(2025), Some(vec!["c_b".into()]), None, None).unwrap();
    let st_ab = memory::get_stats_impl(
        &state,
        Some(2025),
        Some(vec!["c_a".into(), "c_b".into()]),
        None,
        None,
    )
    .unwrap();
    assert_eq!(st_ab.totals.messages, st_a.totals.messages + st_b.totals.messages);
    assert_eq!(st_ab.totals.active_days, 1);
    assert_eq!(st_a.contacts[0].my_reply_median_secs, Some(0));
    assert_eq!(st_b.contacts[0].my_reply_median_secs, None);

    let dt = Local.timestamp_opt(ts2025, 0).single().unwrap();
    let slot = memory::get_slot_impl(
        &state,
        Some(2025),
        dt.weekday().num_days_from_monday(),
        dt.hour(),
        Some(vec!["c_a".into(), "c_b".into()]),
        None,
        None,
    )
    .unwrap();
    assert_eq!(slot.len(), 3);
    assert!(slot.iter().all(|m| !m.text.contains("圈外") && !m.text.contains("2024")));

    // 显式空数组返回空结果且禁用生成
    let st_empty = memory::get_stats_impl(&state, Some(2025), Some(vec![]), None, None).unwrap();
    assert_eq!(st_empty.totals.messages, 0);
    let prof_empty = memory::get_profile_impl(&state, Some(vec![]), Some(2025)).unwrap();
    assert_eq!(prof_empty.scope_type, "empty");
    assert!(!prof_empty.exists);

    // 3. 写入旧版全员 my_profile.md，再保存圈子年度快照：交换顺序命中同一快照，且不覆盖旧文件
    memory::save_profile_impl(&state, "# 全员旧版".into(), Some("全员备注".into()), None, None)
        .unwrap();
    memory::save_profile_impl(
        &state,
        "# A+B 2025".into(),
        Some("圈子备注".into()),
        Some(vec!["c_a".into(), "c_b".into()]),
        Some(2025),
    )
    .unwrap();
    let prof_ba = memory::get_profile_impl(
        &state,
        Some(vec!["c_b".into(), "c_a".into()]),
        Some(2025),
    )
    .unwrap();
    assert!(prof_ba.exists);
    assert_eq!(prof_ba.text, "# A+B 2025");
    assert_eq!(prof_ba.manual_notes, "圈子备注");
    assert!(fs::read_to_string(paths.profile()).unwrap().contains("全员旧版"));

    // 4. TaskStartRequestDto::Profile 兼容旧版与范围化 JSON
    let legacy_req: TaskStartRequestDto = serde_json::from_str(r#"{"kind":"profile"}"#).unwrap();
    assert!(matches!(legacy_req, TaskStartRequestDto::Profile { conv_ids: None, year: None }));
    let scoped_req: TaskStartRequestDto =
        serde_json::from_str(r#"{"kind":"profile","convIds":["c_a"],"year":2025}"#).unwrap();
    assert!(matches!(
        scoped_req,
        TaskStartRequestDto::Profile {
            conv_ids: Some(_),
            year: Some(2025)
        }
    ));

    memory::delete_contact_group_impl(&state, group.id).unwrap();
    assert!(memory::list_contact_groups_impl(&state).unwrap().is_empty());
}

#[test]
fn ipc_phase2_interactions_period_messages_daily_cards_and_notifications() {
    use chrono::{Local, TimeZone};

    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let state = AppState::new(paths.clone());

    let conn = douyin_core::db::connect(&paths).unwrap();
    conn.execute_batch(
        "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c_p2', '阿远', 'private', 40);
         INSERT INTO shared_videos(item_id, title, author, topic) VALUES
            ('v1', '搞笑1', 'A', '搞笑日常'),
            ('v2', '搞笑2', 'A', '搞笑日常'),
            ('v3', '搞笑3', 'A', '搞笑日常'),
            ('v4', '美食1', 'B', '美食探店'),
            ('v5', '无主题', 'C', '');",
    )
    .unwrap();

    let ts = |y, m, d, h, min| {
        Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .earliest()
            .unwrap()
            .timestamp()
    };
    let mut sql = String::new();
    // 闰日 2024-02-29 密集回忆 + 跨午夜 23:55 -> 00:05
    let rows = [
        ("p1", 1, ts(2024, 2, 28, 23, 55), "text", "晚安前的悄悄话", None),
        ("p2", 0, ts(2024, 2, 29, 0, 5), "text", "闰日零点私密正文", None),
        ("p3", 1, ts(2024, 2, 29, 20, 0), "share", "分享1", Some("v1")),
        ("p4", 0, ts(2024, 2, 29, 20, 2), "text", "笑死", None),
        ("p5", 0, ts(2024, 2, 29, 20, 10), "share", "分享2", Some("v2")),
        ("p6", 1, ts(2024, 2, 29, 20, 11), "text", "哈哈哈哈", None),
        ("p7", 1, ts(2024, 2, 29, 20, 20), "share", "分享3", Some("v3")),
        ("p8", 0, ts(2024, 2, 29, 20, 25), "text", "太真实了", None),
        ("p9", 0, ts(2024, 3, 1, 10, 0), "share", "美食", Some("v4")),
        ("p10", 1, ts(2024, 3, 1, 10, 5), "text", "想去吃", None),
        ("p11", 1, ts(2024, 3, 1, 12, 0), "share", "无主题视频", Some("v5")),
    ];
    for (id, is_me, t, kind, content, vid) in rows {
        let vid_sql = match vid {
            Some(v) => format!("'{}'", v),
            None => "NULL".to_string(),
        };
        sql.push_str(&format!(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content, item_id) \
             VALUES ('{}', 'c_p2', 'u', '阿远', {}, {}, 0, '{}', '{}', {});\n",
            id, is_me, t, kind, content, vid_sql
        ));
    }
    // 补足历史高频消息以触发渐淡提醒
    for i in 0..25 {
        sql.push_str(&format!(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) \
             VALUES ('hf{}', 'c_p2', 'u', '阿远', {}, {}, 0, 'text', '历史聊天{}');\n",
            i,
            i % 2,
            ts(2024, 4, 1 + (i % 20) as u32, 12, i as u32),
            i
        ));
    }
    conn.execute_batch(&sql).unwrap();
    drop(conn);

    // 1. 互动分析 IPC（视频共鸣 + 关系生命周期 + 本地火花）
    let analytics = memory::get_interaction_analytics_impl(
        &state,
        None,
        Some(vec!["c_p2".into()]),
        None,
        None,
        Some("week".into()),
    )
    .unwrap();
    let analytics_json = serde_json::to_value(&analytics).unwrap();
    assert_eq!(analytics_json["videoResonance"]["totalShares"], 5);
    assert!(analytics_json["videoResonance"]["resonanceIndex"].as_f64().is_some());
    assert!(analytics.video_resonance.badges.iter().any(|b| b.label == "搞笑搭子"));
    assert_eq!(analytics.spark.streak_ranking[0].longest_mutual_streak, 2); // 02-29 和 03-01 双方发言
    assert_eq!(analytics.spark.streak_ranking[0].late_night_nights, 1); // 02-28 23:55 + 02-29 00:05 计同一夜

    // 2. 点击生命周期某周拉取原话
    let first_pt = &analytics.lifecycle.points[0];
    let period_msgs = memory::get_period_messages_impl(
        &state,
        first_pt.start_ts,
        first_pt.end_ts,
        Some(vec!["c_p2".into()]),
        Some(50),
    )
    .unwrap();
    assert!(!period_msgs.is_empty());

    // 3. 那年今日与渐淡提醒（非闰年 2025-02-28 命中 2024-02-29 闰日与渐淡对象）
    let daily = memory::get_daily_memory_cards_impl(
        &state,
        None,
        Some("2025-02-28".into()),
        Some(30),
    )
    .unwrap();
    assert_eq!(daily.on_this_day.len(), 1);
    assert!(daily.on_this_day[0].is_leap_day);
    assert_eq!(daily.fading_contacts.len(), 1);

    // 4. 每日通知：默认关闭 -> 不推；开启后推一次且隐藏正文/姓名 -> 同日二次不推 -> take 返回一次
    assert!(memory::check_daily_memory_notification_impl(&state, Some("2025-02-28"))
        .unwrap()
        .is_none());

    let mut cfg_dto = setup::get_config_impl(&state).unwrap();
    cfg_dto.notifications = Some(NotificationConfigDto {
        daily_memory_enabled: true,
        fading_days: 30,
    });
    setup::save_config_impl(&state, cfg_dto).unwrap();

    let payload = memory::check_daily_memory_notification_impl(&state, Some("2025-02-28"))
        .unwrap()
        .expect("enabled notification should fire once");
    assert!(!payload.body.contains("私密正文"));
    assert!(!payload.body.contains("阿远"));
    assert!(memory::check_daily_memory_notification_impl(&state, Some("2025-02-28"))
        .unwrap()
        .is_none());
    assert!(memory::take_pending_daily_reminder_impl(&state).is_some());
    assert!(memory::take_pending_daily_reminder_impl(&state).is_none());
}

#[cfg(feature = "desktop")]
#[test]
fn desktop_spawn_task_and_ask_stream_do_not_panic_outside_tokio_context() {
    use douyin_agent_desktop_lib::commands::TaskStartRequestDto;
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    fs::create_dir_all(paths.db()).unwrap();
    let state = AppState::new(paths);

    let (task_tx, task_rx) = mpsc::channel();
    let task_id = sync::spawn_task(&state, TaskStartRequestDto::Build, move |ev| {
        if ev.status == "error" || ev.status == "done" {
            let _ = task_tx.send(ev.status);
        }
    })
    .unwrap();
    assert!(!task_id.is_empty());
    assert_eq!(
        task_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        "error"
    );

    let (ask_tx, ask_rx) = mpsc::channel();
    let ask_id = chat::spawn_ask_stream(
        &state,
        AskRequestDto {
            session_id: "sync-thread-check".into(),
            question: "测试同步线程派发不闪退".into(),
            contacts: None,
            since_ts: None,
            until_ts: None,
            skills: vec![],
            reply_in_style: false,
        },
        move |ev| {
            if matches!(ev, StreamEvent::Error { .. } | StreamEvent::Done { .. }) {
                let _ = ask_tx.send(ev);
            }
        },
    )
    .unwrap();
    assert!(!ask_id.is_empty());
    assert!(matches!(
        ask_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        StreamEvent::Error { .. }
    ));
}

#[tokio::test]
async fn ipc_phase3_memory_items_episodes_compare_years_and_user_facts() {
    use chrono::{Local, TimeZone};

    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let conn = douyin_core::db::connect(&paths).unwrap();
    let t24 = Local
        .with_ymd_and_hms(2024, 6, 15, 20, 0, 0)
        .earliest()
        .unwrap()
        .timestamp();
    let t25 = Local
        .with_ymd_and_hms(2025, 9, 18, 21, 0, 0)
        .earliest()
        .unwrap()
        .timestamp();

    conn.execute_batch(&format!(
        "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c_p3', '阿远', 'private', 8);
         INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) VALUES
           ('m1', 'c_p3', 'me', '我', 1, {t24}, 0, 'text', '下次请你吃火锅，说到做到！'),
           ('m2', 'c_p3', 'u1', '阿远', 0, {t24_1}, 0, 'text', '好呀，我先记下来'),
           ('m3', 'c_p3', 'me', '我', 1, {t24_2}, 0, 'text', '那我们周六下午见'),
           ('m4', 'c_p3', 'u1', '阿远', 0, {t24_3}, 0, 'text', '不见不散啦'),
           ('m5', 'c_p3', 'u1', '阿远', 0, {t25}, 0, 'text', '强烈推荐你看那部徒步纪录片'),
           ('m6', 'c_p3', 'me', '我', 1, {t25_1}, 0, 'text', '种草了，周末在家看'),
           ('m7', 'c_p3', 'u1', '阿远', 0, {t25_2}, 0, 'text', '看完记得聊聊观后感'),
           ('m8', 'c_p3', 'me', '我', 1, {t25_3}, 0, 'text', '好的，肯定发给你');",
        t24 = t24,
        t24_1 = t24 + 60,
        t24_2 = t24 + 120,
        t24_3 = t24 + 180,
        t25 = t25,
        t25_1 = t25 + 60,
        t25_2 = t25 + 120,
        t25_3 = t25 + 180,
    ))
    .unwrap();
    drop(conn);

    let state = AppState::new(paths);

    // 1. 提取承诺/约定清单与事件摘要
    let inserted = memory::extract_memory_items_impl(&state, false).await.unwrap();
    assert!(inserted >= 3);
    let items = memory::list_memory_items_impl(&state, Some(vec!["c_p3".into()]), None, None, None)
        .unwrap();
    assert!(items.len() >= 3);
    memory::update_memory_item_status_impl(&state, items[0].id.clone(), "done".into()).unwrap();
    let open_items = memory::list_memory_items_impl(
        &state,
        Some(vec!["c_p3".into()]),
        None,
        Some("open".into()),
        None,
    )
    .unwrap();
    assert_eq!(open_items.len(), items.len() - 1);

    let eps = memory::list_episodes_impl(&state, None, Some(vec!["c_p3".into()]), None, None, None)
        .unwrap();
    assert_eq!(eps.len(), 2);

    // 2. 双年度对比
    let cmp = memory::compare_years_impl(&state, 2024, 2025, Some(vec!["c_p3".into()])).unwrap();
    assert_eq!(cmp.stats_a.messages, 4);
    assert_eq!(cmp.stats_b.messages, 4);
    assert_eq!(cmp.missing_profile_years, vec![2024, 2025]);

    // 3. 记忆卡片 CRUD + 启停控制
    let fact = memory::save_user_fact_impl(
        &state,
        None,
        Some("c_p3".into()),
        "阿远是我大学同学".into(),
        Some("sess-ipc".into()),
        Some(true),
    )
    .unwrap();
    assert!(fact.enabled);
    memory::toggle_user_fact_impl(&state, fact.id.clone(), false).unwrap();
    assert!(memory::list_user_facts_impl(&state, Some("c_p3".into()), false)
        .unwrap()
        .is_empty());
    assert_eq!(
        memory::list_user_facts_impl(&state, Some("c_p3".into()), true)
            .unwrap()
            .len(),
        1
    );
    memory::delete_user_fact_impl(&state, fact.id).unwrap();
    assert!(memory::list_user_facts_impl(&state, None, true)
        .unwrap()
        .is_empty());
}

#[test]
fn ipc_phase5_multi_platform_persons_merge_split_and_traceability() {
    use chrono::{Datelike, Local, TimeZone, Timelike};

    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let ts = Local
        .with_ymd_and_hms(2025, 8, 10, 21, 0, 0)
        .earliest()
        .unwrap()
        .timestamp();

    let dy_file = dir.path().join("dy.jsonl");
    fs::write(
        &dy_file,
        format!(
            "{}\n{}\n",
            r#"{"_type":"header","meta":{"platform":"douyin","type":"private","name":"林夏抖音","convId":"777","ownerId":"me"}}"#,
            format!(
                r#"{{"_type":"message","platformMessageId":"1","sender":"u_dy","accountName":"林夏抖音","timestamp":{},"type":0,"content":"抖音发你一条美食视频"}}"#,
                ts
            )
        ),
    )
    .unwrap();

    let wx_file = dir.path().join("wx.json");
    fs::write(
        &wx_file,
        serde_json::json!({
            "platform": "wechat",
            "wxid": "777",
            "remark": "林夏微信",
            "messages": [
                {
                    "msgSvrId": "1",
                    "is_sender": 0,
                    "nickName": "林夏微信",
                    "CreateTime": ts + 120,
                    "Type": 1,
                    "StrContent": "微信约周末喝手冲咖啡"
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let (reports, _) = import_paths(&[dy_file, wx_file], &paths, None, false).unwrap();
    assert_eq!(reports.len(), 2);

    let state = AppState::new(paths);

    // 1. 合并同一人的抖音 + 微信会话
    let person = memory::save_person_impl(
        &state,
        None,
        "林夏".into(),
        Some("跨平台好友".into()),
        vec!["douyin:777".into(), "wechat:777".into()],
    )
    .unwrap();
    assert_eq!(person.conv_ids, vec!["douyin:777", "wechat:777"]);
    assert_eq!(memory::list_persons_impl(&state).unwrap().len(), 1);

    // 2. 复用 conv_ids 统计与下钻，原话携带各自平台来源（douyin / wechat）
    let st = memory::get_stats_impl(
        &state,
        Some(2025),
        Some(person.conv_ids.clone()),
        None,
        None,
    )
    .unwrap();
    assert_eq!(st.totals.messages, 2);
    assert!(st.available_contacts.iter().any(|c| c.platform == "douyin"));
    assert!(st.available_contacts.iter().any(|c| c.platform == "wechat"));

    let dt = Local.timestamp_opt(ts, 0).single().unwrap();
    let slot = memory::get_slot_impl(
        &state,
        Some(2025),
        dt.weekday().num_days_from_monday(),
        dt.hour(),
        Some(person.conv_ids.clone()),
        None,
        None,
    )
    .unwrap();
    assert_eq!(slot.len(), 2);
    assert!(slot.iter().any(|m| m.platform.as_deref() == Some("douyin")));
    assert!(slot.iter().any(|m| m.platform.as_deref() == Some("wechat")));

    // 3. 携带 person_id 保存与读取心象，保持单人视图（scope_type = single，标题为「我和林夏 · 2025年」）
    memory::save_profile_with_person_impl(
        &state,
        "# 我和林夏跨平台心象".into(),
        Some("两平台合并备注".into()),
        Some(person.conv_ids.clone()),
        Some(2025),
        Some(person.id.clone()),
    )
    .unwrap();
    let prof = memory::get_profile_with_person_impl(
        &state,
        Some(person.conv_ids.clone()),
        Some(2025),
        Some(person.id.clone()),
    )
    .unwrap();
    assert_eq!(prof.scope_type, "single");
    assert_eq!(prof.title, "我和林夏 · 2025年");
    assert_eq!(prof.text, "# 我和林夏跨平台心象");

    // 4. 拆分（删除人物映射）后底层会话与统计不受损
    memory::delete_person_impl(&state, person.id).unwrap();
    assert!(memory::list_persons_impl(&state).unwrap().is_empty());
    let st_after = memory::get_stats_impl(&state, Some(2025), None, None, None).unwrap();
    assert_eq!(st_after.totals.messages, 2);
}

#[tokio::test]
async fn ipc_check_update_respects_local_privacy_and_validates_release_url() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let mut cfg = douyin_core::config::AppConfig::default();
    cfg.ai_mode = "local_privacy".to_string();
    douyin_core::config::save_config(&cfg, &paths).unwrap();

    let state = AppState::new(paths);
    let err = setup::check_update_impl(&state).await.unwrap_err();
    assert!(err.contains("本地隐私模式"));

    let url_err = setup::open_release_url_impl("https://evil.example.com/setup.exe".into())
        .unwrap_err();
    assert!(url_err.contains("官方 GitHub"));
}

#[test]
fn ipc_story_export_dir_persists_and_routes_png_and_html_reports() {
    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    fs::write(data_dir.join(".portable"), "").unwrap();
    let custom_dir = dir.path().join("自定义拾光导出");

    let paths = Paths::new(&data_dir, repo_root());
    let sample = dir.path().join("sample.jsonl");
    fs::write(
        &sample,
        concat!(
            "{\"chatlab\":{\"version\":\"0.0.2\"},\"meta\":{\"name\":\"小王\",\"type\":\"private\",\"convId\":\"c_exp\"},\"members\":[{\"platformId\":\"me\",\"accountName\":\"我\"},{\"platformId\":\"u1\",\"accountName\":\"小王\"}]}\n",
            "{\"sender\":\"me\",\"accountName\":\"我\",\"timestamp\":1772000000,\"type\":0,\"content\":\"周六湖边见\"}\n",
            "{\"sender\":\"u1\",\"accountName\":\"小王\",\"timestamp\":1772000060,\"type\":0,\"content\":\"好呀\"}\n"
        ),
    )
    .unwrap();
    douyin_core::loader::import_paths(&[sample], &paths, None, false).unwrap();

    let state = AppState::new(paths.clone());

    // 1. 默认指向 <data>/reports
    let initial = memory::get_story_export_dir_impl(&state).unwrap();
    assert!(initial.custom_dir.is_none());
    assert_eq!(
        std::path::PathBuf::from(&initial.effective_dir),
        paths.reports()
    );

    // 2. 设置自定义拾光导出目录，海报 PNG 与离线 HTML 均写入该目录
    let updated =
        memory::set_story_export_dir_impl(&state, Some(custom_dir.display().to_string())).unwrap();
    assert_eq!(
        updated.custom_dir.as_deref(),
        Some(custom_dir.to_string_lossy().as_ref())
    );
    assert!(custom_dir.is_dir());

    let png_path = douyin_agent_desktop_lib::story::save_story_png_impl(
        &state,
        "story-2026-all-full.png",
        b"\x89PNG\r\n\x1a\nfake-png",
        None,
    )
    .unwrap();
    assert_eq!(
        std::path::PathBuf::from(&png_path),
        custom_dir.join("story-2026-all-full.png")
    );

    let html_path = memory::export_report_impl(&state, 2026, None).unwrap();
    assert_eq!(
        std::path::PathBuf::from(&html_path),
        custom_dir.join("拾光-2026.html")
    );
    assert!(custom_dir.join("拾光-2026.html").exists());

    // 3. 清空自定义目录恢复默认
    let reset = memory::set_story_export_dir_impl(&state, None).unwrap();
    assert!(reset.custom_dir.is_none());
    assert_eq!(std::path::PathBuf::from(&reset.effective_dir), paths.reports());
}

#[tokio::test]
async fn ipc_phase8_app_lock_governance_scheduler_storage_diagnostics_and_data_dir() {
    use douyin_agent_desktop_lib::commands::system::{
        self, DesktopSettingsDto, GovernanceSettingsDto, NetworkSettingsDto, UpdaterSettingsDto,
    };
    use douyin_core::scheduler::SyncScheduleInput;

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    fs::write(data_dir.join(".portable"), "").unwrap();
    let paths = Paths::new(&data_dir, dir.path());
    let state = AppState::new(paths.clone());

    // 1. 应用锁设置、立即锁定后阻断数据 IPC，解锁后恢复
    let status0 = system::get_app_lock_status_impl(&state).unwrap();
    assert!(!status0.configured);
    assert!(!status0.locked);

    let status1 = system::set_app_lock_password_impl(
        &state,
        None,
        "qiyu-2026".into(),
        Some(15),
        Some(false),
    )
    .unwrap();
    assert!(status1.configured);
    assert!(!status1.locked);
    assert_eq!(status1.auto_lock_minutes, 15);

    let locked_status = system::lock_app_impl(&state).unwrap();
    assert!(locked_status.locked);
    assert!(douyin_core::security::is_mcp_locked(&paths));
    // 锁定状态下所有敏感 IPC 均拒绝访问
    assert!(memory::get_overview_impl(&state).is_err());
    assert!(setup::get_config_impl(&state).is_err());
    assert!(system::get_storage_usage_impl(&state).is_err());

    // 错误密码无法解锁，正确密码解锁并同步清除 MCP 锁定标记
    assert!(system::unlock_app_with_password_impl(&state, "wrong".into()).is_err());
    let unlocked = system::unlock_app_with_password_impl(&state, "qiyu-2026".into()).unwrap();
    assert!(!unlocked.locked);
    assert!(!douyin_core::security::is_mcp_locked(&paths));
    assert!(memory::get_overview_impl(&state).is_ok());

    // 2. 治理设置（桌面关闭行为、自定义网络代理、更新加速镜像）
    let saved_gov = system::save_governance_settings_impl(
        &state,
        GovernanceSettingsDto {
            desktop: DesktopSettingsDto {
                close_action: "tray".into(),
                launch_on_startup: false,
            },
            network: NetworkSettingsDto {
                mode: "custom".into(),
                proxy_url: "socks5://127.0.0.1:1080".into(),
            },
            updater: UpdaterSettingsDto {
                mirrors: vec!["https://ghfast.top/".into()],
                verify_sha256: true,
            },
        },
    )
    .unwrap();
    assert_eq!(saved_gov.desktop.close_action, "tray");
    assert_eq!(saved_gov.network.mode, "custom");
    assert_eq!(saved_gov.updater.mirrors, vec!["https://ghfast.top".to_string()]);

    // 3. 存储空间透视与安全清缓存
    fs::create_dir_all(paths.logs()).unwrap();
    fs::write(paths.logs().join("test.log"), vec![7u8; 2048]).unwrap();
    let usage = system::get_storage_usage_impl(&state).unwrap();
    assert_eq!(usage.categories.len(), 6);
    assert!(usage.reclaimable_bytes >= 2048);
    let cleaned = system::clear_reclaimable_cache_impl(&state).unwrap();
    assert_eq!(cleaned.removed_files, 1);
    assert_eq!(cleaned.freed_bytes, 2048);

    // 4. 一键诊断自检探针（5 项）
    let diag = system::run_diagnostics_impl(&state, Some("Ctrl+Alt+R".into()))
        .await
        .unwrap();
    assert_eq!(diag.items.len(), 5);
    assert_eq!(diag.items[0].status, "ok");
    assert_eq!(diag.items[4].status, "ok");

    // 5. 定时同步计划 CRUD + 同步记录与失败会话提取
    let sched = system::save_sync_schedule_impl(
        &state,
        SyncScheduleInput {
            id: None,
            name: "每日晚间同步".into(),
            conv_names: vec!["小王".into(), "小李".into()],
            frequency: "daily".into(),
            hour: 22,
            weekday: None,
            enabled: true,
            auto_build: true,
        },
    )
    .unwrap();
    assert_eq!(system::list_sync_schedules_impl(&state).unwrap().len(), 1);
    let conn = douyin_core::db::connect(&paths).unwrap();
    let run_id = douyin_core::scheduler::create_sync_run(&conn, Some(&sched.id), 2).unwrap();
    douyin_core::scheduler::record_sync_attempt(&conn, &run_id, "小王", "ok", 10, "").unwrap();
    douyin_core::scheduler::record_sync_attempt(&conn, &run_id, "小李", "failed", 0, "超时")
        .unwrap();
    douyin_core::scheduler::finish_sync_run(&conn, &run_id, "partial", 1, 1, "部分完成").unwrap();
    drop(conn);

    let runs = system::list_sync_runs_impl(&state, Some(10)).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        system::failed_conv_names_for_run_impl(&state, &run_id).unwrap(),
        vec!["小李".to_string()]
    );
    assert!(system::delete_sync_schedule_impl(&state, sched.id).unwrap());

    // 6. 自定义数据存放位置信息读取 + 运行时热切换
    let loc = system::get_data_location_impl(&state).unwrap();
    assert_eq!(PathBuf::from(&loc.current_dir), data_dir);
    let dir2 = tempdir().unwrap();
    fs::write(dir2.path().join(".portable"), "").unwrap();
    state.set_paths(Paths::new(dir2.path(), dir.path()));
    let loc2 = system::get_data_location_impl(&state).unwrap();
    assert_eq!(PathBuf::from(&loc2.current_dir), dir2.path());
}
