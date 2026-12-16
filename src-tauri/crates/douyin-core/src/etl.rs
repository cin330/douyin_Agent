//! 消息清洗（与原 `core/etl.py` 逐规则一致）。
//!
//! 输入一条 ChatLab 消息的 `(type, content)`，输出 `Option<Cleaned>`；返回 `None` 表示丢弃。
//! 判断以内容为主、类型为辅，任何输入都不会 panic。

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::OnceLock;

// ChatLab v0.0.2 消息类型编号
pub const TEXT: i32 = 0;
pub const IMAGE: i32 = 1;
pub const VOICE: i32 = 2;
pub const VIDEO: i32 = 3;
pub const FILE: i32 = 4;
pub const EMOJI: i32 = 5;
pub const LINK: i32 = 7;
pub const LOCATION: i32 = 8;
pub const RED_PACKET: i32 = 20;
pub const TRANSFER: i32 = 21;
pub const POKE: i32 = 22;
pub const CALL: i32 = 23;
pub const SHARE: i32 = 24;
pub const REPLY: i32 = 25;
pub const FORWARD: i32 = 26;
pub const CONTACT: i32 = 27;
pub const SYSTEM: i32 = 80;
pub const RECALL: i32 = 81;
pub const OTHER: i32 = 99;

pub const KINDS: &[&str] = &[
    "text", "emoji", "voice", "image", "video", "share", "card", "forward", "call", "file",
    "location", "money", "other",
];

pub const MAX_FORWARD_CHARS: usize = 1000;

const IMAGE_LABELS: &[&str] = &["[图片]", "[图片未下载]", "[照片]"];
const CALL_LABELS: &[&str] = &["[通话成功]", "[视频通话邀请]", "[语音通话]", "[视频通话]", "[通话]"];
const SYSTEM_EXACT: &[&str] = &["[系统消息]"];
const SYSTEM_PREFIX: &[&str] = &["[系统] ", "[系统]"];
const SHARE_PREFIX: &[&str] = &["[分享", "[一起看视频]", "[链接]"];
const GENERIC_EMOJI: &[&str] = &["[sticker]", "[Sticker]", "[动画表情]", "[自定义表情]"];

struct Patterns {
    invisible: Regex,
    blank_lines: Regex,
    spaces: Regex,
    url: Regex,
    url_full: Regex,
    data_url: Regex,
    path: Regex,
    emoji_only: Regex,
    bracket_only: Regex,
    voice: Regex,
    video: Regex,
    recall: Regex,
    label_prefix: Regex,
    numeric_label: Regex,
    video_url: Regex,
    hashtag: Regex,
    emoji_token: Regex,
}

fn patterns() -> &'static Patterns {
    static PAT: OnceLock<Patterns> = OnceLock::new();
    PAT.get_or_init(|| {
        let bracket = r"\[[^\[\]\n]{1,20}\]";
        let unicode_emoji =
            r"\u{1f000}-\u{1faff}\u{2600}-\u{27bf}\u{2b00}-\u{2bff}\u{fe0f}\u{200d}\u{1f3fb}-\u{1f3ff}";
        Patterns {
            invisible: Regex::new(
                r"[\u{200b}-\u{200f}\u{2028}\u{2029}\u{202a}-\u{202e}\u{2060}-\u{2064}\u{feff}\x00-\x08\x0b\x0c\x0e-\x1f\x7f]",
            )
            .unwrap(),
            blank_lines: Regex::new(r"\n\s*\n+").unwrap(),
            spaces: Regex::new(r"[ \t　]+").unwrap(),
            url: Regex::new(r"https?://\S+").unwrap(),
            url_full: Regex::new(r"^https?://\S+$").unwrap(),
            data_url: Regex::new(r"data:[\w/+.-]+;base64,[A-Za-z0-9+/=]+").unwrap(),
            path: Regex::new(r"^(?:[A-Za-z]:\\|/|\.{1,2}/)\S+\.\w{2,5}$").unwrap(),
            emoji_only: Regex::new(&format!(r"^(?:{}|[{}]|\s)+$", bracket, unicode_emoji)).unwrap(),
            bracket_only: Regex::new(&format!(r"^(?:{})+$", bracket)).unwrap(),
            voice: Regex::new(r#"^\[语音(?:\s*\d+(?:\.\d+)?\s*(?:秒|s|″|"))?\]\s*"#).unwrap(),
            video: Regex::new(r"^\[视频(?:\s*\d+(?:\.\d+)?\s*(?:秒|s))?\]\s*").unwrap(),
            recall: Regex::new(r"^.{0,30}撤回了一条消息[。.]?$").unwrap(),
            label_prefix: Regex::new(r"^\[[^\[\]\n]{1,8}\]").unwrap(),
            numeric_label: Regex::new(r"^\[\d{6,}\]$").unwrap(),
            video_url: Regex::new(r"douyin\.com/(?:video|note)/(\d+)").unwrap(),
            hashtag: Regex::new(r"#([^\s#@|，。！？,!?]{1,30})").unwrap(),
            emoji_token: Regex::new(r"\[[^\[\]\n]{1,20}\]|[\u{1F300}-\u{1FAFF}]").unwrap(),
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInfo {
    pub item_id: String,
    pub title: String,
    pub author: String,
    pub hashtags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleaned {
    pub kind: &'static str,
    pub text: String,
    pub share: Option<ShareInfo>,
}

/// 按 Unicode 字符数截断字符串。
pub fn take_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub fn normalize_text_str(value: &str) -> String {
    let p = patterns();
    let unified = value.replace("\r\n", "\n").replace('\r', "\n");
    let no_inv = p.invisible.replace_all(&unified, "");
    let compact_sp = p.spaces.replace_all(&no_inv, " ");
    let compact_nl = p.blank_lines.replace_all(&compact_sp, "\n");
    compact_nl
        .split('\n')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// 任意 JSON 值转为规范化字符串（与 Python `normalize_text` 一致）。
pub fn normalize_text_value(value: Option<&Value>) -> String {
    let Some(v) = value else {
        return String::new();
    };
    let raw = match v {
        Value::Null => return String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(v).unwrap_or_default(),
    };
    normalize_text_str(&raw)
}

/// 去掉链接与 data URL，并清理残留的 `|` 分隔符。
pub fn strip_links(text: &str) -> String {
    let p = patterns();
    let without_url = p.url.replace_all(text, "");
    let without_data = p.data_url.replace_all(&without_url, "");
    let mut lines = Vec::new();
    for line in without_data.split('\n') {
        let joined = line
            .split('|')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !joined.is_empty() {
            lines.push(joined);
        }
    }
    lines.join("\n").trim().to_string()
}

/// 解析分享视频卡片，提取 item_id、标题、作者与 #话题。
pub fn parse_share(content: &str) -> Option<ShareInfo> {
    let p = patterns();
    let caps = p.video_url.captures(content)?;
    let item_id = caps.get(1)?.as_str().to_string();
    let first_line = content.split('\n').next().unwrap_or("");
    let first = p.label_prefix.replace(first_line, "");

    let mut author = String::new();
    let mut title_parts = Vec::new();
    for seg in first.split('|').map(str::trim) {
        if seg.is_empty() || p.url.is_match(seg) {
            continue;
        }
        if let Some(rest) = seg.strip_prefix('@') {
            if !rest.is_empty() {
                author = rest.trim().to_string();
                continue;
            }
        }
        title_parts.push(seg);
    }
    let title = title_parts.join(" | ").trim().to_string();
    let mut seen = HashSet::new();
    let mut hashtags = Vec::new();
    for cap in p.hashtag.captures_iter(&title) {
        if let Some(m) = cap.get(1) {
            let tag = m.as_str().to_string();
            if seen.insert(tag.clone()) {
                hashtags.push(tag);
            }
        }
    }
    Some(ShareInfo {
        item_id,
        title,
        author,
        hashtags,
    })
}

fn is_url_or_path(s: &str) -> bool {
    let p = patterns();
    p.url_full.is_match(s) || p.path.is_match(s) || s.starts_with("data:")
}

pub fn is_emoji_only(text: &str) -> bool {
    !text.is_empty() && patterns().emoji_only.is_match(text)
}

fn emoji_label(c: &str) -> String {
    let p = patterns();
    if c.is_empty()
        || is_url_or_path(c)
        || c.starts_with('{')
        || p.numeric_label.is_match(c)
        || GENERIC_EMOJI.contains(&c)
    {
        return "[表情]".to_string();
    }
    if p.bracket_only.is_match(c) || is_emoji_only(c) {
        return c.to_string();
    }
    format!("[{}]", take_chars(c, 20))
}

fn text_from_json(c: &str) -> Option<String> {
    let val: Value = serde_json::from_str(c).ok()?;
    let obj = val.as_object()?;
    for key in ["text", "content", "description", "content_title", "title"] {
        if let Some(Value::String(s)) = obj.get(key) {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('{') {
                return Some(s.clone());
            }
        }
    }
    None
}

pub fn parse_msg_type(v: Option<&Value>) -> i32 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(Value::String(s)) => s.trim().parse::<i32>().unwrap_or(TEXT),
        Some(Value::Bool(b)) => i32::from(*b),
        _ => TEXT,
    }
}

pub fn clean_message(msg_type: i32, content: Option<&Value>) -> Option<Cleaned> {
    clean_message_str(msg_type, &normalize_text_value(content))
}

pub fn clean_message_str(t: i32, normalized_or_raw: &str) -> Option<Cleaned> {
    let p = patterns();
    let mut c = normalize_text_str(normalized_or_raw);

    // 1. 系统消息、撤回提示：丢弃
    if t == SYSTEM
        || t == RECALL
        || SYSTEM_EXACT.contains(&c.as_str())
        || SYSTEM_PREFIX.iter().any(|pre| c.starts_with(pre))
        || p.recall.is_match(&c)
    {
        return None;
    }

    // 2. 语音：保留转写文字
    if p.voice.is_match(&c) || t == VOICE {
        let mut text = p.voice.replace(&c, "").trim().to_string();
        if is_url_or_path(&text) || text.starts_with('{') {
            text.clear();
        }
        return Some(Cleaned {
            kind: "voice",
            text: if text.is_empty() {
                "[语音]".to_string()
            } else {
                format!("[语音] {}", text)
            },
            share: None,
        });
    }

    // 3. 视频
    if p.video.is_match(&c) || t == VIDEO {
        let mut rest = strip_links(&p.video.replace(&c, ""));
        if is_url_or_path(&rest) {
            rest.clear();
        }
        return Some(Cleaned {
            kind: "video",
            text: if rest.is_empty() {
                "[视频]".to_string()
            } else {
                format!("[视频] {}", rest)
            },
            share: None,
        });
    }

    // 4. 图片
    if t == IMAGE || IMAGE_LABELS.contains(&c.as_str()) || c.starts_with("data:image") {
        return Some(Cleaned {
            kind: "image",
            text: "[图片]".to_string(),
            share: None,
        });
    }

    // 5. 表情包
    if t == EMOJI {
        return Some(Cleaned {
            kind: "emoji",
            text: emoji_label(&c),
            share: None,
        });
    }

    // 6. 通话
    if t == CALL || CALL_LABELS.contains(&c.as_str()) {
        return Some(Cleaned {
            kind: "call",
            text: "[通话]".to_string(),
            share: None,
        });
    }

    // 7. 分享视频 / 商品 / 链接卡片
    if t == SHARE || t == LINK || SHARE_PREFIX.iter().any(|pre| c.starts_with(pre)) {
        let text = strip_links(&c);
        let final_text = if text.is_empty() || text == "[分享内容]" {
            "[分享]".to_string()
        } else {
            text
        };
        return Some(Cleaned {
            kind: "share",
            text: final_text,
            share: parse_share(&c),
        });
    }

    // 8. 名片、合并转发、文件、位置、红包转账、拍一拍
    if t == CONTACT || c.starts_with("[用户名片]") {
        let text = strip_links(&c);
        return Some(Cleaned {
            kind: "card",
            text: if text.is_empty() {
                "[名片]".to_string()
            } else {
                text
            },
            share: None,
        });
    }
    if t == FORWARD {
        let text = strip_links(&c);
        let final_text = if text.is_empty() {
            "[聊天记录]".to_string()
        } else {
            take_chars(&text, MAX_FORWARD_CHARS)
        };
        return Some(Cleaned {
            kind: "forward",
            text: final_text,
            share: None,
        });
    }
    if t == FILE {
        let final_text = if !c.is_empty() && !is_url_or_path(&c) {
            format!("[文件] {}", c)
        } else {
            "[文件]".to_string()
        };
        return Some(Cleaned {
            kind: "file",
            text: final_text,
            share: None,
        });
    }
    if t == LOCATION {
        return Some(Cleaned {
            kind: "location",
            text: format!("[位置] {}", strip_links(&c)).trim().to_string(),
            share: None,
        });
    }
    if t == RED_PACKET || t == TRANSFER {
        return Some(Cleaned {
            kind: "money",
            text: if t == RED_PACKET { "[红包]" } else { "[转账]" }.to_string(),
            share: None,
        });
    }
    if t == POKE {
        return None;
    }

    // 9. 普通聊天
    if c.starts_with('{') {
        let extracted = text_from_json(&c)?;
        c = normalize_text_str(&extracted);
    }
    if p.data_url.is_match(&c) {
        c = p.data_url.replace_all(&c, "[图片]").into_owned();
    }
    let mut quoted = None;
    if let Some(pos) = c.find("[引用视频]") {
        quoted = parse_share(&c[pos..]);
        c = strip_links(&c);
    }
    if c.is_empty() {
        return None;
    }
    if is_emoji_only(&c) {
        return Some(Cleaned {
            kind: "emoji",
            text: emoji_label(&c),
            share: None,
        });
    }
    Some(Cleaned {
        kind: if t == TEXT || t == REPLY { "text" } else { "other" },
        text: c,
        share: quoted,
    })
}

pub fn emoji_tokens(text: &str) -> Vec<String> {
    patterns()
        .emoji_token
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect()
}

pub fn is_low_value(text: &str) -> bool {
    text.chars().count() < 4 || is_emoji_only(text)
}

/// 统一时间戳为秒：兼容毫秒、微秒及数字字符串。
pub fn normalize_ts(value: Option<&Value>) -> i64 {
    let v = match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    normalize_ts_f64(v)
}

pub fn normalize_ts_f64(mut v: f64) -> i64 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    if v > 1e14 {
        v /= 1e6;
    } else if v > 1e11 {
        v /= 1e3;
    }
    v as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_message_matches_python_rules() {
        assert!(clean_message_str(SYSTEM, "系统提示").is_none());
        assert!(clean_message_str(TEXT, "对方撤回了一条消息。").is_none());
        assert!(clean_message_str(POKE, "拍了拍你").is_none());

        let v = clean_message_str(TEXT, "[语音 3秒] 周末去爬山").unwrap();
        assert_eq!(v.kind, "voice");
        assert_eq!(v.text, "[语音] 周末去爬山");

        let e = clean_message_str(EMOJI, "[1234567890]").unwrap();
        assert_eq!(e.kind, "emoji");
        assert_eq!(e.text, "[表情]");

        let s = clean_message_str(
            TEXT,
            "[分享视频] 秋日香山 | 徒步攻略 #爬山 #北京 | @旅行小张 | https://www.douyin.com/video/7300000000000000001",
        )
        .unwrap();
        assert_eq!(s.kind, "share");
        assert_eq!(s.text, "[分享视频] 秋日香山 徒步攻略 #爬山 #北京 @旅行小张");
        let sh = s.share.unwrap();
        assert_eq!(sh.item_id, "7300000000000000001");
        assert_eq!(sh.title, "秋日香山 | 徒步攻略 #爬山 #北京");
        assert_eq!(sh.author, "旅行小张");
        assert_eq!(sh.hashtags, vec!["爬山", "北京"]);

        assert_eq!(normalize_ts_f64(1767225600.0), 1767225600);
        assert_eq!(normalize_ts_f64(1767225600123.0), 1767225600);
        assert_eq!(normalize_ts_f64(1767225600123456.0), 1767225600);
    }
}
