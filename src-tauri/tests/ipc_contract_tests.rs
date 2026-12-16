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

    let st = memory::get_stats_impl(&state, None).unwrap();
    let st_json = serde_json::to_value(&st).unwrap();
    assert_eq!(st_json["totals"]["messages"], 2);
    assert_eq!(st_json["totals"]["activeDays"], 1);
    assert_eq!(st_json["contacts"][0]["replyMinutes"], 0);
    assert_eq!(st_json["contacts"][0]["name"], "林小夏");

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

    // 3. 画像保存与读取
    memory::save_profile_impl(&state, "# 测试画像".into()).unwrap();
    let prof = memory::get_profile_impl(&state).unwrap();
    assert_eq!(prof.text, "# 测试画像");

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
