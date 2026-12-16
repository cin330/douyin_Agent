//! 精确统计引擎（与原 `core/stats.py` 逐指标一致）。
//!
//! 所有数字全部由代码确定性计算，不经过大模型。

use crate::error::Result;
use crate::etl::emoji_tokens;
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
}

#[derive(Debug, Clone, Default)]
pub struct StatsFilter {
    pub year: Option<i32>,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub conv_ids: Option<Vec<String>>,
    pub include_groups: bool,
}

struct PerContact {
    name: String,
    conv_id: String,
    messages: i64,
    mine: i64,
    theirs: i64,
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

fn top_n(map: HashMap<String, i64>, n: usize) -> Vec<(String, i64)> {
    let mut vec: Vec<(String, i64)> = map.into_iter().collect();
    vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    vec.truncate(n);
    vec
}

pub fn compute(conn: &Connection, filter: &StatsFilter) -> Result<StatsReport> {
    let (since, until) = if let Some(y) = filter.year {
        let (s, u) = year_range(y);
        (Some(s), Some(u))
    } else {
        (filter.since, filter.until)
    };

    let mut sql = String::from(
        "SELECT m.conv_id, c.name, m.ts, m.is_me, m.kind, m.content, v.topic, v.author, m.item_id
         FROM messages m JOIN conversations c ON c.id = m.conv_id
         LEFT JOIN shared_videos v ON v.item_id = m.item_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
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
        if cids.is_empty() {
            sql.push_str(" AND 0");
        } else {
            let ph = vec!["?"; cids.len()].join(",");
            sql.push_str(&format!(" AND m.conv_id IN ({})", ph));
            for id in cids {
                args.push(SqlValue::Text(id.clone()));
            }
        }
    }
    sql.push_str(" ORDER BY m.conv_id, m.ts, m.id");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?,
        ))
    })?;

    let mut totals = StatsTotals::default();
    let mut monthly: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mut heatmap = vec![vec![0i64; 24]; 7];
    let mut days_all: HashMap<String, i64> = HashMap::new();
    let mut day_contact: HashMap<String, HashMap<String, i64>> = HashMap::new();
    let mut emoji_mine: HashMap<String, i64> = HashMap::new();
    let mut words_mine: HashMap<String, i64> = HashMap::new();
    let mut topics: HashMap<String, (i64, i64)> = HashMap::new();
    let mut authors_mine: HashMap<String, i64> = HashMap::new();
    let mut videos: HashSet<String> = HashSet::new();
    let mut latest_night: Option<(u32, String, String, String)> = None;
    let mut per: HashMap<String, PerContact> = HashMap::new();
    let mut row_count = 0i64;

    for row in rows {
        let (conv_id, name, ts, is_me_int, kind, content, topic, author, item_id) = row?;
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
        match kind.as_str() {
            "text" => {
                let chars = content.chars().count() as i64;
                if me {
                    totals.chars_mine += chars;
                } else {
                    totals.chars_theirs += chars;
                }
            }
            "voice" => totals.voice += 1,
            "emoji" => totals.emoji += 1,
            "share" => totals.shares += 1,
            "image" => totals.images += 1,
            _ => {}
        }

        let month_key = dt.format("%Y-%m").to_string();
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
            messages: 0,
            mine: 0,
            theirs: 0,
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
        } else {
            c.theirs += 1;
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
                videos.insert(vid);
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
            }
        })
        .collect();
    contacts.sort_by(|a, b| b.messages.cmp(&a.messages).then_with(|| a.conv_id.cmp(&b.conv_id)));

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

    Ok(StatsReport {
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
    pub sender: String,
    pub time: String,
    pub text: String,
    pub mine: bool,
}

pub fn slot_messages(
    conn: &Connection,
    year: Option<i32>,
    weekday: u32,
    hour: u32,
    include_groups: bool,
    limit: usize,
) -> Result<Vec<SlotMessage>> {
    let mut sql = String::from(
        "SELECT m.ts, m.is_me, m.sender_name, c.name, m.content
         FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    if !include_groups {
        sql.push_str(" AND c.type != 'group'");
    }
    if let Some(y) = year {
        let (s, u) = year_range(y);
        sql.push_str(" AND m.ts >= ? AND m.ts <= ?");
        args.push(SqlValue::Integer(s));
        args.push(SqlValue::Integer(u));
    }
    sql.push_str(" ORDER BY m.ts DESC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;

    let mut out = Vec::new();
    for row in rows {
        let (ts, is_me_int, sender_name, conv_name, content) = row?;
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
            out.push(SlotMessage {
                sender,
                time: dt.format("%Y-%m-%d %H:%M").to_string(),
                text: content,
                mine,
            });
            if out.len() >= limit {
                break;
            }
        }
    }
    out.reverse();
    Ok(out)
}
