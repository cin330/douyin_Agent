//! 离线单文件 HTML 年度报告生成器（与原 `core/report.py` 一致）。

use crate::ai::router::{LlmRouter, LlmTask};
use crate::charts::{self, escape_html, fmt_int};
use crate::chunker::fmt_dt;
use crate::config::Paths;
use crate::error::Result;
use crate::llm::{ChatMessage, ChatOptions, LlmClient};
use crate::stats::{fmt_duration, stats_card, StatsReport, WEEKDAYS};
use chrono::Local;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn period_label(s: &StatsReport) -> String {
    if let Some(y) = s.range.year {
        return format!("{} 年", y);
    }
    if let (Some(a), Some(b)) = (s.totals.first_ts, s.totals.last_ts) {
        return format!("{} ~ {}", fmt_dt(a, "%Y-%m-%d"), fmt_dt(b, "%Y-%m-%d"));
    }
    "全部".to_string()
}

pub fn facts(s: &StatsReport) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(b) = &s.busiest_day {
        out.push((
            format!("{} 条", b.count),
            format!("最忙的一天是 {}，主要在和「{}」聊天", b.date, b.contact),
        ));
    }
    if let Some(n) = &s.latest_night {
        out.push((
            n.time.clone(),
            format!("你最晚的一条消息，{} 发给「{}」", n.date, n.contact),
        ));
    }
    out.push((
        format!("{:.0}%", s.late_night_ratio * 100.0),
        "的消息发生在凌晨 0～5 点".to_string(),
    ));
    if let Some(streak) = s.contacts.iter().max_by_key(|c| c.longest_streak) {
        out.push((
            format!("{} 天", streak.longest_streak),
            format!("和「{}」最长连续每天都聊天", streak.name),
        ));
    }
    if let Some(fast) = s
        .contacts
        .iter()
        .filter(|c| c.my_reply_median.is_some())
        .min_by_key(|c| c.my_reply_median.unwrap_or(i64::MAX))
    {
        out.push((
            fmt_duration(fast.my_reply_median),
            format!("你回复「{}」的中位数时间，回得最快", fast.name),
        ));
    }
    out
}

pub async fn narrative_with_router(
    s: &StatsReport,
    paths: &Paths,
    router: &LlmRouter,
) -> Result<String> {
    let tpl = fs::read_to_string(paths.prompts_dir().join("annual_report.md")).unwrap_or_else(|_| {
        "根据以下 {period} 统计写一段温暖真诚的年度寄语。\n\n{stats}\n\n{facts}".to_string()
    });
    let facts_str = facts(s)
        .into_iter()
        .map(|(v, d)| format!("- {}：{}", v, d))
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = tpl
        .replace("{period}", &period_label(s))
        .replace("{stats}", &stats_card(s, 8))
        .replace("{facts}", &facts_str);
    let text = router
        .chat(
            LlmTask::ReportNarrative,
            &[ChatMessage::user(prompt)],
            ChatOptions {
                max_tokens: Some(1200),
                json_mode: false,
                temperature: None,
                ..Default::default()
            },
        )
        .await?;
    Ok(text.trim().to_string())
}

pub async fn narrative(s: &StatsReport, paths: &Paths, llm: &LlmClient) -> Result<String> {
    let tpl = fs::read_to_string(paths.prompts_dir().join("annual_report.md")).unwrap_or_else(|_| {
        "根据以下 {period} 统计写一段温暖真诚的年度寄语。\n\n{stats}\n\n{facts}".to_string()
    });
    let facts_str = facts(s)
        .into_iter()
        .map(|(v, d)| format!("- {}：{}", v, d))
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = tpl
        .replace("{period}", &period_label(s))
        .replace("{stats}", &stats_card(s, 8))
        .replace("{facts}", &facts_str);
    let text = llm
        .chat(
            &[ChatMessage::user(prompt)],
            ChatOptions {
                max_tokens: Some(1200),
                json_mode: false,
                temperature: None,
                ..Default::default()
            },
        )
        .await?;
    Ok(text.trim().to_string())
}

fn facts_html(s: &StatsReport) -> String {
    let cells = facts(s)
        .into_iter()
        .map(|(v, d)| format!(r#"<div class="fact"><b>{}</b>{}</div>"#, escape_html(&v), escape_html(&d)))
        .collect::<String>();
    format!(r#"<div class="facts">{}</div>"#, cells)
}

fn relationship_table(s: &StatsReport, limit: usize) -> String {
    let rows = s
        .contacts
        .iter()
        .take(limit)
        .map(|c| {
            let start = match c.my_start_ratio {
                Some(r) => format!("{:.0}%", r * 100.0),
                None => "-".to_string(),
            };
            format!(
                "<tr><td>{}</td><td class='num'>{:.0}%</td><td class='num'>{}</td><td class='num'>{}</td><td class='num'>{}</td><td class='num'>{} 天</td></tr>",
                escape_html(&c.name),
                c.my_ratio * 100.0,
                start,
                escape_html(&fmt_duration(c.my_reply_median)),
                escape_html(&fmt_duration(c.their_reply_median)),
                c.longest_streak
            )
        })
        .collect::<String>();
    format!(
        r#"<figure class="viz-card"><h3>羁绊 · 关系分析</h3><p class="viz-sub">「主动开启」= 沉默 6 小时以上后先发消息；回复时间取中位数，超过 12 小时的不算回复</p><div class='viz-table'><table><tr><th>聊天对象</th><th class='num'>我的消息占比</th><th class='num'>我主动开启</th><th class='num'>我回复</th><th class='num'>对方回复</th><th class='num'>最长连续</th></tr>{}</table></div></figure>"#,
        rows
    )
}

pub fn render_html(s: &StatsReport, story: Option<&str>) -> String {
    let t = &s.totals;
    let period = period_label(s);
    let mut body = Vec::new();
    body.push(format!("<h1>拾光 · {}</h1>", escape_html(&period)));
    body.push(format!(
        r#"<p class="muted">{} 个聊天对象 · 生成于 {} · 数据只在你的电脑上</p>"#,
        t.contacts,
        Local::now().format("%Y-%m-%d %H:%M")
    ));
    body.push(format!(
        r#"<div class="hero">{}</div><p class="muted">条私信消息</p>"#,
        fmt_int(t.messages)
    ));
    let mine_note = if t.messages > 0 {
        Some(format!("占 {:.0}%", (t.mine as f64 / t.messages as f64) * 100.0))
    } else {
        None
    };
    body.push(charts::stat_tiles(&[
        ("我发出", fmt_int(t.mine), mine_note),
        ("活跃天数", t.active_days.to_string(), None),
        (
            "分享视频",
            fmt_int(t.shares),
            Some(format!("{} 个不同视频", fmt_int(t.videos))),
        ),
        ("表情", fmt_int(t.emoji), None),
        ("语音", fmt_int(t.voice), None),
    ]));

    if let Some(st) = story.filter(|x| !x.trim().is_empty()) {
        let paras = st
            .split('\n')
            .filter(|p| !p.trim().is_empty())
            .map(|p| format!("<p>{}</p>", escape_html(p)))
            .collect::<String>();
        body.push(format!(r#"<h2>年度寄语</h2><div class="prose">{}</div>"#, paras));
    }

    body.push("<h2>一年的聊天节奏</h2>".to_string());
    let unique_years: HashSet<&str> = s
        .monthly
        .iter()
        .filter_map(|m| m.month.get(0..4))
        .collect();
    let single_year = unique_years.len() == 1;
    let labels: Vec<String> = s
        .monthly
        .iter()
        .map(|m| {
            if single_year {
                m.month
                    .get(5..)
                    .and_then(|mm| mm.parse::<u32>().ok())
                    .map(|n| format!("{}月", n))
                    .unwrap_or_else(|| m.month.clone())
            } else {
                m.month.clone()
            }
        })
        .collect();
    let mine_vals: Vec<f64> = s.monthly.iter().map(|m| m.mine as f64).collect();
    let their_vals: Vec<f64> = s.monthly.iter().map(|m| m.theirs as f64).collect();
    body.push(charts::stacked_columns(
        "每月消息数",
        &labels,
        &[("我", mine_vals), ("对方", their_vals)],
        Some("蓝色是你发出的，橙色是对方发来的"),
    ));

    let hour_cols: Vec<String> = (0..24).map(|h| format!("{}点", h)).collect();
    body.push(charts::heatmap(
        "什么时候最爱聊天",
        &WEEKDAYS,
        &hour_cols,
        &s.heatmap,
        Some("颜色越深，那个时段的消息越多"),
        "条",
    ));
    body.push(facts_html(s));

    body.push("<h2>和谁聊得最多</h2>".to_string());
    let contact_bars: Vec<(String, f64)> = s
        .contacts
        .iter()
        .take(10)
        .map(|c| (c.name.clone(), c.messages as f64))
        .collect();
    body.push(charts::hbar("消息数排行", &contact_bars, None, "条", 9));
    body.push(relationship_table(s, 10));

    if !s.share_topics.is_empty() {
        body.push("<h2>同频 · 视频分享</h2>".to_string());
        let top_topics: Vec<_> = s.share_topics.iter().take(10).collect();
        let cats: Vec<String> = top_topics.iter().map(|x| x.topic.clone()).collect();
        let sent: Vec<f64> = top_topics.iter().map(|x| x.sent as f64).collect();
        let recv: Vec<f64> = top_topics.iter().map(|x| x.received as f64).collect();
        body.push(charts::grouped_hbar(
            "分享视频的主题",
            &cats,
            &[("我发出", sent), ("我收到", recv)],
            Some("按分享次数统计；主题由 AI 根据视频标题归类"),
            7,
        ));
        if !s.share_authors_top.is_empty() {
            let chips = s
                .share_authors_top
                .iter()
                .map(|(a, n)| format!("<span>{}<small>{}</small></span>", escape_html(a), n))
                .collect::<String>();
            body.push(format!(
                r#"<figure class="viz-card"><h3>你最常转发的作者</h3><div class="chips">{}</div></figure>"#,
                chips
            ));
        }
    }

    body.push("<h2>你的表达方式</h2>".to_string());
    if !s.emoji_top.is_empty() {
        let note = if s.emoji_generic > 0 {
            Some(format!(
                "另有 {} 个表情无法识别名字，未计入",
                fmt_int(s.emoji_generic)
            ))
        } else {
            None
        };
        let emoji_bars: Vec<(String, f64)> = s
            .emoji_top
            .iter()
            .map(|(e, n)| (e.clone(), *n as f64))
            .collect();
        body.push(charts::hbar(
            "最常用的表情",
            &emoji_bars,
            note.as_deref(),
            "次",
            12,
        ));
    }
    if !s.words_top.is_empty() {
        let chips = s
            .words_top
            .iter()
            .map(|(w, n)| format!("<span>{}<small>{}</small></span>", escape_html(w), n))
            .collect::<String>();
        body.push(format!(
            r#"<figure class="viz-card"><h3>你的高频词</h3><p class="viz-sub">只统计你自己发的文字，去掉了「的、了、吗」这类常见词</p><div class="chips">{}</div></figure>"#,
            chips
        ));
    }

    body.push(
        "<footer>由栖语在本机生成。统计由代码计算；年度寄语由 AI 根据统计数字撰写。</footer>"
            .to_string(),
    );
    charts::page(&format!("拾光 · {}", period), &body.join(""))
}

pub fn write_report_to_dir(
    s: &StatsReport,
    out_dir: &Path,
    story: Option<&str>,
) -> Result<PathBuf> {
    fs::create_dir_all(out_dir)?;
    let filename = match s.range.year {
        Some(y) => format!("拾光-{}.html", y),
        None => "拾光-全部.html".to_string(),
    };
    let target = out_dir.join(filename);
    let html = render_html(s, story);
    fs::write(&target, html.as_bytes())?;
    Ok(target)
}

pub fn write_report(s: &StatsReport, paths: &Paths, story: Option<&str>) -> Result<PathBuf> {
    write_report_to_dir(s, &paths.reports(), story)
}
