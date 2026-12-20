//! ChatLab JSONL / JSON 流式导入（与原 `core/loader.py` 逐字段一致）。
//!
//! - 兼容 UTF-8 BOM 与损坏字节（不中断整个文件）；
//! - 兼容逐行 JSONL 与整体 JSON 两种格式；
//! - 重复导入不增加消息条数，清洗规则更新时自动更新或删除旧无效消息；
//! - `resolve_owner` 推断「我」并刷新 `is_me`。

use crate::config::{load_config, AppConfig, Paths};
use crate::db;
use crate::error::Result;
use crate::etl::{
    clean_message, normalize_text_value, normalize_ts, parse_msg_type, parse_share, take_chars,
    Cleaned, ShareInfo, EMOJI, FILE, IMAGE, LOCATION, SHARE, SYSTEM, TEXT, VIDEO, VOICE,
};
use regex::Regex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const SUFFIXES: &[&str] = &["jsonl", "json"];

/// 归一化多平台标识符，确保跨平台会话与消息 ID 拥有稳定且互不冲突的前缀命名空间。
pub fn normalize_platform(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "" => "chat".to_string(),
        "douyin" | "dy" | "tiktok_cn" | "抖音" => "douyin".to_string(),
        "wechat" | "wx" | "weixin" | "微信" => "wechat".to_string(),
        "qq" | "tim" | "ntqq" => "qq".to_string(),
        "telegram" | "tg" => "telegram".to_string(),
        _ => lower,
    }
}

/// 从带前缀的 `conv_id`（如 `wechat:wxid_01`、`telegram:1001`）提取归一化平台标识。
pub fn platform_from_conv_id(conv_id: &str) -> String {
    let prefix = conv_id.split(':').next().unwrap_or("chat");
    normalize_platform(prefix)
}

/// 返回平台的中文展示标签。
pub fn platform_label(platform: &str) -> &'static str {
    match normalize_platform(platform).as_str() {
        "douyin" => "抖音",
        "wechat" => "微信",
        "qq" => "QQ",
        "telegram" => "Telegram",
        _ => "其他",
    }
}

fn private_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^与(.+)的对话$").unwrap())
}

pub fn kind_name(kind: &str) -> &'static str {
    match kind {
        "text" => "文字",
        "emoji" => "表情",
        "voice" => "语音",
        "image" => "图片",
        "video" => "视频",
        "share" => "分享",
        "card" => "名片",
        "forward" => "转发",
        "call" => "通话",
        "file" => "文件",
        "location" => "位置",
        "money" => "红包转账",
        _ => "其它",
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportReport {
    pub source: String,
    pub conv_id: String,
    pub conv_name: String,
    pub conv_type: String,
    pub total: usize,
    pub added: usize,
    pub updated: usize,
    pub duplicates: usize,
    pub dropped: usize,
    pub removed: usize,
    pub bad_lines: usize,
    pub no_timestamp: usize,
    pub kinds: BTreeMap<String, usize>,
    pub voice_with_text: usize,
    pub videos: usize,
    pub owner_known: bool,
    pub error: Option<String>,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        if let Some(err) = &self.error {
            return format!("❌ {}：{}", self.source, err);
        }
        let mut kind_vec: Vec<(&String, &usize)> = self.kinds.iter().collect();
        kind_vec.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let kinds = kind_vec
            .iter()
            .map(|(k, n)| format!("{} {}", kind_name(k), n))
            .collect::<Vec<_>>()
            .join("、");
        let mut parts = vec![format!("✅ {}：新增 {} 条", self.conv_name, self.added)];
        if self.updated > 0 {
            parts.push(format!("更新 {} 条", self.updated));
        }
        if self.duplicates > 0 {
            parts.push(format!("已存在 {} 条", self.duplicates));
        }
        if self.dropped > 0 {
            parts.push(format!("过滤系统消息 {} 条", self.dropped));
        }
        if self.removed > 0 {
            parts.push(format!("删除以前导入的无效消息 {} 条", self.removed));
        }
        if self.bad_lines > 0 || self.no_timestamp > 0 {
            parts.push(format!("跳过损坏 {} 条", self.bad_lines + self.no_timestamp));
        }
        let mut line = parts.join("，");
        if !kinds.is_empty() {
            line.push_str(&format!("\n   其中 {}", kinds));
        }
        let voice = self.kinds.get("voice").copied().unwrap_or(0);
        if voice > 0 {
            line.push_str(&format!(
                "；语音有转写文字的 {}/{} 条",
                self.voice_with_text, voice
            ));
        }
        if self.videos > 0 {
            line.push_str(&format!("；涉及 {} 个不同的分享视频", self.videos));
        }
        if !self.owner_known {
            line.push_str(
                "\n   ⚠️ 文件里没有标明哪个账号是「你」，导入全部文件后会自动推断，推断不出时请手动指定",
            );
        }
        line
    }
}

struct ParsedMsg {
    pmid: String,
    sender: String,
    sender_name: String,
    ts: i64,
    msg_type: i32,
    cleaned: Cleaned,
    media: Option<Value>,
}

#[derive(Default)]
struct Parsed {
    header: Map<String, Value>,
    members: Vec<(String, String)>,
    member_index: HashMap<String, usize>,
    messages: Vec<ParsedMsg>,
    dropped_ids: Vec<String>,
}

impl Parsed {
    fn set_member(&mut self, pid: String, name: String) {
        if let Some(&idx) = self.member_index.get(&pid) {
            self.members[idx].1 = name;
        } else {
            let idx = self.members.len();
            self.member_index.insert(pid.clone(), idx);
            self.members.push((pid, name));
        }
    }

    fn set_member_default(&mut self, pid: String, name: String) {
        if !self.member_index.contains_key(&pid) {
            let idx = self.members.len();
            self.member_index.insert(pid.clone(), idx);
            self.members.push((pid, name));
        }
    }

    fn get_member(&self, pid: &str) -> Option<&str> {
        self.member_index
            .get(pid)
            .map(|&idx| self.members[idx].1.as_str())
    }
}

fn value_as_id(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn structured_share(val: Option<&Value>) -> Option<ShareInfo> {
    let obj = val?.as_object()?;
    if obj.get("type").and_then(Value::as_str) != Some("video") {
        return None;
    }
    let item_id = value_as_id(obj.get("itemId"));
    if item_id.is_empty() {
        return None;
    }
    let title = normalize_text_value(obj.get("title"));
    let parsed = parse_share(&format!(
        "[分享视频] {} | https://www.douyin.com/video/{}",
        title, item_id
    ));
    Some(ShareInfo {
        item_id,
        title,
        author: normalize_text_value(obj.get("author")),
        hashtags: parsed.map(|p| p.hashtags).unwrap_or_default(),
    })
}

fn reply_prefix(obj: &Map<String, Value>) -> String {
    let Some(Value::Object(reply)) = obj.get("replyTo") else {
        return String::new();
    };
    let Some(quoted) = clean_message(TEXT, reply.get("replyToContent")) else {
        return String::new();
    };
    let author = normalize_text_value(reply.get("replyToAuthor"));
    let char_count = quoted.text.chars().count();
    let snippet = if char_count > 30 {
        format!("{}…", take_chars(&quoted.text, 30))
    } else {
        quoted.text
    };
    format!("（回复{}「{}」）", author, snippet)
}

fn copy_media(obj: &Map<String, Value>, rec: &mut Map<String, Value>) {
    for key in ["media", "photo", "sticker", "thumbnail", "file", "media_type", "localPath"] {
        if let Some(value) = obj.get(key) {
            rec.insert(key.into(), value.clone());
        }
    }
}

fn process_record(rec: Map<String, Value>, parsed: &mut Parsed, report: &mut ImportReport) {
    let kind = rec
        .get("_type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if rec.contains_key("content") || rec.contains_key("sender") {
                "message".to_string()
            } else {
                String::new()
            }
        });

    match kind.as_str() {
        "header" => {
            parsed.header = rec;
        }
        "member" => {
            let pid = value_as_id(rec.get("platformId"));
            if !pid.is_empty() {
                let name = {
                    let a = normalize_text_value(rec.get("accountName"));
                    if !a.is_empty() {
                        a
                    } else {
                        let g = normalize_text_value(rec.get("groupNickname"));
                        if !g.is_empty() {
                            g
                        } else {
                            pid.clone()
                        }
                    }
                };
                parsed.set_member(pid, name);
            }
        }
        "message" => {
            report.total += 1;
            let ts = normalize_ts(rec.get("timestamp"));
            if ts == 0 {
                report.no_timestamp += 1;
                return;
            }
            let media = crate::media::descriptor(&rec);
            let mut mtype = parse_msg_type(rec.get("type"));
            let mut content = rec.get("content");
            let label = Value::String("[表情]".into());
            if let Some(v) = media.as_ref() {
                if mtype == TEXT && content.and_then(Value::as_str).unwrap_or("").is_empty() {
                    match v["kind"].as_str() {
                        Some("sticker") => mtype = EMOJI,
                        Some("image") => mtype = IMAGE,
                        _ => {}
                    }
                }
                if mtype == EMOJI && (content == v.get("localPath") ||
                    content.and_then(Value::as_str).is_some_and(|s|s.starts_with("data:image/"))) {
                    content = Some(&label);
                }
            }
            let mut cleaned = match clean_message(mtype, content) {
                Some(c) => c,
                None => {
                    report.dropped += 1;
                    let pmid = {
                        let a = value_as_id(rec.get("platformMessageId"));
                        if !a.is_empty() {
                            a
                        } else {
                            value_as_id(rec.get("id"))
                        }
                    };
                    if !pmid.is_empty() {
                        parsed.dropped_ids.push(pmid);
                    }
                    return;
                }
            };
            if let Some(sh) = structured_share(rec.get("douyinShare")) {
                cleaned.share = Some(sh);
            }
            let prefix = reply_prefix(&rec);
            if !prefix.is_empty()
                && matches!(cleaned.kind, "text" | "emoji" | "voice" | "other")
            {
                cleaned.text = format!("{}{}", prefix, cleaned.text);
            }
            let sender = value_as_id(rec.get("sender"));
            let name = {
                let a = normalize_text_value(rec.get("accountName"));
                if !a.is_empty() {
                    a
                } else {
                    normalize_text_value(rec.get("groupNickname"))
                }
            };
            if !sender.is_empty() && !name.is_empty() {
                parsed.set_member_default(sender.clone(), name.clone());
            }
            let pmid = {
                let a = value_as_id(rec.get("platformMessageId"));
                if !a.is_empty() {
                    a
                } else {
                    value_as_id(rec.get("id"))
                }
            };
            parsed.messages.push(ParsedMsg {
                pmid,
                sender,
                sender_name: name,
                ts,
                msg_type: mtype,
                media,
                cleaned,
            });
        }
        _ => {}
    }
}

fn read_line_lossy<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>) -> std::io::Result<Option<String>> {
    buf.clear();
    let n = reader.read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(buf).into_owned()))
}

fn parse_file(path: &Path, report: &mut ImportReport) -> std::result::Result<Parsed, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(file);
    let mut raw_buf = Vec::new();
    let mut first_line = String::new();
    let mut is_first_chunk = true;

    while let Some(mut line) = read_line_lossy(&mut reader, &mut raw_buf).map_err(|e| e.to_string())? {
        if is_first_chunk {
            is_first_chunk = false;
            if let Some(stripped) = line.strip_prefix('\u{feff}') {
                line = stripped.to_string();
            }
        }
        if !line.trim().is_empty() {
            first_line = line;
            break;
        }
    }

    let first_obj: Option<Value> = if first_line.is_empty() {
        None
    } else {
        serde_json::from_str(&first_line).ok()
    };

    let treat_as_whole_json = match &first_obj {
        None => !first_line.is_empty(),
        Some(Value::Object(map)) => map.contains_key("messages") && !map.contains_key("_type"),
        Some(_) => false,
    };

    let mut parsed = Parsed::default();

    if treat_as_whole_json {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let text_owned = String::from_utf8_lossy(&bytes);
        let text = text_owned.strip_prefix('\u{feff}').unwrap_or(&text_owned);
        let doc: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let Value::Object(mut root) = doc else {
            return Err("JSON 顶层应该是对象".to_string());
        };

        // 优先识别多平台原生导出格式（Telegram Desktop / 微信 / QQ），转换为统一 ChatLab 记录流
        if let Some(adapted) = adapt_native_platform_json(&root, path, report) {
            return Ok(adapted);
        }

        let members = root.remove("members");
        let messages = root.remove("messages");

        let mut header = root;
        header.insert("_type".to_string(), Value::String("header".to_string()));
        process_record(header, &mut parsed, report);

        if let Some(Value::Array(arr)) = members {
            for item in arr {
                if let Value::Object(mut m) = item {
                    m.insert("_type".to_string(), Value::String("member".to_string()));
                    process_record(m, &mut parsed, report);
                }
            }
        }
        if let Some(Value::Array(arr)) = messages {
            for item in arr {
                if let Value::Object(mut m) = item {
                    m.insert("_type".to_string(), Value::String("message".to_string()));
                    process_record(m, &mut parsed, report);
                }
            }
        }
        return Ok(parsed);
    }

    if let Some(val) = first_obj {
        if let Value::Object(map) = val {
            process_record(map, &mut parsed, report);
        } else {
            report.bad_lines += 1;
        }
    }

    while let Some(line) = read_line_lossy(&mut reader, &mut raw_buf).map_err(|e| e.to_string())? {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(Value::Object(map)) => process_record(map, &mut parsed, report),
            _ => report.bad_lines += 1,
        }
    }

    Ok(parsed)
}

fn sha1_hex(input: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

fn telegram_text(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => {
            let mut out = String::new();
            for item in arr {
                match item {
                    Value::String(s) => out.push_str(s),
                    Value::Object(obj) => {
                        if let Some(t) = obj.get("text").and_then(Value::as_str) {
                            out.push_str(t);
                        }
                    }
                    _ => {}
                }
            }
            out
        }
        other => normalize_text_value(other),
    }
}

fn qq_elements_text(val: Option<&Value>) -> String {
    let Some(Value::Array(arr)) = val else {
        return String::new();
    };
    let mut parts = Vec::new();
    for el in arr {
        let Some(obj) = el.as_object() else {
            continue;
        };
        if let Some(t) = obj
            .get("text")
            .or_else(|| obj.get("content"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            parts.push(t.to_string());
            continue;
        }
        match obj.get("type").and_then(Value::as_str).unwrap_or("") {
            "image" | "pic" => parts.push("[图片]".to_string()),
            "voice" | "ptt" => parts.push("[语音]".to_string()),
            "video" => parts.push("[视频]".to_string()),
            "face" | "emoji" | "marketFace" => parts.push("[表情]".to_string()),
            "file" => parts.push("[文件]".to_string()),
            _ => {}
        }
    }
    parts.join(" ")
}

fn bool_or_int_flag(v: Option<&Value>) -> Option<bool> {
    match v {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => Some(true),
            "0" | "false" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// 检测并适配原生微信、QQ、Telegram JSON 导出文件为标准 ChatLab 记录流。
/// 若为标准 ChatLab（含 `meta` 对象）则返回 `None` 交由原逻辑处理。
fn adapt_native_platform_json(
    root: &Map<String, Value>,
    path: &Path,
    report: &mut ImportReport,
) -> Option<Parsed> {
    if root.get("meta").and_then(Value::as_object).is_some() {
        return None;
    }
    let msgs = root.get("messages").and_then(Value::as_array)?;
    let explicit_platform = root
        .get("platform")
        .and_then(Value::as_str)
        .map(normalize_platform);

    let is_telegram = explicit_platform.as_deref() == Some("telegram")
        || matches!(
            root.get("type").and_then(Value::as_str),
            Some(
                "personal_chat"
                    | "private_group"
                    | "public_supergroup"
                    | "private_supergroup"
                    | "saved_messages"
            )
        )
        || msgs
            .iter()
            .any(|m| m.get("date_unixtime").is_some() || m.get("from_id").is_some());

    let is_wechat = !is_telegram
        && (explicit_platform.as_deref() == Some("wechat")
            || root.contains_key("wxid")
            || root.contains_key("talker")
            || msgs.iter().any(|m| {
                m.get("StrContent").is_some()
                    || m.get("CreateTime").is_some()
                    || m.get("msgSvrId").is_some()
                    || m.get("is_sender").is_some()
                    || m.get("IsSender").is_some()
            }));

    let is_qq = !is_telegram
        && !is_wechat
        && (explicit_platform.as_deref() == Some("qq")
            || root.contains_key("uin")
            || root.contains_key("peerUid")
            || root.contains_key("groupCode")
            || msgs.iter().any(|m| {
                m.get("senderUin").is_some()
                    || m.get("senderUid").is_some()
                    || m.get("msgSeq").is_some()
            }));

    if !is_telegram && !is_wechat && !is_qq {
        return None;
    }

    let mut parsed = Parsed::default();
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    if is_telegram {
        let conv_raw_id = value_as_id(root.get("id").or_else(|| root.get("chat_id")));
        let conv_name = {
            let n = normalize_text_value(root.get("name"));
            if n.is_empty() { fallback_name } else { n }
        };
        let conv_type = match root.get("type").and_then(Value::as_str).unwrap_or("personal_chat") {
            "private_group" | "public_supergroup" | "private_supergroup" | "group" => "group",
            _ => "private",
        };
        let owner_id = value_as_id(
            root.get("owner_id")
                .or_else(|| root.get("self_id"))
                .or_else(|| root.get("ownerId")),
        );

        let mut meta = Map::new();
        meta.insert("platform".into(), Value::String("telegram".into()));
        meta.insert("type".into(), Value::String(conv_type.into()));
        meta.insert("name".into(), Value::String(conv_name));
        if !conv_raw_id.is_empty() {
            meta.insert("convId".into(), Value::String(conv_raw_id));
        }
        if !owner_id.is_empty() {
            meta.insert("ownerId".into(), Value::String(owner_id));
        }
        let mut header = Map::new();
        header.insert("_type".into(), Value::String("header".into()));
        header.insert("meta".into(), Value::Object(meta));
        process_record(header, &mut parsed, report);

        // 预先索引每条消息正文用于 reply_to_message_id 引用还原
        let mut by_id: HashMap<String, (String, String)> = HashMap::new();
        for item in msgs {
            let Some(obj) = item.as_object() else { continue };
            let mid = value_as_id(obj.get("id"));
            if !mid.is_empty() {
                let author = normalize_text_value(obj.get("from"));
                let text = telegram_text(obj.get("text"));
                by_id.insert(mid, (author, text));
            }
        }

        for item in msgs {
            let Some(obj) = item.as_object() else {
                report.bad_lines += 1;
                continue;
            };
            let tg_kind = obj.get("type").and_then(Value::as_str).unwrap_or("message");
            let mut rec = Map::new();
            rec.insert("_type".into(), Value::String("message".into()));
            let mid = value_as_id(obj.get("id"));
            if !mid.is_empty() {
                rec.insert("platformMessageId".into(), Value::String(mid));
            }
            let ts_val = obj
                .get("date_unixtime")
                .or_else(|| obj.get("timestamp"))
                .or_else(|| obj.get("date"));
            if let Some(tv) = ts_val {
                rec.insert("timestamp".into(), tv.clone());
            }
            let sender = {
                let fid = value_as_id(obj.get("from_id").or_else(|| obj.get("actor_id")));
                if !fid.is_empty() {
                    fid
                } else {
                    normalize_text_value(obj.get("from"))
                }
            };
            let sender_name = normalize_text_value(obj.get("from").or_else(|| obj.get("actor")));
            rec.insert("sender".into(), Value::String(sender));
            rec.insert("accountName".into(), Value::String(sender_name));

            if tg_kind == "service" {
                rec.insert("type".into(), Value::Number(SYSTEM.into()));
                rec.insert("content".into(), Value::String("[系统消息]".into()));
                process_record(rec, &mut parsed, report);
                continue;
            }

            let media_type = obj.get("media_type").and_then(Value::as_str).unwrap_or("");
            let mut text = telegram_text(obj.get("text"));
            let mtype = if media_type == "voice_message" || media_type == "audio_file" {
                if text.is_empty() {
                    text = "[语音]".to_string();
                } else {
                    text = format!("[语音] {}", text);
                }
                VOICE
            } else if media_type == "sticker" || media_type == "animation" {
                if text.is_empty() {
                    text = obj
                        .get("sticker_emoji")
                        .and_then(Value::as_str)
                        .unwrap_or("[表情]")
                        .to_string();
                }
                EMOJI
            } else if media_type == "video_file" || media_type == "video_message" {
                if text.is_empty() {
                    text = "[视频]".to_string();
                }
                VIDEO
            } else if obj.get("photo").is_some() {
                if text.is_empty() {
                    text = "[图片]".to_string();
                }
                IMAGE
            } else if obj.get("file").is_some() {
                if text.is_empty() {
                    text = "[文件]".to_string();
                }
                FILE
            } else if obj.get("location_information").is_some() {
                if text.is_empty() {
                    text = "[位置]".to_string();
                }
                LOCATION
            } else {
                TEXT
            };

            if let Some(reply_id) = obj.get("reply_to_message_id").map(|v| value_as_id(Some(v))) {
                if let Some((ra, rc)) = by_id.get(&reply_id) {
                    if !rc.is_empty() {
                        let mut reply_obj = Map::new();
                        reply_obj.insert("replyToAuthor".into(), Value::String(ra.clone()));
                        reply_obj.insert("replyToContent".into(), Value::String(rc.clone()));
                        rec.insert("replyTo".into(), Value::Object(reply_obj));
                    }
                }
            }

            copy_media(obj, &mut rec);
            rec.insert("type".into(), Value::Number(mtype.into()));
            rec.insert("content".into(), Value::String(text));
            process_record(rec, &mut parsed, report);
        }
        return Some(parsed);
    }

    if is_wechat {
        let conv_raw_id = value_as_id(
            root.get("wxid")
                .or_else(|| root.get("talker"))
                .or_else(|| root.get("chat_id"))
                .or_else(|| root.get("convId"))
                .or_else(|| root.get("id")),
        );
        let conv_name = {
            let n = normalize_text_value(
                root.get("remark")
                    .or_else(|| root.get("nickname"))
                    .or_else(|| root.get("name")),
            );
            if n.is_empty() { fallback_name } else { n }
        };
        let is_group = bool_or_int_flag(root.get("is_group")).unwrap_or_else(|| {
            conv_raw_id.ends_with("@chatroom")
                || root.get("type").and_then(Value::as_str) == Some("group")
        });
        let explicit_owner = value_as_id(
            root.get("ownerId")
                .or_else(|| root.get("owner_id"))
                .or_else(|| root.get("self_wxid")),
        );
        let uses_is_sender = msgs.iter().any(|m| {
            m.get("is_sender").is_some() || m.get("IsSender").is_some() || m.get("isSend").is_some()
        });
        let effective_owner = if !explicit_owner.is_empty() {
            explicit_owner
        } else if uses_is_sender {
            "wechat_self".to_string()
        } else {
            String::new()
        };

        let mut meta = Map::new();
        meta.insert("platform".into(), Value::String("wechat".into()));
        meta.insert(
            "type".into(),
            Value::String(if is_group { "group" } else { "private" }.into()),
        );
        meta.insert("name".into(), Value::String(conv_name.clone()));
        if !conv_raw_id.is_empty() {
            meta.insert("convId".into(), Value::String(conv_raw_id.clone()));
        }
        if !effective_owner.is_empty() {
            meta.insert("ownerId".into(), Value::String(effective_owner.clone()));
        }
        let mut header = Map::new();
        header.insert("_type".into(), Value::String("header".into()));
        header.insert("meta".into(), Value::Object(meta));
        process_record(header, &mut parsed, report);

        for item in msgs {
            let Some(obj) = item.as_object() else {
                report.bad_lines += 1;
                continue;
            };
            let mut rec = Map::new();
            rec.insert("_type".into(), Value::String("message".into()));
            let mid = value_as_id(
                obj.get("platformMessageId")
                    .or_else(|| obj.get("msgSvrId"))
                    .or_else(|| obj.get("localId"))
                    .or_else(|| obj.get("id")),
            );
            if !mid.is_empty() {
                rec.insert("platformMessageId".into(), Value::String(mid));
            }
            if let Some(tv) = obj
                .get("timestamp")
                .or_else(|| obj.get("createTime"))
                .or_else(|| obj.get("CreateTime"))
                .or_else(|| obj.get("StrTime"))
            {
                rec.insert("timestamp".into(), tv.clone());
            }
            let is_sender = bool_or_int_flag(
                obj.get("is_sender")
                    .or_else(|| obj.get("IsSender"))
                    .or_else(|| obj.get("isSend")),
            );
            let sender = if is_sender == Some(true) && !effective_owner.is_empty() {
                effective_owner.clone()
            } else {
                let s = value_as_id(
                    obj.get("sender")
                        .or_else(|| obj.get("talker"))
                        .or_else(|| obj.get("from")),
                );
                if !s.is_empty() { s } else { conv_raw_id.clone() }
            };
            let sender_name = if is_sender == Some(true) {
                "我".to_string()
            } else {
                let sn = normalize_text_value(
                    obj.get("sender_name")
                        .or_else(|| obj.get("nickName"))
                        .or_else(|| obj.get("accountName")),
                );
                if !sn.is_empty() { sn } else { conv_name.clone() }
            };
            rec.insert("sender".into(), Value::String(sender));
            rec.insert("accountName".into(), Value::String(sender_name));

            let raw_type = obj
                .get("type")
                .or_else(|| obj.get("Type"))
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(1);
            let mtype = match raw_type {
                0 | 1 => TEXT,
                3 => IMAGE,
                34 => VOICE,
                43 => VIDEO,
                47 => EMOJI,
                48 => LOCATION,
                49 => SHARE,
                10000 | 10002 => SYSTEM,
                _ => TEXT,
            };
            let content = normalize_text_value(
                obj.get("content")
                    .or_else(|| obj.get("StrContent"))
                    .or_else(|| obj.get("msg")),
            );
            copy_media(obj, &mut rec);
            rec.insert("type".into(), Value::Number(mtype.into()));
            rec.insert("content".into(), Value::String(content));
            process_record(rec, &mut parsed, report);
        }
        return Some(parsed);
    }

    // QQ JSON 导出适配
    let conv_raw_id = value_as_id(
        root.get("uin")
            .or_else(|| root.get("peerUid"))
            .or_else(|| root.get("groupCode"))
            .or_else(|| root.get("chatId"))
            .or_else(|| root.get("id")),
    );
    let conv_name = {
        let n = normalize_text_value(
            root.get("remark")
                .or_else(|| root.get("peerName"))
                .or_else(|| root.get("name")),
        );
        if n.is_empty() { fallback_name } else { n }
    };
    let is_group = root.contains_key("groupCode")
        || matches!(root.get("chatType").and_then(Value::as_str), Some("group"))
        || root.get("chatType").and_then(Value::as_i64) == Some(2)
        || root.get("type").and_then(Value::as_str) == Some("group");
    let owner_id = value_as_id(
        root.get("selfUin")
            .or_else(|| root.get("selfUid"))
            .or_else(|| root.get("ownerId")),
    );

    let mut meta = Map::new();
    meta.insert("platform".into(), Value::String("qq".into()));
    meta.insert(
        "type".into(),
        Value::String(if is_group { "group" } else { "private" }.into()),
    );
    meta.insert("name".into(), Value::String(conv_name.clone()));
    if !conv_raw_id.is_empty() {
        meta.insert("convId".into(), Value::String(conv_raw_id));
    }
    if !owner_id.is_empty() {
        meta.insert("ownerId".into(), Value::String(owner_id));
    }
    let mut header = Map::new();
    header.insert("_type".into(), Value::String("header".into()));
    header.insert("meta".into(), Value::Object(meta));
    process_record(header, &mut parsed, report);

    for item in msgs {
        let Some(obj) = item.as_object() else {
            report.bad_lines += 1;
            continue;
        };
        let mut rec = Map::new();
        rec.insert("_type".into(), Value::String("message".into()));
        let mid = value_as_id(
            obj.get("platformMessageId")
                .or_else(|| obj.get("msgId"))
                .or_else(|| obj.get("msgSeq"))
                .or_else(|| obj.get("id")),
        );
        if !mid.is_empty() {
            rec.insert("platformMessageId".into(), Value::String(mid));
        }
        if let Some(tv) = obj
            .get("timestamp")
            .or_else(|| obj.get("msgTime"))
            .or_else(|| obj.get("time"))
        {
            rec.insert("timestamp".into(), tv.clone());
        }
        let sender = value_as_id(
            obj.get("senderUin")
                .or_else(|| obj.get("senderUid"))
                .or_else(|| obj.get("sender")),
        );
        let sender_name = normalize_text_value(
            obj.get("senderName")
                .or_else(|| obj.get("senderNick"))
                .or_else(|| obj.get("accountName")),
        );
        rec.insert("sender".into(), Value::String(sender));
        rec.insert("accountName".into(), Value::String(sender_name));

        let mut content = normalize_text_value(obj.get("content").or_else(|| obj.get("text")));
        if content.is_empty() {
            content = qq_elements_text(obj.get("elements"));
        }
        let mtype = parse_msg_type(obj.get("type"));
        copy_media(obj, &mut rec);
        rec.insert("type".into(), Value::Number(mtype.into()));
        rec.insert("content".into(), Value::String(content));
        process_record(rec, &mut parsed, report);
    }

    Some(parsed)
}

fn conv_identity(parsed: &Parsed, path: &Path, owner: Option<&str>) -> (String, String, String) {
    let meta = parsed.header.get("meta").and_then(Value::as_object);
    let platform = normalize_platform(&normalize_text_value(
        meta.and_then(|m| m.get("platform")),
    ));
    let conv_type = if meta
        .and_then(|m| m.get("type"))
        .and_then(Value::as_str)
        == Some("group")
    {
        "group".to_string()
    } else {
        "private".to_string()
    };
    let raw_name = {
        let n = normalize_text_value(meta.and_then(|m| m.get("name")));
        if !n.is_empty() {
            n
        } else {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string()
        }
    };
    let raw_id = meta
        .and_then(|m| m.get("convId").or_else(|| m.get("groupId")))
        .map(|v| value_as_id(Some(v)))
        .filter(|s| !s.is_empty());

    let conv_id = match raw_id {
        Some(id) => format!("{}:{}", platform, id),
        None => {
            let digest = &sha1_hex(&format!("{}|{}", conv_type, raw_name))[..16];
            format!("{}:n_{}", platform, digest)
        }
    };

    let mut name = raw_name.clone();
    if conv_type == "private" {
        if let Some(caps) = private_name_re().captures(&raw_name) {
            if let Some(m) = caps.get(1) {
                name = m.as_str().to_string();
            }
        } else if let Some(owner_id) = owner {
            let others: Vec<&str> = parsed
                .members
                .iter()
                .filter(|(pid, _)| pid != owner_id)
                .map(|(_, n)| n.as_str())
                .collect();
            if others.len() == 1 {
                name = others[0].to_string();
            }
        }
    }
    (conv_id, name, conv_type)
}

fn message_id(conv_id: &str, m: &ParsedMsg) -> String {
    if !m.pmid.is_empty() {
        return format!("{}#{}", conv_id, m.pmid);
    }
    let digest = &sha1_hex(&format!(
        "{}|{}|{}|{}",
        m.ts, m.sender, m.msg_type, m.cleaned.text
    ))[..16];
    format!("{}#h{}", conv_id, digest)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn import_file(path: &Path, conn: &Connection, owner_hint: Option<&str>) -> ImportReport {
    let source = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let mut report = ImportReport {
        source: source.clone(),
        conv_type: "private".to_string(),
        ..Default::default()
    };

    let parsed = match parse_file(path, &mut report) {
        Ok(p) => p,
        Err(e) => {
            report.error = Some(format!("无法读取：{}", e));
            return report;
        }
    };
    if parsed.messages.is_empty() && parsed.header.is_empty() {
        report.error = Some("文件里没有找到 ChatLab 格式的聊天记录".to_string());
        return report;
    }

    let meta = parsed.header.get("meta").and_then(Value::as_object);
    let file_owner = meta
        .and_then(|m| m.get("ownerId"))
        .map(|v| value_as_id(Some(v)))
        .filter(|s| !s.is_empty());
    let avatar_local_path = meta
        .and_then(|m| m.get("avatarLocalPath").or_else(|| m.get("avatar")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let peer_gender = match meta
        .and_then(|m| m.get("peerGender").or_else(|| m.get("gender")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "male" | "m" | "1" | "男" => "male",
        "female" | "f" | "2" | "女" => "female",
        _ => "",
    };
    report.owner_known = file_owner.is_some();
    let effective_owner = file_owner.as_deref().or(owner_hint);

    let (conv_id, name, conv_type) = conv_identity(&parsed, path, effective_owner);
    report.conv_id = conv_id.clone();
    report.conv_name = name.clone();
    report.conv_type = conv_type.clone();

    if let Err(e) = (|| -> Result<()> {
        conn.execute(
            "INSERT INTO conversations (id, name, type, owner_id, owner_from_file, source, imported_at, gender)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               type = excluded.type,
               owner_id = COALESCE(excluded.owner_id, conversations.owner_id),
               owner_from_file = MAX(excluded.owner_from_file, conversations.owner_from_file),
               source = excluded.source,
               imported_at = excluded.imported_at,
               gender = CASE WHEN conversations.gender != '' THEN conversations.gender ELSE excluded.gender END",
            params![
                conv_id,
                name,
                conv_type,
                if report.owner_known { file_owner.as_deref() } else { None },
                i32::from(report.owner_known),
                source,
                now_secs(),
                peer_gender,
            ],
        )?;

        {
            let mut stmt = conn.prepare(
                "INSERT INTO members (conv_id, platform_id, name) VALUES (?1, ?2, ?3)
                 ON CONFLICT(conv_id, platform_id) DO UPDATE SET name = excluded.name",
            )?;
            for (pid, mname) in &parsed.members {
                stmt.execute(params![conv_id, pid, mname])?;
            }
        }

        if let Some(data_dir) = conn.path().map(Path::new).and_then(Path::parent) {
            let mut sha = if !avatar_local_path.is_empty() {
                crate::media::ingest_collector_avatar(conn, data_dir, Some(path), &avatar_local_path)?
            } else {
                None
            };
            if sha.is_none() {
                sha = crate::media::discover_collector_avatar(
                    conn,
                    data_dir,
                    &conv_id,
                    effective_owner,
                )?;
            }
            if let Some(sha) = sha {
                conn.execute(
                    "UPDATE conversations SET avatar_sha = ?1 WHERE id = ?2",
                    params![sha, conv_id],
                )?;
            }
        }

        let existing: usize = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE conv_id = ?1",
            params![conv_id],
            |r| r.get::<_, i64>(0),
        )? as usize;

        let mut total_changes = 0usize;
        {
            let mut stmt = conn.prepare(
                "INSERT INTO messages (id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content, item_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                   sender_name = excluded.sender_name,
                   type = excluded.type,
                   kind = excluded.kind,
                   content = excluded.content,
                   item_id = excluded.item_id
                 WHERE messages.content IS NOT excluded.content
                    OR messages.kind IS NOT excluded.kind
                    OR messages.item_id IS NOT excluded.item_id
                    OR messages.sender_name IS NOT excluded.sender_name",
            )?;
            for m in &parsed.messages {
                let mid = message_id(&conv_id, m);
                let sname = if !m.sender_name.is_empty() {
                    m.sender_name.as_str()
                } else {
                    parsed.get_member(&m.sender).unwrap_or("")
                };
                let is_me = i32::from(effective_owner.is_some_and(|o| m.sender == o));
                let item_id = m.cleaned.share.as_ref().map(|s| s.item_id.as_str());
                let changed = stmt.execute(params![
                    mid,
                    conv_id,
                    m.sender,
                    sname,
                    is_me,
                    m.ts,
                    m.msg_type,
                    m.cleaned.kind,
                    m.cleaned.text,
                    item_id,
                ])?;
                if let Some(media) = &m.media {
                    crate::media::attach(conn, path, &mid, media, m.cleaned.kind)?;
                }
                total_changes += changed;
            }
        }

        let after_count: usize = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE conv_id = ?1",
            params![conv_id],
            |r| r.get::<_, i64>(0),
        )? as usize;
        report.added = after_count.saturating_sub(existing);
        report.updated = total_changes.saturating_sub(report.added);
        report.duplicates = parsed.messages.len().saturating_sub(total_changes);

        if !parsed.dropped_ids.is_empty() {
            let mut stmt = conn.prepare("DELETE FROM messages WHERE id = ?1")?;
            let mut removed = 0usize;
            for pmid in &parsed.dropped_ids {
                removed += stmt.execute(params![format!("{}#{}", conv_id, pmid)])?;
            }
            report.removed = removed;
        }

        for m in &parsed.messages {
            *report.kinds.entry(m.cleaned.kind.to_string()).or_insert(0) += 1;
            if m.cleaned.kind == "voice" && m.cleaned.text != "[语音]" {
                report.voice_with_text += 1;
            }
        }
        report.videos = save_shared_videos(conn, &parsed.messages)?;
        db::refresh_conversation_stats(conn, &conv_id)?;
        Ok(())
    })() {
        report.error = Some(e.to_string());
    }

    report
}

fn save_shared_videos(conn: &Connection, messages: &[ParsedMsg]) -> Result<usize> {
    struct VideoAcc {
        title: String,
        author: String,
        hashtags: Vec<String>,
        hashtag_set: HashSet<String>,
        first_seen: i64,
    }
    let mut videos: HashMap<String, VideoAcc> = HashMap::new();
    for m in messages {
        let Some(sh) = &m.cleaned.share else {
            continue;
        };
        let entry = videos
            .entry(sh.item_id.clone())
            .or_insert_with(|| VideoAcc {
                title: sh.title.clone(),
                author: sh.author.clone(),
                hashtags: Vec::new(),
                hashtag_set: HashSet::new(),
                first_seen: m.ts,
            });
        if entry.title.is_empty() && !sh.title.is_empty() {
            entry.title = sh.title.clone();
        }
        if entry.author.is_empty() && !sh.author.is_empty() {
            entry.author = sh.author.clone();
        }
        for tag in &sh.hashtags {
            if entry.hashtag_set.insert(tag.clone()) {
                entry.hashtags.push(tag.clone());
            }
        }
        if m.ts < entry.first_seen {
            entry.first_seen = m.ts;
        }
    }

    let mut stmt = conn.prepare(
        "INSERT INTO shared_videos (item_id, title, author, hashtags, first_seen)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(item_id) DO UPDATE SET
           title = CASE WHEN shared_videos.title = '' THEN excluded.title ELSE shared_videos.title END,
           author = CASE WHEN shared_videos.author = '' THEN excluded.author ELSE shared_videos.author END,
           hashtags = CASE WHEN shared_videos.hashtags = '[]' THEN excluded.hashtags ELSE shared_videos.hashtags END,
           first_seen = MIN(COALESCE(shared_videos.first_seen, excluded.first_seen), excluded.first_seen)",
    )?;
    for (vid, acc) in &videos {
        let tags_json = serde_json::to_string(&acc.hashtags)?;
        stmt.execute(params![vid, acc.title, acc.author, tags_json, acc.first_seen])?;
    }
    Ok(videos.len())
}

/// 给没有 owner_id 的会话补上「我」，并重算 `messages.is_me`。
pub fn resolve_owner(conn: &Connection, owner_hint: Option<&str>) -> Result<Option<String>> {
    let mut known_counts: HashMap<String, usize> = HashMap::new();
    {
        let mut stmt =
            conn.prepare("SELECT owner_id FROM conversations WHERE owner_id IS NOT NULL")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            *known_counts.entry(row?).or_insert(0) += 1;
        }
    }

    let mut guess: Option<String> = owner_hint
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            known_counts
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(k, _)| k)
        });

    if guess.is_none() {
        let mut stmt = conn.prepare(
            "SELECT sender_id, COUNT(DISTINCT conv_id) AS n FROM messages \
             WHERE sender_id != '' GROUP BY sender_id HAVING n >= 2 ORDER BY n DESC LIMIT 2",
        )?;
        let rows: Vec<(String, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        if !rows.is_empty() && (rows.len() == 1 || rows[0].1 > rows[1].1) {
            guess = Some(rows[0].0.clone());
        }
    }

    if let Some(ref g) = guess {
        conn.execute(
            "UPDATE conversations SET owner_id = ?1 WHERE owner_id IS NULL",
            params![g],
        )?;
    }
    conn.execute(
        "UPDATE messages SET is_me = COALESCE(\
            sender_id = (SELECT owner_id FROM conversations c WHERE c.id = messages.conv_id), 0)",
        [],
    )?;
    Ok(guess)
}

pub fn discover(target: &Path) -> Vec<PathBuf> {
    if target.is_dir() {
        let mut out = Vec::new();
        collect_dir(target, &mut out);
        out.sort();
        out
    } else {
        vec![target.to_path_buf()]
    }
}

fn collect_dir(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_dir(&path, out);
        } else if path.is_file() {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if SUFFIXES.contains(&ext.as_str()) {
                out.push(path);
            }
        }
    }
}

/// 导入一个或多个文件/目录，每个文件单独事务，互不阻断。
pub fn import_paths(
    targets: &[PathBuf],
    paths: &Paths,
    cfg: Option<&AppConfig>,
    copy_to_raw: bool,
) -> Result<(Vec<ImportReport>, Option<String>)> {
    paths.ensure()?;
    let owned_cfg;
    let cfg = match cfg {
        Some(c) => c,
        None => {
            owned_cfg = load_config(paths)?;
            &owned_cfg
        }
    };
    let mut reports = Vec::new();
    let mut conn = db::connect(paths)?;
    let raw_canonical = fs::canonicalize(paths.raw_jsonl()).ok();

    for target in targets {
        for file in discover(target) {
            if copy_to_raw {
                let in_raw = raw_canonical.as_ref().is_some_and(|raw_dir| {
                    fs::canonicalize(&file)
                        .ok()
                        .is_some_and(|f| f.starts_with(raw_dir))
                });
                if !in_raw {
                    if let Some(fname) = file.file_name() {
                        let dest = paths.raw_jsonl().join(fname);
                        if !dest.exists() {
                            let _ = fs::copy(&file, &dest);
                        }
                    }
                }
            }
            let tx = conn.transaction()?;
            let rep = import_file(&file, &tx, cfg.owner_id.as_deref());
            if rep.error.is_none() {
                tx.commit()?;
            } else {
                let _ = tx.rollback();
            }
            reports.push(rep);
        }
    }
    let tx = conn.transaction()?;
    let owner = resolve_owner(&tx, cfg.owner_id.as_deref())?;
    tx.commit()?;
    Ok((reports, owner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn import_jsonl_dedup_and_remove_dropped() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let file = dir.path().join("chat.jsonl");
        let content = concat!(
            r#"{"_type":"header","meta":{"platform":"douyin","type":"private","name":"与小王的对话","convId":"c1","ownerId":"u_me"}}"#,
            "\n",
            r#"{"_type":"member","platformId":"u_me","accountName":"我自己"}"#,
            "\n",
            r#"{"_type":"member","platformId":"u_wang","accountName":"小王"}"#,
            "\n",
            r#"{"_type":"message","platformMessageId":"m1","sender":"u_me","timestamp":1767225600,"type":0,"content":"周末去香山爬山吗"}"#,
            "\n",
            r#"{"_type":"message","platformMessageId":"m2","sender":"u_wang","timestamp":1767225660,"type":0,"content":"好呀，周六见"}"#,
            "\n",
            "BAD_JSON_LINE\n",
            r#"{"_type":"message","platformMessageId":"m3","sender":"u_wang","timestamp":1767225700,"type":80,"content":"系统提示"}"#,
            "\n"
        );
        fs::write(&file, content).unwrap();

        let (r1, owner) = import_paths(&[file.clone()], &paths, None, false).unwrap();
        assert_eq!(owner.as_deref(), Some("u_me"));
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].conv_name, "小王");
        assert_eq!(r1[0].added, 2);
        assert_eq!(r1[0].dropped, 1);
        assert_eq!(r1[0].bad_lines, 1);

        // 重复导入不应增加消息数
        let (r2, _) = import_paths(&[file], &paths, None, false).unwrap();
        assert_eq!(r2[0].added, 0);
        assert_eq!(r2[0].updated, 0);
        assert_eq!(r2[0].duplicates, 2);
    }

    #[test]
    fn multi_platform_adapters_prevent_id_collision_and_are_idempotent() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());

        // 四个平台故意使用完全相同的数值会话 ID "1001" 与消息 ID "42"，验证零冲突与来源保留
        let dy_file = dir.path().join("douyin.jsonl");
        fs::write(
            &dy_file,
            concat!(
                r#"{"_type":"header","meta":{"platform":"douyin","type":"private","name":"林夏","convId":"1001","ownerId":"u_me"}}"#,
                "\n",
                r#"{"_type":"message","platformMessageId":"42","sender":"u_dy","accountName":"林夏","timestamp":1746000000,"type":0,"content":"抖音发来一条视频"}"#,
                "\n"
            ),
        )
        .unwrap();

        let wx_file = dir.path().join("wechat.json");
        fs::write(
            &wx_file,
            serde_json::json!({
                "platform": "wechat",
                "wxid": "1001",
                "remark": "林夏微信",
                "messages": [
                    {
                        "msgSvrId": "42",
                        "is_sender": 0,
                        "nickName": "林夏微信",
                        "CreateTime": 1746000100,
                        "Type": 1,
                        "StrContent": "微信约周末喝咖啡"
                    },
                    {
                        "msgSvrId": "43",
                        "is_sender": 1,
                        "CreateTime": 1746000200,
                        "Type": 1,
                        "StrContent": "好呀，周六下午见"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let qq_file = dir.path().join("qq.json");
        fs::write(
            &qq_file,
            serde_json::json!({
                "platform": "qq",
                "uin": "1001",
                "peerName": "林夏QQ",
                "selfUin": "9999",
                "messages": [
                    {
                        "msgId": "42",
                        "senderUin": "1001",
                        "senderName": "林夏QQ",
                        "msgTime": 1746000300,
                        "elements": [{ "type": "text", "text": "QQ 传你一张路线图" }]
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let tg_file = dir.path().join("telegram.json");
        fs::write(
            &tg_file,
            serde_json::json!({
                "name": "LinXia TG",
                "type": "personal_chat",
                "id": 1001,
                "owner_id": "user_me",
                "messages": [
                    {
                        "id": 42,
                        "type": "message",
                        "date_unixtime": "1746000400",
                        "from": "LinXia TG",
                        "from_id": "user_1001",
                        "text": ["Telegram 发来链接 ", { "type": "link", "text": "https://example.org/map" }]
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let files = vec![dy_file.clone(), wx_file.clone(), qq_file.clone(), tg_file.clone()];
        let (reports, _) = import_paths(&files, &paths, None, false).unwrap();
        assert_eq!(reports.len(), 4);
        assert!(reports.iter().all(|r| r.error.is_none()));

        let conv_ids: Vec<&str> = reports.iter().map(|r| r.conv_id.as_str()).collect();
        assert_eq!(
            conv_ids,
            vec!["douyin:1001", "wechat:1001", "qq:1001", "telegram:1001"]
        );

        let conn = db::open_readonly(&paths).unwrap().unwrap();
        let total_convs: i64 = conn
            .query_row("SELECT COUNT(*) FROM conversations", [], |r| r.get(0))
            .unwrap();
        let total_msgs: i64 = conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total_convs, 4);
        assert_eq!(total_msgs, 5);

        // 校验每条原话均带有对应平台命名空间且内容完整保留
        let wx_me: i64 = conn
            .query_row(
                "SELECT is_me FROM messages WHERE id = 'wechat:1001#43'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(wx_me, 1);

        let tg_text: String = conn
            .query_row(
                "SELECT content FROM messages WHERE id = 'telegram:1001#42'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(tg_text.contains("Telegram 发来链接"));

        // 重复导入四平台文件，严格幂等（added == 0）
        let (re_reports, _) = import_paths(&files, &paths, None, false).unwrap();
        assert!(re_reports.iter().all(|r| r.added == 0 && r.error.is_none()));
    }
}
