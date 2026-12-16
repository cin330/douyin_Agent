//! 增量建库流水线：视频主题归类 → 切块对比 → FTS5 索引 → 分批向量化（可中断续跑）→ 统计卡片。

use crate::chunker::build_chunks;
use crate::config::{load_config, AppConfig, Paths};
use crate::db;
use crate::embedder::{create_embedder, Embedder};
use crate::error::{CoreError, Result};
use crate::index::{KeywordStore, VectorStore};
use crate::llm::LlmClient;
use crate::masking::Masker;
use crate::stats::{compute as compute_stats, stats_card, StatsFilter};
use crate::textutil::add_words;
use crate::video_topics::classify_pending;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

pub const EMBED_BATCH: usize = 256;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildReport {
    pub chunks_total: usize,
    pub chunks_added: usize,
    pub chunks_removed: usize,
    pub embedded: usize,
    pub videos_classified: usize,
    pub videos_no_title: usize,
    pub videos_skipped_reason: Option<String>,
    pub seconds: f64,
    pub seconds_videos: f64,
    pub seconds_embed: f64,
}

impl BuildReport {
    pub fn summary(&self) -> String {
        let mut lines = vec![format!(
            "✅ 建库完成（{:.0} 秒）：共 {} 个聊天块，新增 {}，删除 {}，向量化 {}",
            self.seconds,
            self.chunks_total,
            self.chunks_added,
            self.chunks_removed,
            self.embedded
        )];
        if self.seconds >= 10.0 {
            lines.push(format!(
                "   其中视频主题归类 {:.0} 秒，向量化 {:.0} 秒",
                self.seconds_videos, self.seconds_embed
            ));
        }
        if let Some(reason) = &self.videos_skipped_reason {
            lines.push(format!("⚠️ 分享视频主题没有归类：{}", reason));
        } else if self.videos_classified > 0 || self.videos_no_title > 0 {
            lines.push(format!(
                "分享视频主题：本次归类 {} 个；{} 个没有标题，等采集时查视频详情再补",
                self.videos_classified, self.videos_no_title
            ));
        }
        lines.join("\n")
    }
}

pub type ProgressCallback = Arc<dyn Fn(&str, usize, usize) + Send + Sync>;

pub struct BuildOptions {
    pub rebuild: bool,
    pub classify_videos: bool,
    pub embedder: Option<Arc<dyn Embedder>>,
    pub llm: Option<Arc<LlmClient>>,
    pub cancel: Option<CancellationToken>,
    pub on_progress: Option<ProgressCallback>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            rebuild: false,
            classify_videos: true,
            embedder: None,
            llm: None,
            cancel: None,
            on_progress: None,
        }
    }
}

fn check_cancelled(cancel: &Option<CancellationToken>) -> Result<()> {
    if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
        return Err(CoreError::Cancelled);
    }
    Ok(())
}

pub async fn build(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    mut opts: BuildOptions,
) -> Result<BuildReport> {
    let paths = paths.clone();
    let cfg = match cfg {
        Some(c) => c.clone(),
        None => load_config(&paths)?,
    };
    let started = Instant::now();
    paths.ensure()?;
    let embedder = opts
        .embedder
        .take()
        .unwrap_or_else(|| create_embedder(&cfg, &paths));

    let mut report = BuildReport::default();
    let mut conn = db::connect(&paths)?;

    let prev_model = db::get_meta(&conn, "embedding_model")?;
    let model_changed = prev_model
        .as_deref()
        .is_some_and(|m| m != embedder.model_id());

    if opts.rebuild || model_changed {
        VectorStore::new(&conn).clear()?;
        KeywordStore::new(&conn).clear()?;
        conn.execute("DELETE FROM chunks", [])?;
    }

    // 1. 分享视频主题归类（方案 A）
    let t_vid = Instant::now();
    check_cancelled(&opts.cancel)?;
    if opts.classify_videos {
        if !cfg.llm_ready() {
            report.videos_skipped_reason =
                Some("还没配置大模型 API Key（data/config.yaml 的 llm.api_key）".to_string());
        } else {
            let llm = opts
                .llm
                .take()
                .unwrap_or_else(|| Arc::new(LlmClient::new(cfg.llm.clone())));
            let progress_cb: Option<Arc<dyn Fn(usize, usize) + Send + Sync>> =
                opts.on_progress.clone().map(|cb| {
                    Arc::new(move |d: usize, t: usize| cb("视频主题", d, t))
                        as Arc<dyn Fn(usize, usize) + Send + Sync>
                });
            match classify_pending(
                &mut conn,
                &paths,
                &llm,
                cfg.privacy.masking,
                progress_cb,
                opts.cancel.clone(),
            )
            .await
            {
                Ok((classified, no_title)) => {
                    report.videos_classified = classified;
                    report.videos_no_title = no_title;
                }
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => {
                    report.videos_skipped_reason = Some(e.to_string());
                }
            }
        }
    }
    report.seconds_videos = t_vid.elapsed().as_secs_f64();

    // 2. 切块与增量对比
    check_cancelled(&opts.cancel)?;
    {
        let mut stmt = conn.prepare("SELECT name FROM conversations")?;
        let names: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        add_words(names);
    }

    let new_chunks = build_chunks(&conn, &cfg.chunk, cfg.privacy.include_groups)?;
    let new_map: HashMap<String, _> = new_chunks.into_iter().map(|c| (c.id.clone(), c)).collect();
    let old_ids: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT id FROM chunks")?;
        let out: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<_, _>>()?;
        out
    };

    let removed: Vec<String> = old_ids
        .iter()
        .filter(|id| !new_map.contains_key(*id))
        .cloned()
        .collect();
    let added: Vec<_> = new_map
        .values()
        .filter(|c| !old_ids.contains(&c.id))
        .cloned()
        .collect();

    if !removed.is_empty() {
        let mut del = conn.prepare("DELETE FROM chunks WHERE id = ?1")?;
        for id in &removed {
            del.execute(params![id])?;
        }
        VectorStore::new(&conn).delete(&removed)?;
        KeywordStore::new(&conn).delete(&removed)?;
    }

    if !added.is_empty() {
        let mut ins = conn.prepare(
            "INSERT INTO chunks (id, conv_id, contact, is_group, start_ts, end_ts, msg_count, text)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for c in &added {
            ins.execute(params![
                c.id,
                c.conv_id,
                c.contact,
                i32::from(c.is_group),
                c.start_ts,
                c.end_ts,
                c.msg_count,
                c.text,
            ])?;
        }
        let fts_items: Vec<(String, String)> =
            added.iter().map(|c| (c.id.clone(), c.text.clone())).collect();
        KeywordStore::new(&conn).upsert(&fts_items)?;
    }

    report.chunks_total = new_map.len();
    report.chunks_added = added.len();
    report.chunks_removed = removed.len();
    if let Some(cb) = opts.on_progress.as_ref() {
        cb("关键词索引", report.chunks_total, report.chunks_total);
    }

    // 3. 分批向量化（支持中断续跑）
    let todo: Vec<(String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, text FROM chunks WHERE id NOT IN (SELECT chunk_id FROM chunk_vectors) \
             ORDER BY length(text), id",
        )?;
        let out: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        out
    };

    let t_emb = Instant::now();
    let mut masker = if embedder.is_remote() && cfg.privacy.masking {
        Some(Masker::load(&conn)?)
    } else {
        None
    };

    let total_todo = todo.len();
    for batch in todo.chunks(EMBED_BATCH) {
        check_cancelled(&opts.cancel)?;
        let ids: Vec<String> = batch.iter().map(|(id, _)| id.clone()).collect();
        let texts: Vec<String> = batch
            .iter()
            .map(|(_, text)| match &mut masker {
                Some(m) => m.mask(text),
                None => text.clone(),
            })
            .collect();
        let emb = Arc::clone(&embedder);
        let emb_vecs = tokio::task::spawn_blocking(move || emb.embed_documents(&texts, None))
            .await
            .map_err(|e| CoreError::Embedding(format!("向量化后台任务异常中止：{}", e)))??;
        VectorStore::new(&conn).upsert(&ids, &emb_vecs)?;
        if let Some(m) = &mut masker {
            m.save(&conn)?;
        }
        db::set_meta(&conn, "embedding_model", embedder.model_id())?;
        report.embedded += batch.len();
        if let Some(cb) = opts.on_progress.as_ref() {
            cb("向量化", report.embedded, total_todo);
        }
    }
    if todo.is_empty() {
        db::set_meta(&conn, "embedding_model", embedder.model_id())?;
    }
    report.seconds_embed = t_emb.elapsed().as_secs_f64();

    // 4. 统计卡片
    let st = compute_stats(
        &conn,
        &StatsFilter {
            include_groups: cfg.privacy.include_groups,
            ..Default::default()
        },
    )?;
    db::set_meta(&conn, "stats_card", &stats_card(&st, 8))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    db::set_meta(&conn, "built_at", &now.to_string())?;

    report.seconds = started.elapsed().as_secs_f64();
    Ok(report)
}
