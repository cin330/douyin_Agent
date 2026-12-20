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
    let Some((mime, ext)) = format(&bytes) else {
        return Ok(());
    };
    if !field("mime").is_empty() && field("mime") != mime {
        return Ok(());
    }
    let sha = hex::encode(Sha256::digest(&bytes));
    let rel = format!("{}/{}.{}", &sha[..2], sha, ext);
    let root = data.join("media");
    for p in [&root, &root.join(&sha[..2])] {
        if !p.exists() {
            fs::create_dir(p)?
        }
        if !ordinary(p, true) {
            return Ok(());
        }
    }
    let path = root.join(&rel);
    match fs::File::create_new(&path) {
        Ok(mut f) => {
            if let Err(e) = f.write_all(&bytes) {
                drop(f);
                let _ = fs::remove_file(path);
                return Err(e.into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && ordinary(&path, false) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    let kind = match field("kind") {
        "sticker" => "sticker",
        "video_cover" => "video_cover",
        _ if kind == "emoji" => "sticker",
        _ => "image",
    };
    conn.execute("INSERT OR IGNORE INTO media_assets(sha256,kind,mime,rel_path,width,height,bytes,label,created_at) VALUES(?,?,?,?,?,?,?,?,unixepoch())",
      params![sha,kind,mime,rel,v["width"].as_i64(),v["height"].as_i64(),bytes.len(),field("label").chars().take(60).collect::<String>()])?;
    conn.execute(
        "INSERT OR REPLACE INTO message_media(msg_id,media_sha256) VALUES(?,?)",
        params![id, sha],
    )?;
    Ok(())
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
