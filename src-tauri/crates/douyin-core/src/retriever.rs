//! 混合检索（向量 + FTS5 关键词两路 + RRF 合并 + 时间感知 + 联系人自动识别 + Small-to-Big 上下文展开 + 精确消息检索）。

use crate::chunker::fmt_dt;
use crate::config::RetrievalConfig;
use crate::embedder::Embedder;
use crate::error::Result;
use crate::etl::{is_low_value, take_chars};
use crate::index::{dot_product, l2_normalize, KeywordStore, VectorStore};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone};
use regex::Regex;
use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

pub const CONTEXT_WEIGHT: f64 = 0.5;

fn overview_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"最近|近期|这几天|这段时间|这阵子|聊(了)?(些)?什么|聊啥|都说了|总结|概括|回顾|发生了什么")
            .unwrap()
    })
}

fn earliest_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"刚认识|最早|第一次|最初|一开始|当初|怎么认识").unwrap()
    })
}

fn pronoun_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"他|她|TA|ta|对方|那个人|这个人|咱俩|我们俩|你们俩").unwrap()
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeBias {
    #[default]
    None,
    Recent,
    Earliest,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimeIntent {
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub bias: TimeBias,
}

#[derive(Debug, Clone, Default)]
pub struct SearchOptions<'a> {
    pub conv_ids: Option<&'a [String]>,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub k: Option<usize>,
    pub context: Option<&'a str>,
    pub bias: TimeBias,
    pub extra_queries: &'a [String],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExactMessageHit {
    pub conv_id: String,
    pub contact: String,
    pub sender: String,
    pub time: String,
    pub ts: i64,
    pub text: String,
    pub mine: bool,
    pub chunk_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExactSearchResult {
    pub keyword: String,
    pub total_matches: i64,
    pub samples: Vec<ExactMessageHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactSummaryInfo {
    pub conv_id: String,
    pub name: String,
    pub msg_count: i64,
    pub first_ts: Option<i64>,
    pub last_ts: Option<i64>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct StyleContext {
    pub recent_dialogue: Vec<String>,
    pub matched_pairs: Vec<(String, String)>,
}

fn local_day_start(date: NaiveDate) -> Option<i64> {
    date.and_hms_opt(0, 0, 0)
        .and_then(|ndt| Local.from_local_datetime(&ndt).earliest())
        .map(|dt| dt.timestamp())
}

fn local_day_end(date: NaiveDate) -> Option<i64> {
    date.and_hms_opt(23, 59, 59)
        .and_then(|ndt| Local.from_local_datetime(&ndt).latest())
        .map(|dt| dt.timestamp())
}

fn month_bounds(year: i32, month: u32) -> Option<(i64, i64)> {
    let start_d = NaiveDate::from_ymd_opt(year, month, 1)?;
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next_d = NaiveDate::from_ymd_opt(ny, nm, 1)?;
    let end_d = next_d.pred_opt()?;
    Some((local_day_start(start_d)?, local_day_end(end_d)?))
}

fn season_bounds(year: i32, season: &str) -> Option<(i64, i64)> {
    match season {
        "春" => {
            let (s, _) = month_bounds(year, 3)?;
            let (_, e) = month_bounds(year, 5)?;
            Some((s, e))
        }
        "夏" => {
            let (s, _) = month_bounds(year, 6)?;
            let (_, e) = month_bounds(year, 8)?;
            Some((s, e))
        }
        "秋" => {
            let (s, _) = month_bounds(year, 9)?;
            let (_, e) = month_bounds(year, 11)?;
            Some((s, e))
        }
        "冬" => {
            let (s, _) = month_bounds(year, 12)?;
            let (_, e) = month_bounds(year + 1, 2)?;
            Some((s, e))
        }
        _ => None,
    }
}

/// 解析 `YYYY-MM-DD` 或 `YYYY-MM` 日期字符串为本地时间戳（供工具调用参数使用）。
pub fn parse_iso_date(s: &str, end_of_day: bool) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        return if end_of_day {
            local_day_end(d)
        } else {
            local_day_start(d)
        };
    }
    let parts: Vec<&str> = t.split('-').collect();
    if parts.len() == 2 {
        let y: i32 = parts[0].parse().ok()?;
        let m: u32 = parts[1].parse().ok()?;
        let (s_ts, e_ts) = month_bounds(y, m)?;
        return Some(if end_of_day { e_ts } else { s_ts });
    }
    if parts.len() == 1 && parts[0].len() == 4 {
        let y: i32 = parts[0].parse().ok()?;
        let (s_ts, _) = month_bounds(y, 1)?;
        let (_, e_ts) = month_bounds(y, 12)?;
        return Some(if end_of_day { e_ts } else { s_ts });
    }
    None
}

/// 从自然语言中文问句中抽取时间范围与时间偏置（不破坏显式 UI 筛选）。
pub fn extract_time_intent(question: &str, now: DateTime<Local>) -> TimeIntent {
    static YM_RE: OnceLock<Regex> = OnceLock::new();
    static Y_SEASON_RE: OnceLock<Regex> = OnceLock::new();
    static Y_ONLY_RE: OnceLock<Regex> = OnceLock::new();
    static REL_Y_M_RE: OnceLock<Regex> = OnceLock::new();
    static REL_Y_SEASON_RE: OnceLock<Regex> = OnceLock::new();
    static N_DAYS_RE: OnceLock<Regex> = OnceLock::new();
    static N_MONTHS_RE: OnceLock<Regex> = OnceLock::new();

    let ym_re = YM_RE.get_or_init(|| Regex::new(r"(20\d{2})\s*年\s*(\d{1,2})\s*月").unwrap());
    let y_season_re = Y_SEASON_RE.get_or_init(|| Regex::new(r"(20\d{2})\s*年\s*([春夏秋冬])").unwrap());
    let y_only_re = Y_ONLY_RE.get_or_init(|| Regex::new(r"(20\d{2})\s*年").unwrap());
    let rel_ym_re = REL_Y_M_RE.get_or_init(|| Regex::new(r"(今年|去年|前年)\s*(\d{1,2})\s*月").unwrap());
    let rel_ys_re = REL_Y_SEASON_RE.get_or_init(|| Regex::new(r"(今年|去年|前年)\s*([春夏秋冬])").unwrap());
    let n_days_re = N_DAYS_RE.get_or_init(|| Regex::new(r"(?:最近|近|这|过去)\s*(\d{1,3})\s*天").unwrap());
    let n_months_re = N_MONTHS_RE.get_or_init(|| Regex::new(r"(?:最近|近|这|过去)\s*(\d{1,2})\s*个月").unwrap());

    let today = now.date_naive();
    let cur_year = today.year();

    // 跨时期变化/对比问句（例如「以前熬夜到几点，今年体检后作息怎么改的」）：不施加单一年度硬过滤，保留前后两段记忆
    let has_past_anchor = ["以前", "之前", "原来", "当初", "刚开始", "最早", "从前"]
        .iter()
        .any(|w| question.contains(w));
    let has_shift_marker = ["后来", "现在", "如今", "今年", "变化", "转变", "怎么改", "变成", "对比"]
        .iter()
        .any(|w| question.contains(w));
    if has_past_anchor && has_shift_marker {
        return TimeIntent {
            since: None,
            until: None,
            bias: TimeBias::None,
        };
    }

    let bias = if earliest_re().is_match(question) || (has_past_anchor && !has_shift_marker) {
        TimeBias::Earliest
    } else if overview_re().is_match(question)
        || question.contains("今天")
        || question.contains("昨天")
        || question.contains("最近")
        || question.contains("这阵子")
        || question.contains("近来")
        || question.contains("这个月")
        || question.contains("本月")
    {
        TimeBias::Recent
    } else {
        TimeBias::None
    };

    if let Some(c) = ym_re.captures(question) {
        if let (Ok(y), Ok(m)) = (c[1].parse::<i32>(), c[2].parse::<u32>()) {
            if let Some((s, e)) = month_bounds(y, m) {
                return TimeIntent { since: Some(s), until: Some(e), bias };
            }
        }
    }
    if let Some(c) = y_season_re.captures(question) {
        if let Ok(y) = c[1].parse::<i32>() {
            if let Some((s, e)) = season_bounds(y, &c[2]) {
                return TimeIntent { since: Some(s), until: Some(e), bias };
            }
        }
    }
    if let Some(c) = rel_ym_re.captures(question) {
        let y = match &c[1] {
            "今年" => cur_year,
            "去年" => cur_year - 1,
            "前年" => cur_year - 2,
            _ => cur_year,
        };
        if let Ok(m) = c[2].parse::<u32>() {
            if let Some((s, e)) = month_bounds(y, m) {
                return TimeIntent { since: Some(s), until: Some(e), bias };
            }
        }
    }
    if let Some(c) = rel_ys_re.captures(question) {
        let y = match &c[1] {
            "今年" => cur_year,
            "去年" => cur_year - 1,
            "前年" => cur_year - 2,
            _ => cur_year,
        };
        if let Some((s, e)) = season_bounds(y, &c[2]) {
            return TimeIntent { since: Some(s), until: Some(e), bias };
        }
    }
    if let Some(c) = y_only_re.captures(question) {
        if let Ok(y) = c[1].parse::<i32>() {
            if let (Some((s, _)), Some((_, e))) = (month_bounds(y, 1), month_bounds(y, 12)) {
                return TimeIntent { since: Some(s), until: Some(e), bias };
            }
        }
    }
    if let Some(c) = n_days_re.captures(question) {
        if let Ok(n) = c[1].parse::<i64>() {
            let n = n.clamp(1, 365);
            let start_d = today - Duration::days(n - 1);
            return TimeIntent {
                since: local_day_start(start_d),
                until: local_day_end(today),
                bias: TimeBias::Recent,
            };
        }
    }
    if let Some(c) = n_months_re.captures(question) {
        if let Ok(n) = c[1].parse::<i64>() {
            let n = n.clamp(1, 24);
            let start_d = today - Duration::days(n * 30);
            return TimeIntent {
                since: local_day_start(start_d),
                until: local_day_end(today),
                bias: TimeBias::Recent,
            };
        }
    }

    if question.contains("今天") || question.contains("今日") {
        return TimeIntent {
            since: local_day_start(today),
            until: local_day_end(today),
            bias: TimeBias::Recent,
        };
    }
    if question.contains("昨天") || question.contains("昨日") {
        let d = today - Duration::days(1);
        return TimeIntent {
            since: local_day_start(d),
            until: local_day_end(d),
            bias: TimeBias::Recent,
        };
    }
    if question.contains("前天") {
        let d = today - Duration::days(2);
        return TimeIntent {
            since: local_day_start(d),
            until: local_day_end(d),
            bias: TimeBias::Recent,
        };
    }
    if question.contains("这周") || question.contains("本周") {
        let days_from_mon = today.weekday().num_days_from_monday() as i64;
        let mon = today - Duration::days(days_from_mon);
        return TimeIntent {
            since: local_day_start(mon),
            until: local_day_end(today),
            bias: TimeBias::Recent,
        };
    }
    if question.contains("上周") {
        let days_from_mon = today.weekday().num_days_from_monday() as i64;
        let last_mon = today - Duration::days(days_from_mon + 7);
        let last_sun = last_mon + Duration::days(6);
        return TimeIntent {
            since: local_day_start(last_mon),
            until: local_day_end(last_sun),
            bias,
        };
    }
    if question.contains("这个月") || question.contains("本月") {
        if let Some((s, _)) = month_bounds(cur_year, today.month()) {
            return TimeIntent {
                since: Some(s),
                until: local_day_end(today),
                bias: TimeBias::Recent,
            };
        }
    }
    if question.contains("上个月") || question.contains("上月") {
        let (py, pm) = if today.month() == 1 {
            (cur_year - 1, 12)
        } else {
            (cur_year, today.month() - 1)
        };
        if let Some((s, e)) = month_bounds(py, pm) {
            return TimeIntent { since: Some(s), until: Some(e), bias };
        }
    }
    if question.contains("去年") {
        if let (Some((s, _)), Some((_, e))) = (month_bounds(cur_year - 1, 1), month_bounds(cur_year - 1, 12)) {
            return TimeIntent { since: Some(s), until: Some(e), bias };
        }
    }
    if question.contains("前年") {
        if let (Some((s, _)), Some((_, e))) = (month_bounds(cur_year - 2, 1), month_bounds(cur_year - 2, 12)) {
            return TimeIntent { since: Some(s), until: Some(e), bias };
        }
    }
    if question.contains("今年") {
        if let (Some((s, _)), Some((_, e))) = (month_bounds(cur_year, 1), month_bounds(cur_year, 12)) {
            return TimeIntent { since: Some(s), until: Some(e), bias };
        }
    }

    TimeIntent { since: None, until: None, bias }
}

pub fn has_person_pronoun(text: &str) -> bool {
    pronoun_re().is_match(text)
}

pub fn wants_earliest(question: &str) -> bool {
    earliest_re().is_match(question)
}

/// 自动识别问句中自然提及的联系人（最长名称优先，跳过单字以免误伤常见汉字）。
pub fn detect_contacts_in_text(
    conn: &Connection,
    text: &str,
    include_groups: bool,
) -> Result<Vec<(String, String)>> {
    let sql = if include_groups {
        "SELECT id, name FROM conversations ORDER BY msg_count DESC"
    } else {
        "SELECT id, name FROM conversations WHERE type != 'group' ORDER BY msg_count DESC"
    };
    let mut stmt = conn.prepare(sql)?;
    let mut rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;

    // 长名称优先匹配，避免「小王」抢先吞掉「小王同学」
    rows.sort_by(|a, b| {
        b.1.chars()
            .count()
            .cmp(&a.1.chars().count())
            .then_with(|| a.0.cmp(&b.0))
    });

    let lower_text = text.to_lowercase();
    let mut matched = Vec::new();
    let mut matched_names: Vec<String> = Vec::new();
    for (id, name) in rows {
        let trimmed = name.trim();
        let char_len = trimmed.chars().count();
        if char_len < 2 {
            continue;
        }
        let lower_name = trimmed.to_lowercase();
        if lower_text.contains(&lower_name) {
            // 避免已被更长名字覆盖的子串重复命中（如同时有「小王同学」和「小王」时，若原文只出现「小王同学」则不再拉入「小王」）
            let subsumed = matched_names
                .iter()
                .any(|m| m.contains(&lower_name) && lower_text.matches(&lower_name).count() <= lower_text.matches(m.as_str()).count());
            if !subsumed {
                matched_names.push(lower_name);
                matched.push((id, name));
            }
        }
    }
    Ok(matched)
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
    pub msg_id: String,
    pub conv_id: String,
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

pub fn earliest(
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
    sql.push_str(" ORDER BY start_ts ASC LIMIT ?");
    args.push(SqlValue::Integer(n as i64));

    let mut stmt = conn.prepare(&sql)?;
    let hits: Vec<Hit> = stmt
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
    Ok(hits)
}

/// 增强版混合检索：支持多查询扩展、纯向量低分噪声裁剪与时间偏置（最近/最早）。
pub fn search_enhanced(
    conn: &Connection,
    embedder: &dyn Embedder,
    query: &str,
    cfg: &RetrievalConfig,
    opts: &SearchOptions<'_>,
) -> Result<Vec<Hit>> {
    let allowed = allowed_chunks(conn, opts.conv_ids, opts.since, opts.until)?;
    if allowed.as_ref().is_some_and(|a| a.is_empty()) {
        return Ok(Vec::new());
    }
    let vectors = VectorStore::new(conn);
    let keywords = KeywordStore::new(conn);

    let mut queries: Vec<(String, f64)> = vec![(query.to_string(), 1.0)];
    if let Some(ctx) = opts.context {
        if !ctx.is_empty() && ctx != query {
            queries.push((format!("{} {}", ctx, query), CONTEXT_WEIGHT));
        }
    }
    for eq in opts.extra_queries {
        let trimmed = eq.trim();
        if !trimmed.is_empty() && trimmed != query {
            queries.push((trimmed.to_string(), 0.75));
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
    let mut best_vec_score: HashMap<String, f32> = HashMap::new();
    let mut kw_matched: HashSet<String> = HashSet::new();

    for (q, w) in &queries {
        if has_vectors {
            let qvec = embedder.embed_query(q)?;
            let vhits = vectors.search(&qvec, cfg.vector_k, allowed.as_ref())?;
            for (cid, sc) in &vhits {
                best_vec_score
                    .entry(cid.clone())
                    .and_modify(|e| {
                        if *sc > *e {
                            *e = *sc;
                        }
                    })
                    .or_insert(*sc);
            }
            rankings.push(vhits.into_iter().map(|(cid, _)| cid).collect());
            weights.push(*w);
        }
        let khits = keywords.search(q, cfg.keyword_k, allowed.as_ref())?;
        for (cid, _) in &khits {
            kw_matched.insert(cid.clone());
        }
        rankings.push(khits.into_iter().map(|(cid, _)| cid).collect());
        weights.push(*w);
    }

    let mut scores = rrf(&rankings, cfg.rrf_k, Some(&weights));
    if scores.is_empty() {
        return Ok(Vec::new());
    }

    // 时间感知排序偏置：近期问法引入指数时间衰减，历史/早期问法偏向早期记录
    if opts.bias != TimeBias::None && scores.len() > 1 {
        let all_ids: Vec<String> = scores.keys().cloned().collect();
        let meta_hits = load_hits(conn, &all_ids, None)?;
        let max_score = scores.values().copied().fold(0.0f64, f64::max);
        if max_score > 0.0 && meta_hits.len() > 1 {
            let min_ts = meta_hits.iter().map(|h| h.start_ts).min().unwrap_or(0);
            let max_ts = meta_hits.iter().map(|h| h.end_ts).max().unwrap_or(min_ts);
            let span = (max_ts - min_ts).max(1) as f64;
            for h in meta_hits {
                let weight = match opts.bias {
                    TimeBias::Recent => {
                        let age_days = ((max_ts - h.end_ts).max(0) as f64) / 86400.0;
                        (-age_days / 90.0).exp()
                    }
                    TimeBias::Earliest => (max_ts - h.start_ts) as f64 / span,
                    TimeBias::None => 0.0,
                };
                if let Some(sc) = scores.get_mut(&h.chunk_id) {
                    *sc += max_score * 0.15 * weight;
                }
            }
        }
    }

    let mut ranked: Vec<(String, f64)> = scores.iter().map(|(k, &v)| (k.clone(), v)).collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    // 噪声裁剪：若纯向量命中分数过低且无关键词命中，则丢弃（但至少保留前 2 条兜底）
    let min_v = cfg.min_vector_score;
    let mut kept = Vec::new();
    let limit = opts.k.unwrap_or(cfg.final_k);
    for (idx, (cid, _)) in ranked.into_iter().enumerate() {
        let has_kw = kw_matched.contains(&cid);
        let vscore = best_vec_score.get(&cid).copied().unwrap_or(0.0);
        if idx < 2 || has_kw || vscore >= min_v {
            kept.push(cid);
            if kept.len() >= limit {
                break;
            }
        }
    }
    load_hits(conn, &kept, Some(&scores))
}

/// Small-to-Big：在保留 `chunk_id` 不变的前提下，为命中切片补齐同会话 60 分钟内的前后相邻消息，避免 400 字截断语义。
pub fn enrich_hits(
    conn: &Connection,
    hits: Vec<Hit>,
    expand_messages: usize,
    max_enriched_chars: usize,
) -> Result<Vec<Hit>> {
    if expand_messages == 0 || hits.is_empty() {
        return Ok(hits);
    }
    const ADJACENT_GAP_SECS: i64 = 60 * 60;
    let mut prev_stmt = conn.prepare(
        "SELECT ts, is_me, sender_name, content FROM messages \
         WHERE conv_id = ?1 AND ts < ?2 AND ts >= ?3 ORDER BY ts DESC, id DESC LIMIT ?4",
    )?;
    let mut next_stmt = conn.prepare(
        "SELECT ts, is_me, sender_name, content FROM messages \
         WHERE conv_id = ?1 AND ts > ?2 AND ts <= ?3 ORDER BY ts ASC, id ASC LIMIT ?4",
    )?;

    // 记录已有切片覆盖的时间区间，避免相邻命中重复拼接同一批消息
    let ranges: Vec<(String, i64, i64)> = hits
        .iter()
        .map(|h| (h.conv_id.clone(), h.start_ts, h.end_ts))
        .collect();

    let mut out = Vec::with_capacity(hits.len());
    for (i, mut h) in hits.into_iter().enumerate() {
        if h.text.chars().count() >= max_enriched_chars {
            out.push(h);
            continue;
        }
        let min_prev_ts = h.start_ts - ADJACENT_GAP_SECS;
        let max_next_ts = h.end_ts + ADJACENT_GAP_SECS;

        let mut prev_lines: Vec<String> = prev_stmt
            .query_map(
                params![h.conv_id, h.start_ts, min_prev_ts, expand_messages as i64],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|(ts, _, _, _)| {
                !ranges
                    .iter()
                    .enumerate()
                    .any(|(j, (cid, s, e))| j != i && cid == &h.conv_id && *ts >= *s && *ts <= *e)
            })
            .map(|(ts, is_me, sname, content)| {
                let speaker = if is_me != 0 {
                    "我".to_string()
                } else {
                    sname.filter(|s| !s.is_empty()).unwrap_or_else(|| h.contact.clone())
                };
                format!("{} {}: {}", fmt_dt(ts, "%m-%d %H:%M"), speaker, take_chars(&content, 120))
            })
            .collect();
        prev_lines.reverse();

        let next_lines: Vec<String> = next_stmt
            .query_map(
                params![h.conv_id, h.end_ts, max_next_ts, expand_messages as i64],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|(ts, _, _, _)| {
                !ranges
                    .iter()
                    .enumerate()
                    .any(|(j, (cid, s, e))| j != i && cid == &h.conv_id && *ts >= *s && *ts <= *e)
            })
            .map(|(ts, is_me, sname, content)| {
                let speaker = if is_me != 0 {
                    "我".to_string()
                } else {
                    sname.filter(|s| !s.is_empty()).unwrap_or_else(|| h.contact.clone())
                };
                format!("{} {}: {}", fmt_dt(ts, "%m-%d %H:%M"), speaker, take_chars(&content, 120))
            })
            .collect();

        if !prev_lines.is_empty() || !next_lines.is_empty() {
            let mut assembled = String::new();
            if !prev_lines.is_empty() {
                assembled.push_str("（前文）\n");
                assembled.push_str(&prev_lines.join("\n"));
                assembled.push_str("\n---\n");
            }
            assembled.push_str(&h.text);
            if !next_lines.is_empty() {
                assembled.push_str("\n---\n（后文）\n");
                assembled.push_str(&next_lines.join("\n"));
            }
            h.text = take_chars(&assembled, max_enriched_chars);
        }
        out.push(h);
    }
    Ok(out)
}

/// 精确消息检索与计数（解决「提过几次某词」「找包含某确切词的消息」）。
pub fn search_exact_messages(
    conn: &Connection,
    keyword: &str,
    conv_ids: Option<&[String]>,
    since: Option<i64>,
    until: Option<i64>,
    include_groups: bool,
    limit: usize,
) -> Result<ExactSearchResult> {
    let kw = keyword.trim();
    if kw.is_empty() {
        return Ok(ExactSearchResult::default());
    }

    let mut where_sql = String::from("WHERE m.content LIKE ? ESCAPE '\\'");
    let escaped = kw
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let mut args: Vec<SqlValue> = vec![SqlValue::Text(format!("%{}%", escaped))];

    if !include_groups {
        where_sql.push_str(" AND c.type != 'group'");
    }
    if let Some(cids) = conv_ids {
        if cids.is_empty() {
            return Ok(ExactSearchResult {
                keyword: kw.to_string(),
                total_matches: 0,
                samples: vec![],
            });
        }
        let ph = vec!["?"; cids.len()].join(",");
        where_sql.push_str(&format!(" AND m.conv_id IN ({})", ph));
        for id in cids {
            args.push(SqlValue::Text(id.clone()));
        }
    }
    if let Some(s) = since {
        where_sql.push_str(" AND m.ts >= ?");
        args.push(SqlValue::Integer(s));
    }
    if let Some(u) = until {
        where_sql.push_str(" AND m.ts <= ?");
        args.push(SqlValue::Integer(u));
    }

    let count_sql = format!(
        "SELECT COUNT(*) FROM messages m JOIN conversations c ON c.id = m.conv_id {}",
        where_sql
    );
    let total_matches: i64 = conn.query_row(
        &count_sql,
        rusqlite::params_from_iter(args.iter()),
        |r| r.get(0),
    )?;

    if total_matches == 0 {
        return Ok(ExactSearchResult {
            keyword: kw.to_string(),
            total_matches: 0,
            samples: vec![],
        });
    }

    let mut sample_args = args.clone();
    sample_args.push(SqlValue::Integer(limit.clamp(1, 30) as i64));
    let sample_sql = format!(
        "SELECT m.conv_id, c.name, m.ts, m.is_me, m.sender_name, m.content
         FROM messages m JOIN conversations c ON c.id = m.conv_id
         {} ORDER BY m.ts DESC LIMIT ?",
        where_sql
    );
    let mut stmt = conn.prepare(&sample_sql)?;
    let rows: Vec<(String, String, i64, i64, Option<String>, String)> = stmt
        .query_map(rusqlite::params_from_iter(sample_args.iter()), |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<std::result::Result<_, _>>()?;

    let mut chunk_stmt = conn.prepare(
        "SELECT id FROM chunks WHERE conv_id = ?1 AND start_ts <= ?2 AND end_ts >= ?2 LIMIT 1",
    )?;
    let mut samples = Vec::with_capacity(rows.len());
    for (conv_id, contact, ts, is_me, sname, content) in rows.into_iter().rev() {
        let chunk_id: Option<String> = chunk_stmt
            .query_row(params![conv_id, ts], |r| r.get(0))
            .optional()?;
        let mine = is_me != 0;
        let sender = if mine {
            "我".to_string()
        } else {
            sname.filter(|s| !s.is_empty()).unwrap_or_else(|| contact.clone())
        };
        samples.push(ExactMessageHit {
            conv_id,
            contact,
            sender,
            time: fmt_dt(ts, "%Y-%m-%d %H:%M"),
            ts,
            text: take_chars(&content, 160),
            mine,
            chunk_id,
        });
    }

    Ok(ExactSearchResult {
        keyword: kw.to_string(),
        total_matches,
        samples,
    })
}

/// 读取 SQLite 中已缓存的联系人关系摘要（`conv_summaries` 中由 `profiler.rs` 生成的 `contact:*` 或窗口摘要）。
pub fn load_contact_summaries(
    conn: &Connection,
    conv_ids: &[String],
) -> Result<Vec<ContactSummaryInfo>> {
    if conv_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut conv_stmt = conn.prepare(
        "SELECT name, msg_count, first_ts, last_ts FROM conversations WHERE id = ?1",
    )?;
    let mut contact_sum_stmt = conn.prepare(
        "SELECT summary FROM conv_summaries \
         WHERE conv_id = ?1 AND window_hash LIKE 'contact:%' \
         ORDER BY created_at DESC LIMIT 1",
    )?;
    let mut win_sum_stmt = conn.prepare(
        "SELECT summary FROM conv_summaries \
         WHERE conv_id = ?1 AND window_hash NOT LIKE 'contact:%' \
         ORDER BY created_at DESC LIMIT 3",
    )?;

    let mut out = Vec::new();
    for cid in conv_ids {
        let Some((name, msg_count, first_ts, last_ts)) = conv_stmt
            .query_row(params![cid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            })
            .optional()?
        else {
            continue;
        };

        let mut summary: Option<String> = contact_sum_stmt
            .query_row(params![cid], |r| r.get(0))
            .optional()?;
        if summary.is_none() {
            let wins: Vec<String> = win_sum_stmt
                .query_map(params![cid], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            if !wins.is_empty() {
                summary = Some(wins.join("\n"));
            }
        }
        out.push(ContactSummaryInfo {
            conv_id: cid.clone(),
            name,
            msg_count,
            first_ts,
            last_ts,
            summary,
        });
    }
    Ok(out)
}

/// 查询库里最新一条消息的时间戳（用于告知大模型本地数据的截止日期）。
pub fn latest_message_ts(conn: &Connection, include_groups: bool) -> Result<Option<i64>> {
    let sql = if include_groups {
        "SELECT MAX(ts) FROM messages"
    } else {
        "SELECT MAX(m.ts) FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE c.type != 'group'"
    };
    let ts: Option<i64> = conn.query_row(sql, [], |r| r.get(0))?;
    Ok(ts)
}

/// 为「按我的语气回复」构建高质量样本：最近真实双人对话 + 与对方来话语义最相似的 `(对方说 → 我回)` 历史对话对。
pub fn load_style_context(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    conv_ids: &[String],
    incoming_text: &str,
    max_pairs: usize,
) -> Result<StyleContext> {
    let mut ctx = StyleContext::default();
    let max_pairs = max_pairs.clamp(4, 24);

    // 1. 拉取目标会话最近 400 条文本/语音/表情消息，构建最近对话背景与候选「对方→我」问答对
    let rows: Vec<(i64, bool, String, String)> = if conv_ids.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT m.ts, m.is_me, COALESCE(NULLIF(m.sender_name, ''), c.name), m.content
             FROM messages m JOIN conversations c ON c.id = m.conv_id
             WHERE m.kind IN ('text', 'voice', 'emoji')
             ORDER BY m.ts DESC, m.id DESC LIMIT 400",
        )?;
        let out: Vec<(i64, bool, String, String)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<std::result::Result<_, _>>()?;
        out
    } else {
        let ph = vec!["?"; conv_ids.len()].join(",");
        let sql = format!(
            "SELECT m.ts, m.is_me, COALESCE(NULLIF(m.sender_name, ''), c.name), m.content
             FROM messages m JOIN conversations c ON c.id = m.conv_id
             WHERE m.conv_id IN ({}) AND m.kind IN ('text', 'voice', 'emoji')
             ORDER BY m.ts DESC, m.id DESC LIMIT 400",
            ph
        );
        let mut stmt = conn.prepare(&sql)?;
        let out: Vec<(i64, bool, String, String)> = stmt
            .query_map(rusqlite::params_from_iter(conv_ids.iter()), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<std::result::Result<_, _>>()?;
        out
    };

    if rows.is_empty() {
        return Ok(ctx);
    }

    let ordered: Vec<(i64, bool, String, String)> = rows.into_iter().rev().collect();

    // 最近 12 条双人对话作为当前语境
    let recent_start = ordered.len().saturating_sub(12);
    for (ts, mine, sender, content) in &ordered[recent_start..] {
        let who = if *mine { "我" } else { sender.as_str() };
        ctx.recent_dialogue.push(format!(
            "{} {}: {}",
            fmt_dt(*ts, "%m-%d %H:%M"),
            who,
            take_chars(content, 100)
        ));
    }

    // 合并连续同说话人消息（2 分钟内），抽取 30 分钟内的「对方 → 我」问答对
    let mut turns: Vec<(i64, i64, bool, String)> = Vec::new();
    for (ts, mine, _, content) in &ordered {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(last) = turns.last_mut() {
            if last.2 == *mine && *ts - last.1 <= 120 && last.3.chars().count() < 120 {
                last.1 = *ts;
                last.3.push(' ');
                last.3.push_str(trimmed);
                continue;
            }
        }
        turns.push((*ts, *ts, *mine, trimmed.to_string()));
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    for win in turns.windows(2) {
        let (t1, t2) = (&win[0], &win[1]);
        if !t1.2 && t2.2 && (t2.0 - t1.1) <= 30 * 60 {
            let reply = t2.3.trim();
            // 过滤掉无信息量的纯敷衍单字，但保留带情绪/表情或稍长的真实口语
            if is_low_value(reply) && reply.chars().count() <= 3 && !reply.contains('[') {
                continue;
            }
            pairs.push((take_chars(&t1.3, 80), take_chars(reply, 100)));
        }
    }

    if pairs.is_empty() {
        // 兜底：若没有成对对话，回退到我发出的非水话消息
        let my_msgs: Vec<String> = ordered
            .iter()
            .rev()
            .filter(|(_, mine, _, c)| *mine && (!is_low_value(c) || c.contains('[')))
            .take(max_pairs)
            .map(|(_, _, _, c)| take_chars(c, 80))
            .collect();
        for m in my_msgs.into_iter().rev() {
            ctx.matched_pairs.push((String::new(), m));
        }
        return Ok(ctx);
    }

    // 若有可用本地 Embedder 且候选较多，用向量挑与对方当前来话最相似的历史场景 + 若干最近样本
    if pairs.len() > max_pairs {
        let mut picked_indices: Vec<usize> = Vec::new();
        let mut used: HashSet<usize> = HashSet::new();

        if let Some(emb) = embedder.filter(|e| !e.is_remote()) {
            if !incoming_text.trim().is_empty() {
                // 限制最多向量化最近 60 组对方话语，确保毫秒级返回
                let start = pairs.len().saturating_sub(60);
                let prompts: Vec<String> = pairs[start..].iter().map(|(q, _)| q.clone()).collect();
                if let (Ok(qvec), Ok(pvecs)) = (
                    emb.embed_query(incoming_text),
                    emb.embed_documents(&prompts, None),
                ) {
                    let qn = l2_normalize(&qvec);
                    let mut scored: Vec<(usize, f32)> = pvecs
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            let vn = l2_normalize(v);
                            let sc = if vn.len() == qn.len() {
                                dot_product(&qn, &vn)
                            } else {
                                0.0
                            };
                            (start + i, sc)
                        })
                        .collect();
                    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
                    let sim_quota = (max_pairs * 2) / 3;
                    for (idx, _) in scored.into_iter().take(sim_quota) {
                        if used.insert(idx) {
                            picked_indices.push(idx);
                        }
                    }
                }
            }
        }

        // 其余配额补最近真实样本，保持当前说话习惯
        for idx in (0..pairs.len()).rev() {
            if picked_indices.len() >= max_pairs {
                break;
            }
            if used.insert(idx) {
                picked_indices.push(idx);
            }
        }
        picked_indices.sort_unstable();
        ctx.matched_pairs = picked_indices
            .into_iter()
            .map(|i| pairs[i].clone())
            .collect();
    } else {
        ctx.matched_pairs = pairs;
    }

    Ok(ctx)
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

    let to_msg = |msg_id: String, ts: i64, is_me: i64, sender_name: Option<String>, content: String, hit: bool| {
        let mine = is_me != 0;
        let sender = if mine {
            "我".to_string()
        } else {
            sender_name
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| contact.clone())
        };
        ContextMessage {
            msg_id,
            conv_id: conv_id.clone(),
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
            "SELECT ts, is_me, sender_name, content, id FROM messages \
             WHERE conv_id = ?1 AND ts < ?2 ORDER BY ts DESC, id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![conv_id, start_ts, before as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for r in rows {
            let (ts, is_me, sname, content, msg_id) = r?;
            prev_msgs.push(to_msg(msg_id,ts, is_me, sname, content, false));
        }
        prev_msgs.reverse();
    }

    // 命中块内消息
    let mut hit_msgs = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT ts, is_me, sender_name, content, id FROM messages \
             WHERE conv_id = ?1 AND ts >= ?2 AND ts <= ?3 ORDER BY ts ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![conv_id, start_ts, end_ts], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for r in rows {
            let (ts, is_me, sname, content, msg_id) = r?;
            hit_msgs.push(to_msg(msg_id,ts, is_me, sname, content, true));
        }
    }

    // 后文
    let mut next_msgs = Vec::new();
    if after > 0 {
        let mut stmt = conn.prepare(
            "SELECT ts, is_me, sender_name, content, id FROM messages \
             WHERE conv_id = ?1 AND ts > ?2 ORDER BY ts ASC, id ASC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![conv_id, end_ts, after as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for r in rows {
            let (ts, is_me, sname, content, msg_id) = r?;
            next_msgs.push(to_msg(msg_id,ts, is_me, sname, content, false));
        }
    }

    let mut out = Vec::with_capacity(prev_msgs.len() + hit_msgs.len() + next_msgs.len());
    out.extend(prev_msgs);
    out.extend(hit_msgs);
    out.extend(next_msgs);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[test]
    fn extract_time_intent_parses_chinese_dates_seasons_and_bias() {
        let now = Local.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap();

        let ym = extract_time_intent("2025年3月我们聊了啥", now);
        assert!(ym.since.is_some() && ym.until.is_some());
        assert_eq!(fmt_dt(ym.since.unwrap(), "%Y-%m-%d"), "2025-03-01");
        assert_eq!(fmt_dt(ym.until.unwrap(), "%Y-%m-%d"), "2025-03-31");

        let season = extract_time_intent("去年夏天我和小王去哪玩了", now);
        assert_eq!(fmt_dt(season.since.unwrap(), "%Y-%m-%d"), "2025-06-01");
        assert_eq!(fmt_dt(season.until.unwrap(), "%Y-%m-%d"), "2025-08-31");

        let yest = extract_time_intent("昨天他说了什么", now);
        assert_eq!(fmt_dt(yest.since.unwrap(), "%Y-%m-%d"), "2026-06-14");
        assert_eq!(yest.bias, TimeBias::Recent);

        let recent_q = extract_time_intent("最近都在聊啥", now);
        assert!(recent_q.since.is_none());
        assert_eq!(recent_q.bias, TimeBias::Recent);

        let lately_q = extract_time_intent("这阵子我们约了什么", now);
        assert_eq!(lately_q.bias, TimeBias::Recent);

        let past_q = extract_time_intent("以前我们聊过什么电影", now);
        assert_eq!(past_q.bias, TimeBias::Earliest);

        let earliest_q = extract_time_intent("我们刚认识那会儿聊了什么", now);
        assert!(earliest_q.since.is_none());
        assert_eq!(earliest_q.bias, TimeBias::Earliest);

        let iso_s = parse_iso_date("2025-07-05", false).unwrap();
        let iso_e = parse_iso_date("2025-07", true).unwrap();
        assert_eq!(fmt_dt(iso_s, "%Y-%m-%d"), "2025-07-05");
        assert_eq!(fmt_dt(iso_e, "%Y-%m-%d"), "2025-07-31");
    }

    #[test]
    fn detect_contacts_prefers_longest_and_skips_single_char() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute(
            "INSERT INTO conversations (id, name, type, msg_count) VALUES
             ('c1', '小王', 'private', 100),
             ('c2', '小王同学', 'private', 20),
             ('c3', '一', 'private', 50)",
            [],
        )
        .unwrap();

        let m1 = detect_contacts_in_text(&conn, "我昨天跟小王同学聊了一会儿", false).unwrap();
        assert_eq!(m1.len(), 1);
        assert_eq!(m1[0].0, "c2");

        let m2 = detect_contacts_in_text(&conn, "小王最近怎么样", false).unwrap();
        assert_eq!(m2.len(), 1);
        assert_eq!(m2[0].0, "c1");
    }

    #[test]
    fn exact_search_and_enrich_hits_work() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute(
            "INSERT INTO conversations (id, name, type, msg_count) VALUES ('c1', '小王', 'private', 4)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (id, conv_id, sender_name, is_me, ts, type, kind, content) VALUES
             ('m1', 'c1', '小王', 0, 1767240000, 0, 'text', '前文铺垫一下'),
             ('m2', 'c1', '我', 1, 1767240100, 0, 'text', '去成都吃火锅吧'),
             ('m3', 'c1', '小王', 0, 1767240200, 0, 'text', '行，火锅必须微辣'),
             ('m4', 'c1', '我', 1, 1767240300, 0, 'text', '后文补充时间')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunks (id, conv_id, contact, is_group, start_ts, end_ts, msg_count, text)
             VALUES ('ck1', 'c1', '小王', 0, 1767240100, 1767240200, 2, '命中主体')",
            [],
        )
        .unwrap();

        let exact = search_exact_messages(&conn, "火锅", None, None, None, false, 10).unwrap();
        assert_eq!(exact.total_matches, 2);
        assert_eq!(exact.samples.len(), 2);
        assert_eq!(exact.samples[0].chunk_id.as_deref(), Some("ck1"));

        let enriched = enrich_hits(
            &conn,
            vec![Hit {
                chunk_id: "ck1".into(),
                score: 1.0,
                conv_id: "c1".into(),
                contact: "小王".into(),
                start_ts: 1767240100,
                end_ts: 1767240200,
                text: "命中主体".into(),
            }],
            3,
            1000,
        )
        .unwrap();
        assert_eq!(enriched[0].chunk_id, "ck1");
        assert!(enriched[0].text.contains("前文铺垫一下"));
        assert!(enriched[0].text.contains("后文补充时间"));
    }
}
