//! 精确统计引擎（与原 `core/stats.py` 逐指标一致）。
//!
//! 所有数字全部由代码确定性计算，不经过大模型。

use crate::error::Result;
use crate::etl::emoji_tokens;
use crate::loader::platform_from_conv_id;
use crate::textutil::keywords;
use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use regex::Regex;
use rusqlite::{types::Value as SqlValue, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

pub const REPLY_MAX_GAP: i64 = 12 * 3600;
pub const SILENCE_GAP: i64 = 6 * 3600;
pub const WEEKDAYS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

fn reply_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^（回复.*?」）").unwrap())
}

fn bracket_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[[^\[\]]*\]").unwrap())
}

pub fn year_range(year: i32) -> (i64, i64) {
    let start = Local
        .with_ymd_and_hms(year, 1, 1, 0, 0, 0)
        .earliest()
        .map(|d| d.timestamp())
        .unwrap_or(0);
    let end = Local
        .with_ymd_and_hms(year + 1, 1, 1, 0, 0, 0)
        .earliest()
        .map(|d| d.timestamp() - 1)
        .unwrap_or(i64::MAX);
    (start, end)
}

fn median_i64(mut xs: Vec<i64>) -> Option<i64> {
    if xs.is_empty() {
        return None;
    }
    xs.sort_unstable();
    let n = xs.len();
    if n % 2 == 1 {
        Some(xs[n / 2])
    } else {
        Some((xs[n / 2 - 1] + xs[n / 2]) / 2)
    }
}

fn longest_streak(days: &BTreeSet<NaiveDate>) -> (i64, Option<NaiveDate>) {
    let mut best = 0i64;
    let mut best_end = None;
    let mut run = 0i64;
    let mut prev: Option<NaiveDate> = None;
    for &d in days {
        if let Some(p) = prev {
            if (d - p).num_days() == 1 {
                run += 1;
            } else {
                run = 1;
            }
        } else {
            run = 1;
        }
        if run > best {
            best = run;
            best_end = Some(d);
        }
        prev = Some(d);
    }
    (best, best_end)
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

pub fn fmt_duration(seconds: Option<i64>) -> String {
    let Some(s) = seconds else {
        return "-".to_string();
    };
    if s < 60 {
        format!("{} 秒", s)
    } else if s < 3600 {
        format!("{} 分钟", s / 60)
    } else {
        format!("{:.1} 小时", s as f64 / 3600.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StatsRange {
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub year: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StatsTotals {
    pub messages: i64,
    pub mine: i64,
    pub theirs: i64,
    pub chars_mine: i64,
    pub chars_theirs: i64,
    pub active_days: i64,
    pub contacts: i64,
    pub voice: i64,
    pub emoji: i64,
    pub shares: i64,
    pub images: i64,
    pub videos: i64,
    pub first_ts: Option<i64>,
    pub last_ts: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonthlyStat {
    pub month: String,
    pub mine: i64,
    pub theirs: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusiestDay {
    pub date: String,
    pub count: i64,
    pub contact: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatestNight {
    pub time: String,
    pub date: String,
    pub contact: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactStat {
    pub name: String,
    pub conv_id: String,
    pub messages: i64,
    pub mine: i64,
    pub theirs: i64,
    pub my_ratio: f64,
    pub my_reply_median: Option<i64>,
    pub their_reply_median: Option<i64>,
    pub my_starts: i64,
    pub their_starts: i64,
    pub my_start_ratio: Option<f64>,
    pub active_days: i64,
    pub longest_streak: i64,
    pub streak_end: Option<String>,
    pub first_ts: i64,
    pub last_ts: i64,
    pub shares_sent: i64,
    pub shares_received: i64,
    /// 以下扩展字段仅供桌面端双边分析使用，跳过序列化以保持 `douyin-cli stats --json` 与 Python 黄金对拍完全一致。
    #[serde(skip_serializing, default)]
    pub is_group: bool,
    #[serde(skip_serializing, default)]
    pub chars_mine: i64,
    #[serde(skip_serializing, default)]
    pub chars_theirs: i64,
    #[serde(skip_serializing, default)]
    pub my_reply_samples: usize,
    #[serde(skip_serializing, default)]
    pub their_reply_samples: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommonShareStat {
    pub item_id: String,
    pub title: String,
    pub author: String,
    pub topic: String,
    pub count_mine: i64,
    pub count_theirs: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableContact {
    pub id: String,
    pub name: String,
    pub messages: i64,
    pub is_group: bool,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub avatar_sha: Option<String>,
    #[serde(default)]
    pub gender: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RitualMoment {
    pub time: String,
    pub date: String,
    pub contact: String,
    pub conv_id: String,
    pub msg_id: String,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RitualContactRank {
    pub conv_id: String,
    pub name: String,
    pub streak_days: i64,
    pub morning: i64,
    pub night: i64,
    pub spark: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DouyinRituals {
    pub longest_streak_days: i64,
    pub streak_start: Option<String>,
    pub streak_end: Option<String>,
    pub streak_contact: String,
    pub streak_conv_id: String,
    pub morning_count: i64,
    pub night_count: i64,
    pub spark_count: i64,
    pub earliest_morning: Option<RitualMoment>,
    pub latest_night: Option<RitualMoment>,
    pub top_contacts: Vec<RitualContactRank>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareTopicStat {
    pub topic: String,
    pub sent: i64,
    pub received: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatsReport {
    pub range: StatsRange,
    pub totals: StatsTotals,
    pub monthly: Vec<MonthlyStat>,
    pub heatmap: Vec<Vec<i64>>,
    pub hours: Vec<i64>,
    pub late_night_ratio: f64,
    pub busiest_day: Option<BusiestDay>,
    pub latest_night: Option<LatestNight>,
    pub contacts: Vec<ContactStat>,
    pub emoji_top: Vec<(String, i64)>,
    pub emoji_generic: i64,
    pub words_top: Vec<(String, i64)>,
    pub share_topics: Vec<ShareTopicStat>,
    pub share_authors_top: Vec<(String, i64)>,
    /// 双方均分享过的相同视频（仅桌面端使用，跳过序列化以保持 Python 对拍一致）。
    #[serde(skip)]
    pub common_shares: Vec<CommonShareStat>,
    #[serde(skip)]
    pub monthly_top_contacts: Vec<MonthlyLeader>,
    #[serde(skip)]
    pub most_reciprocal_contacts: Vec<ReciprocalContact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthlyLeader {
    pub month: String,
    pub conv_id: String,
    pub name: String,
    pub messages: i64,
    pub share: f64,
    pub streak: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReciprocalContact {
    pub conv_id: String,
    pub name: String,
    pub messages: i64,
    pub active_days: i64,
    pub reciprocity_score: f64,
}

type MonthlyCounts = BTreeMap<i32, BTreeMap<String, i64>>;

fn monthly_top_contacts(contacts: &[ContactStat], counts: MonthlyCounts) -> Vec<MonthlyLeader> {
    let names: HashMap<_, _> = contacts.iter().map(|c| (&c.conv_id, &c.name)).collect();
    let mut result = Vec::new();
    let mut last = (0, String::new(), 0);
    for (month, by_id) in counts {
        // 并列按会话 ID 排序，避免重名串人，跨空白月份重新计数。
        let Some((id, &messages)) = by_id.iter().min_by_key(|(_, n)| -**n) else {
            continue;
        };
        let streak = if month == last.0 + 1 && id == &last.1 {
            last.2 + 1
        } else {
            1
        };
        last = (month, id.clone(), streak);
        result.push(MonthlyLeader {
            month: format!(
                "{:04}-{:02}",
                month.div_euclid(12),
                month.rem_euclid(12) + 1
            ),
            conv_id: id.clone(),
            name: names[id].clone(),
            messages,
            share: messages as f64 / by_id.values().sum::<i64>() as f64,
            streak,
        });
    }
    result
}

fn most_reciprocal_contacts(contacts: &[ContactStat]) -> Vec<ReciprocalContact> {
    let mut result: Vec<_> = contacts
        .iter()
        .filter(|c| !c.is_group && c.messages >= 50 && c.mine > 0 && c.theirs > 0)
        .map(|c| ReciprocalContact {
            conv_id: c.conv_id.clone(),
            name: c.name.clone(),
            messages: c.messages,
            active_days: c.active_days,
            reciprocity_score: 1.0 - (c.mine - c.theirs).abs() as f64 / c.messages as f64,
        })
        .collect();
    result.sort_by(|a, b| {
        b.reciprocity_score
            .total_cmp(&a.reciprocity_score)
            .then_with(|| b.active_days.cmp(&a.active_days))
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });
    result
}

/// 仅提供本地摘要，在私密预览中按需加载原图。
pub fn top_stickers(conn: &Connection, filter: &StatsFilter) -> Result<Vec<String>> {
    if !crate::db::table_exists(conn, "media_assets")? {
        return Ok(Vec::new());
    }
    let mut sql = format!(
        "SELECT mm.media_sha256 FROM media_assets a
         JOIN message_media mm ON mm.media_sha256=a.sha256 JOIN messages m ON m.id=mm.msg_id
         JOIN conversations c ON c.id=m.conv_id WHERE ({})='sticker'",
        crate::media::MESSAGE_KIND_SQL
    );
    let mut args = Vec::new();
    append_filter_sql(conn, &mut sql, &mut args, filter)?;
    sql.push_str(" GROUP BY mm.media_sha256 ORDER BY count(*) DESC, mm.media_sha256 LIMIT 3");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, Default)]
pub struct StatsFilter {
    pub excluded_conv_ids: Vec<String>,
    pub year: Option<i32>,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub conv_ids: Option<Vec<String>>,
    pub include_groups: bool,
}

struct PerContact {
    name: String,
    conv_id: String,
    is_group: bool,
    messages: i64,
    mine: i64,
    theirs: i64,
    chars_mine: i64,
    chars_theirs: i64,
    my_replies: Vec<i64>,
    their_replies: Vec<i64>,
    my_starts: i64,
    their_starts: i64,
    days: BTreeSet<NaiveDate>,
    first_ts: i64,
    last_ts: i64,
    shares_sent: i64,
    shares_received: i64,
    prev: Option<(i64, bool)>,
}

struct CommonVideoAcc {
    title: String,
    author: String,
    topic: String,
    count_mine: i64,
    count_theirs: i64,
}

/// 统一构造 `messages JOIN conversations` 的时间、范围与群聊过滤 SQL 条件。
pub(crate) fn exclude_from_all(
    conn: &Connection,
    sql: &mut String,
    args: &mut Vec<SqlValue>,
    column: &str,
    extra: &[String],
) -> Result<()> {
    if crate::db::table_exists(conn, "excluded_conversations")? {
        sql.push_str(&format!(
            " AND {column} NOT IN (SELECT conv_id FROM excluded_conversations)"
        ));
    }
    if !extra.is_empty() {
        sql.push_str(&format!(
            " AND {column} NOT IN ({})",
            vec!["?"; extra.len()].join(",")
        ));
        args.extend(extra.iter().cloned().map(SqlValue::Text));
    }
    Ok(())
}

pub(crate) fn append_filter_sql(
    conn: &Connection,
    sql: &mut String,
    args: &mut Vec<SqlValue>,
    filter: &StatsFilter,
) -> Result<(Option<i64>, Option<i64>)> {
    let (since, until) = if let Some(y) = filter.year {
        let (s, u) = year_range(y);
        (Some(s), Some(u))
    } else {
        (filter.since, filter.until)
    };
    if !filter.include_groups {
        sql.push_str(" AND c.type != 'group'");
    }
    if let Some(s) = since {
        sql.push_str(" AND m.ts >= ?");
        args.push(SqlValue::Integer(s));
    }
    if let Some(u) = until {
        sql.push_str(" AND m.ts <= ?");
        args.push(SqlValue::Integer(u));
    }
    if let Some(cids) = &filter.conv_ids {
        let unique: BTreeSet<&str> = cids
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if unique.is_empty() {
            sql.push_str(" AND 0");
        } else {
            let ph = vec!["?"; unique.len()].join(",");
            sql.push_str(&format!(" AND m.conv_id IN ({})", ph));
            for id in unique {
                args.push(SqlValue::Text(id.to_string()));
            }
        }
    } else {
        exclude_from_all(conn, sql, args, "m.conv_id", &filter.excluded_conv_ids)?;
    }
    Ok((since, until))
}

fn top_n(map: HashMap<String, i64>, n: usize) -> Vec<(String, i64)> {
    let mut vec: Vec<(String, i64)> = map.into_iter().collect();
    vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    vec.truncate(n);
    vec
}

pub fn compute(conn: &Connection, filter: &StatsFilter) -> Result<StatsReport> {
    let mut sql = String::from(
        "SELECT m.conv_id, c.name, c.type, m.ts, m.is_me, m.kind, m.content, v.topic, v.author, m.item_id, v.title
         FROM messages m JOIN conversations c ON c.id = m.conv_id
         LEFT JOIN shared_videos v ON v.item_id = m.item_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let (since, until) = append_filter_sql(conn, &mut sql, &mut args, filter)?;
    sql.push_str(" ORDER BY m.conv_id, m.ts, m.id");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, Option<String>>(9)?,
            r.get::<_, Option<String>>(10)?,
        ))
    })?;

    let mut totals = StatsTotals::default();
    let mut leaders = MonthlyCounts::new();
    let mut monthly: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mut heatmap = vec![vec![0i64; 24]; 7];
    let mut days_all: HashMap<String, i64> = HashMap::new();
    let mut day_contact: HashMap<String, HashMap<String, i64>> = HashMap::new();
    let mut emoji_mine: HashMap<String, i64> = HashMap::new();
    let mut words_mine: HashMap<String, i64> = HashMap::new();
    let mut topics: HashMap<String, (i64, i64)> = HashMap::new();
    let mut authors_mine: HashMap<String, i64> = HashMap::new();
    let mut videos: HashSet<String> = HashSet::new();
    let mut video_sides: HashMap<String, CommonVideoAcc> = HashMap::new();
    let mut latest_night: Option<(u32, String, String, String)> = None;
    let mut per: HashMap<String, PerContact> = HashMap::new();
    let mut row_count = 0i64;

    for row in rows {
        let (
            conv_id,
            name,
            conv_type,
            ts,
            is_me_int,
            kind,
            content,
            topic,
            author,
            item_id,
            video_title,
        ) = row?;
        row_count += 1;
        let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
            continue;
        };
        let me = is_me_int != 0;

        totals.messages += 1;
        if me {
            totals.mine += 1;
        } else {
            totals.theirs += 1;
        }
        let mut msg_chars = 0i64;
        match kind.as_str() {
            "text" => {
                msg_chars = content.chars().count() as i64;
                if me {
                    totals.chars_mine += msg_chars;
                } else {
                    totals.chars_theirs += msg_chars;
                }
            }
            "voice" => totals.voice += 1,
            "emoji" => totals.emoji += 1,
            "share" => totals.shares += 1,
            "image" => totals.images += 1,
            _ => {}
        }

        let month_key = dt.format("%Y-%m").to_string();
        if conv_type != "group" {
            *leaders
                .entry(dt.year() * 12 + dt.month0() as i32)
                .or_default()
                .entry(conv_id.clone())
                .or_default() += 1;
        }
        let m_entry = monthly.entry(month_key).or_insert((0, 0));
        if me {
            m_entry.0 += 1;
        } else {
            m_entry.1 += 1;
        }

        let weekday = dt.weekday().num_days_from_monday() as usize;
        let hour = dt.hour() as usize;
        heatmap[weekday][hour] += 1;

        let day_str = dt.format("%Y-%m-%d").to_string();
        *days_all.entry(day_str.clone()).or_insert(0) += 1;
        *day_contact
            .entry(day_str)
            .or_default()
            .entry(name.clone())
            .or_insert(0) += 1;

        let c = per.entry(conv_id.clone()).or_insert_with(|| PerContact {
            name: name.clone(),
            conv_id: conv_id.clone(),
            is_group: conv_type == "group",
            messages: 0,
            mine: 0,
            theirs: 0,
            chars_mine: 0,
            chars_theirs: 0,
            my_replies: Vec::new(),
            their_replies: Vec::new(),
            my_starts: 0,
            their_starts: 0,
            days: BTreeSet::new(),
            first_ts: ts,
            last_ts: ts,
            shares_sent: 0,
            shares_received: 0,
            prev: None,
        });
        c.messages += 1;
        if me {
            c.mine += 1;
            c.chars_mine += msg_chars;
        } else {
            c.theirs += 1;
            c.chars_theirs += msg_chars;
        }
        c.days.insert(dt.date_naive());
        c.last_ts = ts;
        match c.prev {
            None => {
                if me {
                    c.my_starts += 1;
                } else {
                    c.their_starts += 1;
                }
            }
            Some((prev_ts, prev_me)) => {
                let gap = ts - prev_ts;
                if gap >= SILENCE_GAP {
                    if me {
                        c.my_starts += 1;
                    } else {
                        c.their_starts += 1;
                    }
                } else if prev_me != me && gap <= REPLY_MAX_GAP {
                    if me {
                        c.my_replies.push(gap);
                    } else {
                        c.their_replies.push(gap);
                    }
                }
            }
        }
        c.prev = Some((ts, me));

        if kind == "share" {
            if me {
                c.shares_sent += 1;
            } else {
                c.shares_received += 1;
            }
            if let Some(vid) = item_id.filter(|s| !s.is_empty()) {
                videos.insert(vid.clone());
                let fallback_title = content.split('\n').next().unwrap_or("").trim().to_string();
                let entry = video_sides.entry(vid).or_insert_with(|| CommonVideoAcc {
                    title: video_title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or(fallback_title),
                    author: author.clone().unwrap_or_default(),
                    topic: topic.clone().unwrap_or_default(),
                    count_mine: 0,
                    count_theirs: 0,
                });
                if entry.title.is_empty() {
                    if let Some(vt) = video_title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        entry.title = vt.to_string();
                    }
                }
                if entry.author.is_empty() {
                    if let Some(a) = author.as_deref().filter(|s| !s.is_empty()) {
                        entry.author = a.to_string();
                    }
                }
                if entry.topic.is_empty() {
                    if let Some(t) = topic.as_deref().filter(|s| !s.is_empty()) {
                        entry.topic = t.to_string();
                    }
                }
                if me {
                    entry.count_mine += 1;
                } else {
                    entry.count_theirs += 1;
                }
            }
            if let Some(t) = topic.filter(|s| !s.is_empty()) {
                let te = topics.entry(t).or_insert((0, 0));
                if me {
                    te.0 += 1;
                } else {
                    te.1 += 1;
                }
            }
            if me {
                if let Some(a) = author.filter(|s| !s.is_empty()) {
                    *authors_mine.entry(a).or_insert(0) += 1;
                }
            }
        }

        if me {
            if kind == "emoji" {
                for tok in emoji_tokens(&content) {
                    *emoji_mine.entry(tok).or_insert(0) += 1;
                }
            } else if kind == "text" || kind == "voice" {
                let stripped = reply_prefix_re()
                    .replace(&content, "")
                    .replace("[语音]", "");
                for tok in emoji_tokens(&stripped) {
                    *emoji_mine.entry(tok).or_insert(0) += 1;
                }
                let no_bracket = bracket_re().replace_all(&stripped, " ");
                for w in keywords(&no_bracket) {
                    *words_mine.entry(w).or_insert(0) += 1;
                }
            }
            if hour < 5 {
                let minute = dt.hour() * 60 + dt.minute();
                if latest_night
                    .as_ref()
                    .is_none_or(|(best_min, _, _, _)| minute > *best_min)
                {
                    latest_night = Some((
                        minute,
                        dt.format("%H:%M").to_string(),
                        dt.format("%Y-%m-%d").to_string(),
                        name.clone(),
                    ));
                }
            }
        }
    }

    let mut contacts: Vec<ContactStat> = per
        .into_values()
        .map(|c| {
            let (streak, streak_end) = longest_streak(&c.days);
            let starts = c.my_starts + c.their_starts;
            let my_reply_samples = c.my_replies.len();
            let their_reply_samples = c.their_replies.len();
            ContactStat {
                name: c.name,
                conv_id: c.conv_id,
                messages: c.messages,
                mine: c.mine,
                theirs: c.theirs,
                my_ratio: round3(c.mine as f64 / c.messages as f64),
                my_reply_median: median_i64(c.my_replies),
                their_reply_median: median_i64(c.their_replies),
                my_starts: c.my_starts,
                their_starts: c.their_starts,
                my_start_ratio: if starts > 0 {
                    Some(round3(c.my_starts as f64 / starts as f64))
                } else {
                    None
                },
                active_days: c.days.len() as i64,
                longest_streak: streak,
                streak_end: streak_end.map(|d| d.format("%Y-%m-%d").to_string()),
                first_ts: c.first_ts,
                last_ts: c.last_ts,
                shares_sent: c.shares_sent,
                shares_received: c.shares_received,
                is_group: c.is_group,
                chars_mine: c.chars_mine,
                chars_theirs: c.chars_theirs,
                my_reply_samples,
                their_reply_samples,
            }
        })
        .collect();
    contacts.sort_by(|a, b| {
        b.messages
            .cmp(&a.messages)
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });

    totals.active_days = days_all.len() as i64;
    totals.contacts = contacts.len() as i64;
    totals.videos = videos.len() as i64;
    totals.first_ts = contacts.iter().map(|c| c.first_ts).min();
    totals.last_ts = contacts.iter().map(|c| c.last_ts).max();

    let busiest_day = days_all
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(day, &count)| {
            let top_contact = day_contact
                .get(day)
                .and_then(|m| {
                    m.iter()
                        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
                        .map(|(k, _)| k.clone())
                })
                .unwrap_or_default();
            BusiestDay {
                date: day.clone(),
                count,
                contact: top_contact,
            }
        });

    let hours: Vec<i64> = (0..24)
        .map(|h| (0..7).map(|d| heatmap[d][h]).sum())
        .collect();
    let late_night_sum: i64 = hours[0..5].iter().sum();
    let late_night_ratio = if row_count > 0 && totals.messages > 0 {
        round3(late_night_sum as f64 / totals.messages as f64)
    } else {
        0.0
    };

    let emoji_generic = emoji_mine.remove("[表情]").unwrap_or(0);

    let mut share_topics: Vec<ShareTopicStat> = topics
        .into_iter()
        .map(|(topic, (sent, received))| ShareTopicStat {
            topic,
            sent,
            received,
        })
        .collect();
    share_topics.sort_by(|a, b| {
        (b.sent + b.received)
            .cmp(&(a.sent + a.received))
            .then_with(|| a.topic.cmp(&b.topic))
    });

    let mut common_shares: Vec<CommonShareStat> = video_sides
        .into_iter()
        .filter(|(_, acc)| acc.count_mine > 0 && acc.count_theirs > 0)
        .map(|(item_id, acc)| CommonShareStat {
            item_id,
            title: acc.title,
            author: acc.author,
            topic: acc.topic,
            count_mine: acc.count_mine,
            count_theirs: acc.count_theirs,
        })
        .collect();
    common_shares.sort_by(|a, b| {
        (b.count_mine + b.count_theirs)
            .cmp(&(a.count_mine + a.count_theirs))
            .then_with(|| a.item_id.cmp(&b.item_id))
    });
    common_shares.truncate(20);

    Ok(StatsReport {
        monthly_top_contacts: monthly_top_contacts(&contacts, leaders),
        most_reciprocal_contacts: most_reciprocal_contacts(&contacts),
        range: StatsRange {
            since,
            until,
            year: filter.year,
        },
        totals,
        monthly: monthly
            .into_iter()
            .map(|(month, (mine, theirs))| MonthlyStat {
                month,
                mine,
                theirs,
            })
            .collect(),
        heatmap,
        hours,
        late_night_ratio,
        busiest_day,
        latest_night: latest_night.map(|(_, time, date, contact)| LatestNight {
            time,
            date,
            contact,
        }),
        contacts,
        emoji_top: top_n(emoji_mine, 10),
        emoji_generic,
        words_top: top_n(words_mine, 20),
        share_topics,
        share_authors_top: top_n(authors_mine, 10),
        common_shares,
    })
}

/// 列出可供筛选的全部会话（遵守 `include_groups` 设置），按消息数降序排列。
pub fn list_available_contacts(
    conn: &Connection,
    include_groups: bool,
) -> Result<Vec<AvailableContact>> {
    let where_clause = if include_groups {
        ""
    } else {
        "WHERE c.type != 'group'"
    };
    let has_avatar = crate::db::column_exists(conn, "conversations", "avatar_sha")?;
    let has_gender = crate::db::column_exists(conn, "conversations", "gender")?;
    let avatar_col = if has_avatar {
        "COALESCE(c.avatar_sha, '')"
    } else {
        "''"
    };
    let gender_col = if has_gender {
        "COALESCE(c.gender, '')"
    } else {
        "''"
    };
    let sql = format!(
        "SELECT c.id, c.name, c.type, COUNT(m.id) AS cnt, {avatar_col}, {gender_col} \
         FROM conversations c LEFT JOIN messages m ON m.conv_id = c.id \
         {where_clause} GROUP BY c.id ORDER BY cnt DESC, c.id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let id: String = r.get(0)?;
        let conv_type: String = r.get(2)?;
        let platform = platform_from_conv_id(&id);
        let avatar_raw: String = r.get(4)?;
        Ok(AvailableContact {
            id,
            name: r.get(1)?,
            is_group: conv_type == "group",
            messages: r.get(3)?,
            platform,
            avatar_sha: (!avatar_raw.is_empty()).then_some(avatar_raw),
            gender: r.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn is_morning_greeting(content: &str, hour: u32) -> bool {
    if content.contains("[早上好") || content.contains("[早安]") {
        return true;
    }
    if !(4..=11).contains(&hour) {
        return false;
    }
    ["早安", "早上好", "早呀", "早哇", "早喔", "醒啦", "起床啦", "起啦"]
        .iter()
        .any(|kw| content.contains(kw))
}

fn is_night_greeting(content: &str, hour: u32) -> bool {
    if content.contains("[晚上好") || content.contains("[早点睡]") || content.contains("[晚安]") {
        return true;
    }
    if !(hour >= 20 || hour <= 4) {
        return false;
    }
    ["晚安", "晚上好", "早点睡", "睡啦", "去睡了", "好梦", "做个好梦", "先睡啦"]
        .iter()
        .any(|kw| content.contains(kw))
}

fn is_spark_message(content: &str) -> bool {
    ["[续火花", "[点火]", "续火花", "小火花", "续个火花", "断火花", "火花了"]
        .iter()
        .any(|kw| content.contains(kw))
}

/// 统计抖音专属互动仪式感：最长不断联纪录、早安/晚安问候次数、续火花次数与最早/最晚问候。
/// 独立于 `StatsReport` 序列化结构，不影响 `douyin-cli stats --json` 跨语言对拍。
pub fn compute_rituals(conn: &Connection, filter: &StatsFilter) -> Result<DouyinRituals> {
    let mut sql = String::from(
        "SELECT m.id, m.conv_id, c.name, m.ts, m.content
         FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let _ = append_filter_sql(conn, &mut sql, &mut args, filter)?;
    sql.push_str(" ORDER BY m.conv_id, m.ts, m.id");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;

    struct Acc {
        name: String,
        days: BTreeSet<NaiveDate>,
        morning: i64,
        night: i64,
        spark: i64,
    }

    let mut per: HashMap<String, Acc> = HashMap::new();
    let mut morning_count = 0i64;
    let mut night_count = 0i64;
    let mut spark_count = 0i64;
    let mut earliest_morning: Option<(u32, RitualMoment)> = None;
    let mut latest_night: Option<(u32, RitualMoment)> = None;

    for row in rows {
        let (msg_id, conv_id, name, ts, content) = row?;
        let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
            continue;
        };
        let entry = per.entry(conv_id.clone()).or_insert_with(|| Acc {
            name: name.clone(),
            days: BTreeSet::new(),
            morning: 0,
            night: 0,
            spark: 0,
        });
        entry.days.insert(dt.date_naive());

        let hour = dt.hour();
        let secs = hour * 3600 + dt.minute() * 60 + dt.second();
        let clean_preview: String = reply_prefix_re()
            .replace(&content, "")
            .trim()
            .chars()
            .take(40)
            .collect();

        if is_morning_greeting(&content, hour) {
            morning_count += 1;
            entry.morning += 1;
            if (4..=11).contains(&hour)
                && earliest_morning
                    .as_ref()
                    .map(|(best, _)| secs < *best)
                    .unwrap_or(true)
            {
                earliest_morning = Some((
                    secs,
                    RitualMoment {
                        time: dt.format("%H:%M").to_string(),
                        date: dt.format("%Y-%m-%d").to_string(),
                        contact: name.clone(),
                        conv_id: conv_id.clone(),
                        msg_id: msg_id.clone(),
                        preview: clean_preview.clone(),
                    },
                ));
            }
        }
        if is_night_greeting(&content, hour) {
            night_count += 1;
            entry.night += 1;
            if hour >= 20 || hour <= 4 {
                let night_rank = if hour <= 4 { secs + 24 * 3600 } else { secs };
                if latest_night
                    .as_ref()
                    .map(|(best, _)| night_rank > *best)
                    .unwrap_or(true)
                {
                    latest_night = Some((
                        night_rank,
                        RitualMoment {
                            time: dt.format("%H:%M").to_string(),
                            date: dt.format("%Y-%m-%d").to_string(),
                            contact: name.clone(),
                            conv_id: conv_id.clone(),
                            msg_id: msg_id.clone(),
                            preview: clean_preview.clone(),
                        },
                    ));
                }
            }
        }
        if is_spark_message(&content) {
            spark_count += 1;
            entry.spark += 1;
        }
    }

    let mut longest_streak_days = 0i64;
    let mut streak_start = None;
    let mut streak_end = None;
    let mut streak_contact = String::new();
    let mut streak_conv_id = String::new();
    let mut ranks: Vec<RitualContactRank> = Vec::new();

    for (cid, acc) in per {
        let (streak, end_date) = longest_streak(&acc.days);
        if streak > longest_streak_days {
            longest_streak_days = streak;
            streak_contact = acc.name.clone();
            streak_conv_id = cid.clone();
            if let Some(end) = end_date {
                streak_end = Some(end.format("%Y-%m-%d").to_string());
                let start = end - chrono::Duration::days((streak - 1).max(0));
                streak_start = Some(start.format("%Y-%m-%d").to_string());
            }
        }
        let ritual_total = acc.morning + acc.night + acc.spark;
        if ritual_total > 0 || streak >= 3 {
            ranks.push(RitualContactRank {
                conv_id: cid,
                name: acc.name,
                streak_days: streak,
                morning: acc.morning,
                night: acc.night,
                spark: acc.spark,
            });
        }
    }

    ranks.sort_by(|a, b| {
        let sa = a.morning + a.night + a.spark;
        let sb = b.morning + b.night + b.spark;
        sb.cmp(&sa)
            .then_with(|| b.streak_days.cmp(&a.streak_days))
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });
    ranks.truncate(5);

    Ok(DouyinRituals {
        longest_streak_days,
        streak_start,
        streak_end,
        streak_contact,
        streak_conv_id,
        morning_count,
        night_count,
        spark_count,
        earliest_morning: earliest_morning.map(|(_, m)| m),
        latest_night: latest_night.map(|(_, m)| m),
        top_contacts: ranks,
    })
}

/// 生成给问答 Prompt 使用的统计卡片（与 `core/stats.py::stats_card` 一致）。
pub fn stats_card(s: &StatsReport, max_contacts: usize) -> String {
    let t = &s.totals;
    if t.messages == 0 {
        return "（还没有聊天数据）".to_string();
    }
    let peak_hour = s
        .hours
        .iter()
        .enumerate()
        .max_by_key(|(_, &v)| v)
        .map(|(h, _)| h)
        .unwrap_or(0);

    let mut lines = vec![
        format!(
            "- 共 {} 个聊天对象、{} 条消息（我发 {} 条），活跃 {} 天；语音 {}、表情 {}、分享视频 {} 次",
            t.contacts, t.messages, t.mine, t.active_days, t.voice, t.emoji, t.shares
        ),
        format!(
            "- 最活跃的时段：{} 点；凌晨 0～5 点的消息占 {:.0}%",
            peak_hour,
            s.late_night_ratio * 100.0
        ),
        "- 聊天对象（按消息数）：".to_string(),
    ];

    for c in s.contacts.iter().take(max_contacts) {
        let start = match c.my_start_ratio {
            Some(r) => format!("我主动开启话题占 {:.0}%", r * 100.0),
            None => String::new(),
        };
        lines.push(format!(
            "  - {}：{} 条（我占 {:.0}%），{}，我回复中位数 {}、对方 {}，最长连续聊天 {} 天",
            c.name,
            c.messages,
            c.my_ratio * 100.0,
            start,
            fmt_duration(c.my_reply_median),
            fmt_duration(c.their_reply_median),
            c.longest_streak
        ));
    }

    if !s.share_topics.is_empty() {
        let mut sent = s.share_topics.clone();
        sent.sort_by(|a, b| b.sent.cmp(&a.sent));
        let sent_str = sent
            .iter()
            .take(6)
            .filter(|x| x.sent > 0)
            .map(|x| format!("{} {}", x.topic, x.sent))
            .collect::<Vec<_>>()
            .join("、");
        let mut recv = s.share_topics.clone();
        recv.sort_by(|a, b| b.received.cmp(&a.received));
        let recv_str = recv
            .iter()
            .take(6)
            .filter(|x| x.received > 0)
            .map(|x| format!("{} {}", x.topic, x.received))
            .collect::<Vec<_>>()
            .join("、");
        lines.push(format!("- 我分享出去的视频主题：{}", sent_str));
        lines.push(format!("- 我收到的视频主题：{}", recv_str));
    }
    if !s.emoji_top.is_empty() {
        let s_emoji = s
            .emoji_top
            .iter()
            .take(6)
            .map(|(e, n)| format!("{} {}", e, n))
            .collect::<Vec<_>>()
            .join("、");
        lines.push(format!("- 我最常用的表情：{}", s_emoji));
    }
    if !s.words_top.is_empty() {
        let s_words = s
            .words_top
            .iter()
            .take(15)
            .map(|(w, _)| w.as_str())
            .collect::<Vec<_>>()
            .join("、");
        lines.push(format!("- 我的高频词：{}", s_words));
    }
    lines.join("\n")
}

/// 热力图下钻：返回指定年份、星期几（0=周一..6=周日）、小时（0..23）的代表消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotMessage {
    pub msg_id: String,
    pub sender: String,
    pub time: String,
    pub text: String,
    pub mine: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conv_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

pub fn slot_messages(
    conn: &Connection,
    year: Option<i32>,
    weekday: u32,
    hour: u32,
    include_groups: bool,
    limit: usize,
) -> Result<Vec<SlotMessage>> {
    slot_messages_filtered(
        conn,
        &StatsFilter {
            year,
            include_groups,
            ..Default::default()
        },
        weekday,
        hour,
        limit,
    )
}

/// 热力图下钻：与 `compute` 共用完整的 `StatsFilter`（年份/起止时间/联系人范围/群聊开关）。
pub fn slot_messages_filtered(
    conn: &Connection,
    filter: &StatsFilter,
    weekday: u32,
    hour: u32,
    limit: usize,
) -> Result<Vec<SlotMessage>> {
    let mut sql = String::from(
        "SELECT m.ts, m.is_me, m.sender_name, c.name, m.content, m.conv_id, m.id
         FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let _ = append_filter_sql(conn, &mut sql, &mut args, filter)?;
    sql.push_str(" ORDER BY m.ts DESC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
        ))
    })?;

    let mut out = Vec::new();
    for row in rows {
        let (ts, is_me_int, sender_name, conv_name, content, conv_id, msg_id) = row?;
        let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
            continue;
        };
        if dt.weekday().num_days_from_monday() == weekday && dt.hour() == hour {
            let mine = is_me_int != 0;
            let sender = if mine {
                "我".to_string()
            } else {
                sender_name.filter(|s| !s.is_empty()).unwrap_or(conv_name)
            };
            let platform = platform_from_conv_id(&conv_id);
            out.push(SlotMessage {
                msg_id,
                sender,
                time: dt.format("%Y-%m-%d %H:%M").to_string(),
                text: content,
                mine,
                conv_id: Some(conv_id),
                platform: Some(platform),
            });
            if out.len() >= limit {
                break;
            }
        }
    }
    out.reverse();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn ts_local(y: i32, m: u32, d: u32, h: u32, min: u32, sec: u32) -> i64 {
        Local
            .with_ymd_and_hms(y, m, d, h, min, sec)
            .earliest()
            .unwrap()
            .timestamp()
    }

    #[test]
    fn scoped_stats_and_slot_distinguish_same_name_contacts_years_and_zero_sec_reply() {
        let conn = db::connect_in_memory().unwrap();
        // 两位同名联系人 A(c_a)、B(c_b)，一位圈外人 C(c_c)，以及一个群聊 G(c_g)
        conn.execute_batch(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES
                ('c_a', '同名好友', 'private', 4),
                ('c_b', '同名好友', 'private', 2),
                ('c_c', '圈外人C', 'private', 2),
                ('c_g', '群聊G', 'group', 1);
             INSERT INTO shared_videos(item_id, title, author, topic) VALUES
                ('v_common', '湖边日落', '追光者', '旅行风景');",
        )
        .unwrap();

        let t_2025_1 = ts_local(2025, 5, 10, 20, 0, 0);
        let t_2025_1_same_sec = t_2025_1; // 真实 0 秒回复
        let t_2025_2 = ts_local(2025, 5, 10, 20, 5, 0);
        let t_2024 = ts_local(2024, 5, 10, 20, 0, 0);

        let msgs = [
            ("m1", "c_a", 0, t_2025_1, "text", "你好呀", None),
            ("m2", "c_a", 1, t_2025_1_same_sec, "text", "秒回！", None),
            (
                "m3",
                "c_a",
                1,
                t_2025_2,
                "share",
                "分享视频",
                Some("v_common"),
            ),
            (
                "m4",
                "c_a",
                0,
                t_2025_2 + 10,
                "share",
                "我也看了",
                Some("v_common"),
            ),
            ("m5", "c_a", 1, t_2024, "text", "去年的消息", None),
            ("m6", "c_b", 0, t_2025_1, "text", "B在2025发的", None),
            ("m7", "c_b", 1, t_2024, "text", "B在2024发的", None),
            ("m8", "c_c", 0, t_2025_1, "text", "C的干扰消息", None),
            ("m9", "c_g", 0, t_2025_1, "text", "群聊干扰消息", None),
        ];
        for (id, cid, is_me, ts, kind, content, vid) in msgs {
            conn.execute(
                "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content, item_id) \
                 VALUES (?1, ?2, 'u', '对方', ?3, ?4, 0, ?5, ?6, ?7)",
                rusqlite::params![id, cid, is_me, ts, kind, content, vid],
            )
            .unwrap();
        }

        // 1. 显式空数组 -> 空结果
        let empty = compute(
            &conn,
            &StatsFilter {
                conv_ids: Some(vec![]),
                year: Some(2025),
                include_groups: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(empty.totals.messages, 0);
        assert!(empty.contacts.is_empty());

        // 2. A + B · 2025：消息总量 = A(4) + B(1) = 5，活跃天数按日期去重 = 1，不含 C 和 2024
        let rep_a = compute(
            &conn,
            &StatsFilter {
                conv_ids: Some(vec!["c_a".into()]),
                year: Some(2025),
                include_groups: false,
                ..Default::default()
            },
        )
        .unwrap();
        let rep_b = compute(
            &conn,
            &StatsFilter {
                conv_ids: Some(vec!["c_b".into()]),
                year: Some(2025),
                include_groups: false,
                ..Default::default()
            },
        )
        .unwrap();
        let rep_ab = compute(
            &conn,
            &StatsFilter {
                conv_ids: Some(vec!["c_a".into(), "c_b".into(), "c_g".into()]),
                year: Some(2025),
                include_groups: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            rep_ab.totals.messages,
            rep_a.totals.messages + rep_b.totals.messages
        );
        assert_eq!(rep_ab.totals.active_days, 1);
        assert_eq!(rep_ab.contacts.len(), 2); // c_g 被 include_groups=false 挡住

        // 3. 单人 A：保留真实 0 秒回复、双边字数和共同分享视频；B 无回复样本返回 None
        assert_eq!(rep_a.contacts[0].my_reply_median, Some(0));
        assert_eq!(rep_a.contacts[0].chars_mine, 3);
        assert_eq!(rep_a.contacts[0].chars_theirs, 3);
        assert_eq!(rep_a.common_shares.len(), 1);
        assert_eq!(rep_a.common_shares[0].item_id, "v_common");
        assert_eq!(rep_b.contacts[0].my_reply_median, None);

        // 4. slot_messages_filtered 复用相同过滤条件，不含 C 和 2024
        let dt = Local.timestamp_opt(t_2025_1, 0).single().unwrap();
        let slot = slot_messages_filtered(
            &conn,
            &StatsFilter {
                conv_ids: Some(vec!["c_a".into(), "c_b".into()]),
                year: Some(2025),
                include_groups: false,
                ..Default::default()
            },
            dt.weekday().num_days_from_monday(),
            dt.hour(),
            30,
        )
        .unwrap();
        assert_eq!(slot.len(), 5);
        assert!(slot.iter().all(|m| !m.text.contains("C的干扰")
            && !m.text.contains("2024")
            && !m.text.contains("去年")));
    }
}
