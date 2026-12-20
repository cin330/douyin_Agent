//! 以 (ts,id) 为游标，消息正文和附件通过同一页返回，避免同秒消息遗漏。
use crate::{
    error::{CoreError, Result},
    loader::platform_from_conv_id,
};
use chrono::{Local, NaiveDate};
use rusqlite::{params, params_from_iter, types::Value, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Query {
    pub conv_id: Option<String>,
    pub conv_ids: Option<Vec<String>>,
    pub msg_id: String,
    pub query: String,
    pub filter_platform: String,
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
}

/// 历史库首次进入时迁移，之后的档案查询均使用独立只读连接。
pub fn open(paths: &crate::config::Paths) -> Result<Connection> {
    if let Some(db) = crate::db::open_readonly(paths)? {
        if crate::db::table_exists(&db, "media_assets")? {
            return Ok(db);
        }
    }
    crate::db::connect(paths)
}

fn conversations(conn: &Connection, q: &Query, excluded_only: bool) -> Result<Vec<Conversation>> {
    let mut sql="SELECT c.id,c.name,coalesce(c.msg_count,0),coalesce(c.last_ts,0),e.conv_id is not null,coalesce(e.reason,'') FROM conversations c LEFT JOIN excluded_conversations e ON c.id=e.conv_id WHERE instr(lower(c.name),lower(?))>0".to_string();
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
        Ok(Conversation {
            platform: platform_from_conv_id(&id),
            id,
            name: r.get(1)?,
            messages: r.get(2)?,
            last_ts: r.get(3)?,
            excluded: r.get(4)?,
            reason: r.get(5)?,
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
