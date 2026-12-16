//! 混合检索（向量 + FTS5 关键词两路 + RRF 合并 + 联系人/时间过滤 + 追问上下文 + 原文上下文展开）。

use crate::chunker::fmt_dt;
use crate::config::RetrievalConfig;
use crate::embedder::Embedder;
use crate::error::Result;
use crate::index::{KeywordStore, VectorStore};
use regex::Regex;
use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

pub const CONTEXT_WEIGHT: f64 = 0.5;

fn overview_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"最近|近期|这几天|这段时间|聊(了)?(些)?什么|聊啥|都说了|总结|概括|回顾|发生了什么")
            .unwrap()
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    pub chunk_id: String,
    pub score: f64,
    pub conv_id: String,
    pub contact: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextMessage {
    pub sender: String,
    pub time: String,
    pub text: String,
    pub mine: bool,
    pub hit: bool,
}

/// 联系人名或会话 ID → 会话 ID 列表（兼容精确 ID、精确昵称和模糊昵称）。
pub fn resolve_contacts(conn: &Connection, names: &[String]) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let mut by_id = conn.prepare("SELECT id FROM conversations WHERE id = ?1")?;
    let mut by_exact = conn.prepare("SELECT id FROM conversations WHERE name = ?1")?;
    let mut by_like = conn.prepare("SELECT id FROM conversations WHERE name LIKE ?1")?;

    for name in names {
        let mut matched: Vec<String> = by_id
            .query_map(params![name], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        if matched.is_empty() {
            matched = by_exact
                .query_map(params![name], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
        }
        if matched.is_empty() {
            matched = by_like
                .query_map(params![format!("%{}%", name)], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
        }
        for id in matched {
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

fn allowed_chunks(
    conn: &Connection,
    conv_ids: Option<&[String]>,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<Option<HashSet<String>>> {
    if conv_ids.is_none() && since.is_none() && until.is_none() {
        return Ok(None);
    }
    let mut sql = String::from("SELECT id FROM chunks WHERE 1=1");
    let mut args: Vec<SqlValue> = Vec::new();
    if let Some(cids) = conv_ids {
        if cids.is_empty() {
            sql.push_str(" AND 0");
        } else {
            let ph = vec!["?"; cids.len()].join(",");
            sql.push_str(&format!(" AND conv_id IN ({})", ph));
            for id in cids {
                args.push(SqlValue::Text(id.clone()));
            }
        }
    }
    if let Some(s) = since {
        sql.push_str(" AND end_ts >= ?");
        args.push(SqlValue::Integer(s));
    }
    if let Some(u) = until {
        sql.push_str(" AND start_ts <= ?");
        args.push(SqlValue::Integer(u));
    }
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        r.get::<_, String>(0)
    })?;
    let mut out = HashSet::new();
    for r in rows {
        out.insert(r?);
    }
    Ok(Some(out))
}

pub fn rrf(rankings: &[Vec<String>], k: usize, weights: Option<&[f64]>) -> HashMap<String, f64> {
    let mut scores: HashMap<String, f64> = HashMap::new();
    for (i, ranking) in rankings.iter().enumerate() {
        let w = weights.and_then(|ws| ws.get(i).copied()).unwrap_or(1.0);
        for (rank, cid) in ranking.iter().enumerate() {
            *scores.entry(cid.clone()).or_insert(0.0) += w / (k + rank + 1) as f64;
        }
    }
    scores
}

pub fn wants_overview(question: &str) -> bool {
    overview_re().is_match(question)
}

pub fn recent(
    conn: &Connection,
    conv_ids: Option<&[String]>,
    since: Option<i64>,
    until: Option<i64>,
    n: usize,
) -> Result<Vec<Hit>> {
    let mut sql = String::from(
        "SELECT id, conv_id, contact, start_ts, end_ts, text FROM chunks WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    if let Some(cids) = conv_ids {
        if cids.is_empty() {
            sql.push_str(" AND 0");
        } else {
            let ph = vec!["?"; cids.len()].join(",");
            sql.push_str(&format!(" AND conv_id IN ({})", ph));
            for id in cids {
                args.push(SqlValue::Text(id.clone()));
            }
        }
    }
    if let Some(s) = since {
        sql.push_str(" AND end_ts >= ?");
        args.push(SqlValue::Integer(s));
    }
    if let Some(u) = until {
        sql.push_str(" AND start_ts <= ?");
        args.push(SqlValue::Integer(u));
    }
    sql.push_str(" ORDER BY end_ts DESC LIMIT ?");
    args.push(SqlValue::Integer(n as i64));

    let mut stmt = conn.prepare(&sql)?;
    let mut hits: Vec<Hit> = stmt
        .query_map(rusqlite::params_from_iter(args.iter()), |r| {
            Ok(Hit {
                chunk_id: r.get(0)?,
                score: 0.0,
                conv_id: r.get(1)?,
                contact: r.get(2)?,
                start_ts: r.get(3)?,
                end_ts: r.get(4)?,
                text: r.get(5)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    hits.sort_by_key(|h| h.start_ts);
    Ok(hits)
}

fn load_hits(
    conn: &Connection,
    ids: &[String],
    scores: Option<&HashMap<String, f64>>,
) -> Result<Vec<Hit>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ph = vec!["?"; ids.len()].join(",");
    let sql = format!(
        "SELECT id, conv_id, contact, start_ts, end_ts, text FROM chunks WHERE id IN ({})",
        ph
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut hits: Vec<Hit> = stmt
        .query_map(rusqlite::params_from_iter(ids.iter()), |r| {
            let cid: String = r.get(0)?;
            let sc = scores.and_then(|m| m.get(&cid).copied()).unwrap_or(0.0);
            Ok(Hit {
                chunk_id: cid,
                score: sc,
                conv_id: r.get(1)?,
                contact: r.get(2)?,
                start_ts: r.get(3)?,
                end_ts: r.get(4)?,
                text: r.get(5)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    hits.sort_by_key(|h| h.start_ts);
    Ok(hits)
}

pub fn fetch(
    conn: &Connection,
    ids: &[String],
    conv_ids: Option<&[String]>,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<Vec<Hit>> {
    let allowed = allowed_chunks(conn, conv_ids, since, until)?;
    let filtered: Vec<String> = ids
        .iter()
        .filter(|id| allowed.as_ref().is_none_or(|a| a.contains(*id)))
        .cloned()
        .collect();
    load_hits(conn, &filtered, None)
}

#[allow(clippy::too_many_arguments)]
pub fn search(
    conn: &Connection,
    embedder: &dyn Embedder,
    query: &str,
    cfg: &RetrievalConfig,
    conv_ids: Option<&[String]>,
    since: Option<i64>,
    until: Option<i64>,
    k: Option<usize>,
    context: Option<&str>,
) -> Result<Vec<Hit>> {
    let allowed = allowed_chunks(conn, conv_ids, since, until)?;
    if allowed.as_ref().is_some_and(|a| a.is_empty()) {
        return Ok(Vec::new());
    }
    let vectors = VectorStore::new(conn);
    let keywords = KeywordStore::new(conn);

    let mut queries: Vec<(String, f64)> = vec![(query.to_string(), 1.0)];
    if let Some(ctx) = context {
        if !ctx.is_empty() && ctx != query {
            queries.push((format!("{} {}", ctx, query), CONTEXT_WEIGHT));
        }
    }

    let has_vectors: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM chunk_vectors LIMIT 1)", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap_or(0)
        != 0;

    let mut rankings = Vec::new();
    let mut weights = Vec::new();
    for (q, w) in &queries {
        if has_vectors {
            let qvec = embedder.embed_query(q)?;
            let vhits = vectors.search(&qvec, cfg.vector_k, allowed.as_ref())?;
            rankings.push(vhits.into_iter().map(|(cid, _)| cid).collect());
            weights.push(*w);
        }
        let khits = keywords.search(q, cfg.keyword_k, allowed.as_ref())?;
        rankings.push(khits.into_iter().map(|(cid, _)| cid).collect());
        weights.push(*w);
    }

    let scores = rrf(&rankings, cfg.rrf_k, Some(&weights));
    let mut ranked: Vec<(String, f64)> = scores.iter().map(|(k, &v)| (k.clone(), v)).collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let limit = k.unwrap_or(cfg.final_k);
    let top_ids: Vec<String> = ranked.into_iter().take(limit).map(|(id, _)| id).collect();
    load_hits(conn, &top_ids, Some(&scores))
}

/// 原文抽屉：取回命中聊天块的消息，以及前后各 `before` / `after` 条上下文消息。
pub fn get_chunk_context(
    conn: &Connection,
    chunk_id: &str,
    before: usize,
    after: usize,
) -> Result<Vec<ContextMessage>> {
    let chunk: Option<(String, String, i64, i64)> = conn
        .query_row(
            "SELECT conv_id, contact, start_ts, end_ts FROM chunks WHERE id = ?1",
            params![chunk_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((conv_id, contact, start_ts, end_ts)) = chunk else {
        return Ok(Vec::new());
    };

    let to_msg = |ts: i64, is_me: i64, sender_name: Option<String>, content: String, hit: bool| {
        let mine = is_me != 0;
        let sender = if mine {
            "我".to_string()
        } else {
            sender_name
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| contact.clone())
        };
        ContextMessage {
            sender,
            time: fmt_dt(ts, "%Y-%m-%d %H:%M"),
            text: content,
            mine,
            hit,
        }
    };

    // 前文
    let mut prev_msgs = Vec::new();
    if before > 0 {
        let mut stmt = conn.prepare(
            "SELECT ts, is_me, sender_name, content FROM messages \
             WHERE conv_id = ?1 AND ts < ?2 ORDER BY ts DESC, id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![conv_id, start_ts, before as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for r in rows {
            let (ts, is_me, sname, content) = r?;
            prev_msgs.push(to_msg(ts, is_me, sname, content, false));
        }
        prev_msgs.reverse();
    }

    // 命中块内消息
    let mut hit_msgs = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT ts, is_me, sender_name, content FROM messages \
             WHERE conv_id = ?1 AND ts >= ?2 AND ts <= ?3 ORDER BY ts ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![conv_id, start_ts, end_ts], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for r in rows {
            let (ts, is_me, sname, content) = r?;
            hit_msgs.push(to_msg(ts, is_me, sname, content, true));
        }
    }

    // 后文
    let mut next_msgs = Vec::new();
    if after > 0 {
        let mut stmt = conn.prepare(
            "SELECT ts, is_me, sender_name, content FROM messages \
             WHERE conv_id = ?1 AND ts > ?2 ORDER BY ts ASC, id ASC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![conv_id, end_ts, after as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for r in rows {
            let (ts, is_me, sname, content) = r?;
            next_msgs.push(to_msg(ts, is_me, sname, content, false));
        }
    }

    let mut out = Vec::with_capacity(prev_msgs.len() + hit_msgs.len() + next_msgs.len());
    out.extend(prev_msgs);
    out.extend(hit_msgs);
    out.extend(next_msgs);
    Ok(out)
}
