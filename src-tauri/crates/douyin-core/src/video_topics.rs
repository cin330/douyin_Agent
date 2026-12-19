//! 分享视频主题并发归类（与原 `core/video_topics.py` 一致）。

use crate::ai::router::{LlmRouter, LlmTask};
use crate::config::Paths;
use crate::error::{CoreError, Result};
use crate::etl::take_chars;
use crate::llm::{ChatMessage, ChatOptions, LlmClient};
use crate::masking::Masker;
use futures::stream::{self, StreamExt};
use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const TOPICS: &[&str] = &[
    "美食",
    "旅行户外",
    "搞笑娱乐",
    "影视综艺",
    "音乐舞蹈",
    "游戏",
    "科技数码",
    "知识教育",
    "情感生活",
    "时尚美妆",
    "运动健身",
    "萌宠",
    "母婴亲子",
    "汽车",
    "财经职场",
    "新闻时事",
    "动漫二次元",
    "其他",
];

pub const MAX_BATCH: usize = 40;
pub const MIN_BATCH: usize = 10;

pub fn batch_size(total: usize, concurrency: usize) -> usize {
    if total == 0 {
        return MIN_BATCH;
    }
    let conc = concurrency.max(1);
    let rounds = total.div_ceil(MAX_BATCH * conc).max(1);
    total.div_ceil(rounds * conc).clamp(MIN_BATCH, MAX_BATCH)
}

#[derive(Clone)]
struct VideoRow {
    item_id: String,
    title: String,
    hashtags: String,
}

fn system_prompt(paths: &Paths) -> String {
    let tpl = fs::read_to_string(paths.prompts_dir().join("video_topics.md")).unwrap_or_else(|_| {
        "将以下视频标题归类到这些固定主题之一：{topics}。返回 JSON {\"items\":[{\"i\":1,\"topic\":\"...\",\"tags\":[\"...\"]}]}"
            .to_string()
    });
    tpl.replace("{topics}", &TOPICS.join("、"))
}

fn format_batch_lines(batch: &[VideoRow]) -> String {
    let mut lines = Vec::with_capacity(batch.len());
    for (i, r) in batch.iter().enumerate() {
        let tags: Vec<String> = serde_json::from_str::<Vec<String>>(&r.hashtags).unwrap_or_default();
        let tag_str = tags
            .iter()
            .map(|t| format!("#{}", t))
            .collect::<Vec<_>>()
            .join(" ");
        let mut line = format!("{}. {}", i + 1, take_chars(&r.title, 120));
        if !tag_str.is_empty() && !r.title.contains(&tag_str) {
            line.push_str(&format!("  话题：{}", tag_str));
        }
        lines.push(line);
    }
    lines.join("\n")
}

fn parse_batch_response(
    data: &serde_json::Map<String, Value>,
    batch: &[VideoRow],
) -> HashMap<String, (String, Vec<String>)> {
    let mut out = HashMap::new();
    if let Some(Value::Array(items)) = data.get("items") {
        for item in items {
            let idx_opt = match item.get("i") {
                Some(Value::Number(n)) => n.as_i64(),
                Some(Value::String(s)) => s.parse::<i64>().ok(),
                _ => None,
            };
            let Some(raw_idx) = idx_opt else { continue };
            if raw_idx < 1 || (raw_idx as usize) > batch.len() {
                continue;
            }
            let idx = (raw_idx - 1) as usize;
            let topic = item
                .get("topic")
                .and_then(Value::as_str)
                .filter(|t| TOPICS.contains(t))
                .unwrap_or("其他")
                .to_string();
            let tags: Vec<String> = item
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| match v {
                            Value::String(s) => Some(s.trim().to_string()),
                            Value::Number(n) => Some(n.to_string()),
                            _ => None,
                        })
                        .filter(|s| !s.is_empty())
                        .map(|s| take_chars(&s, 8))
                        .take(3)
                        .collect()
                })
                .unwrap_or_default();
            out.insert(batch[idx].item_id.clone(), (topic, tags));
        }
    }
    out
}

async fn classify_batch_via_client(
    llm: &LlmClient,
    sys_prompt: &str,
    batch: &[VideoRow],
) -> Result<HashMap<String, (String, Vec<String>)>> {
    let data = llm
        .chat_json(
            &[
                ChatMessage::system(sys_prompt),
                ChatMessage::user(format_batch_lines(batch)),
            ],
            ChatOptions {
                max_tokens: None,
                json_mode: true,
                temperature: Some(0.0),
                thinking: Some(false),
                ..Default::default()
            },
        )
        .await?;
    Ok(parse_batch_response(&data, batch))
}

async fn classify_batch_via_router(
    router: &LlmRouter,
    sys_prompt: &str,
    batch: &[VideoRow],
) -> Result<HashMap<String, (String, Vec<String>)>> {
    let data = router
        .chat_json(
            LlmTask::VideoTopic,
            &[
                ChatMessage::system(sys_prompt),
                ChatMessage::user(format_batch_lines(batch)),
            ],
            ChatOptions {
                max_tokens: None,
                json_mode: true,
                temperature: Some(0.0),
                thinking: Some(false),
                ..Default::default()
            },
        )
        .await?;
    Ok(parse_batch_response(&data, batch))
}

enum TopicBackend<'a> {
    Client(&'a LlmClient),
    Router(&'a LlmRouter),
}

/// 通过 `LlmRouter` 并发归类待处理视频（自动路由到 Fast 模型并记录 Token 用量）。
pub async fn classify_pending_with_router(
    conn: &mut Connection,
    paths: &Paths,
    router: &LlmRouter,
    masking: bool,
    on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
    cancel: Option<CancellationToken>,
) -> Result<(usize, usize)> {
    classify_pending_inner(
        conn,
        paths,
        TopicBackend::Router(router),
        masking,
        on_progress,
        cancel,
    )
    .await
}

/// 并发归类待处理的有标题视频；按并发组落库，支持外发脱敏、取消与失败容错。
pub async fn classify_pending(
    conn: &mut Connection,
    paths: &Paths,
    llm: &LlmClient,
    masking: bool,
    on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
    cancel: Option<CancellationToken>,
) -> Result<(usize, usize)> {
    classify_pending_inner(
        conn,
        paths,
        TopicBackend::Client(llm),
        masking,
        on_progress,
        cancel,
    )
    .await
}

async fn classify_pending_inner(
    conn: &mut Connection,
    paths: &Paths,
    backend: TopicBackend<'_>,
    masking: bool,
    on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
    cancel: Option<CancellationToken>,
) -> Result<(usize, usize)> {
    let mut rows: Vec<VideoRow> = {
        let mut stmt = conn.prepare(
            "SELECT item_id, title, hashtags FROM shared_videos \
             WHERE topic IS NULL AND title != '' ORDER BY first_seen",
        )?;
        let out: Vec<VideoRow> = stmt
            .query_map([], |r| {
                Ok(VideoRow {
                    item_id: r.get(0)?,
                    title: r.get(1)?,
                    hashtags: r.get(2)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        out
    };

    let no_title: usize = conn.query_row(
        "SELECT COUNT(*) FROM shared_videos WHERE topic IS NULL AND title = ''",
        [],
        |r| r.get::<_, i64>(0),
    )? as usize;

    if rows.is_empty() {
        return Ok((0, no_title));
    }

    // 与问答路径一致，开启脱敏时先处理标题和话题，再交给模型。
    if masking {
        let mut masker = Masker::load(conn)?;
        for r in &mut rows {
            r.title = masker.mask(&r.title);
            let tags: Vec<String> = serde_json::from_str(&r.hashtags).unwrap_or_default();
            if !tags.is_empty() {
                let masked_tags: Vec<String> = tags.iter().map(|t| masker.mask(t)).collect();
                r.hashtags = serde_json::to_string(&masked_tags)?;
            }
        }
        masker.save(conn)?;
    }

    let conc = match backend {
        TopicBackend::Client(llm) => llm.cfg.max_concurrency.max(1),
        TopicBackend::Router(router) => router.concurrency_for(LlmTask::VideoTopic),
    };
    let size = batch_size(rows.len(), conc);
    let batches: Vec<Vec<VideoRow>> = rows.chunks(size).map(|c| c.to_vec()).collect();
    let sys_prompt = system_prompt(paths);

    let mut done = 0usize;
    let mut errors: Vec<String> = Vec::new();

    for (g_idx, group_batches) in batches.chunks(conc).enumerate() {
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(CoreError::Cancelled);
        }
        let results: Vec<Result<HashMap<String, (String, Vec<String>)>>> =
            stream::iter(group_batches.iter().cloned())
                .map(|batch| {
                    let sp = sys_prompt.clone();
                    let b = &backend;
                    async move {
                        match b {
                            TopicBackend::Client(llm) => {
                                classify_batch_via_client(llm, &sp, &batch).await
                            }
                            TopicBackend::Router(router) => {
                                classify_batch_via_router(router, &sp, &batch).await
                            }
                        }
                    }
                })
                .buffer_unordered(conc)
                .collect()
                .await;

        {
            let mut upd = conn
                .prepare("UPDATE shared_videos SET topic = ?1, tags = ?2 WHERE item_id = ?3")?;
            for res in results {
                match res {
                    Ok(map) => {
                        for (vid, (topic, tags)) in map {
                            let tags_json = serde_json::to_string(&tags)?;
                            upd.execute(params![topic, tags_json, vid])?;
                            done += 1;
                        }
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
        }

        let processed = ((g_idx + 1) * conc * size).min(rows.len());
        if let Some(cb) = on_progress.as_ref() {
            cb(processed, rows.len());
        }
        if !errors.is_empty() && done == 0 {
            return Err(CoreError::Llm(errors[0].clone()));
        }
    }

    Ok((done, no_title))
}
