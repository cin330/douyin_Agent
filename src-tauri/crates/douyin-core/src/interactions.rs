//! Phase 2 · 本地私信互动分析引擎（纯本地确定性计算，绝不触发模型调用）。
//!
//! 复用 Phase 1 的 `StatsFilter`（会话范围 × 时间条件 × 群聊开关），提供：
//! 1. 视频共鸣图谱：以 30 分钟内同会话另一方首条消息作为回应，输出主题/成员/方向统计、收发矩阵、同频指数与兴趣标签；
//! 2. 关系生命周期：按周或月汇总消息量与主动度，补齐缺失周期，识别初识/升温/峰值/平稳/渐淡与转折周；
//! 3. 本地火花与陪伴：按本机自然日计算双方均有发言的最长连续天数及起止日期、23:00–次日 03:00 深夜陪伴与双向回复延迟；
//! 4. 那年今日与渐淡提醒：查询往年同月同日（含非闰年 2/28 兼容闰日 2/29）密集片段与历史高频渐淡对象，及每日防重复隐私安全托盘通知校验。

use crate::config::NotificationConfig;
use crate::db;
use crate::error::Result;
use crate::etl::take_chars;
use crate::loader::platform_from_conv_id;
use crate::stats::{append_filter_sql, SlotMessage, StatsFilter, REPLY_MAX_GAP, SILENCE_GAP};
use chrono::{Datelike, Duration as ChronoDuration, Local, NaiveDate, TimeZone, Timelike, Weekday};
use rusqlite::{types::Value as SqlValue, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// 判定视频分享「收到回应」的时间窗口上限（30 分钟，闭区间 `<= 1800` 秒）。
pub const RESPONSE_WINDOW_SECS: i64 = 30 * 60;
/// 计算「兴趣同频指数」所需的最小分享视频样本量。
pub const MIN_RESONANCE_SAMPLES: i64 = 5;
/// 授予主题兴趣标签（如「搞笑搭子」「美食同好」）所需的最小主题分享样本量。
pub const MIN_BADGE_TOPIC_SHARES: i64 = 3;
/// 授予主题兴趣标签所需的最低回应率（50%）。
pub const MIN_BADGE_RESPONSE_RATE: f64 = 0.50;
/// 识别关系生命周期阶段与转折点所需的最小活跃周期数。
pub const MIN_LIFECYCLE_ACTIVE_BUCKETS: usize = 4;
/// 识别关系生命周期阶段所需的最小消息总数。
pub const MIN_LIFECYCLE_MESSAGES: i64 = 20;
/// 渐淡提醒默认未联系天数阈值。
pub const DEFAULT_FADING_DAYS: i64 = 30;
/// 渐淡提醒所需的历史高频消息门槛。
pub const MIN_FADING_HISTORY_MESSAGES: i64 = 30;
/// 那年今日密集片段的最小单日消息条数。
pub const MIN_ON_THIS_DAY_MESSAGES: i64 = 2;
/// 每日托盘提醒去重记录键名（存在 SQLite `meta` 表，格式 `YYYY-MM-DD`）。
pub const DAILY_NOTIFY_META_KEY: &str = "last_daily_memory_notify_date";

const UNCLASSIFIED_TOPIC: &str = "未分类";
const MAX_FILL_WEEKS: usize = 520;
const MAX_FILL_MONTHS: usize = 120;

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

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn opt_rate(num: i64, denom: i64) -> Option<f64> {
    if denom > 0 {
        Some(round3(num as f64 / denom as f64))
    } else {
        None
    }
}

fn local_day_bounds(date: NaiveDate) -> (i64, i64) {
    let start = Local
        .with_ymd_and_hms(date.year(), date.month(), date.day(), 0, 0, 0)
        .earliest()
        .map(|d| d.timestamp())
        .unwrap_or(0);
    let end = Local
        .with_ymd_and_hms(date.year(), date.month(), date.day(), 23, 59, 59)
        .earliest()
        .map(|d| d.timestamp())
        .unwrap_or(start + 86399);
    (start, end)
}

fn topic_badge_label(topic: &str) -> String {
    if topic.contains("搞笑") || topic.contains("段子") || topic.contains("沙雕") {
        "搞笑搭子".to_string()
    } else if topic.contains("美食") || topic.contains("探店") || topic.contains("吃") {
        "美食同好".to_string()
    } else if topic.contains("旅行") || topic.contains("风景") || topic.contains("户外") {
        "旅行搭子".to_string()
    } else if topic.contains("萌宠") || topic.contains("猫") || topic.contains("狗") {
        "萌宠同好".to_string()
    } else if topic.contains("音乐") || topic.contains("现场") || topic.contains("歌") {
        "音乐同好".to_string()
    } else if topic.contains("运动") || topic.contains("健身") || topic.contains("球") {
        "运动搭子".to_string()
    } else if topic.contains("游戏") || topic.contains("电竞") {
        "游戏搭子".to_string()
    } else if topic.contains("影视") || topic.contains("电影") || topic.contains("剧") {
        "追剧同好".to_string()
    } else {
        format!("{}同好", take_chars(topic, 4))
    }
}

/// 兴趣同频指数（0–100）：
/// - 仅在分享总数 >= `MIN_RESONANCE_SAMPLES`（5）时计算，否则返回 `None`；
/// - 权重：50% 总体回应率 + 30% 双向收发均衡度 + 20% 回应速度分（0 秒=100%，30 分钟=0%）。
pub fn calc_resonance_index(
    sent: i64,
    received: i64,
    sent_responded: i64,
    received_responded: i64,
    median_reply_secs: Option<i64>,
) -> Option<f64> {
    let total = sent + received;
    if total < MIN_RESONANCE_SAMPLES {
        return None;
    }
    let response_rate = (sent_responded + received_responded) as f64 / total as f64;
    let balance = (2.0 * (sent.min(received) as f64)) / total as f64;
    let speed = match median_reply_secs {
        Some(secs) => (1.0 - (secs.clamp(0, RESPONSE_WINDOW_SECS) as f64 / RESPONSE_WINDOW_SECS as f64))
            .clamp(0.0, 1.0),
        None => 0.0,
    };
    Some(round1((0.50 * response_rate + 0.30 * balance + 0.20 * speed) * 100.0))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoTopicResonance {
    pub topic: String,
    pub sent: i64,
    pub received: i64,
    pub sent_responded: i64,
    pub received_responded: i64,
    pub sent_response_rate: Option<f64>,
    pub received_response_rate: Option<f64>,
    pub sent_reply_median_secs: Option<i64>,
    pub received_reply_median_secs: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicCount {
    pub topic: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResonanceBadge {
    pub label: String,
    pub topic: String,
    pub sample_count: i64,
    pub response_rate: f64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberVideoResonance {
    pub conv_id: String,
    pub name: String,
    pub is_group: bool,
    pub sent: i64,
    pub received: i64,
    pub sent_responded: i64,
    pub received_responded: i64,
    pub sent_response_rate: Option<f64>,
    pub received_response_rate: Option<f64>,
    pub median_reply_secs: Option<i64>,
    pub resonance_index: Option<f64>,
    pub top_topics: Vec<TopicCount>,
    pub badges: Vec<ResonanceBadge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoResonanceCell {
    pub conv_id: String,
    pub contact_name: String,
    pub topic: String,
    pub sent: i64,
    pub received: i64,
    pub responded: i64,
    pub response_rate: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoResonanceReport {
    pub total_shares: i64,
    pub sent_total: i64,
    pub received_total: i64,
    pub overall_response_rate: Option<f64>,
    pub overall_median_reply_secs: Option<i64>,
    pub resonance_index: Option<f64>,
    pub response_window_secs: i64,
    pub min_samples_for_index: i64,
    pub min_samples_for_badge: i64,
    pub formula_note: String,
    pub caveat_note: String,
    pub topics: Vec<VideoTopicResonance>,
    pub members: Vec<MemberVideoResonance>,
    pub matrix: Vec<VideoResonanceCell>,
    pub badges: Vec<ResonanceBadge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecyclePoint {
    pub period: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub messages: i64,
    pub mine: i64,
    pub theirs: i64,
    pub my_starts: i64,
    pub their_starts: i64,
    pub initiative_ratio: Option<f64>,
    pub stage: Option<String>,
    pub is_turning_point: bool,
    pub turning_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurningPoint {
    pub period: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub kind: String,
    pub messages: i64,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleReport {
    pub granularity: String,
    pub sufficient_history: bool,
    pub min_active_buckets: usize,
    pub min_messages: i64,
    pub current_stage: Option<String>,
    pub summary_note: String,
    pub points: Vec<LifecyclePoint>,
    pub turning_points: Vec<TurningPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SparkContactStat {
    pub conv_id: String,
    pub name: String,
    pub is_group: bool,
    pub messages: i64,
    pub mutual_active_days: i64,
    pub longest_mutual_streak: i64,
    pub streak_start: Option<String>,
    pub streak_end: Option<String>,
    pub late_night_messages: i64,
    pub late_night_mine: i64,
    pub late_night_theirs: i64,
    pub late_night_nights: i64,
    pub late_night_ratio: f64,
    pub my_reply_median_secs: Option<i64>,
    pub their_reply_median_secs: Option<i64>,
    pub my_reply_samples: usize,
    pub their_reply_samples: usize,
    pub reply_gap_secs: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SparkCompanionshipReport {
    pub local_methodology_note: String,
    pub late_night_window: String,
    pub total_late_night_messages: i64,
    pub total_late_night_nights: i64,
    pub streak_ranking: Vec<SparkContactStat>,
    pub late_night_ranking: Vec<SparkContactStat>,
    pub reply_comparison: Vec<SparkContactStat>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionAnalyticsReport {
    pub video_resonance: VideoResonanceReport,
    pub lifecycle: LifecycleReport,
    pub spark: SparkCompanionshipReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnThisDayCard {
    pub msg_id: String,
    pub id: String,
    pub year: i32,
    pub years_ago: i32,
    pub date: String,
    pub is_leap_day: bool,
    pub conv_id: String,
    pub contact_name: String,
    pub message_count: i64,
    pub start_ts: i64,
    pub end_ts: i64,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FadingContactCard {
    pub id: String,
    pub conv_id: String,
    pub contact_name: String,
    pub total_messages: i64,
    pub last_ts: i64,
    pub last_date: String,
    pub days_silent: i64,
    pub last_window_start_ts: i64,
    pub last_window_end_ts: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyMemoryThresholds {
    pub fading_days: i64,
    pub min_history_messages: i64,
    pub min_on_this_day_messages: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyMemoryCardsReport {
    pub reference_date: String,
    pub thresholds: DailyMemoryThresholds,
    pub on_this_day: Vec<OnThisDayCard>,
    pub fading_contacts: Vec<FadingContactCard>,
}

/// 隐私安全的每日托盘提醒负载（不包含任何聊天正文或联系人姓名）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyNotificationPayload {
    pub date: String,
    pub title: String,
    pub body: String,
    pub card_id: String,
    pub conv_id: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub drawer_title: String,
}

struct RawMsg {
    conv_id: String,
    conv_name: String,
    is_group: bool,
    ts: i64,
    is_me: bool,
    kind: String,
    topic: String,
}

#[derive(Default)]
struct TopicAcc {
    sent: i64,
    received: i64,
    sent_responded: i64,
    received_responded: i64,
    sent_latencies: Vec<i64>,
    received_latencies: Vec<i64>,
}

struct MemberVideoAcc {
    conv_id: String,
    name: String,
    is_group: bool,
    sent: i64,
    received: i64,
    sent_responded: i64,
    received_responded: i64,
    latencies: Vec<i64>,
    topics: HashMap<String, (i64, i64, i64)>, // (sent, received, responded)
}

#[derive(Default)]
struct BucketAcc {
    start_ts: i64,
    end_ts: i64,
    messages: i64,
    mine: i64,
    theirs: i64,
    my_starts: i64,
    their_starts: i64,
}

struct SparkAcc {
    conv_id: String,
    name: String,
    is_group: bool,
    messages: i64,
    day_sides: BTreeMap<NaiveDate, (bool, bool)>,
    late_night_messages: i64,
    late_night_mine: i64,
    late_night_theirs: i64,
    late_night_nights: BTreeSet<NaiveDate>,
    my_replies: Vec<i64>,
    their_replies: Vec<i64>,
    prev: Option<(i64, bool)>,
}

fn load_filtered_messages(conn: &Connection, filter: &StatsFilter) -> Result<Vec<RawMsg>> {
    if !db::table_exists(conn, "messages")? {
        return Ok(Vec::new());
    }
    let mut sql = String::from(
        "SELECT m.conv_id, c.name, c.type, m.ts, m.is_me, m.kind, v.topic
         FROM messages m JOIN conversations c ON c.id = m.conv_id
         LEFT JOIN shared_videos v ON v.item_id = m.item_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let _ = append_filter_sql(conn, &mut sql, &mut args, filter)?;
    sql.push_str(" ORDER BY m.conv_id, m.ts, m.id");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        let conv_type: String = r.get(2)?;
        let raw_topic: Option<String> = r.get(6)?;
        let topic = raw_topic
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(UNCLASSIFIED_TOPIC)
            .to_string();
        Ok(RawMsg {
            conv_id: r.get(0)?,
            conv_name: r.get(1)?,
            is_group: conv_type == "group",
            ts: r.get(3)?,
            is_me: r.get::<_, i64>(4)? != 0,
            kind: r.get(5)?,
            topic,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// 计算 Phase 2 全部本地私信互动分析（视频共鸣、关系生命周期、本地火花与深夜陪伴）。
pub fn compute_interactions(
    conn: &Connection,
    filter: &StatsFilter,
    granularity: &str,
) -> Result<InteractionAnalyticsReport> {
    let msgs = load_filtered_messages(conn, filter)?;
    let gran = if granularity.eq_ignore_ascii_case("month") {
        "month"
    } else {
        "week"
    };
    let video_resonance = compute_video_resonance(&msgs);
    let lifecycle = compute_lifecycle(&msgs, gran);
    let spark = compute_spark(&msgs);
    Ok(InteractionAnalyticsReport {
        video_resonance,
        lifecycle,
        spark,
    })
}

fn compute_video_resonance(msgs: &[RawMsg]) -> VideoResonanceReport {
    // 反向扫描：按会话 O(N) 计算每条消息之后另一方首条消息的时间戳
    let mut next_opposite_ts: Vec<Option<i64>> = vec![None; msgs.len()];
    let mut cur_conv = "";
    let mut next_me: Option<i64> = None;
    let mut next_them: Option<i64> = None;

    for i in (0..msgs.len()).rev() {
        let m = &msgs[i];
        if m.conv_id != cur_conv {
            cur_conv = &m.conv_id;
            next_me = None;
            next_them = None;
        }
        next_opposite_ts[i] = if m.is_me { next_them } else { next_me };
        if m.is_me {
            next_me = Some(m.ts);
        } else {
            next_them = Some(m.ts);
        }
    }

    let mut topic_map: HashMap<String, TopicAcc> = HashMap::new();
    let mut member_map: HashMap<String, MemberVideoAcc> = HashMap::new();
    let mut all_latencies: Vec<i64> = Vec::new();
    let mut sent_total = 0i64;
    let mut received_total = 0i64;
    let mut sent_resp_total = 0i64;
    let mut recv_resp_total = 0i64;

    for (i, m) in msgs.iter().enumerate() {
        if m.kind != "share" {
            continue;
        }
        let reply_latency = next_opposite_ts[i]
            .map(|t| t - m.ts)
            .filter(|&d| (0..=RESPONSE_WINDOW_SECS).contains(&d));
        let responded = reply_latency.is_some();

        let t_acc = topic_map.entry(m.topic.clone()).or_default();
        if m.is_me {
            sent_total += 1;
            t_acc.sent += 1;
            if let Some(d) = reply_latency {
                sent_resp_total += 1;
                t_acc.sent_responded += 1;
                t_acc.sent_latencies.push(d);
                all_latencies.push(d);
            }
        } else {
            received_total += 1;
            t_acc.received += 1;
            if let Some(d) = reply_latency {
                recv_resp_total += 1;
                t_acc.received_responded += 1;
                t_acc.received_latencies.push(d);
                all_latencies.push(d);
            }
        }

        let m_acc = member_map
            .entry(m.conv_id.clone())
            .or_insert_with(|| MemberVideoAcc {
                conv_id: m.conv_id.clone(),
                name: m.conv_name.clone(),
                is_group: m.is_group,
                sent: 0,
                received: 0,
                sent_responded: 0,
                received_responded: 0,
                latencies: Vec::new(),
                topics: HashMap::new(),
            });
        if m.is_me {
            m_acc.sent += 1;
            if responded {
                m_acc.sent_responded += 1;
            }
        } else {
            m_acc.received += 1;
            if responded {
                m_acc.received_responded += 1;
            }
        }
        if let Some(d) = reply_latency {
            m_acc.latencies.push(d);
        }
        let mt = m_acc.topics.entry(m.topic.clone()).or_insert((0, 0, 0));
        if m.is_me {
            mt.0 += 1;
        } else {
            mt.1 += 1;
        }
        if responded {
            mt.2 += 1;
        }
    }

    let mut topics: Vec<VideoTopicResonance> = topic_map
        .into_iter()
        .map(|(topic, acc)| VideoTopicResonance {
            topic,
            sent: acc.sent,
            received: acc.received,
            sent_responded: acc.sent_responded,
            received_responded: acc.received_responded,
            sent_response_rate: opt_rate(acc.sent_responded, acc.sent),
            received_response_rate: opt_rate(acc.received_responded, acc.received),
            sent_reply_median_secs: median_i64(acc.sent_latencies),
            received_reply_median_secs: median_i64(acc.received_latencies),
        })
        .collect();
    topics.sort_by(|a, b| {
        (b.sent + b.received)
            .cmp(&(a.sent + a.received))
            .then_with(|| a.topic.cmp(&b.topic))
    });

    // 全局标签（仅对非「未分类」、样本 >= 3 且回应率 >= 50% 的主题生成）
    let mut global_badges: Vec<ResonanceBadge> = topics
        .iter()
        .filter(|t| t.topic != UNCLASSIFIED_TOPIC)
        .filter_map(|t| {
            let total = t.sent + t.received;
            let resp = t.sent_responded + t.received_responded;
            if total < MIN_BADGE_TOPIC_SHARES {
                return None;
            }
            let rate = resp as f64 / total as f64;
            if rate < MIN_BADGE_RESPONSE_RATE {
                return None;
            }
            Some(ResonanceBadge {
                label: topic_badge_label(&t.topic),
                topic: t.topic.clone(),
                sample_count: total,
                response_rate: round3(rate),
                reason: format!(
                    "「{}」共互发 {} 次，30 分钟内回应 {} 次（{:.0}%）",
                    t.topic,
                    total,
                    resp,
                    rate * 100.0
                ),
            })
        })
        .collect();
    global_badges.truncate(6);

    let mut member_raw: Vec<MemberVideoAcc> = member_map.into_values().collect();
    member_raw.sort_by(|a, b| {
        (b.sent + b.received)
            .cmp(&(a.sent + a.received))
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });

    let top_topic_names: Vec<String> = topics.iter().take(6).map(|t| t.topic.clone()).collect();
    let mut matrix: Vec<VideoResonanceCell> = Vec::new();
    for m in member_raw.iter().take(8) {
        for tname in &top_topic_names {
            if let Some(&(s, r, resp)) = m.topics.get(tname) {
                matrix.push(VideoResonanceCell {
                    conv_id: m.conv_id.clone(),
                    contact_name: m.name.clone(),
                    topic: tname.clone(),
                    sent: s,
                    received: r,
                    responded: resp,
                    response_rate: opt_rate(resp, s + r),
                });
            }
        }
    }

    let members: Vec<MemberVideoResonance> = member_raw
        .into_iter()
        .map(|m| {
            let median = median_i64(m.latencies);
            let resonance_index = calc_resonance_index(
                m.sent,
                m.received,
                m.sent_responded,
                m.received_responded,
                median,
            );
            let mut topic_list: Vec<(String, i64, i64)> = m
                .topics
                .into_iter()
                .map(|(t, (s, r, resp))| (t, s + r, resp))
                .collect();
            topic_list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

            let badges: Vec<ResonanceBadge> = topic_list
                .iter()
                .filter(|(t, total, resp)| {
                    t != UNCLASSIFIED_TOPIC
                        && *total >= MIN_BADGE_TOPIC_SHARES
                        && (*resp as f64 / *total as f64) >= MIN_BADGE_RESPONSE_RATE
                })
                .take(3)
                .map(|(t, total, resp)| {
                    let rate = *resp as f64 / *total as f64;
                    ResonanceBadge {
                        label: topic_badge_label(t),
                        topic: t.clone(),
                        sample_count: *total,
                        response_rate: round3(rate),
                        reason: format!(
                            "与 {} 互发「{}」{} 次，30 分钟内回应 {} 次（{:.0}%）",
                            m.name,
                            t,
                            total,
                            resp,
                            rate * 100.0
                        ),
                    }
                })
                .collect();

            let top_topics = topic_list
                .into_iter()
                .take(3)
                .map(|(topic, count, _)| TopicCount { topic, count })
                .collect();

            MemberVideoResonance {
                conv_id: m.conv_id,
                name: m.name,
                is_group: m.is_group,
                sent: m.sent,
                received: m.received,
                sent_responded: m.sent_responded,
                received_responded: m.received_responded,
                sent_response_rate: opt_rate(m.sent_responded, m.sent),
                received_response_rate: opt_rate(m.received_responded, m.received),
                median_reply_secs: median,
                resonance_index,
                top_topics,
                badges,
            }
        })
        .collect();

    let total_shares = sent_total + received_total;
    let overall_median = median_i64(all_latencies);
    let overall_index = calc_resonance_index(
        sent_total,
        received_total,
        sent_resp_total,
        recv_resp_total,
        overall_median,
    );

    VideoResonanceReport {
        total_shares,
        sent_total,
        received_total,
        overall_response_rate: opt_rate(sent_resp_total + recv_resp_total, total_shares),
        overall_median_reply_secs: overall_median,
        resonance_index: overall_index,
        response_window_secs: RESPONSE_WINDOW_SECS,
        min_samples_for_index: MIN_RESONANCE_SAMPLES,
        min_samples_for_badge: MIN_BADGE_TOPIC_SHARES,
        formula_note: format!(
            "同频指数（0–100，至少 {} 次分享才计算）= 回应率×50% + 双向均衡度×30% + 回应速度分×20%；主题标签需该主题 ≥ {} 次且 30 分钟内回应率 ≥ 50%。",
            MIN_RESONANCE_SAMPLES, MIN_BADGE_TOPIC_SHARES
        ),
        caveat_note: "时间相邻（同会话 30 分钟内有另一方发言）仅说明有回应，无法证明认同或喜欢该视频。缺少主题的视频归入「未分类」。".to_string(),
        topics,
        members,
        matrix,
        badges: global_badges,
    }
}

fn week_bounds(date: NaiveDate) -> (String, NaiveDate, i64, i64) {
    let iso = date.iso_week();
    let label = format!("{:04}-W{:02}", iso.year(), iso.week());
    let monday = NaiveDate::from_isoywd_opt(iso.year(), iso.week(), Weekday::Mon).unwrap_or(date);
    let sunday = monday + ChronoDuration::days(6);
    let (start_ts, _) = local_day_bounds(monday);
    let (_, end_ts) = local_day_bounds(sunday);
    (label, monday, start_ts, end_ts)
}

fn month_bounds(year: i32, month: u32) -> (String, i64, i64) {
    let label = format!("{:04}-{:02}", year, month);
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap());
    let (next_y, next_m) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let next_first = NaiveDate::from_ymd_opt(next_y, next_m, 1).unwrap_or(first);
    let last = next_first.pred_opt().unwrap_or(first);
    let (start_ts, _) = local_day_bounds(first);
    let (_, end_ts) = local_day_bounds(last);
    (label, start_ts, end_ts)
}

fn compute_lifecycle(msgs: &[RawMsg], granularity: &str) -> LifecycleReport {
    if msgs.is_empty() {
        return LifecycleReport {
            granularity: granularity.to_string(),
            sufficient_history: false,
            min_active_buckets: MIN_LIFECYCLE_ACTIVE_BUCKETS,
            min_messages: MIN_LIFECYCLE_MESSAGES,
            current_stage: None,
            summary_note: "当前筛选范围暂无聊天记录。".to_string(),
            points: Vec::new(),
            turning_points: Vec::new(),
        };
    }

    let mut buckets: BTreeMap<String, BucketAcc> = BTreeMap::new();
    let mut prev_by_conv: HashMap<&str, i64> = HashMap::new();
    let mut min_monday: Option<NaiveDate> = None;
    let mut max_monday: Option<NaiveDate> = None;
    let mut min_ym: Option<(i32, u32)> = None;
    let mut max_ym: Option<(i32, u32)> = None;

    for m in msgs {
        let Some(dt) = Local.timestamp_opt(m.ts, 0).single() else {
            continue;
        };
        let date = dt.date_naive();
        let (key, start_ts, end_ts) = if granularity == "month" {
            let ym = (date.year(), date.month());
            min_ym = Some(min_ym.map_or(ym, |cur| cur.min(ym)));
            max_ym = Some(max_ym.map_or(ym, |cur| cur.max(ym)));
            month_bounds(date.year(), date.month())
        } else {
            let (label, monday, s, e) = week_bounds(date);
            min_monday = Some(min_monday.map_or(monday, |cur| cur.min(monday)));
            max_monday = Some(max_monday.map_or(monday, |cur| cur.max(monday)));
            (label, s, e)
        };

        let is_start = match prev_by_conv.get(m.conv_id.as_str()) {
            None => true,
            Some(&prev_ts) => m.ts - prev_ts >= SILENCE_GAP,
        };
        prev_by_conv.insert(m.conv_id.as_str(), m.ts);

        let entry = buckets.entry(key).or_insert_with(|| BucketAcc {
            start_ts,
            end_ts,
            ..Default::default()
        });
        entry.messages += 1;
        if m.is_me {
            entry.mine += 1;
            if is_start {
                entry.my_starts += 1;
            }
        } else {
            entry.theirs += 1;
            if is_start {
                entry.their_starts += 1;
            }
        }
    }

    // 补齐首尾之间的缺失周期（0 消息），保证沉默期与转折点判断准确
    if granularity == "month" {
        if let (Some((mut y, mut mo)), Some((ey, emo))) = (min_ym, max_ym) {
            let mut steps = 0usize;
            while (y, mo) <= (ey, emo) && steps < MAX_FILL_MONTHS {
                let (key, s, e) = month_bounds(y, mo);
                buckets.entry(key).or_insert_with(|| BucketAcc {
                    start_ts: s,
                    end_ts: e,
                    ..Default::default()
                });
                if mo == 12 {
                    y += 1;
                    mo = 1;
                } else {
                    mo += 1;
                }
                steps += 1;
            }
        }
    } else if let (Some(mut cur), Some(end)) = (min_monday, max_monday) {
        let mut steps = 0usize;
        while cur <= end && steps < MAX_FILL_WEEKS {
            let (key, _, s, e) = week_bounds(cur);
            buckets.entry(key).or_insert_with(|| BucketAcc {
                start_ts: s,
                end_ts: e,
                ..Default::default()
            });
            cur += ChronoDuration::days(7);
            steps += 1;
        }
    }

    let mut points: Vec<LifecyclePoint> = buckets
        .into_iter()
        .map(|(period, acc)| {
            let starts = acc.my_starts + acc.their_starts;
            LifecyclePoint {
                period,
                start_ts: acc.start_ts,
                end_ts: acc.end_ts,
                messages: acc.messages,
                mine: acc.mine,
                theirs: acc.theirs,
                my_starts: acc.my_starts,
                their_starts: acc.their_starts,
                initiative_ratio: opt_rate(acc.my_starts, starts),
                stage: None,
                is_turning_point: false,
                turning_note: None,
            }
        })
        .collect();
    points.sort_by_key(|p| p.start_ts);

    let active_buckets = points.iter().filter(|p| p.messages > 0).count();
    let total_messages: i64 = points.iter().map(|p| p.messages).sum();
    let sufficient =
        active_buckets >= MIN_LIFECYCLE_ACTIVE_BUCKETS && total_messages >= MIN_LIFECYCLE_MESSAGES;

    if !sufficient {
        return LifecycleReport {
            granularity: granularity.to_string(),
            sufficient_history: false,
            min_active_buckets: MIN_LIFECYCLE_ACTIVE_BUCKETS,
            min_messages: MIN_LIFECYCLE_MESSAGES,
            current_stage: None,
            summary_note: format!(
                "当前仅有 {} 个活跃{}、{} 条消息（需至少 {} 个活跃周期且 ≥ {} 条消息才会判定关系阶段），暂只展示趋势。",
                active_buckets,
                if granularity == "month" { "月" } else { "周" },
                total_messages,
                MIN_LIFECYCLE_ACTIVE_BUCKETS,
                MIN_LIFECYCLE_MESSAGES
            ),
            points,
            turning_points: Vec::new(),
        };
    }

    let n = points.len();
    let counts: Vec<f64> = points.iter().map(|p| p.messages as f64).collect();
    let mut ma = vec![0.0f64; n];
    for i in 0..n {
        let lo = i.saturating_sub(1);
        let hi = (i + 1).min(n - 1);
        let sum: f64 = counts[lo..=hi].iter().sum();
        ma[i] = sum / ((hi - lo + 1) as f64);
    }

    let mut peak_idx = 0usize;
    for i in 1..n {
        if points[i].messages > points[peak_idx].messages {
            peak_idx = i;
        }
    }
    let peak_val = points[peak_idx].messages as f64;

    let mut cum = 0i64;
    for i in 0..n {
        cum += points[i].messages;
        let stage = if i == peak_idx || (counts[i] >= peak_val * 0.85 && i.abs_diff(peak_idx) <= 1) {
            "峰值"
        } else if i < peak_idx && (i == 0 || (cum as f64) <= (total_messages as f64) * 0.15) {
            "初识"
        } else if i < peak_idx && i > 0 && ma[i] > ma[i - 1] * 1.15 {
            "升温"
        } else if i > peak_idx && ma[i] <= peak_val * 0.25 {
            "渐淡"
        } else if i > peak_idx && i >= 3 {
            let prev_slice_start = i.saturating_sub(3);
            let prev_avg = counts[prev_slice_start..i].iter().sum::<f64>()
                / ((i - prev_slice_start) as f64);
            if prev_avg >= 4.0 && counts[i] <= prev_avg * 0.35 {
                "渐淡"
            } else {
                "平稳"
            }
        } else {
            "平稳"
        };
        points[i].stage = Some(stage.to_string());
    }

    // 识别转折周期：显著升温、明显回落及峰值周
    let mut turning_points: Vec<TurningPoint> = Vec::new();
    for i in 2..n {
        let prev_lo = i.saturating_sub(3);
        let prev_avg = counts[prev_lo..i].iter().sum::<f64>() / ((i - prev_lo) as f64);
        let curr = counts[i];
        if curr >= 5.0 && prev_avg > 0.0 && curr >= prev_avg * 2.0 {
            let note = format!(
                "{} 消息升至 {} 条（较前几期均值 {:.0} 条显著升温）",
                points[i].period, points[i].messages, prev_avg
            );
            points[i].is_turning_point = true;
            points[i].turning_note = Some(note.clone());
            turning_points.push(TurningPoint {
                period: points[i].period.clone(),
                start_ts: points[i].start_ts,
                end_ts: points[i].end_ts,
                kind: "显著升温".to_string(),
                messages: points[i].messages,
                note,
            });
        } else if prev_avg >= 5.0 && curr <= prev_avg * 0.35 {
            let note = format!(
                "{} 消息回落至 {} 条（前几期均值 {:.0} 条）",
                points[i].period, points[i].messages, prev_avg
            );
            points[i].is_turning_point = true;
            points[i].turning_note = Some(note.clone());
            turning_points.push(TurningPoint {
                period: points[i].period.clone(),
                start_ts: points[i].start_ts,
                end_ts: points[i].end_ts,
                kind: "明显回落".to_string(),
                messages: points[i].messages,
                note,
            });
        }
    }

    if !points[peak_idx].is_turning_point {
        let note = format!(
            "{} 达到互动峰值（{} 条消息）",
            points[peak_idx].period, points[peak_idx].messages
        );
        points[peak_idx].is_turning_point = true;
        points[peak_idx].turning_note = Some(note.clone());
        turning_points.push(TurningPoint {
            period: points[peak_idx].period.clone(),
            start_ts: points[peak_idx].start_ts,
            end_ts: points[peak_idx].end_ts,
            kind: "互动峰值".to_string(),
            messages: points[peak_idx].messages,
            note,
        });
    }
    turning_points.sort_by_key(|t| t.start_ts);
    if turning_points.len() > 6 {
        turning_points = turning_points
            .into_iter()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
    }

    let current_stage = points.last().and_then(|p| p.stage.clone());
    let summary_note = format!(
        "共覆盖 {} 个{}（{} 个活跃），峰值在 {}（{} 条），当前处于「{}」阶段。",
        points.len(),
        if granularity == "month" { "月" } else { "周" },
        active_buckets,
        points[peak_idx].period,
        points[peak_idx].messages,
        current_stage.as_deref().unwrap_or("平稳")
    );

    LifecycleReport {
        granularity: granularity.to_string(),
        sufficient_history: true,
        min_active_buckets: MIN_LIFECYCLE_ACTIVE_BUCKETS,
        min_messages: MIN_LIFECYCLE_MESSAGES,
        current_stage,
        summary_note,
        points,
        turning_points,
    }
}

fn longest_mutual_streak(days: &BTreeSet<NaiveDate>) -> (i64, Option<NaiveDate>, Option<NaiveDate>) {
    let mut best_len = 0i64;
    let mut best_start = None;
    let mut best_end = None;
    let mut run_len = 0i64;
    let mut run_start = None;
    let mut prev: Option<NaiveDate> = None;

    for &d in days {
        if let Some(p) = prev {
            if (d - p).num_days() == 1 {
                run_len += 1;
            } else {
                run_len = 1;
                run_start = Some(d);
            }
        } else {
            run_len = 1;
            run_start = Some(d);
        }
        if run_len > best_len {
            best_len = run_len;
            best_start = run_start;
            best_end = Some(d);
        }
        prev = Some(d);
    }
    (best_len, best_start, best_end)
}

fn compute_spark(msgs: &[RawMsg]) -> SparkCompanionshipReport {
    let mut per: HashMap<String, SparkAcc> = HashMap::new();
    let mut all_late_nights: BTreeSet<NaiveDate> = BTreeSet::new();
    let mut total_late_night_messages = 0i64;

    for m in msgs {
        let Some(dt) = Local.timestamp_opt(m.ts, 0).single() else {
            continue;
        };
        let date = dt.date_naive();
        let hour = dt.hour();

        let acc = per.entry(m.conv_id.clone()).or_insert_with(|| SparkAcc {
            conv_id: m.conv_id.clone(),
            name: m.conv_name.clone(),
            is_group: m.is_group,
            messages: 0,
            day_sides: BTreeMap::new(),
            late_night_messages: 0,
            late_night_mine: 0,
            late_night_theirs: 0,
            late_night_nights: BTreeSet::new(),
            my_replies: Vec::new(),
            their_replies: Vec::new(),
            prev: None,
        });
        acc.messages += 1;
        let side = acc.day_sides.entry(date).or_insert((false, false));
        if m.is_me {
            side.0 = true;
        } else {
            side.1 = true;
        }

        // 深夜陪伴窗口：23:00 至次日 03:00（不含 03:00:00）；次日 00:00–02:59 归属前一日夜场，跨午夜计为同一个深夜
        if hour == 23 || hour < 3 {
            total_late_night_messages += 1;
            acc.late_night_messages += 1;
            if m.is_me {
                acc.late_night_mine += 1;
            } else {
                acc.late_night_theirs += 1;
            }
            let night_key = if hour < 3 {
                date.pred_opt().unwrap_or(date)
            } else {
                date
            };
            acc.late_night_nights.insert(night_key);
            all_late_nights.insert(night_key);
        }

        if let Some((prev_ts, prev_me)) = acc.prev {
            let gap = m.ts - prev_ts;
            if gap < SILENCE_GAP && prev_me != m.is_me && gap <= REPLY_MAX_GAP {
                if m.is_me {
                    acc.my_replies.push(gap);
                } else {
                    acc.their_replies.push(gap);
                }
            }
        }
        acc.prev = Some((m.ts, m.is_me));
    }

    let stats: Vec<SparkContactStat> = per
        .into_values()
        .map(|acc| {
            let mutual_days: BTreeSet<NaiveDate> = acc
                .day_sides
                .into_iter()
                .filter_map(|(d, (has_me, has_them))| (has_me && has_them).then_some(d))
                .collect();
            let (streak, s_start, s_end) = longest_mutual_streak(&mutual_days);
            let my_samples = acc.my_replies.len();
            let their_samples = acc.their_replies.len();
            let my_med = median_i64(acc.my_replies);
            let their_med = median_i64(acc.their_replies);
            let reply_gap_secs = match (my_med, their_med) {
                (Some(a), Some(b)) => Some(a - b),
                _ => None,
            };
            SparkContactStat {
                conv_id: acc.conv_id,
                name: acc.name,
                is_group: acc.is_group,
                messages: acc.messages,
                mutual_active_days: mutual_days.len() as i64,
                longest_mutual_streak: streak,
                streak_start: s_start.map(|d| d.format("%Y-%m-%d").to_string()),
                streak_end: s_end.map(|d| d.format("%Y-%m-%d").to_string()),
                late_night_messages: acc.late_night_messages,
                late_night_mine: acc.late_night_mine,
                late_night_theirs: acc.late_night_theirs,
                late_night_nights: acc.late_night_nights.len() as i64,
                late_night_ratio: if acc.messages > 0 {
                    round3(acc.late_night_messages as f64 / acc.messages as f64)
                } else {
                    0.0
                },
                my_reply_median_secs: my_med,
                their_reply_median_secs: their_med,
                my_reply_samples: my_samples,
                their_reply_samples: their_samples,
                reply_gap_secs,
            }
        })
        .collect();

    let mut streak_ranking = stats.clone();
    streak_ranking.sort_by(|a, b| {
        b.longest_mutual_streak
            .cmp(&a.longest_mutual_streak)
            .then_with(|| b.mutual_active_days.cmp(&a.mutual_active_days))
            .then_with(|| b.messages.cmp(&a.messages))
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });

    let mut late_night_ranking: Vec<SparkContactStat> = stats
        .iter()
        .filter(|s| s.late_night_messages > 0)
        .cloned()
        .collect();
    late_night_ranking.sort_by(|a, b| {
        b.late_night_messages
            .cmp(&a.late_night_messages)
            .then_with(|| b.late_night_nights.cmp(&a.late_night_nights))
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });

    let mut reply_comparison = stats;
    reply_comparison.sort_by(|a, b| {
        b.messages
            .cmp(&a.messages)
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });

    SparkCompanionshipReport {
        local_methodology_note: "以下连续互动天数（按本机自然日双方均有发言计）、深夜陪伴（23:00–次日 03:00，跨午夜计同一夜）与回复速度均由本地聊天记录独立计算，与抖音平台官方火花标识无关。".to_string(),
        late_night_window: "23:00 – 次日 03:00".to_string(),
        total_late_night_messages,
        total_late_night_nights: all_late_nights.len() as i64,
        streak_ranking,
        late_night_ranking,
        reply_comparison,
    }
}

/// 按时间区间与会话范围查询原话（用于关系生命周期曲线点击、那年今日与渐淡提醒回看原话）。
pub fn period_messages(
    conn: &Connection,
    filter: &StatsFilter,
    start_ts: i64,
    end_ts: i64,
    limit: usize,
) -> Result<Vec<SlotMessage>> {
    if !db::table_exists(conn, "messages")? {
        return Ok(Vec::new());
    }
    let scoped = StatsFilter {
        excluded_conv_ids: filter.excluded_conv_ids.clone(),
        year: None,
        since: Some(start_ts),
        until: Some(end_ts),
        conv_ids: filter.conv_ids.clone(),
        include_groups: filter.include_groups,
    };
    let mut sql = String::from(
        "SELECT m.ts, m.is_me, m.sender_name, c.name, m.content, m.conv_id, m.id
         FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let _ = append_filter_sql(conn, &mut sql, &mut args, &scoped)?;
    sql.push_str(" ORDER BY m.ts DESC, m.id DESC LIMIT ?");
    args.push(SqlValue::Integer(limit.clamp(1, 200) as i64));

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
    }
    out.reverse();
    Ok(out)
}

fn is_leap_year(year: i32) -> bool {
    NaiveDate::from_ymd_opt(year, 2, 29).is_some()
}

/// 那年今日与渐淡提醒：
/// - 查询往年同月同日的密集对话片段（非闰年 02-28 同时回溯往年闰日 02-29）；
/// - 查询历史高频（累计 ≥ 30 条）且最近 `fading_days` 天未联系的对象。
pub fn get_daily_memory_cards(
    conn: &Connection,
    conv_ids: Option<Vec<String>>,
    include_groups: bool,
    reference_date: Option<&str>,
    fading_days: Option<i64>,
) -> Result<DailyMemoryCardsReport> {
    let ref_date = reference_date
        .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
        .unwrap_or_else(|| Local::now().date_naive());
    let fading_threshold = fading_days.unwrap_or(DEFAULT_FADING_DAYS).max(1);
    let thresholds = DailyMemoryThresholds {
        fading_days: fading_threshold,
        min_history_messages: MIN_FADING_HISTORY_MESSAGES,
        min_on_this_day_messages: MIN_ON_THIS_DAY_MESSAGES,
    };

    if !db::table_exists(conn, "messages")? {
        return Ok(DailyMemoryCardsReport {
            reference_date: ref_date.format("%Y-%m-%d").to_string(),
            thresholds,
            on_this_day: Vec::new(),
            fading_contacts: Vec::new(),
        });
    }

    let filter = StatsFilter {
        excluded_conv_ids: Vec::new(),
        year: None,
        since: None,
        until: None,
        conv_ids,
        include_groups,
    };
    let mut sql = String::from(
        "SELECT m.conv_id, c.name, m.ts, m.content, m.id
         FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let _ = append_filter_sql(conn, &mut sql, &mut args, &filter)?;
    sql.push_str(" ORDER BY m.ts ASC, m.id ASC");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;

    let include_leap_on_feb28 =
        ref_date.month() == 2 && ref_date.day() == 28 && !is_leap_year(ref_date.year());

    struct OtdAcc {
        msg_id: String,
        year: i32,
        month: u32,
        day: u32,
        conv_id: String,
        contact_name: String,
        count: i64,
        start_ts: i64,
        end_ts: i64,
        preview: String,
    }
    struct FadeAcc {
        conv_id: String,
        contact_name: String,
        total_messages: i64,
        last_ts: i64,
        last_date: NaiveDate,
    }

    let mut otd_map: HashMap<(i32, u32, u32, String), OtdAcc> = HashMap::new();
    let mut fade_map: HashMap<String, FadeAcc> = HashMap::new();

    for row in rows {
        let (conv_id, contact_name, ts, content, msg_id) = row?;
        let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
            continue;
        };
        let d = dt.date_naive();

        // 统计历史总量与最后联系时间（忽略晚于基准日的未来记录）
        if d <= ref_date {
            let fe = fade_map.entry(conv_id.clone()).or_insert_with(|| FadeAcc {
                conv_id: conv_id.clone(),
                contact_name: contact_name.clone(),
                total_messages: 0,
                last_ts: ts,
                last_date: d,
            });
            fe.total_messages += 1;
            if ts >= fe.last_ts {
                fe.last_ts = ts;
                fe.last_date = d;
            }
        }

        // 往年同月同日（含非闰年 02-28 兼容闰日 02-29）
        if d.year() < ref_date.year() {
            let exact_match = d.month() == ref_date.month() && d.day() == ref_date.day();
            let leap_fallback = include_leap_on_feb28 && d.month() == 2 && d.day() == 29;
            if exact_match || leap_fallback {
                let key = (d.year(), d.month(), d.day(), conv_id.clone());
                let trimmed = content.trim();
                let entry = otd_map.entry(key).or_insert_with(|| OtdAcc {
                    year: d.year(),
                    month: d.month(),
                    day: d.day(),
                    conv_id: conv_id.clone(),
                    contact_name: contact_name.clone(),
                    count: 0,
                    start_ts: ts,
                    end_ts: ts,
                    preview: String::new(),
                    msg_id: msg_id.clone(),
                });
                entry.count += 1;
                if ts < entry.start_ts {
                    entry.start_ts = ts;
                }
                if ts > entry.end_ts {
                    entry.end_ts = ts;
                }
                if entry.preview.is_empty() && !trimmed.is_empty() {
                    entry.msg_id = msg_id;
                    entry.preview = take_chars(trimmed.lines().next().unwrap_or(trimmed), 42);
                }
            }
        }
    }

    let mut on_this_day: Vec<OnThisDayCard> = otd_map
        .into_values()
        .filter(|a| a.count >= MIN_ON_THIS_DAY_MESSAGES)
        .map(|a| {
            let date_str = format!("{:04}-{:02}-{:02}", a.year, a.month, a.day);
            OnThisDayCard {
                id: format!("otd:{}:{}", date_str, a.conv_id),
                year: a.year,
                years_ago: ref_date.year() - a.year,
                date: date_str,
                is_leap_day: a.month == 2 && a.day == 29,
                conv_id: a.conv_id,
                contact_name: a.contact_name,
                message_count: a.count,
                start_ts: a.start_ts,
                end_ts: a.end_ts,
                preview: a.preview,
                msg_id: a.msg_id,
            }
        })
        .collect();
    on_this_day.sort_by(|a, b| {
        b.message_count
            .cmp(&a.message_count)
            .then_with(|| b.year.cmp(&a.year))
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });
    on_this_day.truncate(8);

    let mut fading_contacts: Vec<FadingContactCard> = fade_map
        .into_values()
        .filter_map(|a| {
            if a.total_messages < MIN_FADING_HISTORY_MESSAGES {
                return None;
            }
            let days_silent = (ref_date - a.last_date).num_days();
            if days_silent < fading_threshold {
                return None;
            }
            let (win_start, win_end) = local_day_bounds(a.last_date);
            Some(FadingContactCard {
                id: format!("fade:{}", a.conv_id),
                conv_id: a.conv_id,
                contact_name: a.contact_name,
                total_messages: a.total_messages,
                last_ts: a.last_ts,
                last_date: a.last_date.format("%Y-%m-%d").to_string(),
                days_silent,
                last_window_start_ts: win_start.min(a.last_ts),
                last_window_end_ts: win_end.max(a.last_ts),
            })
        })
        .collect();
    fading_contacts.sort_by(|a, b| {
        b.total_messages
            .cmp(&a.total_messages)
            .then_with(|| b.days_silent.cmp(&a.days_silent))
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });
    fading_contacts.truncate(8);

    Ok(DailyMemoryCardsReport {
        reference_date: ref_date.format("%Y-%m-%d").to_string(),
        thresholds,
        on_this_day,
        fading_contacts,
    })
}

/// 校验并标记今日每日记忆托盘提醒：
/// - 开关关闭时不推送、不写标记；
/// - 同一自然日已推送过时不再重复推送；
/// - 通知文案严格隐藏聊天正文与联系人姓名，仅含数量提示，同时携带供点击定位原话抽屉的目标区间。
pub fn check_and_mark_daily_notification(
    conn: &Connection,
    notif_cfg: &NotificationConfig,
    include_groups: bool,
    reference_date: Option<&str>,
) -> Result<Option<DailyNotificationPayload>> {
    if !notif_cfg.daily_memory_enabled {
        return Ok(None);
    }
    let ref_date = reference_date
        .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
        .unwrap_or_else(|| Local::now().date_naive());
    let today_str = ref_date.format("%Y-%m-%d").to_string();

    if db::get_meta(conn, DAILY_NOTIFY_META_KEY)?.as_deref() == Some(today_str.as_str()) {
        return Ok(None);
    }

    let report = get_daily_memory_cards(
        conn,
        None,
        include_groups,
        Some(&today_str),
        Some(notif_cfg.fading_days),
    )?;
    if report.on_this_day.is_empty() && report.fading_contacts.is_empty() {
        return Ok(None);
    }

    let mut parts = Vec::new();
    if !report.on_this_day.is_empty() {
        parts.push(format!("往年今日有 {} 段密集回忆", report.on_this_day.len()));
    }
    if !report.fading_contacts.is_empty() {
        parts.push(format!(
            "{} 位常聊好友超过 {} 天未联系",
            report.fading_contacts.len(),
            report.thresholds.fading_days
        ));
    }
    let body = format!("{}，点击打开栖语回看原话。", parts.join("，"));

    let (card_id, conv_id, start_ts, end_ts, drawer_title) =
        if let Some(first) = report.on_this_day.first() {
            (
                first.id.clone(),
                first.conv_id.clone(),
                first.start_ts,
                first.end_ts,
                format!(
                    "那年今日 · {}（{}年前 · {}）",
                    first.date, first.years_ago, first.contact_name
                ),
            )
        } else {
            let f = &report.fading_contacts[0];
            (
                f.id.clone(),
                f.conv_id.clone(),
                f.last_window_start_ts,
                f.last_window_end_ts,
                format!("上次与 {} 的对话（{}）", f.contact_name, f.last_date),
            )
        };

    db::set_meta(conn, DAILY_NOTIFY_META_KEY, &today_str)?;

    Ok(Some(DailyNotificationPayload {
        date: today_str,
        title: "栖语 · 今日记忆提醒".to_string(),
        body,
        card_id,
        conv_id,
        start_ts,
        end_ts,
        drawer_title,
    }))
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

    fn insert_msg(
        conn: &Connection,
        id: &str,
        conv_id: &str,
        is_me: i64,
        ts: i64,
        kind: &str,
        content: &str,
        item_id: Option<&str>,
    ) {
        conn.execute(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content, item_id) \
             VALUES (?1, ?2, 'u', '对方', ?3, ?4, 0, ?5, ?6, ?7)",
            rusqlite::params![id, conv_id, is_me, ts, kind, content, item_id],
        )
        .unwrap();
    }

    #[test]
    fn video_resonance_handles_consecutive_shares_window_boundary_no_reply_and_unclassified() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c1', '阿远', 'private', 10);
             INSERT INTO shared_videos(item_id, title, author, topic) VALUES
                ('v_fun1', '搞笑视频1', 'A', '搞笑日常'),
                ('v_fun2', '搞笑视频2', 'A', '搞笑日常'),
                ('v_fun3', '搞笑视频3', 'A', '搞笑日常'),
                ('v_food1', '探店1', 'B', '美食探店'),
                ('v_none', '无主题视频', 'C', '');",
        )
        .unwrap();

        let base = ts_local(2025, 5, 1, 20, 0, 0);
        // 连续分享 + 窗口边界测试：
        // s1 @ +0s -> 对方 +1860s（31 分钟）超出 1800s 边界 => 未回应
        // s2 @ +60s -> 对方 +1860s（恰好 1800s 边界）=> 已回应，延迟 1800s
        insert_msg(&conn, "m1", "c1", 1, base, "share", "分享1", Some("v_fun1"));
        insert_msg(&conn, "m2", "c1", 1, base + 60, "share", "分享2", Some("v_fun2"));
        insert_msg(&conn, "m3", "c1", 0, base + 1860, "text", "笑死我了", None);

        // 对方发搞笑视频，我 30 秒回 => 已回应
        insert_msg(&conn, "m4", "c1", 0, base + 4000, "share", "分享3", Some("v_fun3"));
        insert_msg(&conn, "m5", "c1", 1, base + 4030, "text", "确实好笑", None);

        // 连续两段分享，其中美食被回应，未分类视频之后无人回应
        insert_msg(&conn, "m6", "c1", 0, base + 8000, "share", "探店", Some("v_food1"));
        insert_msg(&conn, "m7", "c1", 1, base + 8060, "text", "周末去吃", None);
        insert_msg(&conn, "m8", "c1", 1, base + 12000, "share", "无主题", Some("v_none"));

        let rep = compute_interactions(&conn, &StatsFilter::default(), "week").unwrap();
        let vr = rep.video_resonance;
        assert_eq!(vr.total_shares, 5);
        assert_eq!(vr.sent_total, 3);
        assert_eq!(vr.received_total, 2);
        // s1(未回) + s2(1800s回) + m4(30s回) + m6(60s回) + m8(无人回) => 3/5 回应
        assert_eq!(vr.overall_response_rate, Some(0.6));
        assert_eq!(vr.overall_median_reply_secs, Some(60));
        assert!(vr.resonance_index.is_some());

        // 缺少主题归入「未分类」
        let unclassified = vr.topics.iter().find(|t| t.topic == "未分类").unwrap();
        assert_eq!(unclassified.sent, 1);
        assert_eq!(unclassified.sent_responded, 0);
        assert_eq!(unclassified.sent_response_rate, Some(0.0));

        // 搞笑日常共 3 次且 2 次回应 (66.7% >= 50%) => 获得「搞笑搭子」标签；未分类与样本<3的美食不发标签
        assert!(vr.badges.iter().any(|b| b.label == "搞笑搭子" && b.sample_count == 3));
        assert!(vr.badges.iter().all(|b| b.topic != "未分类" && b.topic != "美食探店"));

        // 筛选后空数据不报错
        let empty = compute_interactions(
            &conn,
            &StatsFilter {
                conv_ids: Some(vec![]),
                ..Default::default()
            },
            "week",
        )
        .unwrap();
        assert_eq!(empty.video_resonance.total_shares, 0);
        assert_eq!(empty.video_resonance.resonance_index, None);
    }

    #[test]
    fn spark_handles_midnight_crossing_leap_day_and_mutual_only_streak() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c_leap', '小满', 'private', 10)",
            [],
        )
        .unwrap();

        // 2024-02-28 双方发言（含 23:55 跨午夜到 2024-02-29 00:05）
        insert_msg(&conn, "l1", "c_leap", 1, ts_local(2024, 2, 28, 23, 50, 0), "text", "还没睡？", None);
        insert_msg(&conn, "l2", "c_leap", 0, ts_local(2024, 2, 28, 23, 55, 0), "text", "刚忙完", None);
        // 2024-02-29（闰日）双方发言，且 00:05 归入 02-28 同一场深夜
        insert_msg(&conn, "l3", "c_leap", 1, ts_local(2024, 2, 29, 0, 5, 0), "text", "早点休息", None);
        insert_msg(&conn, "l4", "c_leap", 0, ts_local(2024, 2, 29, 10, 0, 0), "text", "早安闰日", None);
        // 2024-03-01 双方发言 -> 连续 3 天（02-28, 02-29, 03-01）
        insert_msg(&conn, "l5", "c_leap", 1, ts_local(2024, 3, 1, 9, 0, 0), "text", "三月你好", None);
        insert_msg(&conn, "l6", "c_leap", 0, ts_local(2024, 3, 1, 9, 0, 0), "text", "秒回！", None); // 0秒回复
        // 2024-03-02 仅我单方发言（不计入双方连续天数），且 03:00:00 不算深夜
        insert_msg(&conn, "l7", "c_leap", 1, ts_local(2024, 3, 2, 3, 0, 0), "text", "三点不算深夜", None);

        let rep = compute_interactions(&conn, &StatsFilter::default(), "week").unwrap();
        let st = &rep.spark.streak_ranking[0];
        assert_eq!(st.longest_mutual_streak, 3);
        assert_eq!(st.streak_start.as_deref(), Some("2024-02-28"));
        assert_eq!(st.streak_end.as_deref(), Some("2024-03-01"));
        assert_eq!(st.mutual_active_days, 3);
        // 跨午夜 23:50, 23:55, 次日 00:05 共 3 条消息但仅计 1 个深夜；03:00:00 不计入
        assert_eq!(st.late_night_messages, 3);
        assert_eq!(st.late_night_nights, 1);
        // 对方两次回复：23:50->23:55 (300秒) 与 09:00:00->09:00:00 (0秒)，中位数为 150 秒
        assert_eq!(st.their_reply_samples, 2);
        assert_eq!(st.their_reply_median_secs, Some(150));
    }

    #[test]
    fn lifecycle_fills_missing_weeks_and_gates_insufficient_history() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('c_life', '小林', 'private', 40)",
            [],
        )
        .unwrap();

        // 先放少量消息验证历史不足只展示趋势
        insert_msg(&conn, "s1", "c_life", 1, ts_local(2025, 1, 6, 10, 0, 0), "text", "你好", None);
        insert_msg(&conn, "s2", "c_life", 0, ts_local(2025, 1, 20, 10, 0, 0), "text", "两周后", None);
        let short = compute_interactions(&conn, &StatsFilter::default(), "week").unwrap();
        assert!(!short.lifecycle.sufficient_history);
        assert_eq!(short.lifecycle.current_stage, None);
        // 补齐中间缺失的第 2 周
        assert_eq!(short.lifecycle.points.len(), 3);
        assert_eq!(short.lifecycle.points[1].messages, 0);

        // 构造 6 周的初识 -> 升温 -> 峰值 -> 渐淡曲线
        let week_counts = [
            (NaiveDate::from_ymd_opt(2025, 2, 3).unwrap(), 4),
            (NaiveDate::from_ymd_opt(2025, 2, 10).unwrap(), 10),
            (NaiveDate::from_ymd_opt(2025, 2, 17).unwrap(), 26),
            (NaiveDate::from_ymd_opt(2025, 2, 24).unwrap(), 14),
            (NaiveDate::from_ymd_opt(2025, 3, 3).unwrap(), 2),
            (NaiveDate::from_ymd_opt(2025, 3, 10).unwrap(), 1),
        ];
        let mut seq = 0;
        for (d, cnt) in week_counts {
            for k in 0..cnt {
                seq += 1;
                insert_msg(
                    &conn,
                    &format!("w{}", seq),
                    "c_life",
                    k % 2,
                    ts_local(d.year(), d.month(), d.day(), 12, (k % 59) as u32, 0),
                    "text",
                    "聊天内容",
                    None,
                );
            }
        }

        let full = compute_interactions(
            &conn,
            &StatsFilter {
                since: Some(ts_local(2025, 2, 1, 0, 0, 0)),
                ..Default::default()
            },
            "week",
        )
        .unwrap();
        assert!(full.lifecycle.sufficient_history);
        assert_eq!(full.lifecycle.current_stage.as_deref(), Some("渐淡"));
        assert!(!full.lifecycle.turning_points.is_empty());
        // 点击某周查看原话
        let peak_pt = full.lifecycle.points.iter().max_by_key(|p| p.messages).unwrap();
        let drill = period_messages(
            &conn,
            &StatsFilter::default(),
            peak_pt.start_ts,
            peak_pt.end_ts,
            50,
        )
        .unwrap();
        assert_eq!(drill.len(), 26);
    }

    #[test]
    fn daily_memory_cards_handle_leap_day_fading_and_notification_dedup_privacy() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES
                ('c_otd', '私密好友甲', 'private', 35),
                ('c_low', '低频路人乙', 'private', 5);",
        )
        .unwrap();

        // 2024-02-29 闰日 3 条消息 + 历史累计 35 条消息（全部早于 2025-02-28 超过 30 天）
        insert_msg(&conn, "o1", "c_otd", 0, ts_local(2024, 2, 29, 20, 0, 0), "text", "绝密正文不能出现在通知里", None);
        insert_msg(&conn, "o2", "c_otd", 1, ts_local(2024, 2, 29, 20, 1, 0), "text", "闰日快乐！", None);
        insert_msg(&conn, "o3", "c_otd", 0, ts_local(2024, 2, 29, 20, 2, 0), "text", "四年一次", None);
        for i in 0..32 {
            insert_msg(
                &conn,
                &format!("h{}", i),
                "c_otd",
                i % 2,
                ts_local(2024, 6, 1, 10, (i % 59) as u32, 0),
                "text",
                "历史高频记录",
                None,
            );
        }
        // 低频联系人不触发渐淡提醒
        for i in 0..5 {
            insert_msg(
                &conn,
                &format!("low{}", i),
                "c_low",
                0,
                ts_local(2024, 6, 1, 12, i as u32, 0),
                "text",
                "偶尔聊聊",
                None,
            );
        }

        // 非闰年 2025-02-28 应回溯 2024-02-29 闰日回忆，并识别 c_otd 渐淡（排除 c_low）
        let cards = get_daily_memory_cards(&conn, None, false, Some("2025-02-28"), Some(30)).unwrap();
        assert_eq!(cards.on_this_day.len(), 1);
        assert!(cards.on_this_day[0].is_leap_day);
        assert_eq!(cards.on_this_day[0].date, "2024-02-29");
        assert_eq!(cards.fading_contacts.len(), 1);
        assert_eq!(cards.fading_contacts[0].conv_id, "c_otd");

        // 1. 通知关闭时不推送且不写标记
        let mut cfg = NotificationConfig::default();
        assert!(check_and_mark_daily_notification(&conn, &cfg, false, Some("2025-02-28"))
            .unwrap()
            .is_none());
        assert!(db::get_meta(&conn, DAILY_NOTIFY_META_KEY).unwrap().is_none());

        // 2. 开启通知后首次推送，隐藏正文和联系人姓名
        cfg.daily_memory_enabled = true;
        let payload = check_and_mark_daily_notification(&conn, &cfg, false, Some("2025-02-28"))
            .unwrap()
            .expect("should notify once");
        assert!(!payload.body.contains("绝密正文"));
        assert!(!payload.body.contains("私密好友甲"));
        assert!(payload.body.contains("往年今日"));

        // 3. 同一天再次检查不重复推送
        assert!(check_and_mark_daily_notification(&conn, &cfg, false, Some("2025-02-28"))
            .unwrap()
            .is_none());
    }
}
