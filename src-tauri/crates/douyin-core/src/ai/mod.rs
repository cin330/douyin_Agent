//! 统一 AI 引擎抽象层：
//! - `router`: 按任务路由至 Fast / Main 双模型，含受控回退、思考模式适配与缓存版本标签；
//! - `usage`: 按任务、模型档位与具体模型统计 Token 与耗时并持久化至 SQLite `llm_usage`；
//! - `reranker`: 可选深度语义精排（默认关闭、强制脱敏、超时优雅回退原始排序）；
//! - `result_store`: 大工具结果内存缓存与分段读取（`ResultStore` + `read_result`）；
//! - `compaction`: 对话历史自动压缩摘要（轻量化 Token 估算 + SHA-256 LRU 缓存 + 80% 收益门禁）。

pub mod compaction;
pub mod reranker;
pub mod result_store;
pub mod router;
pub mod usage;

pub use compaction::{
    compact_history_if_needed, estimate_history_tokens, estimate_tokens, global_compaction_cache,
    history_chain_sha256, CompactionCache, CompactionOutcome, DEFAULT_CONTEXT_BUDGET_TOKENS,
};
pub use reranker::{should_rerank, ApiReranker, RerankResult, Reranker};
pub use result_store::{
    compute_result_budget, ResultStore, DEFAULT_MAX_ENTRIES, DEFAULT_MAX_TOTAL_BYTES,
    DEFAULT_WINDOW_CHARS, MAX_RESULT_BUDGET_CHARS, MIN_RESULT_BUDGET_CHARS,
};
pub use router::{LlmRouter, LlmTask, ModelTier};
pub use usage::{
    record_usage_conn, record_usage_paths, summarize_usage, UsageBucket, UsageRecord, UsageSummary,
};
