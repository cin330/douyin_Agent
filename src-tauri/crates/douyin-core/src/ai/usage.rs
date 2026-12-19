//! 模型调用 Token 与耗时持久化统计（写入 SQLite `llm_usage` 表，按档位 / 任务 / 模型汇总）。

use crate::config::Paths;
use crate::db;
use crate::error::Result;
use crate::llm::TokenUsage;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UsageRecord {
    pub ts: i64,
    pub task: String,
    pub tier: String,
    pub model: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub latency_ms: u64,
    pub ok: bool,
}

impl UsageRecord {
    pub fn new(
        task: &str,
        tier: &str,
        model: &str,
        usage: Option<&TokenUsage>,
        latency_ms: u64,
        ok: bool,
    ) -> Self {
        let u = usage.cloned().unwrap_or_default();
        Self {
            ts: now_secs(),
            task: task.to_string(),
            tier: tier.to_string(),
            model: model.to_string(),
            prompt_tokens: u.prompt_tokens,
            completion_tokens: u.completion_tokens,
            total_tokens: u.total_tokens,
            latency_ms,
            ok,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucket {
    pub calls: i64,
    pub ok_calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub avg_latency_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub total: UsageBucket,
    pub by_tier: BTreeMap<String, UsageBucket>,
    pub by_task: BTreeMap<String, UsageBucket>,
    pub by_model: BTreeMap<String, UsageBucket>,
    /// Fast 档位承担的 Token 占比（0.0 ~ 1.0），用于评估双模型路由省钱比例
    pub fast_token_share: f64,
}

pub fn record_usage_conn(conn: &Connection, rec: &UsageRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO llm_usage (ts, task, tier, model, prompt_tokens, completion_tokens, total_tokens, latency_ms, ok) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            rec.ts,
            rec.task,
            rec.tier,
            rec.model,
            rec.prompt_tokens as i64,
            rec.completion_tokens as i64,
            rec.total_tokens as i64,
            rec.latency_ms as i64,
            i32::from(rec.ok),
        ],
    )?;
    Ok(())
}

/// 尽力写入 `llm_usage`；统计落盘失败不阻断核心问答与建库主流程。
pub fn record_usage_paths(paths: &Paths, rec: &UsageRecord) {
    if let Ok(conn) = db::connect(paths) {
        let _ = record_usage_conn(&conn, rec);
    }
}

fn accumulate(
    bucket: &mut UsageBucket,
    latency_sum: &mut i64,
    prompt: i64,
    completion: i64,
    total: i64,
    latency: i64,
    ok: bool,
) {
    bucket.calls += 1;
    if ok {
        bucket.ok_calls += 1;
    }
    bucket.prompt_tokens += prompt;
    bucket.completion_tokens += completion;
    bucket.total_tokens += total;
    *latency_sum += latency;
}

pub fn summarize_usage(conn: &Connection, since_ts: Option<i64>) -> Result<UsageSummary> {
    if !db::table_exists(conn, "llm_usage")? {
        return Ok(UsageSummary::default());
    }
    let since = since_ts.unwrap_or(0);
    let mut stmt = conn.prepare(
        "SELECT task, tier, model, prompt_tokens, completion_tokens, total_tokens, latency_ms, ok \
         FROM llm_usage WHERE ts >= ?1",
    )?;
    let rows = stmt.query_map(params![since], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, i64>(7)? != 0,
        ))
    })?;

    let mut summary = UsageSummary::default();
    let mut total_lat = 0i64;
    let mut tier_lat: BTreeMap<String, i64> = BTreeMap::new();
    let mut task_lat: BTreeMap<String, i64> = BTreeMap::new();
    let mut model_lat: BTreeMap<String, i64> = BTreeMap::new();

    for row in rows {
        let (task, tier, model, prompt, completion, total, latency, ok) = row?;
        accumulate(
            &mut summary.total,
            &mut total_lat,
            prompt,
            completion,
            total,
            latency,
            ok,
        );
        accumulate(
            summary.by_tier.entry(tier.clone()).or_default(),
            tier_lat.entry(tier).or_default(),
            prompt,
            completion,
            total,
            latency,
            ok,
        );
        accumulate(
            summary.by_task.entry(task.clone()).or_default(),
            task_lat.entry(task).or_default(),
            prompt,
            completion,
            total,
            latency,
            ok,
        );
        accumulate(
            summary.by_model.entry(model.clone()).or_default(),
            model_lat.entry(model).or_default(),
            prompt,
            completion,
            total,
            latency,
            ok,
        );
    }

    if summary.total.calls > 0 {
        summary.total.avg_latency_ms = total_lat / summary.total.calls;
    }
    for (k, b) in &mut summary.by_tier {
        if b.calls > 0 {
            b.avg_latency_ms = tier_lat.get(k).copied().unwrap_or(0) / b.calls;
        }
    }
    for (k, b) in &mut summary.by_task {
        if b.calls > 0 {
            b.avg_latency_ms = task_lat.get(k).copied().unwrap_or(0) / b.calls;
        }
    }
    for (k, b) in &mut summary.by_model {
        if b.calls > 0 {
            b.avg_latency_ms = model_lat.get(k).copied().unwrap_or(0) / b.calls;
        }
    }

    let fast_tokens = summary
        .by_tier
        .get("fast")
        .map(|b| b.total_tokens)
        .unwrap_or(0);
    summary.fast_token_share = if summary.total.total_tokens > 0 {
        fast_tokens as f64 / summary.total.total_tokens as f64
    } else {
        0.0
    };

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_records_and_summarizes_by_tier_task_and_model() {
        let conn = db::connect_in_memory().unwrap();
        let u_fast = TokenUsage {
            prompt_tokens: 800,
            completion_tokens: 100,
            total_tokens: 900,
        };
        let u_main = TokenUsage {
            prompt_tokens: 70,
            completion_tokens: 30,
            total_tokens: 100,
        };
        record_usage_conn(
            &conn,
            &UsageRecord::new("profile_map", "fast", "deepseek-chat", Some(&u_fast), 240, true),
        )
        .unwrap();
        record_usage_conn(
            &conn,
            &UsageRecord::new(
                "profile_reduce",
                "main",
                "deepseek-reasoner",
                Some(&u_main),
                1200,
                true,
            ),
        )
        .unwrap();

        let sum = summarize_usage(&conn, None).unwrap();
        assert_eq!(sum.total.calls, 2);
        assert_eq!(sum.total.total_tokens, 1000);
        assert_eq!(sum.by_tier["fast"].total_tokens, 900);
        assert_eq!(sum.by_tier["main"].total_tokens, 100);
        assert!((sum.fast_token_share - 0.9).abs() < 1e-6);
    }
}
