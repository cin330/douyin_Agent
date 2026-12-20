//! 以 (ts,id) 为游标，消息正文和附件通过同一页返回，避免同秒消息遗漏。
use crate::{
    error::{CoreError, Result},
    loader::platform_from_conv_id,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{Local, NaiveDate, TimeZone};
use rusqlite::{params, params_from_iter, types::Value, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Query {
    pub conv_id: Option<String>,
    pub conv_ids: Option<Vec<String>>,
    pub msg_id: String,
    pub query: String,
    pub filter_platform: String,
    pub gender_filter: String,
    pub include_excluded: Option<bool>,
    pub sort: String,
    pub cursor_ts: Option<i64>,
    pub cursor_id: String,
    pub direction: String,
    pub kind_filter: String,
    pub date_filter: String,
    pub limit: Option<usize>,
    pub page: usize,
    pub page_size: Option<usize>,
    pub year: Option<i32>,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub before: Option<usize>,
    pub after: Option<usize>,
}
impl Query {
    fn limit(&self) -> i64 {
        self.limit.or(self.page_size).unwrap_or(60).clamp(1, 200) as i64
    }
    fn offset(&self) -> i64 {
        self.page.saturating_sub(1).min(1_000_000) as i64 * self.limit()
    }
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub messages: i64,
    pub last_ts: i64,
    pub excluded: bool,
    pub reason: String,
    pub avatar_sha: Option<String>,
    pub gender: String,
}

/// 历史库首次进入时迁移，之后的档案查询均使用独立只读连接。
pub fn open(paths: &crate::config::Paths) -> Result<Connection> {
    if let Some(db) = crate::db::open_readonly(paths)? {
        if crate::db::table_exists(&db, "media_assets")?
            && crate::db::column_exists(&db, "conversations", "avatar_sha")?
            && crate::db::column_exists(&db, "conversations", "gender")?
        {
            return Ok(db);
        }
    }
    crate::db::connect(paths)
}

fn conversations(conn: &Connection, q: &Query, excluded_only: bool) -> Result<Vec<Conversation>> {
    let mut sql = "SELECT c.id,c.name,coalesce(c.msg_count,0),coalesce(c.last_ts,0),e.conv_id is not null,coalesce(e.reason,''),coalesce(c.avatar_sha,''),coalesce(c.gender,'') FROM conversations c LEFT JOIN excluded_conversations e ON c.id=e.conv_id WHERE instr(lower(c.name),lower(?))>0".to_string();
    let mut args = vec![Value::Text(q.query.clone())];
    if excluded_only {
        sql.push_str(" AND e.conv_id IS NOT NULL")
    } else if q.include_excluded == Some(false) {
        sql.push_str(" AND e.conv_id IS NULL")
    }
    if !q.filter_platform.is_empty() {
        sql.push_str(" AND substr(c.id,1,instr(c.id,':')-1)=?");
        args.push(q.filter_platform.clone().into())
    }
    match q.gender_filter.as_str() {
        "male" => sql.push_str(" AND coalesce(c.gender,'')='male'"),
        "female" => sql.push_str(" AND coalesce(c.gender,'')='female'"),
        "unknown" => sql.push_str(" AND coalesce(c.gender,'')=''"),
        _ => {}
    }
    if let Some(id) = &q.conv_id {
        sql.push_str(" AND c.id=?");
        args.push(id.clone().into())
    }
    sql.push_str(if q.sort == "messages" {
        " ORDER BY c.msg_count DESC,c.id"
    } else {
        " ORDER BY c.last_ts DESC,c.id"
    });
    if !excluded_only {
        sql.push_str(" LIMIT ? OFFSET ?");
        args.extend([q.limit().into(), q.offset().into()])
    }
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(params_from_iter(args), |r| {
        let id: String = r.get(0)?;
        let avatar_raw: String = r.get(6)?;
        Ok(Conversation {
            platform: platform_from_conv_id(&id),
            id,
            name: r.get(1)?,
            messages: r.get(2)?,
            last_ts: r.get(3)?,
            excluded: r.get(4)?,
            reason: r.get(5)?,
            avatar_sha: (!avatar_raw.is_empty()).then_some(avatar_raw),
            gender: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
pub fn list_archive_conversations(conn: &Connection, q: &Query) -> Result<Vec<Conversation>> {
    conversations(conn, q, false)
}
pub fn list_excluded_conversations(conn: &Connection) -> Result<Vec<Conversation>> {
    conversations(conn, &Query::default(), true)
}
pub fn set_conversation_excluded(
    conn: &Connection,
    id: &str,
    excluded: bool,
    reason: &str,
) -> Result<()> {
    if excluded {
        conn.execute("INSERT OR REPLACE INTO excluded_conversations SELECT id,?,unixepoch() FROM conversations WHERE id=?",params![reason,id])?;
    } else {
        conn.execute("DELETE FROM excluded_conversations WHERE conv_id=?", [id])?;
    }
    Ok(())
}

/// 手动标注或清空联系人的性别（仅接受 `""` / `"male"` / `"female"`）。
pub fn set_conversation_gender(conn: &Connection, id: &str, gender: &str) -> Result<()> {
    let normalized = match gender.trim().to_ascii_lowercase().as_str() {
        "male" | "m" | "男" | "1" => "male",
        "female" | "f" | "女" | "2" => "female",
        "" | "unknown" | "unset" | "0" => "",
        _ => return Err(CoreError::Task("性别值无效，仅支持男、女或未标注".into())),
    };
    conn.execute(
        "UPDATE conversations SET gender = ?1 WHERE id = ?2",
        params![normalized, id],
    )?;
    Ok(())
}

/// 兼容旧库：一次性扫描尚未绑定头像的会话，从 `collector/media/avatars/` 自动补齐头像摘要。
pub fn hydrate_missing_avatars(conn: &Connection, paths: &crate::config::Paths) -> Result<usize> {
    if !paths.data.join("collector/media/avatars").is_dir() {
        return Ok(0);
    }
    let mut stmt = conn.prepare(
        "SELECT id, owner_id FROM conversations WHERE coalesce(avatar_sha, '') = '' LIMIT 400",
    )?;
    let targets: Vec<(String, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut updated = 0usize;
    for (id, owner_id) in targets {
        if let Some(sha) = crate::media::discover_collector_avatar(
            conn,
            &paths.data,
            &id,
            owner_id.as_deref(),
        )? {
            conn.execute(
                "UPDATE conversations SET avatar_sha = ?1 WHERE id = ?2",
                params![sha, id],
            )?;
            updated += 1;
        }
    }
    Ok(updated)
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub msg_id: String,
    pub conv_id: String,
    pub contact: String,
    pub platform: String,
    pub ts: i64,
    pub mine: bool,
    pub sender: String,
    pub text: String,
    pub kind: String,
    pub sha: Option<String>,
    pub media_kind: Option<String>,
    pub label: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub previous: Option<String>,
    pub next: Option<String>,
}
fn fetch(conn: &Connection, q: &Query, wall: bool, search: bool) -> Result<Vec<Message>> {
    let role = crate::media::MESSAGE_KIND_SQL;
    let mut sql = format!(
        "SELECT m.id,m.conv_id,c.name,m.ts,m.is_me,coalesce(nullif(m.sender_name,''),c.name),
         m.content,m.kind,a.sha256,{role},
         CASE WHEN m.kind='emoji' AND m.content<>'[表情]' THEN m.content
              WHEN {role}=a.kind THEN a.label END,v.title,v.author"
    );
    if search {
        for (op, dir) in [("<", "DESC"), (">", "ASC")] {
            sql.push_str(&format!(",(SELECT substr(n.content,1,80) FROM messages n WHERE n.conv_id=m.conv_id AND (n.ts,n.id){op}(m.ts,m.id) ORDER BY n.ts {dir}, n.id {dir} LIMIT 1)"));
        }
    } else {
        sql.push_str(",NULL,NULL")
    }
    sql.push_str(" FROM messages m JOIN conversations c ON c.id=m.conv_id LEFT JOIN message_media mm ON mm.msg_id=m.id AND mm.slot=0 LEFT JOIN media_assets a ON a.sha256=mm.media_sha256 LEFT JOIN shared_videos v ON v.item_id=m.item_id WHERE 1=1");
    let mut args: Vec<Value> = Vec::new();
    if let Some(id) = &q.conv_id {
        sql.push_str(" AND m.conv_id=?");
        args.push(id.clone().into())
    }
    if let Some(ids) = &q.conv_ids {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        sql.push_str(&format!(
            " AND m.conv_id IN ({})",
            vec!["?"; ids.len()].join(",")
        ));
        args.extend(ids.iter().cloned().map(Value::Text))
    }
    if wall {
        sql.push_str(" AND a.sha256 IS NOT NULL")
    }
    match q.kind_filter.as_str() {
        "image" | "emoji" | "sticker" | "video_cover" => {
            if q.kind_filter == "video_cover" {
                sql.push_str(" AND a.sha256 IS NOT NULL");
            }
            sql.push_str(&format!(" AND ({role})=?"));
            let kind = if q.kind_filter == "emoji" {
                "sticker"
            } else {
                &q.kind_filter
            };
            args.push(kind.to_owned().into());
        }
        "voice" | "share" | "text" | "video" => {
            sql.push_str(" AND m.kind=?");
            args.push(q.kind_filter.clone().into())
        }
        _ => (),
    }
    if !q.query.trim().is_empty() {
        sql.push_str(" AND instr(lower(m.content),lower(?))>0");
        args.push(q.query.trim().to_owned().into())
    }
    if let Some(ts) = q.since {
        sql.push_str(" AND m.ts>=?");
        args.push(ts.into())
    }
    if let Some(ts) = q.until {
        sql.push_str(" AND m.ts<=?");
        args.push(ts.into())
    }
    if !q.date_filter.is_empty() {
        let invalid = || CoreError::Task("日期无效，请重新选择".into());
        let day = NaiveDate::parse_from_str(&q.date_filter, "%Y-%m-%d").map_err(|_| invalid())?;
        let midnight = |d: NaiveDate| {
            d.and_hms_opt(0, 0, 0)?
                .and_local_timezone(Local)
                .earliest()
                .map(|x| x.timestamp())
        };
        sql.push_str(" AND m.ts>=? AND m.ts<?");
        args.push(midnight(day).ok_or_else(invalid)?.into());
        args.push(
            midnight(day.succ_opt().ok_or_else(invalid)?)
                .ok_or_else(invalid)?
                .into(),
        );
    }
    let newer = q.direction == "newer";
    if let Some(ts) = q.cursor_ts {
        let op = if newer { ">" } else { "<" };
        if q.cursor_id.is_empty() {
            sql.push_str(&format!(" AND m.ts{op}?"));
            args.push(ts.into())
        } else {
            sql.push_str(&format!(" AND (m.ts,m.id){op}(?,?)"));
            args.extend([ts.into(), q.cursor_id.clone().into()])
        }
    }
    if !q.msg_id.is_empty() {
        sql.push_str(" AND m.id=?");
        args.push(q.msg_id.clone().into())
    }
    sql.push_str(if newer {
        " ORDER BY m.ts,m.id LIMIT ? OFFSET ?"
    } else {
        " ORDER BY m.ts DESC,m.id DESC LIMIT ? OFFSET ?"
    });
    args.extend([q.limit().into(), q.offset().into()]);
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(params_from_iter(args), |r| {
        let conv_id: String = r.get(1)?;
        Ok(Message {
            msg_id: r.get(0)?,
            platform: platform_from_conv_id(&conv_id),
            conv_id,
            contact: r.get(2)?,
            ts: r.get(3)?,
            mine: r.get(4)?,
            sender: r.get(5)?,
            text: r.get(6)?,
            kind: r.get(7)?,
            sha: r.get(8)?,
            media_kind: r.get(9)?,
            label: r.get(10)?,
            title: r.get(11)?,
            author: r.get(12)?,
            previous: r.get(13)?,
            next: r.get(14)?,
        })
    })?;
    let mut rows: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
    if !newer && !wall && !search {
        rows.reverse()
    }
    Ok(rows)
}
pub fn list_archive_messages(conn: &Connection, q: &Query) -> Result<Vec<Message>> {
    fetch(conn, q, false, false)
}
pub fn search_archive_messages(conn: &Connection, q: &Query) -> Result<Vec<Message>> {
    fetch(conn, q, false, true)
}
pub fn list_media_wall(conn: &Connection, q: &Query) -> Result<Vec<Message>> {
    fetch(conn, q, true, false)
}
pub fn locate_message_context(conn: &Connection, q: &Query) -> Result<Vec<Message>> {
    let Some(ts) = conn
        .query_row(
            "SELECT ts FROM messages WHERE conv_id=? AND id=?",
            params![q.conv_id, q.msg_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(vec![]);
    };
    let mut around = Query {
        conv_id: q.conv_id.clone(),
        cursor_ts: Some(ts),
        cursor_id: q.msg_id.clone(),
        limit: q.before.or(Some(30)),
        ..Default::default()
    };
    let mut rows = vec![];
    if q.before != Some(0) {
        rows = list_archive_messages(conn, &around)?
    }
    rows.extend(list_archive_messages(
        conn,
        &Query {
            conv_id: q.conv_id.clone(),
            msg_id: q.msg_id.clone(),
            ..Default::default()
        },
    )?);
    around.direction = "newer".into();
    around.limit = q.after.or(Some(30));
    if q.after != Some(0) {
        rows.extend(list_archive_messages(conn, &around)?)
    }
    Ok(rows)
}
#[derive(Serialize)]
pub struct Day {
    pub date: String,
    pub count: i64,
}
pub fn get_conversation_day_counts(conn: &Connection, q: &Query) -> Result<Vec<Day>> {
    let mut st=conn.prepare("SELECT date(ts,'unixepoch','localtime') AS day,count(*) FROM messages WHERE conv_id=? GROUP BY day HAVING day IS NOT NULL AND (?2 IS NULL OR substr(day,1,4)=cast(?2 as text)) ORDER BY day DESC")?;
    let rows = st.query_map(params![q.conv_id, q.year], |r| {
        Ok(Day {
            date: r.get(0)?,
            count: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_text_with_emojis(text: &str, emoji_map: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&html_escape(&rest[..open]));
        let after_open = &rest[open..];
        if let Some(close) = after_open.find(']') {
            let token = &after_open[..=close];
            if token.chars().count() <= 16 {
                if let Some(uri) = emoji_map.get(token).filter(|u| u.starts_with("data:image/")) {
                    let esc = html_escape(token);
                    out.push_str(&format!(
                        "<img class=\"dy-emoji\" src=\"{}\" alt=\"{}\" title=\"{}\" />",
                        uri, esc, esc
                    ));
                    rest = &after_open[close + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = &after_open[1..];
    }
    out.push_str(&html_escape(rest));
    out.replace('\n', "<br/>")
}

/// 导出单个会话的完整聊天档案为单文件离线 HTML（内嵌本地照片与真实抖音表情）或 Markdown。
pub fn export_conversation_archive(
    conn: &Connection,
    paths: &crate::config::Paths,
    conv_id: &str,
    format: &str,
    emoji_map: &HashMap<String, String>,
) -> Result<(String, Vec<u8>)> {
    let (conv_name, gender): (String, String) = conn
        .query_row(
            "SELECT name, coalesce(gender, '') FROM conversations WHERE id = ?1",
            params![conv_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| CoreError::Task("找不到该会话，无法导出".into()))?;

    let role = crate::media::MESSAGE_KIND_SQL;
    let sql = format!(
        "SELECT m.id, m.ts, m.is_me, coalesce(nullif(m.sender_name,''), c.name),
                m.content, m.kind, a.sha256, {role}, v.title, v.author
         FROM messages m
         JOIN conversations c ON c.id = m.conv_id
         LEFT JOIN message_media mm ON mm.msg_id = m.id AND mm.slot = 0
         LEFT JOIN media_assets a ON a.sha256 = mm.media_sha256
         LEFT JOIN shared_videos v ON v.item_id = m.item_id
         WHERE m.conv_id = ?1
         ORDER BY m.ts ASC, m.id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(
        String,
        i64,
        bool,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = stmt
        .query_map(params![conv_id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;

    let safe_name: String = conv_name
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .take(40)
        .collect();
    let safe_name = if safe_name.trim().is_empty() {
        "chat-archive".to_string()
    } else {
        safe_name.trim().to_string()
    };

    if format.eq_ignore_ascii_case("md") || format.eq_ignore_ascii_case("markdown") {
        let mut md = String::with_capacity(rows.len() * 64 + 512);
        let gender_tag = match gender.as_str() {
            "male" => "（男）",
            "female" => "（女）",
            _ => "",
        };
        md.push_str(&format!("# 与 {}{} 的聊天档案\n\n", conv_name, gender_tag));
        md.push_str(&format!(
            "- 消息总数：{} 条\n- 导出工具：栖语（100% 本地离线生成）\n\n---\n\n",
            rows.len()
        ));
        let mut last_day = String::new();
        for (_, ts, mine, sender, text, kind, _, _, title, author) in &rows {
            let dt = Local
                .timestamp_opt(*ts, 0)
                .single()
                .map(|d| (d.format("%Y-%m-%d").to_string(), d.format("%H:%M:%S").to_string()))
                .unwrap_or_else(|| ("未知日期".into(), "--:--:--".into()));
            if dt.0 != last_day {
                md.push_str(&format!("## {}\n\n", dt.0));
                last_day = dt.0;
            }
            let who = if *mine { "我" } else { sender.as_str() };
            let body = if kind == "share" {
                let t = title.as_deref().unwrap_or("分享视频");
                let a = author.as_deref().unwrap_or("");
                if a.is_empty() {
                    format!("[分享] {} {}", t, text)
                } else {
                    format!("[分享] {} (@{}) {}", t, a, text)
                }
            } else {
                text.clone()
            };
            md.push_str(&format!("- **{}** `{}`：{}\n", who, dt.1, body.replace('\n', " ")));
        }
        return Ok((format!("{}-聊天档案.md", safe_name), md.into_bytes()));
    }

    // 精美单文件离线 HTML
    let mut months: Vec<String> = Vec::new();
    let mut body_html = String::with_capacity(rows.len() * 180 + 2048);
    let mut last_day = String::new();
    let mut last_month = String::new();
    let mut embedded_bytes: usize = 0;
    const MAX_EMBED_BYTES: usize = 32 * 1024 * 1024;
    let mut media_cache: HashMap<String, Option<String>> = HashMap::new();

    for (_, ts, mine, sender, text, kind, sha, media_kind, title, author) in &rows {
        let (day, month, clock) = Local
            .timestamp_opt(*ts, 0)
            .single()
            .map(|d| {
                (
                    d.format("%Y-%m-%d").to_string(),
                    d.format("%Y-%m").to_string(),
                    d.format("%H:%M:%S").to_string(),
                )
            })
            .unwrap_or_else(|| ("未知日期".into(), "未知".into(), "--:--:--".into()));
        if month != last_month {
            months.push(month.clone());
            body_html.push_str(&format!("<div id=\"m-{}\" class=\"month-anchor\"></div>\n", html_escape(&month)));
            last_month = month;
        }
        if day != last_day {
            body_html.push_str(&format!("<div class=\"day-sep\"><span>{}</span></div>\n", html_escape(&day)));
            last_day = day;
        }
        let who = if *mine { "我" } else { sender.as_str() };
        let cls = if *mine { "msg mine" } else { "msg" };
        body_html.push_str(&format!(
            "<article class=\"{}\" data-text=\"{}\"><div class=\"meta\">{} · {}</div><div class=\"bubble\">",
            cls,
            html_escape(&text.to_lowercase()),
            html_escape(who),
            html_escape(&clock)
        ));
        if let Some(sha_str) = sha {
            let data_uri = media_cache.entry(sha_str.clone()).or_insert_with(|| {
                if embedded_bytes >= MAX_EMBED_BYTES {
                    return None;
                }
                let (bytes, ext) = crate::media::read(paths, sha_str).ok()?;
                if embedded_bytes + bytes.len() > MAX_EMBED_BYTES {
                    return None;
                }
                embedded_bytes += bytes.len();
                let mime = match ext {
                    "png" => "image/png",
                    "gif" => "image/gif",
                    "webp" => "image/webp",
                    _ => "image/jpeg",
                };
                Some(format!("data:{};base64,{}", mime, STANDARD.encode(&bytes)))
            });
            if let Some(uri) = data_uri {
                let img_cls = if media_kind.as_deref() == Some("sticker") {
                    "media sticker"
                } else {
                    "media"
                };
                body_html.push_str(&format!(
                    "<img class=\"{}\" src=\"{}\" alt=\"本地图片\" loading=\"lazy\"/>",
                    img_cls, uri
                ));
            } else {
                body_html.push_str("<div class=\"muted\">[图片体积超出单文件内嵌上限]</div>");
            }
        }
        if kind == "share" {
            let t = title.as_deref().unwrap_or("分享视频");
            let a = author.as_deref().unwrap_or("");
            body_html.push_str(&format!(
                "<div class=\"share\"><strong>▶ {}</strong>{}</div>",
                html_escape(t),
                if a.is_empty() {
                    String::new()
                } else {
                    format!("<small>@{}</small>", html_escape(a))
                }
            ));
        }
        if (sha.is_none() || media_kind.as_deref() == Some("video_cover")) && kind != "image" {
            body_html.push_str(&render_text_with_emojis(text, emoji_map));
        }
        body_html.push_str("</div></article>\n");
    }

    let month_options: String = months
        .iter()
        .map(|m| format!("<option value=\"m-{0}\">{0}</option>", html_escape(m)))
        .collect();
    let gender_badge = match gender.as_str() {
        "male" => "<span class=\"badge male\">♂ 男</span>",
        "female" => "<span class=\"badge female\">♀ 女</span>",
        _ => "",
    };
    let title_esc = html_escape(&conv_name);
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="UTF-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>与 {title_esc} 的聊天档案 · 栖语离线留念</title>
<style>
:root {{ --bg:#f5f7fb; --card:#ffffff; --text:#1e293b; --muted:#64748b; --mine:#d9ecff; --border:#e2e8f0; --accent:#2563eb; }}
body.dark {{ --bg:#0f172a; --card:#1e293b; --text:#f1f5f9; --muted:#94a3b8; --mine:#1d4ed8; --border:#334155; --accent:#60a5fa; }}
* {{ box-sizing:border-box; }}
body {{ margin:0; font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif; background:var(--bg); color:var(--text); line-height:1.6; }}
header {{ position:sticky; top:0; z-index:10; background:var(--card); border-bottom:1px solid var(--border); padding:14px 20px; display:flex; flex-wrap:wrap; gap:12px; align-items:center; justify-content:space-between; }}
header h1 {{ margin:0; font-size:18px; display:flex; align-items:center; gap:8px; }}
.badge {{ font-size:12px; padding:2px 8px; border-radius:999px; font-weight:600; }}
.badge.male {{ background:#dbeafe; color:#1d4ed8; }}
.badge.female {{ background:#fce7f3; color:#be185d; }}
.controls {{ display:flex; gap:8px; flex-wrap:wrap; align-items:center; }}
input,select,button {{ font:inherit; font-size:13px; padding:6px 10px; border-radius:8px; border:1px solid var(--border); background:var(--bg); color:var(--text); }}
button {{ cursor:pointer; }}
main {{ max-width:860px; margin:20px auto 60px; padding:0 16px; display:flex; flex-direction:column; gap:12px; }}
.day-sep {{ text-align:center; margin:16px 0 6px; }}
.day-sep span {{ font-size:12px; color:var(--muted); background:var(--card); border:1px solid var(--border); padding:3px 12px; border-radius:999px; }}
.msg {{ display:flex; flex-direction:column; align-items:flex-start; gap:4px; }}
.msg.mine {{ align-items:flex-end; }}
.meta {{ font-size:12px; color:var(--muted); }}
.bubble {{ max-width:78%; background:var(--card); border:1px solid var(--border); padding:10px 14px; border-radius:16px; word-break:break-word; box-shadow:0 2px 8px rgba(15,23,42,.04); }}
.msg.mine .bubble {{ background:var(--mine); border-color:transparent; }}
.dy-emoji {{ width:1.35em; height:1.35em; vertical-align:-0.25em; display:inline-block; margin:0 1px; }}
.media {{ max-width:280px; max-height:320px; border-radius:10px; display:block; margin-bottom:6px; }}
.media.sticker {{ max-width:140px; max-height:140px; }}
.share {{ padding:8px 10px; border-radius:10px; background:rgba(37,99,235,.08); margin-bottom:6px; display:flex; flex-direction:column; gap:2px; }}
.muted {{ color:var(--muted); font-size:12px; }}
.hidden {{ display:none !important; }}
footer {{ text-align:center; padding:24px; font-size:12px; color:var(--muted); }}
</style>
</head>
<body>
<header>
  <div>
    <h1>与 {title_esc} 的聊天档案 {gender_badge}</h1>
    <div class="muted">共 {count} 条记录 · 栖语 100% 本地离线生成，脱离软件永久可阅</div>
  </div>
  <div class="controls">
    <input id="q" type="search" placeholder="搜索本档案关键词…" />
    <select id="jump"><option value="">跳转月份</option>{month_options}</select>
    <button id="theme" type="button">切换深浅色</button>
  </div>
</header>
<main id="list">
{body_html}
</main>
<footer>由 栖语（Douyin Agent · Author: mytu）纯本机离线导出，未上传任何聊天数据</footer>
<script>
const q = document.getElementById('q');
const items = Array.from(document.querySelectorAll('article.msg'));
q.addEventListener('input', () => {{
  const v = q.value.trim().toLowerCase();
  for (const el of items) {{
    el.classList.toggle('hidden', !!v && !(el.dataset.text || '').includes(v));
  }}
}});
document.getElementById('jump').addEventListener('change', (e) => {{
  const id = e.target.value;
  if (id) document.getElementById(id)?.scrollIntoView({{ behavior: 'smooth' }});
}});
document.getElementById('theme').addEventListener('click', () => document.body.classList.toggle('dark'));
</script>
</body>
</html>"#,
        title_esc = title_esc,
        gender_badge = gender_badge,
        count = rows.len(),
        month_options = month_options,
        body_html = body_html
    );

    Ok((format!("{}-聊天档案.html", safe_name), html.into_bytes()))
}
