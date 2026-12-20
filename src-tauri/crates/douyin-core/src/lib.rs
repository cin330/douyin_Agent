//! 栖语 Rust 核心引擎（`douyin-core`）。
//!
//! 业务逻辑独立于桌面窗口框架与 CLI，可独立编译与单元测试。

pub mod agent;
pub mod archive;
pub mod media;
pub mod ai;
pub mod build;
pub mod charts;
pub mod chatlog;
pub mod chunker;
pub mod collector;
pub mod config;
pub mod db;
pub mod embedder;
pub mod error;
pub mod etl;
pub mod index;
pub mod interactions;
pub mod llm;
pub mod loader;
pub mod masking;
pub mod mcp;
pub mod memories;
pub mod profiler;
pub mod providers;
pub mod quick_reply;
pub mod report;
pub mod retriever;
pub mod scopes;
pub mod skills;
pub mod stats;
pub mod tasks;
pub mod textutil;
pub mod updater;
pub mod video_topics;
