//! `douyin-core` 端到端离线集成测试（仅使用虚构 ChatLab 样本 + 模拟 Embedder + Wiremock 假大模型）。

use douyin_core::agent::{ask_stream, cited_chunks, trim_history, AskParams, StreamEvent};
use douyin_core::build::{build, BuildOptions};
use douyin_core::chatlog::list_sessions;
use douyin_core::config::{load_config, AppConfig, Paths};
use douyin_core::db;
use douyin_core::embedder::{l2_normalize_vec, EmbedProgress, Embedder};
use douyin_core::error::Result;
use douyin_core::index::VectorStore;
use douyin_core::llm::LlmClient;
use douyin_core::loader::import_paths;
use douyin_core::profiler::build_profile;
use douyin_core::report;
use douyin_core::retriever::{get_chunk_context, search};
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
    assert!(prof_text.contains("我喜欢喝美式咖啡。"));
    assert!(prof_text.contains("## 说话风格"));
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
