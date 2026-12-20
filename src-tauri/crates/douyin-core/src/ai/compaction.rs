//! 对话历史自动压缩摘要（Compaction）。
//!
//! 替代固定 `history_turns=8 / history_chars=8000` 的硬截断策略：
//! - 轻量化 Token 估算（ASCII 按 `len/4`，非 ASCII 字符计 `1`）；
//! - 当「系统提示 + 预检索上下文 + 历史对话 + 当前问题」超过预算 75% 时触发；
//! - 第一步先裁剪旧轮次中的冗长片段/引用输出，若已落回预算内则零额外调用；
//! - 第二步使用 `LlmTask::HistoryCompaction`（优先 `fast_llm`，缺省回退主模型）将较早对话压缩为
//!   结构化 `<compacted-summary>`（当前探讨的人物/时间范围、已确认事实、未完问题）；
//! - 以较早历史消息链的 `SHA-256` 为键做内存 LRU 缓存，避免每轮重复摘要；
//! - 仅当压缩结果长度严格小于原文 80% 时采纳，失败或未达标时平滑回退到滑窗裁剪。

use crate::ai::router::{LlmRouter, LlmTask};
use crate::etl::take_chars;
use crate::llm::{ChatMessage, ChatOptions};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

pub const DEFAULT_CONTEXT_BUDGET_TOKENS: usize = 12_000;
const TRIGGER_NUMERATOR: usize = 3;
const TRIGGER_DENOMINATOR: usize = 4; // 75%
const KEEP_RECENT_TURNS: usize = 2;
const PRUNE_OLD_ANSWER_CHARS: usize = 420;
const COMPACTION_CACHE_CAP: usize = 64;

fn cite_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\d+\]").unwrap())
}

/// 轻量化 Token 估算：ASCII 按 `len/4`（向上取整）估算，非 ASCII 字符每字计 `1`。
pub fn estimate_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut non_ascii = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ascii.div_ceil(4) + non_ascii
}

pub fn estimate_history_tokens(history: &[(String, String)]) -> usize {
    history
        .iter()
        .map(|(q, a)| estimate_tokens(q) + estimate_tokens(a) + 8)
        .sum()
}

/// 计算较早历史对话链的 SHA-256 缓存键。
pub fn history_chain_sha256(turns: &[(String, String)]) -> String {
    let mut hasher = Sha256::new();
    for (q, a) in turns {
        hasher.update(b"U:");
        hasher.update(q.as_bytes());
        hasher.update(b"\x1eA:");
        hasher.update(a.as_bytes());
        hasher.update(b"\x1d");
    }
    hex::encode(hasher.finalize())
}

/// 线程安全 LRU 缓存（容量 64，以历史链 SHA-256 为键）。
#[derive(Debug)]
pub struct CompactionCache {
    capacity: usize,
    entries: Mutex<VecDeque<(String, String)>>,
}

impl CompactionCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: Mutex::new(VecDeque::new()),
        }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        let mut guard = self.entries.lock().ok()?;
        let pos = guard.iter().position(|(k, _)| k == key)?;
        let item = guard.remove(pos)?;
        let val = item.1.clone();
        guard.push_back(item);
        Some(val)
    }

    pub fn insert(&self, key: String, value: String) {
        let Ok(mut guard) = self.entries.lock() else {
            return;
        };
        if let Some(pos) = guard.iter().position(|(k, _)| k == &key) {
            guard.remove(pos);
        }
        while guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back((key, value));
    }

    pub fn len(&self) -> usize {
        self.entries.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn global_compaction_cache() -> &'static CompactionCache {
    static CACHE: OnceLock<CompactionCache> = OnceLock::new();
    CACHE.get_or_init(|| CompactionCache::new(COMPACTION_CACHE_CAP))
}

#[derive(Debug, Clone)]
pub struct CompactionOutcome {
    /// 结构化 `<compacted-summary>...</compacted-summary>`（若触发并成功压缩）。
    pub summary: Option<String>,
    /// 保留给下游 `build_messages` 的近期对话轮次（已去掉 `[n]` 引用标记）。
    pub recent_history: Vec<(String, String)>,
    pub used_cache: bool,
    pub pruned_only: bool,
    pub compacted: bool,
}

fn strip_citations(s: &str) -> String {
    cite_re().replace_all(s, "").into_owned()
}

/// 第一阶段低成本裁剪：压缩较早轮次里的长工具输出、长引用段与超长回答。
fn prune_older_turns(turns: &[(String, String)], keep_recent: usize) -> Vec<(String, String)> {
    let split = turns.len().saturating_sub(keep_recent);
    turns
        .iter()
        .enumerate()
        .map(|(idx, (q, a))| {
            let clean_a = strip_citations(a);
            if idx < split && clean_a.chars().count() > PRUNE_OLD_ANSWER_CHARS {
                let short = take_chars(&clean_a, PRUNE_OLD_ANSWER_CHARS);
                (q.clone(), format!("{}…（旧轮次冗长内容已精简）", short))
            } else {
                (q.clone(), clean_a)
            }
        })
        .collect()
}

fn ensure_compacted_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains("<compacted-summary>") && trimmed.contains("</compacted-summary>") {
        trimmed.to_string()
    } else {
        format!("<compacted-summary>\n{}\n</compacted-summary>", trimmed)
    }
}

fn build_compaction_prompt(older: &[(String, String)]) -> Vec<ChatMessage> {
    let mut transcript = String::new();
    for (i, (q, a)) in older.iter().enumerate() {
        transcript.push_str(&format!("【第 {} 轮】\n用户：{}\n助手：{}\n\n", i + 1, q, a));
    }
    let system = "你是对话历史压缩器。请将较早的多轮聊天问答压缩成精炼、客观的中文摘要，\
                  严格包裹在 <compacted-summary>...</compacted-summary> 标签内，且总长度明显短于原文。\
                  不要编造未出现的事实，保留脱敏占位符原样（如 [手机号1]）。\n\
                  请固定使用以下三节：\n\
                  - 当前探讨的人物与时间范围：\n\
                  - 已确认事实与结论：\n\
                  - 尚未解决或待跟进的问题：";
    vec![
        ChatMessage::system(system),
        ChatMessage::user(format!("请压缩以下历史对话：\n\n{}", transcript)),
    ]
}

/// 执行对话历史自动压缩或平滑回退。
///
/// `raw_history` 应为已完成脱敏（当开启脱敏时）或本地明文（当关闭脱敏时）的历史对话，
/// `fallback_history` 为传统滑窗 `trim_history` 结果，压缩失败或不达标时无缝回退。
#[allow(clippy::too_many_arguments)]
pub async fn compact_history_if_needed(
    raw_history: &[(String, String)],
    fallback_history: Vec<(String, String)>,
    system_and_context_tokens: usize,
    question_tokens: usize,
    context_budget_tokens: usize,
    router: &LlmRouter,
    cache: Option<&CompactionCache>,
) -> CompactionOutcome {
    if raw_history.is_empty() {
        return CompactionOutcome {
            summary: None,
            recent_history: Vec::new(),
            used_cache: false,
            pruned_only: false,
            compacted: false,
        };
    }

    let budget = context_budget_tokens.max(1024);
    let trigger = budget * TRIGGER_NUMERATOR / TRIGGER_DENOMINATOR;
    let cleaned_all: Vec<(String, String)> = raw_history
        .iter()
        .map(|(q, a)| (q.clone(), strip_citations(a)))
        .collect();
    let total_tokens =
        system_and_context_tokens + question_tokens + estimate_history_tokens(&cleaned_all);

    // 未超过预算 75%：无需压缩，沿用全量（或传统滑窗上限内的）清理历史
    if total_tokens <= trigger {
        return CompactionOutcome {
            summary: None,
            recent_history: fallback_history,
            used_cache: false,
            pruned_only: false,
            compacted: false,
        };
    }

    // 第一步：优先裁剪旧轮次的冗长输出，若裁剪后已回到 75% 预算内则免调模型
    let pruned = prune_older_turns(&cleaned_all, KEEP_RECENT_TURNS);
    let pruned_total =
        system_and_context_tokens + question_tokens + estimate_history_tokens(&pruned);
    if pruned_total <= trigger {
        return CompactionOutcome {
            summary: None,
            recent_history: pruned,
            used_cache: false,
            pruned_only: true,
            compacted: false,
        };
    }

    // 轮次太少（不足以切分出旧对话 + 近期对话），回退滑窗
    if cleaned_all.len() <= KEEP_RECENT_TURNS {
        return CompactionOutcome {
            summary: None,
            recent_history: fallback_history,
            used_cache: false,
            pruned_only: false,
            compacted: false,
        };
    }

    let split = cleaned_all.len() - KEEP_RECENT_TURNS;
    let older = &cleaned_all[..split];
    let recent = cleaned_all[split..].to_vec();
    let original_older_chars: usize = older
        .iter()
        .map(|(q, a)| q.chars().count() + a.chars().count())
        .sum();
    if original_older_chars == 0 {
        return CompactionOutcome {
            summary: None,
            recent_history: fallback_history,
            used_cache: false,
            pruned_only: false,
            compacted: false,
        };
    }

    let cache_ref: &CompactionCache = match cache {
        Some(c) => c,
        None => global_compaction_cache(),
    };
    let key = history_chain_sha256(older);
    if let Some(cached_summary) = cache_ref.get(&key) {
        return CompactionOutcome {
            summary: Some(cached_summary),
            recent_history: recent,
            used_cache: true,
            pruned_only: false,
            compacted: true,
        };
    }

    let msgs = build_compaction_prompt(older);
    let max_out = ((original_older_chars / 2).clamp(160, 800)) as u32;
    let opts = ChatOptions {
        max_tokens: Some(max_out),
        json_mode: false,
        temperature: Some(0.1),
        tools: None,
        tool_choice: None,
        thinking: Some(false),
    };

    match router.chat(LlmTask::HistoryCompaction, &msgs, opts).await {
        Ok(raw_summary) => {
            let trimmed = raw_summary.trim();
            if trimmed.is_empty() {
                return CompactionOutcome {
                    summary: None,
                    recent_history: fallback_history,
                    used_cache: false,
                    pruned_only: false,
                    compacted: false,
                };
            }
            let wrapped = ensure_compacted_tag(trimmed);
            let summary_chars = wrapped.chars().count();
            // 仅当压缩后长度严格小于原文 80% 时采纳
            if summary_chars * 5 < original_older_chars * 4 {
                cache_ref.insert(key, wrapped.clone());
                CompactionOutcome {
                    summary: Some(wrapped),
                    recent_history: recent,
                    used_cache: false,
                    pruned_only: false,
                    compacted: true,
                }
            } else {
                CompactionOutcome {
                    summary: None,
                    recent_history: fallback_history,
                    used_cache: false,
                    pruned_only: false,
                    compacted: false,
                }
            }
        }
        Err(_) => CompactionOutcome {
            summary: None,
            recent_history: fallback_history,
            used_cache: false,
            pruned_only: false,
            compacted: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    struct CountingSummaryResponder {
        calls: AtomicUsize,
        body: String,
    }

    impl Respond for CountingSummaryResponder {
        fn respond(&self, _req: &Request) -> ResponseTemplate {
            self.calls.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": self.body } }]
            }))
        }
    }

    #[test]
    fn estimate_tokens_matches_ascii_quarter_plus_non_ascii_one() {
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        assert_eq!(estimate_tokens("你好世界"), 4);
        assert_eq!(estimate_tokens("hello你好"), 2 + 2);
    }

    #[tokio::test]
    async fn compaction_summarizes_caches_by_sha256_and_rejects_bloated_summaries() {
        let server = MockServer::start().await;
        let counter = std::sync::Arc::new(AtomicUsize::new(0));
        struct ArcResponder(std::sync::Arc<AtomicUsize>);
        impl Respond for ArcResponder {
            fn respond(&self, _req: &Request) -> ResponseTemplate {
                self.0.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(json!({
                    "choices": [{
                        "message": {
                            "content": "- 当前探讨的人物与时间范围：小王，2026年春季\n- 已确认事实与结论：约好周六去湖边骑车\n- 尚未解决或待跟进的问题：是否带相机"
                        }
                    }]
                }))
            }
        }
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ArcResponder(counter.clone()))
            .mount(&server)
            .await;

        let mut cfg = AppConfig::default();
        cfg.llm.base_url = format!("{}/v1", server.uri());
        cfg.llm.api_key = "sk-test".into();
        cfg.llm.model = "main-m".into();
        cfg.fast_llm.enabled = true;
        cfg.fast_llm.model = "fast-m".into();
        let router = LlmRouter::from_config(&cfg, None);

        let long_a = "这是一段用于验证历史对话自动压缩摘要功能的详细回顾内容，记录了与小王在湖边骑行和吃饭的安排。".repeat(8);
        let history = vec![
            ("第1轮：聊聊和小王春天去哪玩".to_string(), long_a.clone()),
            ("第2轮：当时还说了什么细节".to_string(), long_a.clone()),
            ("第3轮：具体几点集合".to_string(), "下午四点南门集合".to_string()),
            ("第4轮：要带什么东西".to_string(), "带水和相机".to_string()),
        ];
        let cache = CompactionCache::new(8);

        let out1 = compact_history_if_needed(
            &history,
            history.clone(),
            900,
            40,
            1500,
            &router,
            Some(&cache),
        )
        .await;
        assert!(out1.compacted);
        assert!(!out1.used_cache);
        assert!(out1
            .summary
            .as_deref()
            .is_some_and(|s| s.contains("<compacted-summary>") && s.contains("小王")));
        assert_eq!(out1.recent_history.len(), 2);
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // 相同较早历史链第二次调用应直接命中 SHA-256 LRU 缓存
        let out2 = compact_history_if_needed(
            &history,
            history.clone(),
            900,
            40,
            1500,
            &router,
            Some(&cache),
        )
        .await;
        assert!(out2.compacted);
        assert!(out2.used_cache);
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // 若模型返回的摘要大于原文 80%，应拒绝并回退滑窗
        let bad_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(CountingSummaryResponder {
                calls: AtomicUsize::new(0),
                body: "冗长复读摘要".repeat(300),
            })
            .mount(&bad_server)
            .await;
        cfg.llm.base_url = format!("{}/v1", bad_server.uri());
        let bad_router = LlmRouter::from_config(&cfg, None);
        let fallback = vec![("近期问".to_string(), "近期答".to_string())];
        let out3 = compact_history_if_needed(
            &history,
            fallback.clone(),
            900,
            40,
            1500,
            &bad_router,
            Some(&CompactionCache::new(4)),
        )
        .await;
        assert!(!out3.compacted);
        assert!(out3.summary.is_none());
        assert_eq!(out3.recent_history, fallback);
    }
}
