//! Tauri IPC 命令服务层与前后端 JSON 契约测试（验证与 `frontend/src/api/types.ts` 一致）。

use douyin_agent_desktop_lib::commands::{
    chat, memory, setup, sync, AppConfigDto, EmbeddingConfigDto, LlmConfigDto, PrivacyConfigDto,
};
use douyin_agent_desktop_lib::state::AppState;
use douyin_core::config::Paths;
use douyin_core::loader::import_paths;
use std::fs;
use std::path::PathBuf;
use tempfile::tempdir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn ipc_config_overview_stats_profile_and_sessions_match_frontend_contract() {
    let dir = tempdir().unwrap();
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

    let convs = sync::list_cached_conversations_impl(&state).unwrap();
    assert_eq!(convs.len(), 1);
    assert_eq!(convs[0].name, "林小夏");

    // 3. 画像保存与读取
    memory::save_profile_impl(&state, "# 测试画像".into()).unwrap();
    let prof = memory::get_profile_impl(&state).unwrap();
    assert_eq!(prof.text, "# 测试画像");

    // 4. 会话列表与删除
    let sessions = chat::list_sessions_impl(&state).unwrap();
    assert!(sessions.is_empty());
    chat::delete_session_impl(&state, "non-existent".into()).unwrap();
}
