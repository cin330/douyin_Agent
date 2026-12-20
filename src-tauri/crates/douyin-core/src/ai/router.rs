//! 任务级双模型路由器（Fast Model + Main Model）。
//!
//! 设计原则：
//! - 未配置 `fast_llm` 时自动保持单模型兼容，零迁移成本；
//! - 轻量/批量任务（视频主题归类、画像 Map 窗口提炼、联系人摘要、约定/事实抽取）优先路由到 Fast 模型并默认关闭思考模式；
//! - 高价值推理任务（深度关系分析、总画像 Reduce、智能问答、年度寄语）路由到 Main 模型，并按 `ai_mode` 与任务类型动态适配思考开关；
//! - 严格回退保护：默认禁止批量任务回退到昂贵主力模型；即使显式开启 `fallback_to_main`，也受 `max_fallbacks` 次数上限与同厂商校验约束，绝不未经同意跨服务商切换；
//! - 每次调用按档位、任务和模型记录 Token 消耗与延迟。

use crate::ai::usage::{record_usage_paths, UsageRecord};
use crate::config::{AppConfig, Paths};
use crate::error::{CoreError, Result};
use crate::llm::{ChatMessage, ChatOptions, LlmClient, StreamTurn};
use crate::providers::normalize_base_url;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Fast,
    Main,
}

impl ModelTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            ModelTier::Fast => "fast",
            ModelTier::Main => "main",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmTask {
    VideoTopic,
    ProfileMap,
    ProfileContactSummary,
    ProfileReduce,
    CommitmentExtract,
    FactExtract,
    ChatAnswer,
    DeepAnalysis,
    StyleReply,
    ReportNarrative,
    HistoryCompaction,
}

impl LlmTask {
    pub fn as_str(&self) -> &'static str {
        match self {
            LlmTask::VideoTopic => "video_topic",
            LlmTask::ProfileMap => "profile_map",
            LlmTask::ProfileContactSummary => "profile_contact_summary",
            LlmTask::ProfileReduce => "profile_reduce",
            LlmTask::CommitmentExtract => "commitment_extract",
            LlmTask::FactExtract => "fact_extract",
            LlmTask::ChatAnswer => "chat_answer",
            LlmTask::DeepAnalysis => "deep_analysis",
            LlmTask::StyleReply => "style_reply",
            LlmTask::ReportNarrative => "report_narrative",
            LlmTask::HistoryCompaction => "history_compaction",
        }
    }

    pub fn prefers_fast(&self) -> bool {
        matches!(
            self,
            LlmTask::VideoTopic
                | LlmTask::ProfileMap
                | LlmTask::ProfileContactSummary
                | LlmTask::CommitmentExtract
                | LlmTask::FactExtract
                | LlmTask::HistoryCompaction
        )
    }

    /// 决定该任务在当前 `ai_mode` 下的思考模式覆盖策略（`None` 表示沿用对应客户端自身配置）。
    pub fn thinking_override(&self, ai_mode: &str) -> Option<bool> {
        if ai_mode.eq_ignore_ascii_case("light") {
            return Some(false);
        }
        match self {
            LlmTask::VideoTopic
            | LlmTask::ProfileMap
            | LlmTask::ProfileContactSummary
            | LlmTask::CommitmentExtract
            | LlmTask::FactExtract
            | LlmTask::HistoryCompaction
            | LlmTask::StyleReply => Some(false),
            LlmTask::DeepAnalysis => {
                if ai_mode.eq_ignore_ascii_case("local_privacy") {
                    None
                } else {
                    Some(true)
                }
            }
            LlmTask::ChatAnswer | LlmTask::ProfileReduce | LlmTask::ReportNarrative => {
                if ai_mode.eq_ignore_ascii_case("deep") {
                    Some(true)
                } else {
                    None
                }
            }
        }
    }
}

pub struct LlmRouter {
    main: Arc<LlmClient>,
    fast: Option<Arc<LlmClient>>,
    ai_mode: String,
    fallback_to_main: bool,
    max_fallbacks: usize,
    allow_cross_provider_fallback: bool,
    fallback_used: AtomicUsize,
    usage_paths: Option<Paths>,
    recent_usage: Mutex<Vec<UsageRecord>>,
}

impl LlmRouter {
    pub fn from_config(cfg: &AppConfig, paths: Option<&Paths>) -> Self {
        let main = Arc::new(LlmClient::new_with_network(cfg.llm.clone(), &cfg.network));
        let fast = cfg
            .effective_fast_llm()
            .map(|fc| Arc::new(LlmClient::new_with_network(fc, &cfg.network)));
        Self::from_clients(main, fast, cfg, paths)
    }

    pub fn from_clients(
        main: Arc<LlmClient>,
        fast: Option<Arc<LlmClient>>,
        cfg: &AppConfig,
        paths: Option<&Paths>,
    ) -> Self {
        Self {
            main,
            fast,
            ai_mode: cfg.ai_mode.clone(),
            fallback_to_main: cfg.fast_llm.fallback_to_main,
            max_fallbacks: cfg.fast_llm.max_fallbacks,
            allow_cross_provider_fallback: cfg.fast_llm.allow_cross_provider_fallback,
            fallback_used: AtomicUsize::new(0),
            usage_paths: paths.cloned(),
            recent_usage: Mutex::new(Vec::new()),
        }
    }

    /// 兼容旧接口：仅传入单个 `Arc<LlmClient>` 时退化为单模型路由（并可选结合 cfg 的 fast_llm）。
    pub fn single(main: Arc<LlmClient>, paths: Option<&Paths>) -> Self {
        Self {
            main,
            fast: None,
            ai_mode: "balanced".to_string(),
            fallback_to_main: false,
            max_fallbacks: 0,
            allow_cross_provider_fallback: false,
            fallback_used: AtomicUsize::new(0),
            usage_paths: paths.cloned(),
            recent_usage: Mutex::new(Vec::new()),
        }
    }

    pub fn has_fast_model(&self) -> bool {
        self.fast.is_some()
    }

    pub fn route(&self, task: LlmTask) -> (ModelTier, Arc<LlmClient>) {
        if task.prefers_fast() {
            if let Some(ref fast) = self.fast {
                return (ModelTier::Fast, Arc::clone(fast));
            }
        }
        (ModelTier::Main, Arc::clone(&self.main))
    }

    pub fn main_client(&self) -> Arc<LlmClient> {
        Arc::clone(&self.main)
    }

    pub fn concurrency_for(&self, task: LlmTask) -> usize {
        let (_, client) = self.route(task);
        client.cfg.max_concurrency.max(1)
    }

    pub fn model_for(&self, task: LlmTask) -> String {
        let (_, client) = self.route(task);
        client.cfg.model.clone()
    }

    /// 生成模型感知的短缓存版本标签（用于画像窗口/联系人摘要缓存版本隔离）。
    pub fn cache_tag(&self, task: LlmTask) -> String {
        let (_, client) = self.route(task);
        let mut hasher = Sha1::new();
        hasher.update(normalize_base_url(&client.cfg.base_url).as_bytes());
        hasher.update(b"\x1f");
        hasher.update(client.cfg.model.trim().as_bytes());
        hex::encode(hasher.finalize())[..8].to_string()
    }

    pub fn recent_usage(&self) -> Vec<UsageRecord> {
        self.recent_usage
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn apply_task_options(&self, task: LlmTask, mut opts: ChatOptions) -> ChatOptions {
        if opts.thinking.is_none() {
            opts.thinking = task.thinking_override(&self.ai_mode);
        }
        opts
    }

    fn same_provider(&self, fast: &LlmClient) -> bool {
        normalize_base_url(&fast.cfg.base_url) == normalize_base_url(&self.main.cfg.base_url)
    }

    fn is_non_fallback_error(err: &CoreError) -> bool {
        if matches!(err, CoreError::Cancelled) {
            return true;
        }
        let msg = err.to_string();
        msg.contains("API Key 不对或已失效") || msg.contains("没有权限调用这个模型")
    }

    /// 尝试消耗一次受控回退额度：须同时满足开启回退、未超次上限、非取消/鉴权错误且符合同服务商约束。
    fn try_consume_fallback(&self, fast: &LlmClient, err: &CoreError) -> bool {
        if !self.fallback_to_main || Self::is_non_fallback_error(err) {
            return false;
        }
        if !self.allow_cross_provider_fallback && !self.same_provider(fast) {
            return false;
        }
        loop {
            let cur = self.fallback_used.load(Ordering::SeqCst);
            if cur >= self.max_fallbacks {
                return false;
            }
            if self
                .fallback_used
                .compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return true;
            }
        }
    }

    fn record(
        &self,
        task: LlmTask,
        tier: ModelTier,
        model: &str,
        usage: Option<&crate::llm::TokenUsage>,
        started: Instant,
        ok: bool,
    ) {
        let rec = UsageRecord::new(
            task.as_str(),
            tier.as_str(),
            model,
            usage,
            started.elapsed().as_millis() as u64,
            ok,
        );
        if let Ok(mut guard) = self.recent_usage.lock() {
            if guard.len() >= 256 {
                guard.remove(0);
            }
            guard.push(rec.clone());
        }
        if let Some(ref paths) = self.usage_paths {
            record_usage_paths(paths, &rec);
        }
    }

    pub async fn chat(
        &self,
        task: LlmTask,
        messages: &[ChatMessage],
        opts: ChatOptions,
    ) -> Result<String> {
        let opts = self.apply_task_options(task, opts);
        let (tier, client) = self.route(task);
        let started = Instant::now();
        match client.chat_with_usage(messages, opts.clone()).await {
            Ok(resp) => {
                self.record(
                    task,
                    tier,
                    &client.cfg.model,
                    resp.usage.as_ref(),
                    started,
                    true,
                );
                Ok(resp.content)
            }
            Err(err) => {
                self.record(task, tier, &client.cfg.model, None, started, false);
                if tier == ModelTier::Fast && self.try_consume_fallback(&client, &err) {
                    let fb_started = Instant::now();
                    let fb_res = self.main.chat_with_usage(messages, opts).await;
                    match fb_res {
                        Ok(resp) => {
                            self.record(
                                task,
                                ModelTier::Main,
                                &self.main.cfg.model,
                                resp.usage.as_ref(),
                                fb_started,
                                true,
                            );
                            return Ok(resp.content);
                        }
                        Err(e2) => {
                            self.record(
                                task,
                                ModelTier::Main,
                                &self.main.cfg.model,
                                None,
                                fb_started,
                                false,
                            );
                            return Err(e2);
                        }
                    }
                }
                Err(err)
            }
        }
    }

    pub async fn chat_json(
        &self,
        task: LlmTask,
        messages: &[ChatMessage],
        opts: ChatOptions,
    ) -> Result<Map<String, Value>> {
        let opts = self.apply_task_options(task, opts);
        let (tier, client) = self.route(task);
        let started = Instant::now();
        match client.chat_json_with_usage(messages, opts.clone()).await {
            Ok((parsed, usage)) => {
                self.record(
                    task,
                    tier,
                    &client.cfg.model,
                    usage.as_ref(),
                    started,
                    true,
                );
                Ok(parsed)
            }
            Err(err) => {
                self.record(task, tier, &client.cfg.model, None, started, false);
                if tier == ModelTier::Fast && self.try_consume_fallback(&client, &err) {
                    let fb_started = Instant::now();
                    match self.main.chat_json_with_usage(messages, opts).await {
                        Ok((parsed, usage)) => {
                            self.record(
                                task,
                                ModelTier::Main,
                                &self.main.cfg.model,
                                usage.as_ref(),
                                fb_started,
                                true,
                            );
                            return Ok(parsed);
                        }
                        Err(e2) => {
                            self.record(
                                task,
                                ModelTier::Main,
                                &self.main.cfg.model,
                                None,
                                fb_started,
                                false,
                            );
                            return Err(e2);
                        }
                    }
                }
                Err(err)
            }
        }
    }

    pub async fn stream_chat_turn<F>(
        &self,
        task: LlmTask,
        messages: &[ChatMessage],
        opts: ChatOptions,
        cancel: Option<CancellationToken>,
        on_delta: F,
    ) -> Result<StreamTurn>
    where
        F: FnMut(&str),
    {
        let opts = self.apply_task_options(task, opts);
        let (tier, client) = self.route(task);
        let started = Instant::now();
        match client
            .stream_chat_turn(messages, opts, cancel, on_delta)
            .await
        {
            Ok(turn) => {
                self.record(
                    task,
                    tier,
                    &client.cfg.model,
                    turn.usage.as_ref(),
                    started,
                    true,
                );
                Ok(turn)
            }
            Err(err) => {
                self.record(task, tier, &client.cfg.model, None, started, false);
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::usage::summarize_usage;
    use crate::db;
    use serde_json::json;
    use tempfile::tempdir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    struct ModelEchoResponder;
    impl Respond for ModelEchoResponder {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let model = body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": format!("{{\"model\":\"{}\"}}", model) } }],
                "usage": { "prompt_tokens": 100, "completion_tokens": 25, "total_tokens": 125 }
            }))
        }
    }

    #[tokio::test]
    async fn router_splits_fast_and_main_tasks_and_records_usage_in_sqlite() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ModelEchoResponder)
            .mount(&server)
            .await;

        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let mut cfg = AppConfig::default();
        cfg.llm.base_url = format!("{}/v1", server.uri());
        cfg.llm.api_key = "sk-test".into();
        cfg.llm.model = "main-reasoner".into();
        cfg.fast_llm.enabled = true;
        cfg.fast_llm.model = "fast-mini".into();

        let router = LlmRouter::from_config(&cfg, Some(&paths));
        assert!(router.has_fast_model());

        let r_fast = router
            .chat_json(LlmTask::VideoTopic, &[ChatMessage::user("hi")], ChatOptions::default())
            .await
            .unwrap();
        assert_eq!(r_fast.get("model"), Some(&Value::String("fast-mini".into())));

        let r_main = router
            .chat_json(LlmTask::ProfileReduce, &[ChatMessage::user("hi")], ChatOptions::default())
            .await
            .unwrap();
        assert_eq!(
            r_main.get("model"),
            Some(&Value::String("main-reasoner".into()))
        );

        let conn = db::connect(&paths).unwrap();
        let summary = summarize_usage(&conn, None).unwrap();
        assert_eq!(summary.total.calls, 2);
        assert_eq!(summary.by_tier["fast"].total_tokens, 125);
        assert_eq!(summary.by_tier["main"].total_tokens, 125);
        assert!((summary.fast_token_share - 0.5).abs() < 1e-6);
    }

    #[tokio::test]
    async fn router_blocks_unbounded_and_cross_provider_fallback() {
        let main_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ModelEchoResponder)
            .mount(&main_server)
            .await;

        let failing_fast = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(500).set_body_string("fast down"))
            .mount(&failing_fast)
            .await;

        // 1. 跨厂商回退默认禁止
        let mut cfg = AppConfig::default();
        cfg.llm.base_url = format!("{}/v1", main_server.uri());
        cfg.llm.api_key = "sk-main".into();
        cfg.llm.model = "main-m".into();
        cfg.fast_llm.enabled = true;
        cfg.fast_llm.base_url = format!("{}/v1", failing_fast.uri());
        cfg.fast_llm.api_key = "sk-fast".into();
        cfg.fast_llm.model = "fast-m".into();
        cfg.fast_llm.fallback_to_main = true;
        cfg.fast_llm.max_fallbacks = 1;
        cfg.fast_llm.allow_cross_provider_fallback = false;

        let router_cross = LlmRouter::from_config(&cfg, None);
        assert!(router_cross
            .chat(LlmTask::ProfileMap, &[ChatMessage::user("x")], ChatOptions::default())
            .await
            .is_err());

        // 2. 允许跨厂商且上限为 1 次：第 1 次成功回退到 Main，第 2 次必须拒绝无限回退
        cfg.fast_llm.allow_cross_provider_fallback = true;
        let router_capped = LlmRouter::from_config(&cfg, None);
        let ok = router_capped
            .chat(LlmTask::ProfileMap, &[ChatMessage::user("x")], ChatOptions::default())
            .await
            .unwrap();
        assert!(ok.contains("main-m"));
        assert!(router_capped
            .chat(LlmTask::ProfileMap, &[ChatMessage::user("y")], ChatOptions::default())
            .await
            .is_err());
    }
}
