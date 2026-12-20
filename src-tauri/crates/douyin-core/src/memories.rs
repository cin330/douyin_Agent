//! Phase 3 · 让记忆保留时间与出处：
//! 1. 承诺、约定与种草清单（`memory_items`）：规则初筛 + 可选批量模型提炼，同源去重且重复建库保留已处理状态；
//! 2. 事件摘要（`episodes`）：按会话静默间隔聚簇生成可追溯至原话区间的事件摘要；
//! 3. 双年度变化报告（`compare_years`）：并列对比同一范围两个年份的精确统计差值、年度心象快照与代表原话；
//! 4. 可审计的记忆卡片（`user_facts`）与 `MemorySuggestion` 提议检测：未确认、停用或删除的事实绝不进入问答。

use crate::ai::router::{LlmRouter, LlmTask};
use crate::chunker::fmt_dt;
use crate::config::Paths;
use crate::db;
use crate::error::{CoreError, Result};
use crate::etl::take_chars;
use crate::llm::{ChatMessage, ChatOptions};
use crate::masking::Masker;
use crate::scopes::{load_scoped_profile, ProfileScope};
use crate::stats::{append_filter_sql, compute as compute_stats, year_range, StatsFilter, SILENCE_GAP};
use crate::textutil::keywords;
use rusqlite::{params, types::Value as SqlValue, Connection};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::{BTreeSet, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const VALID_CATEGORIES: [&str; 4] = ["promise", "plan", "wishlist", "recommendation"];
pub const VALID_STATUSES: [&str; 3] = ["open", "done", "dismissed"];
const MIN_EPISODE_MESSAGES: usize = 4;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn stable_id(prefix: &str, parts: &[&str]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(parts.join("\x1f").as_bytes());
    format!("{}:{}", prefix, &hex::encode(hasher.finalize())[..16])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryItem {
    pub id: String,
    pub conv_id: String,
    pub contact_name: String,
    pub category: String,
    pub summary: String,
    pub quote_msg_id: String,
    pub quote_text: String,
    pub ts: i64,
    pub time: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeItem {
    pub id: String,
    pub conv_id: String,
    pub contact_name: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub start_time: String,
    pub end_time: String,
    pub msg_count: i64,
    pub title: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFact {
    pub id: String,
    pub conv_id: String,
    pub contact_name: Option<String>,
    pub content: String,
    pub source_session_id: String,
    pub created_at: i64,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySuggestion {
    pub suggestion_id: String,
    pub conv_id: String,
    pub content: String,
    pub reason: String,
    pub source_session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YearProfileSnapshot {
    pub year: i32,
    pub title: String,
    pub content_md: String,
    pub manual_notes: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YearSummaryStats {
    pub year: i32,
    pub messages: i64,
    pub mine: i64,
    pub theirs: i64,
    pub active_days: i64,
    pub contacts: i64,
    pub shares: i64,
    pub late_night_ratio: f64,
    pub top_words: Vec<(String, i64)>,
    pub top_topics: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YearDelta {
    pub messages_diff: i64,
    pub messages_pct: Option<f64>,
    pub active_days_diff: i64,
    pub shares_diff: i64,
    pub late_night_ratio_diff: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YearHighlight {
    pub conv_id: String,
    pub contact_name: String,
    pub sender: String,
    pub ts: i64,
    pub time: String,
    pub text: String,
    pub mine: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DualYearComparison {
    pub year_a: i32,
    pub year_b: i32,
    pub stats_a: YearSummaryStats,
    pub stats_b: YearSummaryStats,
    pub delta: YearDelta,
    pub profile_a: Option<YearProfileSnapshot>,
    pub profile_b: Option<YearProfileSnapshot>,
    pub missing_profile_years: Vec<i32>,
    pub highlights_a: Vec<YearHighlight>,
    pub highlights_b: Vec<YearHighlight>,
}

// ———— 1. 承诺、约定与种草清单（memory_items）————

pub fn classify_memory_item_rule(content: &str) -> Option<&'static str> {
    let text = content.trim();
    if text.chars().count() < 5 || text.chars().count() > 260 {
        return None;
    }
    const PROMISE_KW: &[&str] = &[
        "答应",
        "保证",
        "下次请你",
        "我请你",
        "一定带你",
        "记得给你",
        "回头给你",
        "回头转你",
        "说到做到",
        "欠你一顿",
    ];
    const PLAN_KW: &[&str] = &[
        "约好",
        "周六去",
        "周日去",
        "周末去",
        "明天见",
        "几点见",
        "南门见",
        "一起去",
        "到时候见",
        "下周去",
        "不见不散",
    ];
    const WISHLIST_KW: &[&str] = &[
        "好想去",
        "想去吃",
        "种草",
        "拔草",
        "列入清单",
        "下次去吃",
        "一定要去",
        "想买",
    ];
    const RECOMMEND_KW: &[&str] = &[
        "推荐你看",
        "强烈推荐",
        "安利给你",
        "安利一下",
        "值得一去",
        "特别好看",
        "超级好吃",
        "推荐一家",
    ];

    if PROMISE_KW.iter().any(|k| text.contains(k)) {
        Some("promise")
    } else if PLAN_KW.iter().any(|k| text.contains(k)) {
        Some("plan")
    } else if WISHLIST_KW.iter().any(|k| text.contains(k)) {
        Some("wishlist")
    } else if RECOMMEND_KW.iter().any(|k| text.contains(k)) {
        Some("recommendation")
    } else {
        None
    }
}

/// 规则初筛提取承诺/约定/种草/推荐条目，写入 `memory_items`：
/// 同 `(conv_id, quote_msg_id)` 自动去重，并严格保留用户已处理的 `done` / `dismissed` 状态。
pub fn extract_memory_items_rule_based(conn: &Connection, include_groups: bool) -> Result<usize> {
    if !db::table_exists(conn, "messages")? || !db::table_exists(conn, "memory_items")? {
        return Ok(0);
    }
    let group_clause = if include_groups {
        ""
    } else {
        " AND c.type != 'group'"
    };
    let sql = format!(
        "SELECT m.id, m.conv_id, m.ts, m.content
         FROM messages m JOIN conversations c ON c.id = m.conv_id
         WHERE m.kind IN ('text', 'voice', 'share'){}
         ORDER BY m.ts DESC",
        group_clause
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(String, String, i64, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<std::result::Result<_, _>>()?;

    let mut inserted = 0usize;
    let mut ins = conn.prepare(
        "INSERT INTO memory_items (id, conv_id, category, summary, quote_msg_id, ts, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open')
         ON CONFLICT(conv_id, quote_msg_id) DO NOTHING",
    )?;
    for (msg_id, conv_id, ts, content) in rows {
        let Some(cat) = classify_memory_item_rule(&content) else {
            continue;
        };
        let first_line = content.lines().next().unwrap_or(&content).trim();
        let summary = take_chars(first_line, 64);
        let id = stable_id("mi", &[&conv_id, &msg_id]);
        let changed = ins.execute(params![id, conv_id, cat, summary, msg_id, ts])?;
        inserted += changed;
    }
    Ok(inserted)
}

/// 可选批量模型提炼：对最近尚未入表的候选对话做一次轻量提炼（仍按 `(conv_id, quote_msg_id)` 去重并保留既有状态）。
/// 注意：不在 `.await` 期间持有 `rusqlite::Connection`，确保异步任务满足 `Send`。
pub async fn extract_memory_items_with_router(
    paths: &Paths,
    router: &LlmRouter,
    masking: bool,
    include_groups: bool,
    max_candidates: usize,
) -> Result<usize> {
    let (mut inserted, rows, masker, lines) = {
        let conn = db::connect(paths)?;
        let inserted = extract_memory_items_rule_based(&conn, include_groups)?;
        if max_candidates == 0 || !db::table_exists(&conn, "messages")? {
            return Ok(inserted);
        }
        let group_clause = if include_groups {
            ""
        } else {
            " AND c.type != 'group'"
        };
        let sql = format!(
            "SELECT m.id, m.conv_id, m.ts, m.content
             FROM messages m JOIN conversations c ON c.id = m.conv_id
             WHERE m.kind = 'text' AND length(m.content) BETWEEN 8 AND 180
               AND NOT EXISTS (
                   SELECT 1 FROM memory_items mi
                   WHERE mi.conv_id = m.conv_id AND mi.quote_msg_id = m.id
               ){}
             ORDER BY m.ts DESC LIMIT ?1",
            group_clause
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows: Vec<(String, String, i64, String)> = stmt
            .query_map(params![max_candidates as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<std::result::Result<_, _>>()?;
        if rows.is_empty() {
            return Ok(inserted);
        }

        let mut masker = if masking {
            Some(Masker::load(&conn)?)
        } else {
            None
        };
        let mut lines = Vec::new();
        for (idx, (_msg_id, _conv_id, _ts, content)) in rows.iter().enumerate() {
            let tag = format!("M{}", idx + 1);
            let masked = match masker.as_mut() {
                Some(m) => m.mask(content),
                None => content.clone(),
            };
            lines.push(format!("[{}] {}", tag, take_chars(&masked, 100)));
        }
        if let Some(m) = masker.as_mut() {
            m.save(&conn)?;
        }
        (inserted, rows, masker, lines)
    };

    let prompt = format!(
        "从以下聊天消息中找出明确的承诺(promise)、约定计划(plan)、种草愿望(wishlist)或推荐(recommendation)。\n\
         返回 JSON：{{\"items\":[{{\"tag\":\"M1\",\"category\":\"promise|plan|wishlist|recommendation\",\"summary\":\"简短摘要\"}}]}}。\n\
         如果没有明确条目，返回 {{\"items\":[]}}。\n\n{}",
        lines.join("\n")
    );
    let Ok(data) = router
        .chat_json(
            LlmTask::CommitmentExtract,
            &[ChatMessage::user(prompt)],
            ChatOptions {
                max_tokens: Some(800),
                json_mode: true,
                temperature: Some(0.1),
                ..Default::default()
            },
        )
        .await
    else {
        return Ok(inserted);
    };

    let conn = db::connect(paths)?;
    let mut ins = conn.prepare(
        "INSERT INTO memory_items (id, conv_id, category, summary, quote_msg_id, ts, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open')
         ON CONFLICT(conv_id, quote_msg_id) DO NOTHING",
    )?;
    if let Some(items) = data.get("items").and_then(|v| v.as_array()) {
        for item in items {
            let Some(tag) = item.get("tag").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(cat) = item.get("category").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(summary) = item
                .get("summary")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !VALID_CATEGORIES.contains(&cat) {
                continue;
            }
            let Some(idx_num) = tag.strip_prefix('M').and_then(|n| n.parse::<usize>().ok()) else {
                continue;
            };
            if idx_num == 0 || idx_num > rows.len() {
                continue;
            }
            let (msg_id, conv_id, ts, _) = &rows[idx_num - 1];
            let unmasked = match masker.as_ref() {
                Some(m) => m.unmask(summary),
                None => summary.to_string(),
            };
            let id = stable_id("mi", &[conv_id, msg_id]);
            inserted += ins.execute(params![
                id,
                conv_id,
                cat,
                take_chars(&unmasked, 64),
                msg_id,
                ts
            ])?;
        }
    }
    Ok(inserted)
}

pub fn list_memory_items(
    conn: &Connection,
    conv_ids: Option<&[String]>,
    category: Option<&str>,
    status: Option<&str>,
    include_groups: bool,
    limit: usize,
) -> Result<Vec<MemoryItem>> {
    if !db::table_exists(conn, "memory_items")? {
        return Ok(Vec::new());
    }
    let mut sql = String::from(
        "SELECT mi.id, mi.conv_id, COALESCE(c.name, mi.conv_id), mi.category, mi.summary,
                mi.quote_msg_id, COALESCE(m.content, mi.summary), mi.ts, mi.status
         FROM memory_items mi
         LEFT JOIN conversations c ON c.id = mi.conv_id
         LEFT JOIN messages m ON m.id = mi.quote_msg_id
         WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    if !include_groups {
        sql.push_str(" AND COALESCE(c.type, 'private') != 'group'");
    }
    if conv_ids.is_none() {
        crate::stats::exclude_from_all(conn,&mut sql,&mut args,"mi.conv_id",&[])?;
    }
    if let Some(cids) = conv_ids {
        let uniq: BTreeSet<&str> = cids
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if uniq.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; uniq.len()].join(",");
        sql.push_str(&format!(" AND mi.conv_id IN ({})", ph));
        for id in uniq {
            args.push(SqlValue::Text(id.to_string()));
        }
    }
    if let Some(cat) = category.filter(|s| !s.trim().is_empty()) {
        sql.push_str(" AND mi.category = ?");
        args.push(SqlValue::Text(cat.trim().to_string()));
    }
    if let Some(st) = status.filter(|s| !s.trim().is_empty()) {
        sql.push_str(" AND mi.status = ?");
        args.push(SqlValue::Text(st.trim().to_string()));
    }
    sql.push_str(" ORDER BY CASE mi.status WHEN 'open' THEN 0 WHEN 'done' THEN 1 ELSE 2 END, mi.ts DESC LIMIT ?");
    args.push(SqlValue::Integer(limit.clamp(1, 200) as i64));

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        let ts: i64 = r.get(7)?;
        Ok(MemoryItem {
            id: r.get(0)?,
            conv_id: r.get(1)?,
            contact_name: r.get(2)?,
            category: r.get(3)?,
            summary: r.get(4)?,
            quote_msg_id: r.get(5)?,
            quote_text: r.get(6)?,
            ts,
            time: fmt_dt(ts, "%Y-%m-%d %H:%M"),
            status: r.get(8)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn update_memory_item_status(conn: &Connection, id: &str, status: &str) -> Result<()> {
    if !VALID_STATUSES.contains(&status) {
        return Err(CoreError::Config(format!(
            "无效的条目状态：{}（仅支持 open / done / dismissed）",
            status
        )));
    }
    conn.execute(
        "UPDATE memory_items SET status = ?1 WHERE id = ?2",
        params![status, id],
    )?;
    Ok(())
}

pub fn delete_memory_item(conn: &Connection, id: &str) -> Result<()> {
    if !db::table_exists(conn, "memory_items")? {
        return Ok(());
    }
    conn.execute("DELETE FROM memory_items WHERE id = ?1", params![id])?;
    Ok(())
}

// 本地列表在缺少昵称时可能回退到会话 ID。模型只需要展示名。
fn prompt_contact_name<'a>(name: &'a str, conv_id: &str) -> &'a str {
    let name = name.trim();
    if name.is_empty() || name == conv_id.trim() {
        "未命名联系人"
    } else {
        name
    }
}

/// 供问答注入的有效承诺/约定条目（仅 `status = 'open'`，优先当前联系人）。
pub fn open_memory_items_for_prompt(
    conn: &Connection,
    conv_ids: Option<&[String]>,
    include_groups: bool,
    limit: usize,
) -> Result<String> {
    let items = list_memory_items(conn, conv_ids, None, Some("open"), include_groups, limit)?;
    if items.is_empty() {
        return Ok(String::new());
    }
    let lines: Vec<String> = items
        .into_iter()
        .map(|it| {
            let label = match it.category.as_str() {
                "promise" => "承诺",
                "plan" => "约定",
                "wishlist" => "种草/愿望",
                "recommendation" => "推荐",
                _ => "事项",
            };
            let name = prompt_contact_name(&it.contact_name, &it.conv_id);
            format!("- [{}] {} · 与 {}：{}", label, it.time, name, it.summary)
        })
        .collect();
    Ok(lines.join("\n"))
}

// ———— 2. 事件摘要（episodes）————

/// 按会话与 6 小时静默间隔聚类生成事件摘要（纯本地确定性，可追溯到精确 `start_ts..end_ts` 原话）。
pub fn build_episodes(conn: &Connection, include_groups: bool) -> Result<usize> {
    if !db::table_exists(conn, "messages")? || !db::table_exists(conn, "episodes")? {
        return Ok(0);
    }
    let group_clause = if include_groups {
        ""
    } else {
        " WHERE c.type != 'group'"
    };
    let sql = format!(
        "SELECT m.conv_id, c.name, m.ts, m.is_me, m.content
         FROM messages m JOIN conversations c ON c.id = m.conv_id{}
         ORDER BY m.conv_id, m.ts, m.id",
        group_clause
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(String, String, i64, bool, String)> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, i64>(3)? != 0,
                r.get(4)?,
            ))
        })?
        .collect::<std::result::Result<_, _>>()?;

    let mut groups: Vec<Vec<(String, String, i64, bool, String)>> = Vec::new();
    let mut cur: Vec<(String, String, i64, bool, String)> = Vec::new();
    for row in rows {
        let should_split = cur
            .last()
            .is_some_and(|prev| prev.0 != row.0 || row.2 - prev.2 >= SILENCE_GAP);
        if should_split && !cur.is_empty() {
            groups.push(std::mem::take(&mut cur));
        }
        cur.push(row);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }

    let now = now_secs();
    let mut upsert = conn.prepare(
        "INSERT INTO episodes (id, conv_id, contact_name, start_ts, end_ts, msg_count, title, summary, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET
            contact_name = excluded.contact_name,
            end_ts = excluded.end_ts,
            msg_count = excluded.msg_count,
            title = excluded.title,
            summary = excluded.summary,
            updated_at = excluded.updated_at",
    )?;

    let mut count = 0usize;
    for g in groups {
        if g.len() < MIN_EPISODE_MESSAGES {
            continue;
        }
        let conv_id = &g[0].0;
        let contact_name = &g[0].1;
        let start_ts = g[0].2;
        let end_ts = g[g.len() - 1].2;

        let mut kw_freq: HashMap<String, usize> = HashMap::new();
        let mut snippets: Vec<String> = Vec::new();
        for (_, _, _, is_me, content) in &g {
            let trimmed = content.trim();
            if trimmed.is_empty() {
                continue;
            }
            for w in keywords(trimmed) {
                *kw_freq.entry(w).or_insert(0) += 1;
            }
            if snippets.len() < 3 && trimmed.chars().count() >= 4 {
                let who = if *is_me { "我" } else { contact_name.as_str() };
                snippets.push(format!("{}: {}", who, take_chars(trimmed.lines().next().unwrap_or(trimmed), 32)));
            }
        }
        let mut top_kw: Vec<(String, usize)> = kw_freq.into_iter().collect();
        top_kw.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let topic_hint: Vec<&str> = top_kw.iter().take(3).map(|(w, _)| w.as_str()).collect();
        let date_str = fmt_dt(start_ts, "%Y-%m-%d");
        let title = if topic_hint.is_empty() {
            format!("{} 与 {} 的对话", date_str, contact_name)
        } else {
            format!("{} · {}", date_str, topic_hint.join(" / "))
        };
        let summary = if snippets.is_empty() {
            format!("共 {} 条消息", g.len())
        } else {
            snippets.join("；")
        };
        let id = format!("ep:{}:{}", conv_id, start_ts);
        upsert.execute(params![
            id,
            conv_id,
            contact_name,
            start_ts,
            end_ts,
            g.len() as i64,
            title,
            summary,
            now
        ])?;
        count += 1;
    }
    Ok(count)
}

pub fn list_episodes(
    conn: &Connection,
    filter: &StatsFilter,
    limit: usize,
) -> Result<Vec<EpisodeItem>> {
    if !db::table_exists(conn, "episodes")? {
        return Ok(Vec::new());
    }
    let (since, until) = if let Some(y) = filter.year {
        let (s, u) = year_range(y);
        (Some(s), Some(u))
    } else {
        (filter.since, filter.until)
    };
    let mut sql = String::from(
        "SELECT e.id, e.conv_id, e.contact_name, e.start_ts, e.end_ts, e.msg_count, e.title, e.summary
         FROM episodes e LEFT JOIN conversations c ON c.id = e.conv_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    if !filter.include_groups {
        sql.push_str(" AND COALESCE(c.type, 'private') != 'group'");
    }
    if let Some(s) = since {
        sql.push_str(" AND e.end_ts >= ?");
        args.push(SqlValue::Integer(s));
    }
    if let Some(u) = until {
        sql.push_str(" AND e.start_ts <= ?");
        args.push(SqlValue::Integer(u));
    }
    if filter.conv_ids.is_none(){
        crate::stats::exclude_from_all(conn,&mut sql,&mut args,"e.conv_id",&filter.excluded_conv_ids)?;
    }
    if let Some(cids) = &filter.conv_ids {
        let uniq: BTreeSet<&str> = cids
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if uniq.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; uniq.len()].join(",");
        sql.push_str(&format!(" AND e.conv_id IN ({})", ph));
        for id in uniq {
            args.push(SqlValue::Text(id.to_string()));
        }
    }
    sql.push_str(" ORDER BY e.start_ts DESC LIMIT ?");
    args.push(SqlValue::Integer(limit.clamp(1, 100) as i64));

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        let start_ts: i64 = r.get(3)?;
        let end_ts: i64 = r.get(4)?;
        Ok(EpisodeItem {
            id: r.get(0)?,
            conv_id: r.get(1)?,
            contact_name: r.get(2)?,
            start_ts,
            end_ts,
            start_time: fmt_dt(start_ts, "%Y-%m-%d %H:%M"),
            end_time: fmt_dt(end_ts, "%Y-%m-%d %H:%M"),
            msg_count: r.get(5)?,
            title: r.get(6)?,
            summary: r.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

// ———— 3. 双年度变化报告（compare_years）————

fn year_highlights(
    conn: &Connection,
    year: i32,
    conv_ids: Option<&[String]>,
    include_groups: bool,
    limit: usize,
) -> Result<Vec<YearHighlight>> {
    let filter = StatsFilter {
        year: Some(year),
        conv_ids: conv_ids.map(|s| s.to_vec()),
        include_groups,
        ..Default::default()
    };
    let mut sql = String::from(
        "SELECT m.conv_id, c.name, m.sender_name, m.ts, m.is_me, m.content
         FROM messages m JOIN conversations c ON c.id = m.conv_id
         WHERE m.kind = 'text' AND length(m.content) >= 12",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let _ = append_filter_sql(conn, &mut sql, &mut args, &filter)?;
    sql.push_str(" ORDER BY length(m.content) DESC, m.ts DESC LIMIT ?");
    args.push(SqlValue::Integer((limit * 3).max(6) as i64));

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        let ts: i64 = r.get(3)?;
        let mine = r.get::<_, i64>(4)? != 0;
        let conv_name: String = r.get(1)?;
        let sender_name: Option<String> = r.get(2)?;
        let sender = if mine {
            "我".to_string()
        } else {
            sender_name
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| conv_name.clone())
        };
        Ok(YearHighlight {
            conv_id: r.get(0)?,
            contact_name: conv_name,
            sender,
            ts,
            time: fmt_dt(ts, "%Y-%m-%d %H:%M"),
            text: take_chars(r.get::<_, String>(5)?.trim(), 120),
            mine,
        })
    })?;
    let mut out = Vec::new();
    let mut seen_days: BTreeSet<String> = BTreeSet::new();
    for row in rows {
        let h = row?;
        let day = h.time.get(..10).unwrap_or(&h.time).to_string();
        if seen_days.insert(day) || out.len() < 2 {
            out.push(h);
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok(out)
}

pub fn compare_years(
    conn: &Connection,
    paths: &Paths,
    year_a: i32,
    year_b: i32,
    conv_ids: Option<&[String]>,
    include_groups: bool,
) -> Result<DualYearComparison> {
    let rep_a = compute_stats(
        conn,
        &StatsFilter {
            year: Some(year_a),
            conv_ids: conv_ids.map(|s| s.to_vec()),
            include_groups,
            ..Default::default()
        },
    )?;
    let rep_b = compute_stats(
        conn,
        &StatsFilter {
            year: Some(year_b),
            conv_ids: conv_ids.map(|s| s.to_vec()),
            include_groups,
            ..Default::default()
        },
    )?;

    let to_summary = |y: i32, r: &crate::stats::StatsReport| YearSummaryStats {
        year: y,
        messages: r.totals.messages,
        mine: r.totals.mine,
        theirs: r.totals.theirs,
        active_days: r.totals.active_days,
        contacts: r.totals.contacts,
        shares: r.totals.shares,
        late_night_ratio: r.late_night_ratio,
        top_words: r.words_top.iter().take(8).cloned().collect(),
        top_topics: r
            .share_topics
            .iter()
            .take(5)
            .map(|t| (t.topic.clone(), t.sent + t.received))
            .collect(),
    };
    let stats_a = to_summary(year_a, &rep_a);
    let stats_b = to_summary(year_b, &rep_b);

    let messages_diff = stats_b.messages - stats_a.messages;
    let messages_pct = if stats_a.messages > 0 {
        Some(((messages_diff as f64 / stats_a.messages as f64) * 1000.0).round() / 10.0)
    } else {
        None
    };
    let delta = YearDelta {
        messages_diff,
        messages_pct,
        active_days_diff: stats_b.active_days - stats_a.active_days,
        shares_diff: stats_b.shares - stats_a.shares,
        late_night_ratio_diff: ((stats_b.late_night_ratio - stats_a.late_night_ratio) * 1000.0)
            .round()
            / 1000.0,
    };

    let scope_a = ProfileScope::from_input(conv_ids, Some(year_a));
    let scope_b = ProfileScope::from_input(conv_ids, Some(year_b));
    let profile_a = load_scoped_profile(Some(conn), paths, &scope_a)?.map(|r| YearProfileSnapshot {
        year: year_a,
        title: r.title,
        content_md: r.content_md,
        manual_notes: r.manual_notes,
        updated_at: r.updated_at,
    });
    let profile_b = load_scoped_profile(Some(conn), paths, &scope_b)?.map(|r| YearProfileSnapshot {
        year: year_b,
        title: r.title,
        content_md: r.content_md,
        manual_notes: r.manual_notes,
        updated_at: r.updated_at,
    });
    let mut missing_profile_years = Vec::new();
    if profile_a.is_none() && stats_a.messages > 0 {
        missing_profile_years.push(year_a);
    }
    if profile_b.is_none() && stats_b.messages > 0 {
        missing_profile_years.push(year_b);
    }

    let highlights_a = year_highlights(conn, year_a, conv_ids, include_groups, 5)?;
    let highlights_b = year_highlights(conn, year_b, conv_ids, include_groups, 5)?;

    Ok(DualYearComparison {
        year_a,
        year_b,
        stats_a,
        stats_b,
        delta,
        profile_a,
        profile_b,
        missing_profile_years,
        highlights_a,
        highlights_b,
    })
}

// ———— 4. 可审计的记忆卡片（user_facts）与 MemorySuggestion 检测 ————

pub fn list_user_facts(
    conn: &Connection,
    conv_id: Option<&str>,
    include_disabled: bool,
) -> Result<Vec<UserFact>> {
    if !db::table_exists(conn, "user_facts")? {
        return Ok(Vec::new());
    }
    let mut sql = String::from(
        "SELECT f.id, f.conv_id, c.name, f.content, f.source_session_id, f.created_at, f.enabled
         FROM user_facts f LEFT JOIN conversations c ON c.id = f.conv_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    if let Some(cid) = conv_id {
        sql.push_str(" AND f.conv_id = ?");
        args.push(SqlValue::Text(cid.trim().to_string()));
    }
    if !include_disabled {
        sql.push_str(" AND f.enabled = 1");
    }
    sql.push_str(" ORDER BY f.created_at DESC, f.id DESC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        Ok(UserFact {
            id: r.get(0)?,
            conv_id: r.get(1)?,
            contact_name: r.get(2)?,
            content: r.get(3)?,
            source_session_id: r.get(4)?,
            created_at: r.get(5)?,
            enabled: r.get::<_, i64>(6)? != 0,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn save_user_fact(
    conn: &Connection,
    id: Option<&str>,
    conv_id: Option<&str>,
    content: &str,
    source_session_id: Option<&str>,
    enabled: bool,
) -> Result<UserFact> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Config("事实内容不能为空".to_string()));
    }
    let fid = id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let cid = conv_id.map(str::trim).unwrap_or("").to_string();
    let sess = source_session_id.map(str::trim).unwrap_or("").to_string();
    let now = now_secs();
    let enabled_int = if enabled { 1i64 } else { 0i64 };

    conn.execute(
        "INSERT INTO user_facts (id, conv_id, content, source_session_id, created_at, enabled)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
            conv_id = excluded.conv_id,
            content = excluded.content,
            enabled = excluded.enabled",
        params![fid, cid, trimmed, sess, now, enabled_int],
    )?;

    let contact_name: Option<String> = if cid.is_empty() {
        None
    } else {
        conn.query_row(
            "SELECT name FROM conversations WHERE id = ?1",
            params![cid],
            |r| r.get(0),
        )
        .ok()
    };

    Ok(UserFact {
        id: fid,
        conv_id: cid,
        contact_name,
        content: trimmed.to_string(),
        source_session_id: sess,
        created_at: now,
        enabled,
    })
}

pub fn toggle_user_fact(conn: &Connection, id: &str, enabled: bool) -> Result<()> {
    conn.execute(
        "UPDATE user_facts SET enabled = ?1 WHERE id = ?2",
        params![if enabled { 1i64 } else { 0i64 }, id],
    )?;
    Ok(())
}

pub fn delete_user_fact(conn: &Connection, id: &str) -> Result<()> {
    if !db::table_exists(conn, "user_facts")? {
        return Ok(());
    }
    conn.execute("DELETE FROM user_facts WHERE id = ?1", params![id])?;
    Ok(())
}

/// 仅返回已确认且 `enabled = 1` 的全局与当前联系人事实；未确认、停用或删除的事实绝不进入问答。
pub fn active_user_facts_for_prompt(
    conn: &Connection,
    conv_ids: Option<&[String]>,
) -> Result<String> {
    if !db::table_exists(conn, "user_facts")? {
        return Ok(String::new());
    }
    let mut sql = String::from(
        "SELECT f.conv_id, c.name, f.content
         FROM user_facts f LEFT JOIN conversations c ON c.id = f.conv_id
         WHERE f.enabled = 1 AND (f.conv_id = ''",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    if let Some(cids) = conv_ids {
        let uniq: BTreeSet<&str> = cids
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !uniq.is_empty() {
            let ph = vec!["?"; uniq.len()].join(",");
            sql.push_str(&format!(" OR f.conv_id IN ({})", ph));
            for id in uniq {
                args.push(SqlValue::Text(id.to_string()));
            }
        }
    }
    sql.push_str(") ORDER BY f.created_at DESC LIMIT 20");

    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(String, Option<String>, String)> = stmt
        .query_map(rusqlite::params_from_iter(args.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(String::new());
    }
    let lines: Vec<String> = rows
        .into_iter()
        .map(|(cid, cname, content)| {
            if cid.is_empty() {
                format!("- [全局事实] {}", content)
            } else {
                let name = prompt_contact_name(cname.as_deref().unwrap_or_default(), &cid);
                format!("- [关于 {}] {}", name, content)
            }
        })
        .collect();
    Ok(lines.join("\n"))
}

/// 检测用户提问中主动补充的个人/关系事实，返回待用户确认的 `MemorySuggestion`（绝不自动落库）。
pub fn detect_memory_suggestion(
    question: &str,
    conv_ids: Option<&[String]>,
    session_id: &str,
) -> Option<MemorySuggestion> {
    let trimmed = question.trim();
    if trimmed.chars().count() < 6 || trimmed.chars().count() > 200 {
        return None;
    }
    // 疑问句通常不是在补充事实（除非显式说「记住」）
    let explicit_remember = trimmed.contains("记住") || trimmed.contains("记一下") || trimmed.contains("备忘");
    if !explicit_remember && (trimmed.ends_with('?') || trimmed.ends_with('？')) {
        return None;
    }

    let markers: &[(&str, &str)] = &[
        ("记住", "你主动要求记住这条背景事实"),
        ("记一下", "你主动要求记录这条背景事实"),
        ("以后记得", "你补充了长期偏好或提醒"),
        ("其实我", "你主动补充了个人背景事实"),
        ("我现在在", "你更新了当前所在城市或状态"),
        ("我已经搬到", "你更新了居住地信息"),
        ("我换工作", "你更新了职业状态"),
        ("我过敏", "你补充了健康/忌口信息"),
        ("我不吃", "你补充了饮食偏好"),
        ("他其实是我", "你补充了联系人关系背景"),
        ("她其实是我", "你补充了联系人关系背景"),
        ("TA是我", "你补充了联系人关系背景"),
    ];

    let (_, reason) = markers.iter().find(|(kw, _)| trimmed.contains(*kw))?;
    let cleaned = trimmed
        .trim_start_matches("请")
        .trim_start_matches("帮我")
        .trim_start_matches("记住")
        .trim_start_matches("记一下")
        .trim_start_matches('：')
        .trim_start_matches(':')
        .trim_start_matches('，')
        .trim_start_matches(',')
        .trim();
    let content = if cleaned.chars().count() >= 4 {
        take_chars(cleaned, 120)
    } else {
        take_chars(trimmed, 120)
    };
    let conv_id = match conv_ids {
        Some(ids) if ids.len() == 1 => ids[0].clone(),
        _ => String::new(),
    };
    Some(MemorySuggestion {
        suggestion_id: Uuid::new_v4().to_string(),
        conv_id,
        content,
        reason: (*reason).to_string(),
        source_session_id: session_id.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use chrono::{Local, TimeZone};
    use tempfile::tempdir;

    fn ts_local(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
        Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .earliest()
            .unwrap()
            .timestamp()
    }

    #[test]
    fn memory_items_dedup_and_preserve_done_or_dismissed_across_rebuild() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c1', '小满', 'private', 4)",
            [],
        )
        .unwrap();
        let t = ts_local(2025, 5, 1, 20, 0);
        for (id, text) in [
            ("m1", "下次请你吃火锅，说到做到！"),
            ("m2", "我们约好周六去湖边骑车拍照"),
            ("m3", "种草了巷子口那家酸种面包，好想去吃"),
            ("m4", "强烈推荐你看《海街日记》这部电影"),
        ] {
            conn.execute(
                "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) \
                 VALUES (?1, 'c1', 'u1', '小满', 0, ?2, 0, 'text', ?3)",
                params![id, t, text],
            )
            .unwrap();
        }

        let n1 = extract_memory_items_rule_based(&conn, false).unwrap();
        assert_eq!(n1, 4);
        let items = list_memory_items(&conn, None, None, None, false, 20).unwrap();
        assert_eq!(items.len(), 4);

        let promise = items.iter().find(|i| i.category == "promise").unwrap();
        let wishlist = items.iter().find(|i| i.category == "wishlist").unwrap();
        update_memory_item_status(&conn, &promise.id, "done").unwrap();
        update_memory_item_status(&conn, &wishlist.id, "dismissed").unwrap();

        // 重复建库再提取：去重不增行，且保留已处理状态
        let n2 = extract_memory_items_rule_based(&conn, false).unwrap();
        assert_eq!(n2, 0);
        let after = list_memory_items(&conn, None, None, None, false, 20).unwrap();
        assert_eq!(after.len(), 4);
        assert_eq!(after.iter().find(|i| i.id == promise.id).unwrap().status, "done");
        assert_eq!(after.iter().find(|i| i.id == wishlist.id).unwrap().status, "dismissed");

        // 问答注入仅含 open 条目
        let prompt_str = open_memory_items_for_prompt(&conn, Some(&["c1".into()]), false, 10).unwrap();
        assert!(prompt_str.contains("周六去湖边骑车"));
        assert!(!prompt_str.contains("下次请你吃火锅"));
        assert!(!prompt_str.contains("种草"));
    }

    #[test]
    fn user_facts_respect_enabled_and_deleted_and_detect_suggestions() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c1', '阿远', 'private', 1)",
            [],
        )
        .unwrap();

        // 1. 仅检测提议，不自动写入数据库
        let sug = detect_memory_suggestion("记住我不吃香菜，而且现在在上海工作", Some(&["c1".into()]), "sess-1")
            .expect("should suggest");
        assert_eq!(sug.conv_id, "c1");
        assert!(active_user_facts_for_prompt(&conn, Some(&["c1".into()])).unwrap().is_empty());

        // 2. 确认后写入，进入问答
        let f_global = save_user_fact(&conn, None, None, "我不吃香菜", Some("sess-1"), true).unwrap();
        let f_contact = save_user_fact(&conn, None, Some("c1"), "阿远是我大学室友", Some("sess-1"), true).unwrap();
        let prompt1 = active_user_facts_for_prompt(&conn, Some(&["c1".into()])).unwrap();
        assert!(prompt1.contains("我不吃香菜"));
        assert!(prompt1.contains("阿远是我大学室友"));

        // 3. 停用或删除后绝不进入后续问答
        toggle_user_fact(&conn, &f_contact.id, false).unwrap();
        delete_user_fact(&conn, &f_global.id).unwrap();
        let prompt2 = active_user_facts_for_prompt(&conn, Some(&["c1".into()])).unwrap();
        assert!(prompt2.is_empty());
    }

    #[test]
    fn episodes_and_dual_year_comparison_compute_exact_deltas_and_missing_snapshots() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let conn = db::connect(&paths).unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c1', '林小夏', 'private', 10)",
            [],
        )
        .unwrap();
        for i in 0..4 {
            conn.execute(
                "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) \
                 VALUES (?1, 'c1', 'u', '林小夏', ?2, ?3, 0, 'text', ?4)",
                params![
                    format!("y24_{}", i),
                    i % 2,
                    ts_local(2024, 5, 10, 20, i as u32 * 5),
                    format!("2024年一起去爬山看日出第{}条记录", i)
                ],
            )
            .unwrap();
        }
        for i in 0..7 {
            conn.execute(
                "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) \
                 VALUES (?1, 'c1', 'u', '林小夏', ?2, ?3, 0, 'text', ?4)",
                params![
                    format!("y25_{}", i),
                    i % 2,
                    ts_local(2025, 8, 12, 21, i as u32 * 5),
                    format!("2025年环湖骑行喝咖啡第{}条记录", i)
                ],
            )
            .unwrap();
        }

        let ep_count = build_episodes(&conn, false).unwrap();
        assert_eq!(ep_count, 2);
        let eps = list_episodes(&conn, &StatsFilter::default(), 10).unwrap();
        assert_eq!(eps.len(), 2);

        let cmp = compare_years(&conn, &paths, 2024, 2025, Some(&["c1".into()]), false).unwrap();
        assert_eq!(cmp.stats_a.messages, 4);
        assert_eq!(cmp.stats_b.messages, 7);
        assert_eq!(cmp.delta.messages_diff, 3);
        assert_eq!(cmp.missing_profile_years, vec![2024, 2025]);
        assert!(!cmp.highlights_a.is_empty());
        assert!(!cmp.highlights_b.is_empty());
    }
}
