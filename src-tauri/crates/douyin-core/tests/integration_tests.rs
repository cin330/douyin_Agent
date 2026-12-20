//! `douyin-core` 端到端离线集成测试（仅使用虚构 ChatLab 样本 + 模拟 Embedder + Wiremock 假大模型）。

use douyin_core::agent::{
    ask_stream, ask_stream_with_engines, cited_chunks, trim_history, AskParams, StreamEvent,
};
use douyin_core::ai::reranker::ApiReranker;
use douyin_core::ai::router::LlmRouter;
use douyin_core::ai::usage::summarize_usage;
use douyin_core::build::{build, BuildOptions};
use douyin_core::chatlog::list_sessions;
use douyin_core::config::{load_config, AppConfig, Paths};
use douyin_core::db;
use douyin_core::embedder::{l2_normalize_vec, EmbedProgress, Embedder};
use douyin_core::error::Result;
use douyin_core::index::VectorStore;
use douyin_core::llm::LlmClient;
use douyin_core::loader::import_paths;
use douyin_core::profiler::{
    build_profile, build_profile_scoped_with_router, build_profile_with_router,
};
use douyin_core::report;
use douyin_core::retriever::{get_chunk_context, search};
use douyin_core::scopes::{load_scoped_profile, upsert_profile_record, ProfileScope};
use douyin_core::stats::{compute as compute_stats, slot_messages, stats_card, StatsFilter};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tempfile::tempdir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// 确定性字符哈希向量化器（离线测试用，16 维 L2 归一化，统计调用次数）。
struct FakeEmbedder {
    calls: AtomicUsize,
}

impl FakeEmbedder {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn encode(text: &str) -> Vec<f32> {
        let mut v = vec![0.0f32; 16];
        for ch in text.chars() {
            let idx = (ch as usize) % 16;
            v[idx] += 1.0;
        }
        l2_normalize_vec(&mut v);
        v
    }
}

impl Embedder for FakeEmbedder {
    fn model_id(&self) -> &str {
        "fake:hash16"
    }

    fn is_remote(&self) -> bool {
        false
    }

    fn embed_documents(
        &self,
        texts: &[String],
        mut on_progress: Option<EmbedProgress<'_>>,
    ) -> Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(texts.len(), Ordering::SeqCst);
        let out: Vec<Vec<f32>> = texts.iter().map(|t| Self::encode(t)).collect();
        if let Some(cb) = on_progress.as_deref_mut() {
            cb(texts.len(), texts.len());
        }
        Ok(out)
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        Ok(Self::encode(text))
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn sample_jsonl() -> String {
    [
        r#"{"_type":"header","meta":{"platform":"douyin","type":"private","name":"与小王的对话","convId":"c_wang","ownerId":"u_me"}}"#,
        r#"{"_type":"member","platformId":"u_me","accountName":"我"}"#,
        r#"{"_type":"member","platformId":"u_wang","accountName":"小王"}"#,
        r#"{"_type":"message","platformMessageId":"m1","sender":"u_me","timestamp":1767240000,"type":0,"content":"周末去香山爬山吗？手机联系 13800138000"}"#,
        r#"{"_type":"message","platformMessageId":"m2","sender":"u_wang","timestamp":1767240120,"type":0,"content":"好呀，周六上午九点东门见"}"#,
        r#"{"_type":"message","platformMessageId":"m3","sender":"u_wang","timestamp":1767240180,"type":5,"content":"[捂脸]"}"#,
        r#"{"_type":"message","platformMessageId":"m4","sender":"u_wang","timestamp":1767240190,"type":5,"content":"[捂脸]"}"#,
        r#"{"_type":"message","platformMessageId":"m5","sender":"u_me","timestamp":1767240240,"type":0,"content":"[语音 4秒] 我带两瓶水和相机"}"#,
        r#"{"_type":"message","platformMessageId":"m6","sender":"u_wang","timestamp":1767245000,"type":0,"content":"[分享视频] 香山红叶徒步路线 #爬山 #户外 | @山野行者 | https://www.douyin.com/video/7300000000000000101"}"#,
        r#"{"_type":"message","platformMessageId":"m7","sender":"u_me","timestamp":1767245100,"type":0,"content":"这条路线不错，回头按这个走","replyTo":{"replyToAuthor":"小王","replyToContent":"[分享视频] 香山红叶徒步路线"}}"#,
        r#"{"_type":"message","platformMessageId":"m8","sender":"u_wang","timestamp":1767245200,"type":80,"content":"系统提示"}"#,
    ]
    .join("\n")
}

#[tokio::test]
async fn end_to_end_import_build_resume_search_context_and_report() {
    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let file = dir.path().join("wang.jsonl");
    fs::write(&file, sample_jsonl()).unwrap();

    // 1. 导入 & 重复导入幂等
    let (rep1, owner) = import_paths(&[file.clone()], &paths, None, true).unwrap();
    assert_eq!(owner.as_deref(), Some("u_me"));
    assert_eq!(rep1[0].added, 7);
    assert_eq!(rep1[0].dropped, 1);
    assert_eq!(rep1[0].videos, 1);

    let (rep2, _) = import_paths(&[file], &paths, None, false).unwrap();
    assert_eq!(rep2[0].added, 0);
    assert_eq!(rep2[0].duplicates, 7);

    // 2. 建库（离线 FakeEmbedder，跳过远程视频归类）
    let emb = Arc::new(FakeEmbedder::new());
    let cfg = load_config(&paths).unwrap();
    let b1 = build(
        &paths,
        Some(&cfg),
        BuildOptions {
            rebuild: false,
            classify_videos: false,
            embedder: Some(emb.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(b1.chunks_total >= 2);
    assert_eq!(b1.embedded, b1.chunks_total);
    let first_calls = emb.calls.load(Ordering::SeqCst);

    // 3. 模拟中断续跑：删掉其中 1 条向量再跑 build，应仅补算缺失的 1 条
    {
        let conn = db::connect(&paths).unwrap();
        let first_cid: String = conn
            .query_row("SELECT chunk_id FROM chunk_vectors LIMIT 1", [], |r| r.get(0))
            .unwrap();
        VectorStore::new(&conn).delete(&[first_cid]).unwrap();
    }
    let b2 = build(
        &paths,
        Some(&cfg),
        BuildOptions {
            rebuild: false,
            classify_videos: false,
            embedder: Some(emb.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(b2.embedded, 1);
    assert_eq!(emb.calls.load(Ordering::SeqCst), first_calls + 1);

    // 4. 混合检索 + 原文上下文展开
    let conn = db::connect(&paths).unwrap();
    let hits = search(
        &conn,
        emb.as_ref(),
        "香山爬山东门",
        &cfg.retrieval,
        None,
        None,
        None,
        Some(5),
        None,
    )
    .unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().any(|h| h.text.contains("香山")));

    let ctx = get_chunk_context(&conn, &hits[0].chunk_id, 20, 20).unwrap();
    assert!(ctx.iter().any(|m| m.hit));

    // 5. 统计 & 统计卡片 & 热力图下钻 & 离线年度报告 HTML
    let st = compute_stats(&conn, &StatsFilter::default()).unwrap();
    assert_eq!(st.totals.messages, 7);
    assert_eq!(st.totals.shares, 1);
    assert_eq!(st.totals.videos, 1);
    let card = stats_card(&st, 8);
    assert!(card.contains("小王"));

    let html = report::render_html(&st, Some("这一年过得很充实。"));
    assert!(html.contains("<!doctype html>"));
    assert!(html.contains("小王"));
    assert!(html.contains("年度寄语"));
    assert!(html.contains("<h1>拾光 · "));
    assert!(html.contains("羁绊 · 关系分析"));
    let report_path = report::write_report(&st, &paths, None).unwrap();
    assert!(report_path.exists());

    let _slot = slot_messages(&conn, None, 0, 0, false, 10).unwrap();
}

struct SseResponder;
impl Respond for SseResponder {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
        if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
            // 故意把脱敏占位符 [手机号1] 切在两个 SSE chunk 之间，验证 StreamUnmasker
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"你们约在香山[1]，联系电话[手\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"机号1]。\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse)
        } else {
            let sys = body
                .pointer("/messages/0/content")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if body.get("response_format").is_some() || sys.contains("JSON") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "choices": [{
                        "message": { "content": "{\"topics\":[\"爬山\"],\"summary\":\"约去香山爬山\"}" }
                    }]
                }))
            } else {
                ResponseTemplate::new(200).set_body_json(json!({
                    "choices": [{
                        "message": { "content": "## 说话风格\n简短直接，喜欢户外活动。" }
                    }]
                }))
            }
        }
    }
}

#[tokio::test]
async fn ask_stream_unmasks_across_sse_chunks_and_profiler_keeps_manual_section() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(SseResponder)
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let file = dir.path().join("wang.jsonl");
    fs::write(&file, sample_jsonl()).unwrap();
    import_paths(&[file], &paths, None, false).unwrap();

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-fake".to_string();
    cfg.llm.model = "fake-chat".to_string();
    cfg.privacy.masking = true;

    let emb = Arc::new(FakeEmbedder::new());
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(emb.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // 流式问答 + 脱敏跨分片还原 + 会话持久化
    let mut events = Vec::new();
    let llm = Arc::new(LlmClient::new(cfg.llm.clone()));
    let ans = ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-1".to_string(),
            question: "我们约去哪里爬山，手机多少？".to_string(),
            contacts: Some(vec!["小王".to_string()]),
            ..Default::default()
        },
        Some(emb.clone()),
        Some(llm.clone()),
        None,
        |ev| events.push(ev),
    )
    .await
    .unwrap();

    assert!(ans.contains("13800138000"), "跨分片占位符应被还原: {}", ans);
    assert!(matches!(events.first(), Some(StreamEvent::Meta { .. })));
    assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

    let conn = db::connect(&paths).unwrap();
    let sessions = list_sessions(&conn).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].messages.len(), 2);

    // 验证 cited_chunks 与 trim_history
    assert_eq!(
        cited_chunks("参考[2]和[1]以及[2]", &["a".into(), "b".into()], 4),
        vec!["b".to_string(), "a".to_string()]
    );
    let trimmed = trim_history(&[("问1".into(), "答[1]".into())], 8, 100);
    assert_eq!(trimmed, vec![("问1".to_string(), "答".to_string())]);

    // 验证画像 Map-Reduce 并保留用户手写的「## 手动补充」
    fs::write(
        paths.profile(),
        "# 旧画像\n\n## 手动补充\n\n我喜欢喝美式咖啡。\n",
    )
    .unwrap();
    let prof_res = build_profile(&paths, Some(&cfg), Some(llm), None, None)
        .await
        .unwrap();
    assert_eq!(prof_res.contacts, 1);
    let prof_text = fs::read_to_string(paths.profile()).unwrap();
    assert!(prof_text.starts_with("# 心象\n"));
    assert!(prof_text.contains("我喜欢喝美式咖啡。"));
    assert!(prof_text.contains("## 说话风格"));
}

fn second_contact_jsonl() -> String {
    [
        r#"{"_type":"header","meta":{"platform":"douyin","type":"private","name":"与小李的对话","convId":"c_li","ownerId":"u_me"}}"#,
        r#"{"_type":"member","platformId":"u_me","accountName":"我"}"#,
        r#"{"_type":"member","platformId":"u_li","accountName":"小李"}"#,
        r#"{"_type":"message","platformMessageId":"l1","sender":"u_li","timestamp":1768000000,"type":0,"content":"周末去成都吃火锅不？"}"#,
        r#"{"_type":"message","platformMessageId":"l2","sender":"u_me","timestamp":1768000060,"type":0,"content":"走起！你订好位子发我，火锅要鸳鸯锅哈哈哈"}"#,
        r#"{"_type":"message","platformMessageId":"l3","sender":"u_li","timestamp":1768000120,"type":0,"content":"没问题，我新号 13912345678，到时候打这个"}"#,
        r#"{"_type":"message","platformMessageId":"l4","sender":"u_me","timestamp":1768000180,"type":0,"content":"收到啦，周六见 [捂脸]"}"#,
    ]
    .join("\n")
}

struct ToolCallingResponder {
    calls: AtomicUsize,
}

impl Respond for ToolCallingResponder {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
        if n == 0 {
            assert!(
                body.get("tools").and_then(|v| v.as_array()).is_some_and(|a| a.len() >= 5),
                "首轮应携带本地 Agentic 工具定义"
            );
            let sys = body
                .pointer("/messages/0/content")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            assert!(sys.contains("当前现实时间："), "system 应注入当前现实时间");
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_stats\",\"type\":\"function\",\"function\":{\"name\":\"get_contact_stats\",\"arguments\":\"{\\\"contacts\\\":[\\\"小李\\\"]}\"}}]}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_exact\",\"type\":\"function\",\"function\":{\"name\":\"search_exact_messages\",\"arguments\":\"{\\\"keyword\\\":\\\"火锅\\\",\\\"contacts\\\":[\\\"小李\\\"]}\"}}]}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":2,\"id\":\"call_mem\",\"type\":\"function\",\"function\":{\"name\":\"search_memories\",\"arguments\":\"{\\\"query\\\":\\\"新号\\\",\\\"contacts\\\":[\\\"小李\\\"]}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse)
        } else {
            let msgs = body
                .get("messages")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let tool_texts: String = msgs
                .iter()
                .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("tool"))
                .filter_map(|m| m.get("content").and_then(|c| c.as_str()))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(tool_texts.contains("小李"), "工具结果应包含小李统计: {}", tool_texts);
            assert!(tool_texts.contains("共精确命中 2 条"), "精确搜索应命中 2 条火锅: {}", tool_texts);
            assert!(
                !tool_texts.contains("13912345678"),
                "工具返回结果必须经过脱敏，不能泄漏明文手机号: {}",
                tool_texts
            );
            // 从工具结果里提取脱敏后的手机号占位符并带入最终回答，验证跨轮流式还原
            let ph_start = tool_texts.find("[手机号").expect("工具结果应包含手机号脱敏占位符");
            let ph_end = tool_texts[ph_start..].find(']').unwrap() + ph_start + 1;
            let ph = &tool_texts[ph_start..ph_end];
            let sse = format!(
                "data: {{\"choices\":[{{\"delta\":{{\"content\":\"你们提过2次火锅，小李新号是{}。\"}}}}]}}\n\n\
                 data: [DONE]\n\n",
                ph
            );
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse)
        }
    }
}

#[tokio::test]
async fn agentic_tool_calling_masks_outputs_updates_meta_and_restores_placeholders() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ToolCallingResponder {
            calls: AtomicUsize::new(0),
        })
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let f1 = dir.path().join("wang.jsonl");
    let f2 = dir.path().join("li.jsonl");
    fs::write(&f1, sample_jsonl()).unwrap();
    fs::write(&f2, second_contact_jsonl()).unwrap();
    import_paths(&[f1, f2], &paths, None, false).unwrap();

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-fake".to_string();
    cfg.llm.model = "fake-agent".to_string();
    cfg.privacy.masking = true;

    let emb = Arc::new(FakeEmbedder::new());
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(emb.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let llm = Arc::new(LlmClient::new(cfg.llm.clone()));
    let mut events = Vec::new();
    let ans = ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-tool".to_string(),
            question: "先看看小王，再帮我查下小李提过几次火锅以及他的新号".to_string(),
            contacts: Some(vec!["小王".to_string()]),
            ..Default::default()
        },
        Some(emb),
        Some(llm),
        None,
        |ev| events.push(ev),
    )
    .await
    .unwrap();

    assert!(ans.contains("13912345678"), "工具阶段新产生的占位符也应被流式还原: {}", ans);
    let metas: Vec<usize> = events
        .iter()
        .filter_map(|ev| match ev {
            StreamEvent::Meta { sources, .. } => Some(sources.len()),
            _ => None,
        })
        .collect();
    assert!(
        metas.len() >= 2 && *metas.last().unwrap() > metas[0],
        "工具新增片段后应推送更新后的 Meta 事件: {:?}",
        metas
    );
    assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));
}

struct RejectToolsResponder {
    calls: AtomicUsize,
}

impl Respond for RejectToolsResponder {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
        if n == 0 && body.get("tools").is_some() {
            return ResponseTemplate::new(400).set_body_json(json!({
                "error": { "message": "this model does not support tools" }
            }));
        }
        assert!(body.get("tools").is_none(), "降级重试时不应再带 tools");
        let sys = body
            .pointer("/messages/0/content")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            sys.contains("当前聚焦对象的专属背景") && sys.contains("小王"),
            "未手选联系人时应从问句自动识别小王并注入专属背景"
        );
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string("data: {\"choices\":[{\"delta\":{\"content\":\"降级回答成功[1]。\"}}]}\n\ndata: [DONE]\n\n")
    }
}

#[tokio::test]
async fn agent_auto_downgrades_when_provider_rejects_tools_and_detects_contact() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(RejectToolsResponder {
            calls: AtomicUsize::new(0),
        })
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let f1 = dir.path().join("wang.jsonl");
    fs::write(&f1, sample_jsonl()).unwrap();
    import_paths(&[f1], &paths, None, false).unwrap();

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-fake".to_string();
    cfg.llm.model = "legacy-no-tools".to_string();

    let emb = Arc::new(FakeEmbedder::new());
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(emb.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let llm = Arc::new(LlmClient::new(cfg.llm.clone()));
    let ans = ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-downgrade".to_string(),
            question: "我和小王上次约去哪里爬山？".to_string(),
            contacts: None,
            ..Default::default()
        },
        Some(emb),
        Some(llm.clone()),
        None,
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(ans, "降级回答成功[1]。");
    assert!(!llm.supports_tools(), "400 降级后应缓存该客户端不支持 tools");
}

struct StylePromptInspector;
impl Respond for StylePromptInspector {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
        let sys = body
            .pointer("/messages/0/content")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(sys.contains("最近正在聊的上下文"), "语气回复应包含最近双人上下文: {}", sys);
        assert!(sys.contains("对方：") && sys.contains("我回："), "语气回复应包含历史问答对: {}", sys);
        assert!(sys.contains("关系背景"), "语气回复应包含关系背景: {}", sys);
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string("data: {\"choices\":[{\"delta\":{\"content\":\"1. （自然接话）走起，老地方见\"}}]}\n\ndata: [DONE]\n\n")
    }
}

#[tokio::test]
async fn style_reply_injects_recent_dialogue_pairs_and_always_emits_error_on_cancel() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(StylePromptInspector)
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let f2 = dir.path().join("li.jsonl");
    fs::write(&f2, second_contact_jsonl()).unwrap();
    import_paths(&[f2], &paths, None, false).unwrap();

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-fake".to_string();
    cfg.llm.model = "fake-style".to_string();

    let emb = Arc::new(FakeEmbedder::new());
    let llm = Arc::new(LlmClient::new(cfg.llm.clone()));

    let ans = ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-style".to_string(),
            question: "今晚还吃火锅不？".to_string(),
            contacts: Some(vec!["小李".to_string()]),
            reply_in_style: true,
            ..Default::default()
        },
        Some(emb.clone()),
        Some(llm.clone()),
        None,
        |_| {},
    )
    .await
    .unwrap();
    assert!(ans.contains("走起"));

    // 验证提前取消 / 前置异常时一定发出 StreamEvent::Error，不让前端卡死
    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    let mut err_events = Vec::new();
    let res = ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-cancel".to_string(),
            question: "测试提前取消".to_string(),
            ..Default::default()
        },
        Some(emb),
        Some(llm),
        Some(cancel),
        |ev| err_events.push(ev),
    )
    .await;
    assert!(res.is_err());
    assert!(
        matches!(err_events.last(), Some(StreamEvent::Error { .. })),
        "前置异常必须推送 StreamEvent::Error: {:?}",
        err_events
    );
}

struct DualModelAuditResponder {
    fast_calls: Arc<AtomicUsize>,
    main_calls: Arc<AtomicUsize>,
}

impl Respond for DualModelAuditResponder {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
        let model = body
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if model.starts_with("fast-") {
            self.fast_calls.fetch_add(1, Ordering::SeqCst);
        } else {
            self.main_calls.fetch_add(1, Ordering::SeqCst);
        }

        let sys = body
            .pointer("/messages/0/content")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if sys.contains("固定分类") || sys.contains("短视频内容分类") || sys.contains("固定主题") {
            ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": "{\"items\":[{\"i\":1,\"topic\":\"旅行户外\",\"tags\":[\"爬山\"]}]}" } }],
                "usage": { "prompt_tokens": 120, "completion_tokens": 20, "total_tokens": 140 }
            }))
        } else if body.get("response_format").is_some() {
            ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": format!("{{\"summary\":\"{} 提炼结果\"}}", model) } }],
                "usage": { "prompt_tokens": 300, "completion_tokens": 60, "total_tokens": 360 }
            }))
        } else {
            ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": format!("由 {} 生成的总结", model) } }],
                "usage": { "prompt_tokens": 200, "completion_tokens": 80, "total_tokens": 280 }
            }))
        }
    }
}

#[tokio::test]
async fn dual_model_routing_and_profile_cache_versioning_work_end_to_end() {
    let server = MockServer::start().await;
    let fast_calls = Arc::new(AtomicUsize::new(0));
    let main_calls = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(DualModelAuditResponder {
            fast_calls: Arc::clone(&fast_calls),
            main_calls: Arc::clone(&main_calls),
        })
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let file = dir.path().join("wang.jsonl");
    fs::write(&file, sample_jsonl()).unwrap();
    import_paths(&[file], &paths, None, false).unwrap();

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-main".into();
    cfg.llm.model = "main-pro".into();
    cfg.fast_llm.enabled = true;
    cfg.fast_llm.model = "fast-v1".into();

    let emb = Arc::new(FakeEmbedder::new());
    let b = build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: true,
            embedder: Some(emb),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(b.videos_classified, 1);
    assert_eq!(fast_calls.load(Ordering::SeqCst), 1, "视频归类应走 Fast 模型");
    assert_eq!(main_calls.load(Ordering::SeqCst), 0, "视频归类不应消耗 Main 模型");

    let router_v1 = Arc::new(LlmRouter::from_config(&cfg, Some(&paths)));
    let p1 = build_profile_with_router(&paths, Some(&cfg), router_v1, None, None)
        .await
        .unwrap();
    assert_eq!(p1.windows_new, 1);
    assert!(fast_calls.load(Ordering::SeqCst) >= 3, "Map+联系人摘要应走 Fast");
    assert_eq!(main_calls.load(Ordering::SeqCst), 1, "总画像 Reduce 应走 Main");

    // 同一 Fast 模型再次生成画像，窗口摘要应 100% 命中缓存
    let router_v1_again = Arc::new(LlmRouter::from_config(&cfg, Some(&paths)));
    let p2 = build_profile_with_router(&paths, Some(&cfg), router_v1_again, None, None)
        .await
        .unwrap();
    assert_eq!(p2.windows_new, 0, "相同模型应命中缓存");

    // 切换 Fast 模型后，模型版本标签改变，窗口摘要应重新用新模型提炼
    cfg.fast_llm.model = "fast-v2".into();
    let router_v2 = Arc::new(LlmRouter::from_config(&cfg, Some(&paths)));
    let p3 = build_profile_with_router(&paths, Some(&cfg), router_v2, None, None)
        .await
        .unwrap();
    assert_eq!(p3.windows_new, 1, "切换快速模型后应按新版本重新提炼窗口缓存");

    let conn = db::connect(&paths).unwrap();
    let usage = summarize_usage(&conn, None).unwrap();
    assert!(usage.by_tier["fast"].total_tokens > 0);
    assert!(usage.by_tier["main"].total_tokens > 0);
    assert!(usage.fast_token_share > 0.5);
}

struct MaskCheckingRerankResponder;
impl Respond for MaskCheckingRerankResponder {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
        let docs = body
            .get("documents")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        // 严格核验：外发给远程 Reranker 的片段绝不能包含明文手机号
        let joined = docs
            .iter()
            .filter_map(|d| d.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !joined.contains("13800138000"),
            "远程 Reranker 请求必须强制脱敏，不能发送明文手机号: {}",
            joined
        );
        // 把最后一个候选（视频/徒步路线）抬到第 1 名，验证精排确实生效
        let last = docs.len().saturating_sub(1);
        ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "index": last, "relevance_score": 0.99 },
                { "index": 0, "relevance_score": 0.42 }
            ]
        }))
    }
}

#[tokio::test]
async fn reranker_masks_remote_payloads_and_falls_back_cleanly_on_error() {
    let llm_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(SseResponder)
        .mount(&llm_server)
        .await;

    let rr_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/rerank"))
        .respond_with(MaskCheckingRerankResponder)
        .mount(&rr_server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let f1 = dir.path().join("wang.jsonl");
    let f2 = dir.path().join("li.jsonl");
    fs::write(&f1, sample_jsonl()).unwrap();
    fs::write(&f2, second_contact_jsonl()).unwrap();
    import_paths(&[f1, f2], &paths, None, false).unwrap();

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", llm_server.uri());
    cfg.llm.api_key = "sk-fake".into();
    cfg.llm.model = "fake-main".into();
    cfg.answer.agent_tools = false;
    cfg.reranker.enabled = true;
    cfg.reranker.base_url = format!("{}/v1", rr_server.uri());
    cfg.reranker.api_key = "sk-rr".into();
    cfg.reranker.candidate_count = 10;
    cfg.reranker.top_n = 2;

    let emb = Arc::new(FakeEmbedder::new());
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(emb.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // 1. 正常精排：脱敏校验通过，返回精排后的 top_n = 2 个来源
    let router = Arc::new(LlmRouter::from_config(&cfg, Some(&paths)));
    let rr = Arc::new(ApiReranker::new(cfg.reranker.clone()));
    let mut events_ok = Vec::new();
    let ans = ask_stream_with_engines(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-rr-ok".into(),
            question: "我们聊过的徒步路线和香山安排是什么？".into(),
            ..Default::default()
        },
        Some(emb.clone()),
        Some(router.clone()),
        Some(rr),
        None,
        |ev| events_ok.push(ev),
    )
    .await
    .unwrap();
    assert!(!ans.is_empty());
    let meta_sources = events_ok.iter().find_map(|ev| match ev {
        StreamEvent::Meta { sources, .. } => Some(sources.len()),
        _ => None,
    });
    assert!(meta_sources.unwrap_or(0) <= 2);

    // 2. 精排服务 503 异常：应自动回退原始排序，问答不受阻断
    let bad_rr_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/rerank"))
        .respond_with(ResponseTemplate::new(503).set_body_string("rerank unavailable"))
        .mount(&bad_rr_server)
        .await;
    let mut bad_rr_cfg = cfg.reranker.clone();
    bad_rr_cfg.base_url = format!("{}/v1", bad_rr_server.uri());
    let bad_rr = Arc::new(ApiReranker::new(bad_rr_cfg));
    let ans_fb = ask_stream_with_engines(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-rr-fb".into(),
            question: "我们约去哪里爬山吃火锅？".into(),
            ..Default::default()
        },
        Some(emb),
        Some(router),
        Some(bad_rr),
        None,
        |_| {},
    )
    .await
    .unwrap();
    assert!(!ans_fb.is_empty());
}

fn count_terminal_events(events: &[StreamEvent]) -> (usize, usize) {
    let dones = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::Done { .. }))
        .count();
    let errs = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::Error { .. }))
        .count();
    (dones, errs)
}

#[tokio::test]
async fn ask_stream_emits_single_terminal_event_on_db_error_http_error_and_cancel() {
    let emb = Arc::new(FakeEmbedder::new());

    // 1. 预先取消：必须仅发送 1 次 error，0 次 done
    {
        let dir = tempdir().unwrap();
        let paths = Paths::new(dir.path(), repo_root());
        let cfg = AppConfig::default();
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let mut events = Vec::new();
        let res = ask_stream(
            &paths,
            Some(&cfg),
            AskParams {
                session_id: "s-cancel".into(),
                question: "测试取消".into(),
                ..Default::default()
            },
            Some(emb.clone()),
            None,
            Some(token),
            |ev| events.push(ev),
        )
        .await;
        assert!(res.is_err());
        assert_eq!(count_terminal_events(&events), (0, 1));
    }

    // 2. 数据库打开失败（app.db 是目录，早于 meta 阶段）：必须仅发送 1 次 error，不会让前端死等
    {
        let dir = tempdir().unwrap();
        let paths = Paths::new(dir.path(), repo_root());
        fs::create_dir_all(paths.db()).unwrap();
        let cfg = AppConfig::default();
        let mut events = Vec::new();
        let res = ask_stream(
            &paths,
            Some(&cfg),
            AskParams {
                session_id: "s-db-err".into(),
                question: "测试数据库失败".into(),
                ..Default::default()
            },
            Some(emb.clone()),
            None,
            None,
            |ev| events.push(ev),
        )
        .await;
        assert!(res.is_err());
        assert_eq!(count_terminal_events(&events), (0, 1));
    }

    // 3. 上游大模型返回 500 错误：必须发送 meta 后仅发送 1 次 error，不重复发两次
    {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
            .mount(&server)
            .await;

        let dir = tempdir().unwrap();
        let paths = Paths::new(dir.path(), repo_root());
        let mut cfg = AppConfig::default();
        cfg.llm.base_url = format!("{}/v1", server.uri());
        cfg.llm.api_key = "sk-fake".to_string();
        cfg.llm.model = "fake-chat".to_string();
        let llm = Arc::new(LlmClient::new(cfg.llm.clone()));

        let mut events = Vec::new();
        let res = ask_stream(
            &paths,
            Some(&cfg),
            AskParams {
                session_id: "s-http-err".into(),
                question: "测试上游失败".into(),
                ..Default::default()
            },
            Some(emb.clone()),
            Some(llm),
            None,
            |ev| events.push(ev),
        )
        .await;
        assert!(res.is_err());
        assert!(matches!(events.first(), Some(StreamEvent::Meta { .. })));
        assert_eq!(count_terminal_events(&events), (0, 1));
    }

    // 4. 按我的语气回复但联系人不存在：发送 meta 后仅发送 1 次 error，0 次 done
    {
        let dir = tempdir().unwrap();
        let paths = Paths::new(dir.path(), repo_root());
        let cfg = AppConfig::default();
        let mut events = Vec::new();
        let res = ask_stream(
            &paths,
            Some(&cfg),
            AskParams {
                session_id: "s-style-missing".into(),
                question: "今晚吃什么".into(),
                contacts: Some(vec!["不存在的联系人".into()]),
                reply_in_style: true,
                ..Default::default()
            },
            Some(emb),
            None,
            None,
            |ev| events.push(ev),
        )
        .await;
        assert!(res.is_ok());
        assert!(matches!(events.first(), Some(StreamEvent::Meta { .. })));
        assert_eq!(count_terminal_events(&events), (0, 1));
    }
}

struct PanicQueryEmbedder;
impl Embedder for PanicQueryEmbedder {
    fn model_id(&self) -> &str {
        "fake:panic-query"
    }
    fn is_remote(&self) -> bool {
        false
    }
    fn embed_documents(
        &self,
        _texts: &[String],
        _on_progress: Option<EmbedProgress<'_>>,
    ) -> Result<Vec<Vec<f32>>> {
        unreachable!("not used")
    }
    fn embed_query(&self, _text: &str) -> Result<Vec<f32>> {
        Err(douyin_core::error::CoreError::Embedding(
            "chunk_vectors 为空时不应调用向量查询".into(),
        ))
    }
}

#[tokio::test]
async fn search_uses_fts5_without_invoking_embedder_when_vectors_empty() {
    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let file = dir.path().join("wang.jsonl");
    fs::write(&file, sample_jsonl()).unwrap();
    import_paths(&[file], &paths, None, false).unwrap();

    let cfg = AppConfig::default();
    let emb = Arc::new(FakeEmbedder::new());
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(emb),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // 清空 chunk_vectors，模拟仅完成 FTS5 关键词索引、尚未完成向量化的分阶段可用状态
    let conn = db::connect(&paths).unwrap();
    VectorStore::new(&conn).clear().unwrap();

    let hits = search(
        &conn,
        &PanicQueryEmbedder,
        "香山爬山",
        &cfg.retrieval,
        None,
        None,
        None,
        Some(5),
        None,
    )
    .unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().any(|h| h.text.contains("香山")));
}

struct ScopedInspectResponder {
    captured_prompts: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Respond for ScopedInspectResponder {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
        let all_text = body["messages"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m["content"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        self.captured_prompts.lock().unwrap().push(all_text.clone());

        if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
            let sse = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({
                    "choices": [{
                        "delta": { "content": "好的，已经结合专属心象回答。" },
                        "finish_reason": "stop"
                    }]
                })
            );
            return ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse);
        }

        let content = if body.get("response_format").is_some() {
            r#"{"topics":["骑行"],"facts":["周末相约"],"tone":"轻松"}"#
        } else {
            "## 范围心象正文\n\n基于所选范围生成的真实摘要。"
        };
        ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": content } }],
            "usage": { "prompt_tokens": 80, "completion_tokens": 30, "total_tokens": 110 }
        }))
    }
}

#[tokio::test]
async fn scoped_profile_generation_caches_windows_isolates_legacy_file_and_fuses_into_agent() {
    use chrono::{Local, TimeZone};

    let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ScopedInspectResponder {
            captured_prompts: Arc::clone(&captured),
        })
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    paths.ensure().unwrap();
    fs::write(paths.profile(), "# 旧版全员心象\n\n原始全员正文\n\n## 手动补充\n\n全局备注\n").unwrap();

    let conn = db::connect(&paths).unwrap();
    conn.execute_batch(
        "INSERT INTO conversations(id, name, type, msg_count) VALUES
            ('c_a', '同名小满', 'private', 2),
            ('c_b', '同名小满', 'private', 2),
            ('c_c', '圈外人C', 'private', 1);",
    )
    .unwrap();
    let t2025 = Local
        .with_ymd_and_hms(2025, 8, 20, 20, 0, 0)
        .earliest()
        .unwrap()
        .timestamp();
    let t2024 = Local
        .with_ymd_and_hms(2024, 8, 20, 20, 0, 0)
        .earliest()
        .unwrap()
        .timestamp();
    for (id, cid, is_me, ts, content) in [
        ("m1", "c_a", 1, t2025, "周末一起去湖边骑车拍照"),
        ("m2", "c_a", 0, t2024, "这是2024年跨年旧密语"),
        ("m3", "c_b", 1, t2025, "周五晚上约火锅局"),
        ("m4", "c_c", 0, t2025, "圈外人C的绝密话题"),
    ] {
        conn.execute(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) \
             VALUES (?1, ?2, 'u', '对方', ?3, ?4, 0, 'text', ?5)",
            rusqlite::params![id, cid, is_me, ts, content],
        )
        .unwrap();
    }

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "test-key".into();
    cfg.llm.model = "main-test".into();
    cfg.privacy.masking = false;

    // 1. 生成「A + B · 2025」圈子心象：不得泄漏 C 或 2024 内容，不得覆盖 my_profile.md
    let router1 = Arc::new(LlmRouter::from_config(&cfg, Some(&paths)));
    let res1 = build_profile_scoped_with_router(
        &paths,
        Some(&cfg),
        Some(vec!["c_a".into(), "c_b".into()]),
        Some(2025),
        router1,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(res1.windows_new, 2);
    {
        let prompts = captured.lock().unwrap();
        assert!(prompts.iter().all(|p| !p.contains("圈外人C的绝密话题")));
        assert!(prompts.iter().all(|p| !p.contains("2024年跨年旧密语")));
    }
    assert!(
        fs::read_to_string(paths.profile()).unwrap().contains("原始全员正文"),
        "非全员全时段快照不得覆盖 my_profile.md"
    );

    // 2. 交换顺序「B + A · 2025」再次生成：应 100% 命中窗口缓存并复用同一快照记录
    let router2 = Arc::new(LlmRouter::from_config(&cfg, Some(&paths)));
    let res2 = build_profile_scoped_with_router(
        &paths,
        Some(&cfg),
        Some(vec!["c_b".into(), "c_a".into()]),
        Some(2025),
        router2,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(res2.windows_new, 0, "重复生成应命中窗口缓存");
    assert_eq!(res1.path, res2.path, "交换顺序应命中同一条 profiles 记录");

    let scope_ab = ProfileScope::from_input(Some(&["c_a".into(), "c_b".into()]), Some(2025));
    let rec_ab = load_scoped_profile(Some(&conn), &paths, &scope_ab).unwrap().unwrap();
    assert!(rec_ab.content_md.contains("范围心象正文"));

    // 3. 写入单人 A 专属心象，验证栖语 AI 选中 A 时同时注入全员画像 + A 专属心象，切到 B 时清除 A 专属上下文
    let scope_a = ProfileScope::from_input(Some(&["c_a".into()]), None);
    upsert_profile_record(&conn, &scope_a, "我和A", "A专属特征：爱拍日落", "A人工备注：不吃香菜").unwrap();

    let emb = Arc::new(FakeEmbedder::new());
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(Arc::clone(&emb) as Arc<dyn Embedder>),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    captured.lock().unwrap().clear();
    let llm_a = Arc::new(LlmClient::new(cfg.llm.clone()));
    ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "s-a".into(),
            question: "我和TA平时聊什么？".into(),
            contacts: Some(vec!["c_a".into()]),
            since_ts: None,
            until_ts: None,
            enabled_skills: None,
            reply_in_style: false,
        },
        Some(Arc::clone(&emb) as Arc<dyn Embedder>),
        Some(llm_a),
        None,
        |_| {},
    )
    .await
    .unwrap();
    {
        let prompts = captured.lock().unwrap();
        let joined = prompts.join("\n");
        assert!(joined.contains("原始全员正文"), "应同时保留全员画像");
        assert!(joined.contains("A专属特征：爱拍日落"), "应注入选中联系人的专属心象");
        assert!(joined.contains("A人工备注：不吃香菜"), "应注入选中联系人的人工备注");
    }

    captured.lock().unwrap().clear();
    let llm_b = Arc::new(LlmClient::new(cfg.llm.clone()));
    ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "s-b".into(),
            question: "我和TA平时聊什么？".into(),
            contacts: Some(vec!["c_b".into()]),
            since_ts: None,
            until_ts: None,
            enabled_skills: None,
            reply_in_style: false,
        },
        Some(emb),
        Some(llm_b),
        None,
        |_| {},
    )
    .await
    .unwrap();
    {
        let prompts = captured.lock().unwrap();
        let joined = prompts.join("\n");
        assert!(joined.contains("原始全员正文"), "无专属画像时应回退全员画像");
        assert!(!joined.contains("A专属特征：爱拍日落"), "切换联系人后不得残留上一人的专属心象");
    }
}

#[tokio::test]
async fn phase3_memory_is_masked_in_outbound_requests_and_restored_only_locally() {
    use douyin_core::memories::{list_user_facts, save_user_fact};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(SseResponder)
        .mount(&server)
        .await;
    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-fake".into();
    cfg.llm.model = "fake-chat".into();

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    paths.ensure().unwrap();
    let conn = db::connect(&paths).unwrap();
    let fact = "紧急电话 13800138000，备用邮箱 demo@example.invalid";
    save_user_fact(&conn, None, None, fact, None, true).unwrap();
    let ids: Vec<_> = (0..5).map(|n| format!("private-conv-{n}")).collect();
    for (n, id) in ids.iter().enumerate() {
        conn.execute(
            "INSERT INTO conversations(id, name, type) VALUES (?1, ?2, 'private')",
            rusqlite::params![id, format!("测试朋友{n}")],
        )
        .unwrap();
    }
    save_user_fact(
        &conn,
        None,
        Some(&ids[0]),
        "专属微信号：demo_wx01",
        None,
        true,
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO memory_items(id, conv_id, category, summary, quote_msg_id, ts) VALUES
         ('a', 'private-conv-0', 'plan', '集合地点 https://example.invalid/place', 'ma', 10),
         ('b', 'private-conv-other', 'plan', '范围外待办', 'mb', 11);",
    )
    .unwrap();
    fs::write(paths.profile(), "档案邮箱 profile@example.invalid").unwrap();
    db::set_meta(&conn, "stats_card", "统计链接 https://example.invalid/stats").unwrap();
    drop(conn);

    // 用真实的 HTTP 请求体检查外发边界，避免仅验证某个中间拼接步骤。
    let single = Some(vec![ids[0].clone()]);
    for (masking, contacts, reply_in_style) in [
        (true, None, false),
        (true, single.clone(), false),
        (true, Some(ids), false),
        (true, single, true),
        (false, None, false),
    ] {
        cfg.privacy.masking = masking;
        let focused = contacts.is_some();
        let answer = ask_stream(
            &paths,
            Some(&cfg),
            AskParams {
                question: "帮我看看今天的安排".into(),
                contacts,
                reply_in_style,
                ..Default::default()
            },
            Some(Arc::new(FakeEmbedder::new())),
            Some(Arc::new(LlmClient::new(cfg.llm.clone()))),
            None,
            |_| {},
        )
        .await
        .unwrap();
        let requests = server.received_requests().await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
        let payload = body.to_string();
        if masking {
            assert!(!payload.contains("13800138000"), "全局事实中的电话外泄");
            assert!(!payload.contains("example.invalid"), "邮箱或链接外泄");
            assert!(!payload.contains("demo_wx01"));
            assert!(payload.contains("紧急电话 [手机号1]，备用邮箱 [邮箱"));
            assert!(payload.contains("集合地点 [链接"));
            assert!(answer.contains("13800138000"), "流式占位符应在本地还原");
            if !reply_in_style {
                assert!(payload.contains("档案邮箱 [邮箱"));
                assert!(payload.contains("统计链接 [链接"));
            }
        } else {
            assert!(payload.contains(fact));
            assert!(payload.contains("https://example.invalid/place"));
        }
        assert!(!payload.contains("private-conv-"), "不应拼入内部会话 ID");
        assert_eq!(payload.contains("专属微信号"), focused);
        assert_eq!(payload.contains("范围外待办"), !focused);
    }
    let conn = db::connect(&paths).unwrap();
    assert!(list_user_facts(&conn, None, true)
        .unwrap()
        .iter()
        .any(|f| f.content == fact));
}

#[tokio::test]
async fn phase3_extraction_masks_message_before_sending_and_restores_saved_summary() {
    use douyin_core::memories::{extract_memory_items_with_router, list_memory_items};

    let server = MockServer::start().await;
    let content = json!({
        "items": [{"tag": "M1", "category": "plan", "summary": "联系 [邮箱1]"}]
    });
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": content.to_string()}}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-fake".into();
    cfg.llm.model = "fake-chat".into();
    let router = LlmRouter::single(Arc::new(LlmClient::new(cfg.llm)), None);
    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    paths.ensure().unwrap();
    let conn = db::connect(&paths).unwrap();
    conn.execute_batch(
        "INSERT INTO conversations(id, name, type) VALUES ('private-id', '测试朋友', 'private');
         INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content)
         VALUES ('msg', 'private-id', 'sender', '测试朋友', 0, 10, 0, 'text',
                 '请在周五联系 demo@example.invalid，详情 https://example.invalid/place');",
    )
    .unwrap();
    drop(conn);

    let inserted = extract_memory_items_with_router(&paths, &router, true, false, 10)
        .await
        .unwrap();
    assert_eq!(inserted, 1);
    let requests = server.received_requests().await.unwrap();
    let payload = std::str::from_utf8(&requests[0].body).unwrap();
    assert!(payload.contains("[M1] 请在周五联系 [邮箱1]，详情 [链接1]"));
    assert!(!payload.contains("example.invalid"));
    assert!(!payload.contains("private-id"));
    let conn = db::connect(&paths).unwrap();
    let items = list_memory_items(&conn, None, None, None, false, 10).unwrap();
    assert_eq!(items[0].summary, "联系 demo@example.invalid");
}

#[tokio::test]
async fn phase3_time_aware_retrieval_memory_items_and_auditable_facts() {
    use chrono::{Local, TimeZone};
    use douyin_core::memories::{
        compare_years, delete_user_fact, list_episodes, list_memory_items, list_user_facts,
        save_user_fact, toggle_user_fact, update_memory_item_status,
    };
    use douyin_core::retriever::{extract_time_intent, search_enhanced, SearchOptions, TimeBias};
    use douyin_core::stats::StatsFilter;

    let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ScopedInspectResponder {
            captured_prompts: Arc::clone(&captured),
        })
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    paths.ensure().unwrap();
    let conn = db::connect(&paths).unwrap();
    conn.execute(
        "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c_p3', '林小夏', 'private', 10)",
        [],
    )
    .unwrap();

    let ts = |y: i32, m: u32, d: u32, h: u32, min: u32| -> i64 {
        Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .earliest()
            .unwrap()
            .timestamp()
    };

    for (id, is_me, t, text) in [
        ("m24_1", 1, ts(2024, 3, 10, 20, 0), "2024年春天我们在西湖边跑步打卡，以后再一起跑"),
        ("m24_2", 0, ts(2024, 3, 10, 20, 5), "好呀，下次请你吃桂花糕，说到做到"),
        ("m24_3", 1, ts(2024, 3, 10, 20, 10), "太棒了，我也记在备忘里"),
        ("m24_4", 0, ts(2024, 3, 10, 20, 15), "明天见，早点休息"),
        ("m25_1", 1, ts(2025, 11, 2, 21, 0), "2025年秋天我们在滨江步道跑步打卡，状态比去年好多了"),
        ("m25_2", 0, ts(2025, 11, 2, 21, 5), "我们约好周六去海边骑行拍照"),
        ("m25_3", 1, ts(2025, 11, 2, 21, 10), "强烈推荐你看那部骑行纪录片"),
        ("m25_4", 0, ts(2025, 11, 2, 21, 15), "收到，周末不见不散"),
    ] {
        conn.execute(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) \
             VALUES (?1, 'c_p3', 'u_p3', '林小夏', ?2, ?3, 0, 'text', ?4)",
            rusqlite::params![id, is_me, t, text],
        )
        .unwrap();
    }
    drop(conn);

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "test-key".into();
    cfg.llm.model = "main-test".into();
    cfg.privacy.masking = false;

    let emb = Arc::new(FakeEmbedder::new());
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(Arc::clone(&emb) as Arc<dyn Embedder>),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // 1. 跨年度时间感知检索：最近偏向 2025，以前/刚认识偏向 2024
    let conn = db::connect(&paths).unwrap();
    let now = Local.with_ymd_and_hms(2025, 12, 1, 12, 0, 0).earliest().unwrap();
    assert_eq!(extract_time_intent("最近跑步聊了什么", now).bias, TimeBias::Recent);
    assert_eq!(extract_time_intent("以前跑步聊了什么", now).bias, TimeBias::Earliest);
    assert!(extract_time_intent("去年跑步聊了什么", now).since.is_some());

    let recent_hits = search_enhanced(
        &conn,
        emb.as_ref(),
        "跑步打卡",
        &cfg.retrieval,
        &SearchOptions {
            conv_ids: Some(&["c_p3".into()]),
            bias: TimeBias::Recent,
            k: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(recent_hits.len(), 1);
    assert!(recent_hits[0].text.contains("2025年秋天"), "Recent 偏置应优先返回 2025 记录");

    let earliest_hits = search_enhanced(
        &conn,
        emb.as_ref(),
        "跑步打卡",
        &cfg.retrieval,
        &SearchOptions {
            conv_ids: Some(&["c_p3".into()]),
            bias: TimeBias::Earliest,
            k: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(earliest_hits.len(), 1);
    assert!(earliest_hits[0].text.contains("2024年春天"), "Earliest 偏置应优先返回 2024 记录");

    // 2. 承诺/约定去重 + 重建保留 done 状态 + 事件摘要 + 双年度对比
    let items1 = list_memory_items(&conn, Some(&["c_p3".into()]), None, None, false, 20).unwrap();
    assert!(items1.len() >= 3);
    let done_target = items1.iter().find(|it| it.summary.contains("桂花糕")).unwrap();
    update_memory_item_status(&conn, &done_target.id, "done").unwrap();
    let eps = list_episodes(&conn, &StatsFilter::default(), 20).unwrap();
    assert_eq!(eps.len(), 2);
    let cmp = compare_years(&conn, &paths, 2024, 2025, Some(&["c_p3".into()]), false).unwrap();
    assert_eq!(cmp.stats_a.messages, 4);
    assert_eq!(cmp.stats_b.messages, 4);
    assert_eq!(cmp.missing_profile_years, vec![2024, 2025]);
    drop(conn);

    // 重新 build：不得覆盖已处理状态，不得产生重复条目
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(Arc::clone(&emb) as Arc<dyn Embedder>),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let conn = db::connect(&paths).unwrap();
    let items2 = list_memory_items(&conn, Some(&["c_p3".into()]), None, None, false, 20).unwrap();
    assert_eq!(items2.len(), items1.len());
    assert_eq!(
        items2.iter().find(|it| it.id == done_target.id).unwrap().status,
        "done"
    );
    drop(conn);

    // 3. ask_stream 发出 MemorySuggestion 但绝不自动落库；确认后注入；停用/删除后立刻排除
    let mut events = Vec::new();
    let llm1 = Arc::new(LlmClient::new(cfg.llm.clone()));
    ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-p3".into(),
            question: "记住我现在已经搬到杭州工作了".into(),
            contacts: Some(vec!["c_p3".into()]),
            since_ts: None,
            until_ts: None,
            enabled_skills: None,
            reply_in_style: false,
        },
        Some(Arc::clone(&emb) as Arc<dyn Embedder>),
        Some(llm1),
        None,
        |ev| events.push(ev),
    )
    .await
    .unwrap();

    let suggestion = events.iter().find_map(|ev| match ev {
        StreamEvent::MemorySuggestion {
            conv_id,
            content,
            source_session_id,
            ..
        } => Some((conv_id.clone(), content.clone(), source_session_id.clone())),
        _ => None,
    });
    let (sug_conv, sug_content, sug_sess) = suggestion.expect("应发出 MemorySuggestion 提议事件");
    assert_eq!(sug_conv, "c_p3");
    assert!(sug_content.contains("杭州"));
    assert_eq!(sug_sess, "sess-p3");

    // 未经用户确认前，user_facts 必须为空
    let conn = db::connect(&paths).unwrap();
    assert!(list_user_facts(&conn, None, true).unwrap().is_empty());

    // 用户确认保存后，后续问答应注入该事实和 open 约定，但不含 done 承诺
    let saved = save_user_fact(
        &conn,
        None,
        Some(&sug_conv),
        &sug_content,
        Some(&sug_sess),
        true,
    )
    .unwrap();
    drop(conn);

    captured.lock().unwrap().clear();
    let llm2 = Arc::new(LlmClient::new(cfg.llm.clone()));
    ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-p3".into(),
            question: "我们最近有什么约定？".into(),
            contacts: Some(vec!["c_p3".into()]),
            since_ts: None,
            until_ts: None,
            enabled_skills: None,
            reply_in_style: false,
        },
        Some(Arc::clone(&emb) as Arc<dyn Embedder>),
        Some(llm2),
        None,
        |_| {},
    )
    .await
    .unwrap();
    {
        let joined = captured.lock().unwrap().join("\n");
        assert!(joined.contains("杭州"), "已确认且启用的事实应进入问答上下文");
        let todo_section = joined
            .split("### 有效承诺、约定与种草清单")
            .nth(1)
            .and_then(|s| s.split("### ").next())
            .expect("系统提示词应包含有效承诺、约定与种草清单段落");
        assert!(
            todo_section.contains("周六去海边骑行"),
            "open 状态的约定应进入待办清单段落"
        );
        assert!(
            !todo_section.contains("桂花糕"),
            "done 状态的承诺不得再作为待办注入清单段落"
        );
    }

    // 停用后在新会话提问：绝不进入问答
    let conn = db::connect(&paths).unwrap();
    toggle_user_fact(&conn, &saved.id, false).unwrap();
    drop(conn);
    captured.lock().unwrap().clear();
    let llm3 = Arc::new(LlmClient::new(cfg.llm.clone()));
    ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-p3-disabled".into(),
            question: "我现在在哪工作？".into(),
            contacts: Some(vec!["c_p3".into()]),
            since_ts: None,
            until_ts: None,
            enabled_skills: None,
            reply_in_style: false,
        },
        Some(Arc::clone(&emb) as Arc<dyn Embedder>),
        Some(llm3),
        None,
        |_| {},
    )
    .await
    .unwrap();
    {
        let joined = captured.lock().unwrap().join("\n");
        assert!(!joined.contains("搬到杭州工作"), "停用的事实卡片绝不能进入后续问答");
    }

    // 删除后同样清空
    let conn = db::connect(&paths).unwrap();
    delete_user_fact(&conn, &saved.id).unwrap();
    assert!(list_user_facts(&conn, None, true).unwrap().is_empty());
}

#[tokio::test]
async fn phase9_progressive_tools_and_result_store_pagination_preserve_prefix() {
    struct Phase9ToolResponder {
        calls: AtomicUsize,
        first_prefix: std::sync::Mutex<Vec<String>>,
    }

    impl Respond for Phase9ToolResponder {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let tool_names: Vec<String> = body
                .get("tools")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|t| t.pointer("/function/name").and_then(|s| s.as_str()))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();

            if n == 0 {
                assert!(tool_names.contains(&"read_result".to_string()));
                assert!(tool_names.contains(&"request_tools".to_string()));
                assert!(
                    !tool_names.contains(&"compare_years".to_string()),
                    "冷门工具未按需解锁前不应默认注入"
                );
                *self.first_prefix.lock().unwrap() = tool_names;
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_req\",\"type\":\"function\",\"function\":{\"name\":\"request_tools\",\"arguments\":\"{\\\"names\\\":[\\\"compare_years\\\"]}\"}}]}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_exact\",\"type\":\"function\",\"function\":{\"name\":\"search_exact_messages\",\"arguments\":\"{\\\"keyword\\\":\\\"漫步\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                    "data: [DONE]\n\n"
                );
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse)
            } else if n == 1 {
                let prefix = self.first_prefix.lock().unwrap().clone();
                assert_eq!(
                    &tool_names[..prefix.len()],
                    prefix.as_slice(),
                    "按需解锁工具必须追加在尾部，保持前缀完全稳定以保护 Prompt Cache"
                );
                assert_eq!(tool_names.last().map(String::as_str), Some("compare_years"));

                let msgs = body["messages"].as_array().unwrap();
                let exact_out = msgs
                    .iter()
                    .find(|m| m.get("name").and_then(|v| v.as_str()) == Some("search_exact_messages"))
                    .and_then(|m| m.get("content").and_then(|v| v.as_str()))
                    .unwrap_or("");
                assert!(
                    exact_out.contains("result_id=\"r1\""),
                    "超过预算的工具结果应缓存到 ResultStore 并提示 read_result: {}",
                    exact_out
                );

                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_read\",\"type\":\"function\",\"function\":{\"name\":\"read_result\",\"arguments\":\"{\\\"result_id\\\":\\\"r1\\\",\\\"query\\\":\\\"隐藏暗号\\\"}\"}}]}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_cmp\",\"type\":\"function\",\"function\":{\"name\":\"compare_years\",\"arguments\":\"{\\\"year_a\\\":2025,\\\"year_b\\\":2026}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                    "data: [DONE]\n\n"
                );
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse)
            } else {
                let msgs = body["messages"].as_array().unwrap();
                let read_out = msgs
                    .iter()
                    .find(|m| m.get("name").and_then(|v| v.as_str()) == Some("read_result"))
                    .and_then(|m| m.get("content").and_then(|v| v.as_str()))
                    .unwrap_or("");
                assert!(
                    read_out.contains("隐藏暗号"),
                    "read_result 应支持按关键词定位完整结果末尾内容: {}",
                    read_out
                );
                let cmp_out = msgs
                    .iter()
                    .find(|m| m.get("name").and_then(|v| v.as_str()) == Some("compare_years"))
                    .and_then(|m| m.get("content").and_then(|v| v.as_str()))
                    .unwrap_or("");
                assert!(cmp_out.contains("2025 vs 2026"), "compare_years 应返回跨年对比: {}", cmp_out);

                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"已通过分页读取找到隐藏暗号，并完成2025与2026跨年对比。\"}}]}\n\ndata: [DONE]\n\n",
                    )
            }
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(Phase9ToolResponder {
            calls: AtomicUsize::new(0),
            first_prefix: std::sync::Mutex::new(Vec::new()),
        })
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());

    // 构造 12 条较长消息，使 search_exact_messages 结果超过 2000 字符预算，第 12 条尾部携带“隐藏暗号”
    let mut lines = vec![
        serde_json::json!({
            "chatlab": { "version": "0.0.2" },
            "meta": { "name": "小王", "type": "private", "convId": "conv_p9_big" },
            "members": [
                { "platformId": "me", "accountName": "我" },
                { "platformId": "u_w", "accountName": "小王" }
            ]
        })
        .to_string(),
    ];
    let pad = "这是一段用于测试大工具结果分页读取的虚构湖边漫步记录内容。".repeat(8);
    for i in 0..12 {
        let content = if i == 11 {
            format!("第12次漫步记录：{} 隐藏暗号-星光码头", pad)
        } else {
            format!("第{}次漫步记录：{}", i + 1, pad)
        };
        let ts = if i < 6 {
            1740000000 + i * 600 // 2025
        } else {
            1772000000 + i * 600 // 2026
        };
        lines.push(
            serde_json::json!({
                "sender": if i % 2 == 0 { "me" } else { "u_w" },
                "accountName": if i % 2 == 0 { "我" } else { "小王" },
                "timestamp": ts,
                "type": 0,
                "content": content
            })
            .to_string(),
        );
    }
    let f = dir.path().join("p9_big.jsonl");
    fs::write(&f, lines.join("\n")).unwrap();
    import_paths(&[f], &paths, None, false).unwrap();

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-fake".into();
    cfg.llm.model = "fake-p9".into();
    cfg.answer.result_budget_chars = 2_000;
    cfg.answer.max_tool_rounds = 4;

    let emb = Arc::new(FakeEmbedder::new());
    build(
        &paths,
        Some(&cfg),
        BuildOptions {
            classify_videos: false,
            embedder: Some(emb.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let llm = Arc::new(LlmClient::new(cfg.llm.clone()));
    let ans = ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-p9-tools".into(),
            question: "帮我查漫步里的隐藏暗号并对比 2025 和 2026 年".into(),
            ..Default::default()
        },
        Some(emb),
        Some(llm),
        None,
        |_| {},
    )
    .await
    .unwrap();
    assert!(ans.contains("隐藏暗号"));
    assert!(ans.contains("跨年对比"));
}

#[tokio::test]
async fn phase9_compaction_and_stream_continuation_work_end_to_end() {
    let server = MockServer::start().await;
    let stream_calls = Arc::new(AtomicUsize::new(0));
    let saw_compacted = Arc::new(std::sync::atomic::AtomicBool::new(false));

    struct CompactionAndContinueResponder {
        stream_calls: Arc<AtomicUsize>,
        saw_compacted: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Respond for CompactionAndContinueResponder {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let is_stream = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
            if !is_stream {
                // 非流式调用来自历史自动压缩摘要器，检查敏感手机号已脱敏
                let payload = body.to_string();
                assert!(
                    !payload.contains("13800138000"),
                    "历史压缩请求绝不能包含未脱敏手机号"
                );
                return ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "choices": [{
                        "message": {
                            "content": "- 当前探讨的人物与时间范围：小王，2026年\n- 已确认事实与结论：周末约好去湖边骑车\n- 尚未解决或待跟进的问题：是否顺路买咖啡"
                        }
                    }]
                }));
            }
            let sys = body
                .pointer("/messages/0/content")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if sys.contains("<compacted-summary>") {
                self.saw_compacted.store(true, Ordering::SeqCst);
            }
            let n = self.stream_calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // 首次流式返回半段后意外断流（无 [DONE] 且无 finish_reason）
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"综合之前聊的，\"}}]}\n\n",
                    )
            } else {
                // 断线自动续写
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"周六可以顺路买两杯热拿铁。\"}}]}\n\ndata: [DONE]\n\n",
                    )
            }
        }
    }

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(CompactionAndContinueResponder {
            stream_calls: stream_calls.clone(),
            saw_compacted: saw_compacted.clone(),
        })
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let paths = Paths::new(dir.path(), repo_root());
    let f = dir.path().join("wang.jsonl");
    fs::write(&f, sample_jsonl()).unwrap();
    import_paths(&[f], &paths, None, false).unwrap();

    // 预写入 4 轮较长对话历史（含虚构手机号以检验压缩前脱敏）
    {
        let conn = db::connect(&paths).unwrap();
        let filler = "和小王讨论了周六湖边骑行路线与咖啡店安排，记得联系13800138000确认集合时间。".repeat(6);
        for i in 1..=4 {
            douyin_core::chatlog::append_turn(
                &conn,
                "sess-p9-compact",
                &format!("第 {} 轮追问：和小王怎么安排？", i),
                &filler,
                &[],
                &[],
                None,
            )
            .unwrap();
        }
    }

    let mut cfg = AppConfig::default();
    cfg.llm.base_url = format!("{}/v1", server.uri());
    cfg.llm.api_key = "sk-fake".into();
    cfg.llm.model = "fake-main".into();
    cfg.answer.agent_tools = false;
    cfg.answer.context_budget_tokens = 1200;
    cfg.privacy.masking = true;

    let emb = Arc::new(FakeEmbedder::new());
    let ans = ask_stream(
        &paths,
        Some(&cfg),
        AskParams {
            session_id: "sess-p9-compact".into(),
            question: "那周六顺路买什么喝？".into(),
            ..Default::default()
        },
        Some(emb),
        None,
        None,
        |_| {},
    )
    .await
    .unwrap();

    assert!(saw_compacted.load(Ordering::SeqCst), "超预算历史应触发压缩并注入 <compacted-summary>");
    assert_eq!(stream_calls.load(Ordering::SeqCst), 2, "断流后应自动续写一次");
    assert_eq!(ans, "综合之前聊的，周六可以顺路买两杯热拿铁。");
}
