//! 外部文件只允许读导入目录内的普通图片。IPC 只接受摘要，不接受文件路径。
use crate::{
    config::Paths,
    error::{CoreError, Result},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, Connection};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path},
};

const MAX: usize = 16 * 1024 * 1024;
pub fn locked(paths: &Paths) -> bool {
    paths
        .data
        .join("security/lock.state")
        .try_exists()
        .unwrap_or(true)
}

fn format(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a") {
        Some(("image/gif", "gif"))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

fn ordinary(p: &Path, dir: bool) -> bool {
    let Ok(m) = fs::symlink_metadata(p) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if dir {
        m.is_dir()
    } else {
        m.is_file() && m.len() <= MAX as u64
    }
}
fn load(root: &Path, rel: &str) -> Option<Vec<u8>> {
    if rel.is_empty() || rel.contains([':', '\0']) || !ordinary(root, true) {
        return None;
    }
    let mut p = root.to_owned();
    let mut parts = Path::new(rel).components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return None;
        };
        p.push(name);
        if !ordinary(&p, parts.peek().is_some()) {
            return None;
        }
    }
    if !p
        .canonicalize()
        .ok()?
        .starts_with(root.canonicalize().ok()?)
    {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(p)
        .ok()?
        .take(MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    format(&bytes)?;
    (bytes.len() <= MAX).then_some(bytes)
}

// 同一份图片可能分别作为照片、表情或封面发送，优先按该条消息的类型展示。
pub(crate) const MESSAGE_KIND_SQL: &str = "CASE m.kind
    WHEN 'emoji' THEN 'sticker' WHEN 'image' THEN 'image'
    WHEN 'video' THEN 'video_cover' WHEN 'share' THEN 'video_cover' ELSE a.kind END";

pub(crate) fn descriptor(rec: &Map<String, Value>) -> Option<Value> {
    if let Some(v) = rec.get("media").filter(|v| v.is_object()) {
        return Some(v.clone());
    }
    let sticker = matches!(
        rec.get("media_type").and_then(Value::as_str),
        Some("sticker" | "animation")
    );
    for (key, kind) in [
        ("sticker", "sticker"),
        ("photo", "image"),
        ("localPath", ""),
        ("file", "sticker"),
        ("thumbnail", "video_cover"),
        ("content", ""),
    ] {
        if key == "file" && !sticker {
            continue;
        }
        let Some(v) = rec.get(key) else { continue };
        let Some(s) = v
            .as_str()
            .or_else(|| v.get("localPath").or_else(|| v.get("path"))?.as_str())
        else {
            continue;
        };
        if s.starts_with("data:image/") {
            return Some(serde_json::json!({"kind":kind,"inlineBase64":s}));
        }
        if key == "content" && !matches!(rec.get("type").and_then(Value::as_i64), Some(1 | 5)) {
            continue;
        }
        if key == "content"
            && !matches!(
                s.rsplit('.').next()?.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp"
            )
        {
            continue;
        }
        return Some(serde_json::json!({"kind":kind,"localPath":s}));
    }
    None
}

fn decode(s: &str) -> Option<Vec<u8>> {
    let (mime, encoded) = if let Some(data) = s.strip_prefix("data:") {
        data.split_once(";base64,")?
    } else {
        ("", s)
    };
    if encoded.len() > MAX * 4 / 3 + 4 {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    let (detected, _) = format(&bytes)?;
    (bytes.len() <= MAX && (mime.is_empty() || mime == detected)).then_some(bytes)
}

fn store_bytes(
    conn: &Connection,
    data: &Path,
    bytes: &[u8],
    kind: &str,
    width: Option<i64>,
    height: Option<i64>,
    label: &str,
) -> Result<Option<String>> {
    let Some((mime, ext)) = format(bytes) else {
        return Ok(None);
    };
    let sha = hex::encode(Sha256::digest(bytes));
    let rel = format!("{}/{}.{}", &sha[..2], sha, ext);
    let root = data.join("media");
    for p in [&root, &root.join(&sha[..2])] {
        if !p.exists() {
            fs::create_dir(p)?
        }
        if !ordinary(p, true) {
            return Ok(None);
        }
    }
    let path = root.join(&rel);
    match fs::File::create_new(&path) {
        Ok(mut f) => {
            if let Err(e) = f.write_all(bytes) {
                drop(f);
                let _ = fs::remove_file(path);
                return Err(e.into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && ordinary(&path, false) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    conn.execute(
        "INSERT OR IGNORE INTO media_assets(sha256,kind,mime,rel_path,width,height,bytes,label,created_at) VALUES(?,?,?,?,?,?,?,?,unixepoch())",
        params![
            sha,
            kind,
            mime,
            rel,
            width,
            height,
            bytes.len(),
            label.chars().take(60).collect::<String>()
        ],
    )?;
    Ok(Some(sha))
}

pub(crate) fn attach(
    conn: &Connection,
    source: &Path,
    id: &str,
    v: &Value,
    kind: &str,
) -> Result<()> {
    let Some(data) = conn.path().map(Path::new).and_then(Path::parent) else {
        return Ok(());
    };
    let field = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
    let bytes = match field("source") {
        "collector" => load(&data.join("collector/media"), field("localPath")),
        _ => source.parent().and_then(|p| load(p, field("localPath"))),
    }
    .or_else(|| decode(field("inlineBase64")));
    let Some(bytes) = bytes else { return Ok(()) };
    let Some((mime, _)) = format(&bytes) else {
        return Ok(());
    };
    if !field("mime").is_empty() && field("mime") != mime {
        return Ok(());
    }
    let kind = match field("kind") {
        "sticker" => "sticker",
        "video_cover" => "video_cover",
        _ if kind == "emoji" => "sticker",
        _ => "image",
    };
    if let Some(sha) = store_bytes(
        conn,
        data,
        &bytes,
        kind,
        v["width"].as_i64(),
        v["height"].as_i64(),
        field("label"),
    )? {
        conn.execute(
            "INSERT OR REPLACE INTO message_media(msg_id,media_sha256) VALUES(?,?)",
            params![id, sha],
        )?;
    }
    Ok(())
}

/// 从采集目录或导入源目录安全读取头像图片并写入内容寻址媒体库。
pub fn ingest_collector_avatar(
    conn: &Connection,
    data: &Path,
    source: Option<&Path>,
    rel: &str,
) -> Result<Option<String>> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let bytes = load(&data.join("collector/media"), trimmed)
        .or_else(|| source.and_then(|s| s.parent()).and_then(|p| load(p, trimmed)))
        .or_else(|| decode(trimmed));
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    store_bytes(conn, data, &bytes, "avatar", None, None, "avatar")
}

/// 兼容旧库：按 `conv_id` 与私聊对方 `uid` 自动回查 `collector/media/avatars/` 下的本地头像文件。
pub fn discover_collector_avatar(
    conn: &Connection,
    data: &Path,
    conv_id: &str,
    owner_id: Option<&str>,
) -> Result<Option<String>> {
    let collector_media = data.join("collector/media");
    if !ordinary(&collector_media, true) {
        return Ok(None);
    }
    let raw_id = conv_id
        .split_once(':')
        .map(|(_, rest)| rest)
        .unwrap_or(conv_id);
    let safe_id = raw_id.replace([':', '/'], "_");
    let mut candidates: Vec<String> = Vec::new();
    for ext in ["jpg", "webp", "png"] {
        candidates.push(format!("avatars/conv_{safe_id}.{ext}"));
    }
    // 抖音私聊 ID 形如 0:1:<uid1>:<uid2>
    let parts: Vec<&str> = raw_id.split(':').collect();
    if parts.len() == 4 && parts[0].chars().all(|c| c.is_ascii_digit()) {
        for uid in [parts[2], parts[3]] {
            if !uid.is_empty() && owner_id != Some(uid) {
                for ext in ["jpg", "webp", "png"] {
                    candidates.push(format!("avatars/{uid}.{ext}"));
                }
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare("SELECT platform_id FROM members WHERE conv_id = ?1 LIMIT 6") {
        if let Ok(rows) = stmt.query_map(params![conv_id], |r| r.get::<_, String>(0)) {
            for pid in rows.flatten() {
                if !pid.is_empty() && owner_id != Some(pid.as_str()) {
                    for ext in ["jpg", "webp", "png"] {
                        candidates.push(format!("avatars/{pid}.{ext}"));
                    }
                }
            }
        }
    }
    for rel in candidates {
        if let Some(bytes) = load(&collector_media, &rel) {
            if let Some(sha) = store_bytes(conn, data, &bytes, "avatar", None, None, "avatar")? {
                return Ok(Some(sha));
            }
        }
    }
    Ok(None)
}

pub fn read(paths: &Paths, sha: &str) -> Result<(Vec<u8>, &'static str)> {
    if locked(paths) {
        return Err(CoreError::Task("403 应用已锁定".into()));
    }
    let missing = || CoreError::Task("图片未缓存，请重新同步".into());
    if sha.len() != 64
        || !sha
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(missing());
    }
    for ext in ["webp", "gif", "jpg", "png"] {
        if let Some(bytes) = load(
            &paths.data.join("media"),
            &format!("{}/{}.{}", &sha[..2], sha, ext),
        ) {
            if hex::encode(Sha256::digest(&bytes)) == sha {
                return Ok((bytes, ext));
            }
        }
    }
    Err(missing())
}
