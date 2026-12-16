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
    Cleaned, ShareInfo, TEXT,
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
            let mtype = parse_msg_type(rec.get("type"));
            let mut cleaned = match clean_message(mtype, rec.get("content")) {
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

fn conv_identity(parsed: &Parsed, path: &Path, owner: Option<&str>) -> (String, String, String) {
    let meta = parsed.header.get("meta").and_then(Value::as_object);
    let platform = {
        let p = normalize_text_value(meta.and_then(|m| m.get("platform")));
        if p.is_empty() {
            "chat".to_string()
        } else {
            p
        }
    };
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
    report.owner_known = file_owner.is_some();
    let effective_owner = file_owner.as_deref().or(owner_hint);

    let (conv_id, name, conv_type) = conv_identity(&parsed, path, effective_owner);
    report.conv_id = conv_id.clone();
    report.conv_name = name.clone();
    report.conv_type = conv_type.clone();

    if let Err(e) = (|| -> Result<()> {
        conn.execute(
            "INSERT INTO conversations (id, name, type, owner_id, owner_from_file, source, imported_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               type = excluded.type,
               owner_id = COALESCE(excluded.owner_id, conversations.owner_id),
               owner_from_file = MAX(excluded.owner_from_file, conversations.owner_from_file),
               source = excluded.source,
               imported_at = excluded.imported_at",
            params![
                conv_id,
                name,
                conv_type,
                if report.owner_known { file_owner.as_deref() } else { None },
                i32::from(report.owner_known),
                source,
                now_secs(),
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
}
