//! 对话切块（与原 `core/chunker.py` 逐字段一致，块 ID 的 SHA1 哈希完全对齐）。

use crate::config::ChunkConfig;
use crate::error::Result;
use chrono::{Local, TimeZone};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub id: String,
    pub conv_id: String,
    pub contact: String,
    pub is_group: bool,
    pub start_ts: i64,
    pub end_ts: i64,
    pub msg_count: i64,
    pub text: String,
}

#[derive(Debug, Clone)]
struct Line {
    ts: i64,
    speaker: String,
    kind: String,
    text: String,
    count: i64,
}

pub fn fmt_dt(ts: i64, fmt: &str) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format(fmt).to_string())
        .unwrap_or_default()
}

fn share_text(text: &str, topic: Option<&str>, tags: Option<&str>) -> String {
    let Some(topic) = topic.filter(|t| !t.is_empty()) else {
        return text.to_string();
    };
    let tag_list: Vec<String> = tags
        .and_then(|s| serde_json::from_str::<Vec<serde_json::Value>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .take(3)
        .collect();
    let label = if tag_list.is_empty() {
        topic.to_string()
    } else {
        format!("{}·{}", topic, tag_list.join("、"))
    };
    if let Some((first, rest)) = text.split_once('\n') {
        format!("{}（主题：{}）\n{}", first, label, rest)
    } else {
        format!("{}（主题：{}）", text, label)
    }
}

fn merge_emoji(lines: Vec<Line>) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(prev) = out.last_mut() {
            if line.kind == "emoji" && prev.kind == "emoji" && line.speaker == prev.speaker {
                let base = prev.text.split('×').next().unwrap_or("").to_string();
                if line.text == base {
                    prev.count += 1;
                    prev.text = format!("{}×{}", base, prev.count);
                } else {
                    prev.text.push_str(&line.text);
                    prev.count += 1;
                }
                continue;
            }
        }
        out.push(line);
    }
    out
}

fn render(lines: &[Line], contact: &str, is_group: bool) -> (String, i64) {
    let start = lines[0].ts;
    let end = lines[lines.len() - 1].ts;
    let same_day = fmt_dt(start, "%Y-%m-%d") == fmt_dt(end, "%Y-%m-%d");
    let end_fmt = if same_day { "%H:%M" } else { "%Y-%m-%d %H:%M" };
    let title = if is_group {
        format!("群聊「{}」", contact)
    } else {
        format!("与「{}」的私聊", contact)
    };
    let header = format!(
        "[{} | {} ~ {}]",
        title,
        fmt_dt(start, "%Y-%m-%d %H:%M"),
        fmt_dt(end, end_fmt)
    );
    let time_fmt = if same_day { "%H:%M" } else { "%m-%d %H:%M" };
    let body = lines
        .iter()
        .map(|x| format!("{} {}: {}", fmt_dt(x.ts, time_fmt), x.speaker, x.text))
        .collect::<Vec<_>>()
        .join("\n");
    let count: i64 = lines.iter().map(|x| x.count).sum();
    (format!("{}\n{}", header, body), count)
}

fn split_long(line: Line, max_chars: usize) -> Vec<Line> {
    let chars: Vec<char> = line.text.chars().collect();
    if chars.len() <= max_chars || max_chars == 0 {
        return vec![line];
    }
    chars
        .chunks(max_chars)
        .map(|chunk| Line {
            ts: line.ts,
            speaker: line.speaker.clone(),
            kind: line.kind.clone(),
            text: chunk.iter().collect(),
            count: 1,
        })
        .collect()
}

fn pack(session: Vec<Line>, cfg: &ChunkConfig) -> Vec<Vec<Line>> {
    let mut parts = Vec::new();
    let mut cur: Vec<Line> = Vec::new();
    let mut size: usize = 0;

    for line in session {
        let n = line.text.chars().count() + line.speaker.chars().count() + 8;
        if !cur.is_empty() && size + n > cfg.max_chars {
            let keep: Vec<Line> = if cfg.overlap_messages > 0 {
                let start = cur.len().saturating_sub(cfg.overlap_messages);
                let slice = &cur[start..];
                let keep_text_len: usize = slice.iter().map(|x| x.text.chars().count()).sum();
                if keep_text_len > cfg.max_chars / 2 {
                    Vec::new()
                } else {
                    slice.to_vec()
                }
            } else {
                Vec::new()
            };
            parts.push(cur);
            size = keep
                .iter()
                .map(|x| x.text.chars().count() + x.speaker.chars().count() + 8)
                .sum();
            cur = keep;
        }
        cur.push(line);
        size += n;
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

fn chunk_id(conv_id: &str, text: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("{}\n{}", conv_id, text).as_bytes());
    hex::encode(hasher.finalize())[..20].to_string()
}

/// 从数据库中生成全部聊天块（顺序与哈希与 Python `core/chunker.py` 完全一致）。
pub fn build_chunks(
    conn: &Connection,
    cfg: &ChunkConfig,
    include_groups: bool,
) -> Result<Vec<Chunk>> {
    let mut conv_stmt =
        conn.prepare("SELECT id, name, type FROM conversations ORDER BY id")?;
    let convs: Vec<(String, String, String)> = conv_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;

    let mut msg_stmt = conn.prepare(
        "SELECT m.ts, m.is_me, m.sender_name, m.kind, m.content, v.topic, v.tags
         FROM messages m LEFT JOIN shared_videos v ON v.item_id = m.item_id
         WHERE m.conv_id = ?1 ORDER BY m.ts, m.id",
    )?;

    let mut out = Vec::new();
    for (conv_id, conv_name, conv_type) in convs {
        let is_group = conv_type == "group";
        if is_group && !include_groups {
            continue;
        }
        let rows = msg_stmt.query_map(params![conv_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?;

        let mut lines = Vec::new();
        for row in rows {
            let (ts, is_me, sender_name, kind, content, topic, tags) = row?;
            let speaker = if is_me != 0 {
                "我".to_string()
            } else {
                sender_name
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| conv_name.clone())
            };
            let text = if kind == "share" {
                share_text(&content, topic.as_deref(), tags.as_deref())
            } else {
                content
            };
            lines.extend(split_long(
                Line {
                    ts,
                    speaker,
                    kind,
                    text,
                    count: 1,
                },
                cfg.max_chars,
            ));
        }

        let mut sessions: Vec<Vec<Line>> = Vec::new();
        let mut cur_sess: Vec<Line> = Vec::new();
        let gap_secs = cfg.gap_minutes * 60;
        for line in lines {
            if let Some(last) = cur_sess.last() {
                if line.ts - last.ts > gap_secs {
                    sessions.push(cur_sess);
                    cur_sess = Vec::new();
                }
            }
            cur_sess.push(line);
        }
        if !cur_sess.is_empty() {
            sessions.push(cur_sess);
        }

        for sess in sessions {
            for part in pack(merge_emoji(sess), cfg) {
                let (text, count) = render(&part, &conv_name, is_group);
                let id = chunk_id(&conv_id, &text);
                out.push(Chunk {
                    id,
                    conv_id: conv_id.clone(),
                    contact: conv_name.clone(),
                    is_group,
                    start_ts: part[0].ts,
                    end_ts: part[part.len() - 1].ts,
                    msg_count: count,
                    text,
                });
            }
        }
    }
    Ok(out)
}
