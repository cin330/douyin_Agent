//! 统一 AI 引擎抽象层：
//! - `router`: 按任务路由至 Fast / Main 双模型，含受控回退、思考模式适配与缓存版本标签；
//! - `usage`: 按任务、模型档位与具体模型统计 Token 与耗时并持久化至 SQLite `llm_usage`；
//! - `reranker`: 可选深度语义精排（默认关闭、强制脱敏、超时优雅回退原始排序）。

pub mod reranker;
pub mod router;
pub mod usage;

pub use reranker::{should_rerank, ApiReranker, RerankResult, Reranker};
pub use router::{LlmRouter, LlmTask, ModelTier};
pub use usage::{record_usage_conn, record_usage_paths, summarize_usage, UsageBucket, UsageRecord, UsageSummary};
