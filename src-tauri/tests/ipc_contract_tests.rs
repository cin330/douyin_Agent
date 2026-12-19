//! Tauri IPC 命令服务层与前后端 JSON 契约测试（验证与 `frontend/src/api/types.ts` 一致）。

use douyin_agent_desktop_lib::commands::{
    chat, memory, setup, sync, AppConfigDto, AskRequestDto, EmbeddingConfigDto, LlmConfigDto,
    PrivacyConfigDto,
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
    use douyin_core::db;

    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".portable"), "").unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let state = AppState::new(paths.clone());

    let conn = db::connect(&paths).unwrap();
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
