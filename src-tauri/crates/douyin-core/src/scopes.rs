//! 统一范围约定、自定义圈子（`contact_groups`）与按范围/年份持久化的心象快照（`profiles`）。
//!
//! 范围约定：
//! - `conv_ids` 为 `None`：全员（`all`）；
//! - `conv_ids` 为 `Some(&[])`：显式空范围（`empty`），不读取、不生成、不落库；
//! - `conv_ids` 非空：按稳定 `conv_id` 去重并排序，1 个为单人（`single`），多个为多人圈子（`multi`）。

use crate::config::Paths;
use crate::db;
use crate::error::{CoreError, Result};
use crate::loader::platform_from_conv_id;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::BTreeSet;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const MANUAL_HEADER: &str = "## 手动补充";
const MANUAL_HEADER_ALT: &str = "### 手动补充";
pub const MANUAL_PLACEHOLDER: &str =
    "（在这里写 AI 不知道或者说错的事，重新生成心象时这一节会原样保留）";

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn hash_scope(ids: &[String]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(ids.join("\x1f").as_bytes());
    hex::encode(hasher.finalize())[..20].to_string()
}

pub fn normalize_conv_ids(ids: &[String]) -> Vec<String> {
    let set: BTreeSet<String> = ids
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    set.into_iter().collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScopeType {
    All,
    Single,
    Multi,
    Empty,
}

impl ScopeType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ScopeType::All => "all",
            ScopeType::Single => "single",
            ScopeType::Multi => "multi",
            ScopeType::Empty => "empty",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileScope {
    pub scope_type: ScopeType,
    pub scope_key: String,
    pub conv_ids: Vec<String>,
    pub year: Option<i32>,
}

impl ProfileScope {
    pub fn all(year: Option<i32>) -> Self {
        Self {
            scope_type: ScopeType::All,
            scope_key: "all".to_string(),
            conv_ids: Vec::new(),
            year,
        }
    }

    pub fn from_input(conv_ids: Option<&[String]>, year: Option<i32>) -> Self {
        Self::from_input_with_person(conv_ids, None, year)
    }

    /// 若携带跨平台人物身份 `person_id`（该人物名下可能包含多个平台会话），仍保持 `Single` 单人视图语义。
    pub fn from_input_with_person(
        conv_ids: Option<&[String]>,
        person_id: Option<&str>,
        year: Option<i32>,
    ) -> Self {
        let has_person = person_id.map(str::trim).is_some_and(|s| !s.is_empty());
        match conv_ids {
            None => Self::all(year),
            Some(raw) => {
                let norm = normalize_conv_ids(raw);
                match norm.len() {
                    0 => Self {
                        scope_type: ScopeType::Empty,
                        scope_key: String::new(),
                        conv_ids: Vec::new(),
                        year,
                    },
                    1 => Self {
                        scope_type: ScopeType::Single,
                        scope_key: hash_scope(&norm),
                        conv_ids: norm,
                        year,
                    },
                    _ => Self {
                        scope_type: if has_person {
                            ScopeType::Single
                        } else {
                            ScopeType::Multi
                        },
                        scope_key: hash_scope(&norm),
                        conv_ids: norm,
                        year,
                    },
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.scope_type == ScopeType::Empty
    }

    pub fn is_all_time_global(&self) -> bool {
        self.scope_type == ScopeType::All && self.year.is_none()
    }

    pub fn filter_conv_ids(&self) -> Option<Vec<String>> {
        match self.scope_type {
            ScopeType::All => None,
            ScopeType::Empty => Some(Vec::new()),
            ScopeType::Single | ScopeType::Multi => Some(self.conv_ids.clone()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContactGroup {
    pub id: String,
    pub name: String,
    pub conv_ids: Vec<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PersonConversation {
    pub conv_id: String,
    pub name: String,
    pub platform: String,
    pub is_group: bool,
    pub messages: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PersonRecord {
    pub id: String,
    pub name: String,
    pub note: String,
    pub conv_ids: Vec<String>,
    pub conversations: Vec<PersonConversation>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileRecord {
    pub id: String,
    pub scope_type: String,
    pub scope_key: String,
    pub conv_ids: Vec<String>,
    pub year: Option<i32>,
    pub title: String,
    pub content_md: String,
    pub manual_notes: String,
    pub updated_at: i64,
}

pub fn list_contact_groups(conn: &Connection) -> Result<Vec<ContactGroup>> {
    if !db::table_exists(conn, "contact_groups")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, name, conv_ids_json, updated_at FROM contact_groups ORDER BY updated_at DESC, name ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, json_str, updated_at) = row?;
        let conv_ids: Vec<String> = serde_json::from_str(&json_str).unwrap_or_default();
        out.push(ContactGroup {
            id,
            name,
            conv_ids: normalize_conv_ids(&conv_ids),
            updated_at,
        });
    }
    Ok(out)
}

pub fn save_contact_group(
    conn: &Connection,
    id: Option<&str>,
    name: &str,
    conv_ids: &[String],
) -> Result<ContactGroup> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Config("圈子名称不能为空".to_string()));
    }
    let norm = normalize_conv_ids(conv_ids);
    if norm.is_empty() {
        return Err(CoreError::Config("请至少选择一位联系人再保存为圈子".to_string()));
    }
    let gid = id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let now = now_secs();
    let json_str = serde_json::to_string(&norm)?;
    conn.execute(
        "INSERT INTO contact_groups (id, name, conv_ids_json, updated_at) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, conv_ids_json = excluded.conv_ids_json, updated_at = excluded.updated_at",
        params![gid, trimmed, json_str, now],
    )?;
    Ok(ContactGroup {
        id: gid,
        name: trimmed.to_string(),
        conv_ids: norm,
        updated_at: now,
    })
}

pub fn delete_contact_group(conn: &Connection, id: &str) -> Result<()> {
    if !db::table_exists(conn, "contact_groups")? {
        return Ok(());
    }
    conn.execute("DELETE FROM contact_groups WHERE id = ?1", params![id])?;
    Ok(())
}

// ———— 跨平台人物合并与拆分（persons + person_conversations）————

fn load_person_conversations(
    conn: &Connection,
    person_id: &str,
    include_groups: bool,
) -> Result<Vec<PersonConversation>> {
    if !db::table_exists(conn, "person_conversations")? {
        return Ok(Vec::new());
    }
    let has_convs = db::table_exists(conn, "conversations")?;
    let mut stmt = conn.prepare(
        "SELECT conv_id FROM person_conversations WHERE person_id = ?1 ORDER BY conv_id ASC",
    )?;
    let conv_ids: Vec<String> = stmt
        .query_map(params![person_id], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<_, _>>()?;
    let mut out = Vec::new();
    for cid in conv_ids {
        let platform = platform_from_conv_id(&cid);
        if has_convs {
            let meta: Option<(String, String, i64)> = conn
                .query_row(
                    "SELECT name, type, COALESCE(msg_count, 0) FROM conversations WHERE id = ?1",
                    params![&cid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((name, ctype, messages)) = meta {
                let is_group = ctype == "group";
                if is_group && !include_groups {
                    continue;
                }
                out.push(PersonConversation {
                    conv_id: cid,
                    name,
                    platform,
                    is_group,
                    messages,
                });
                continue;
            }
        }
        out.push(PersonConversation {
            conv_id: cid.clone(),
            name: cid,
            platform,
            is_group: false,
            messages: 0,
        });
    }
    Ok(out)
}

pub fn list_persons(conn: &Connection, include_groups: bool) -> Result<Vec<PersonRecord>> {
    if !db::table_exists(conn, "persons")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, name, note, updated_at FROM persons ORDER BY updated_at DESC, name ASC",
    )?;
    let rows: Vec<(String, String, String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (id, name, note, updated_at) in rows {
        let conversations = load_person_conversations(conn, &id, include_groups)?;
        let conv_ids: Vec<String> = conversations.iter().map(|c| c.conv_id.clone()).collect();
        out.push(PersonRecord {
            id,
            name,
            note,
            conv_ids,
            conversations,
            updated_at,
        });
    }
    Ok(out)
}

pub fn get_person(
    conn: &Connection,
    person_id: &str,
    include_groups: bool,
) -> Result<Option<PersonRecord>> {
    if !db::table_exists(conn, "persons")? {
        return Ok(None);
    }
    let row: Option<(String, String, String, i64)> = conn
        .query_row(
            "SELECT id, name, note, updated_at FROM persons WHERE id = ?1",
            params![person_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((id, name, note, updated_at)) = row else {
        return Ok(None);
    };
    let conversations = load_person_conversations(conn, &id, include_groups)?;
    let conv_ids: Vec<String> = conversations.iter().map(|c| c.conv_id.clone()).collect();
    Ok(Some(PersonRecord {
        id,
        name,
        note,
        conv_ids,
        conversations,
        updated_at,
    }))
}

/// 创建或更新人物映射，将一个人的多个平台会话合并到统一人物身份下（保留原始会话与来源）。
pub fn save_person(
    conn: &Connection,
    id: Option<&str>,
    name: &str,
    note: Option<&str>,
    conv_ids: &[String],
    include_groups: bool,
) -> Result<PersonRecord> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Config("人物名称不能为空".to_string()));
    }
    let norm = normalize_conv_ids(conv_ids);
    if norm.is_empty() {
        return Err(CoreError::Config("请至少关联一个平台会话".to_string()));
    }
    let pid = id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("person:{}", Uuid::new_v4()));
    let now = now_secs();
    let note_str = note.map(str::trim).unwrap_or("");

    conn.execute("SAVEPOINT save_person_sp", [])?;
    let res = (|| -> Result<()> {
        conn.execute(
            "INSERT INTO persons (id, name, note, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, note = excluded.note, updated_at = excluded.updated_at",
            params![pid, trimmed, note_str, now],
        )?;
        conn.execute(
            "DELETE FROM person_conversations WHERE person_id = ?1",
            params![pid],
        )?;
        let mut ins = conn.prepare(
            "INSERT OR IGNORE INTO person_conversations (person_id, conv_id) VALUES (?1, ?2)",
        )?;
        for cid in &norm {
            ins.execute(params![pid, cid])?;
        }
        Ok(())
    })();
    match res {
        Ok(()) => {
            conn.execute("RELEASE SAVEPOINT save_person_sp", [])?;
        }
        Err(e) => {
            let _ = conn.execute("ROLLBACK TO SAVEPOINT save_person_sp", []);
            let _ = conn.execute("RELEASE SAVEPOINT save_person_sp", []);
            return Err(e);
        }
    }

    let conversations = load_person_conversations(conn, &pid, include_groups)?;
    let eff_conv_ids = if conversations.is_empty() {
        norm
    } else {
        conversations.iter().map(|c| c.conv_id.clone()).collect()
    };
    Ok(PersonRecord {
        id: pid,
        name: trimmed.to_string(),
        note: note_str.to_string(),
        conv_ids: eff_conv_ids,
        conversations,
        updated_at: now,
    })
}

/// 拆分并删除人物映射（绝不删除底层 `conversations` 或 `messages` 聊天记录）。
pub fn delete_person(conn: &Connection, id: &str) -> Result<()> {
    if db::table_exists(conn, "person_conversations")? {
        conn.execute(
            "DELETE FROM person_conversations WHERE person_id = ?1",
            params![id],
        )?;
    }
    if db::table_exists(conn, "persons")? {
        conn.execute("DELETE FROM persons WHERE id = ?1", params![id])?;
    }
    Ok(())
}

/// 从已合并人物中拆出单个平台会话（若不再关联任何会话则自动清理空人物条目）。
pub fn remove_conversation_from_person(
    conn: &Connection,
    person_id: &str,
    conv_id: &str,
    include_groups: bool,
) -> Result<Option<PersonRecord>> {
    if !db::table_exists(conn, "person_conversations")? {
        return Ok(None);
    }
    conn.execute(
        "DELETE FROM person_conversations WHERE person_id = ?1 AND conv_id = ?2",
        params![person_id, conv_id],
    )?;
    let remaining: i64 = conn.query_row(
        "SELECT COUNT(*) FROM person_conversations WHERE person_id = ?1",
        params![person_id],
        |r| r.get(0),
    )?;
    if remaining == 0 {
        delete_person(conn, person_id)?;
        return Ok(None);
    }
    conn.execute(
        "UPDATE persons SET updated_at = ?1 WHERE id = ?2",
        params![now_secs(), person_id],
    )?;
    get_person(conn, person_id, include_groups)
}

pub fn resolve_person_conv_ids(
    conn: &Connection,
    person_id: &str,
    include_groups: bool,
) -> Result<Vec<String>> {
    let convs = load_person_conversations(conn, person_id, include_groups)?;
    Ok(convs.into_iter().map(|c| c.conv_id).collect())
}

/// 拆分旧版 `my_profile.md`（或含 `## 手动补充` / `### 手动补充` 节的文本）为 `(正文, 人工备注)`。
pub fn extract_body_and_manual(raw: &str) -> (String, String) {
    let split_pos = raw
        .find(MANUAL_HEADER)
        .map(|i| (i, MANUAL_HEADER.len()))
        .or_else(|| raw.find(MANUAL_HEADER_ALT).map(|i| (i, MANUAL_HEADER_ALT.len())));
    let Some((idx, header_len)) = split_pos else {
        return (raw.trim().to_string(), String::new());
    };
    let body = raw[..idx].trim().to_string();
    let tail = raw[idx + header_len..].trim();
    let notes = if tail == MANUAL_PLACEHOLDER {
        String::new()
    } else {
        tail.to_string()
    };
    (body, notes)
}

/// 组合正文与人工备注为兼容旧版 `data/my_profile.md` 的 Markdown 文本。
pub fn compose_legacy_profile_md(content_md: &str, manual_notes: &str) -> String {
    let body = content_md.trim();
    let notes = manual_notes.trim();
    let manual_block = if notes.is_empty() {
        format!("{}\n\n{}\n", MANUAL_HEADER, MANUAL_PLACEHOLDER)
    } else {
        format!("{}\n\n{}\n", MANUAL_HEADER, notes)
    };
    if body.is_empty() {
        manual_block
    } else {
        format!("{}\n\n{}", body, manual_block)
    }
}

/// 原子镜像全员全时段画像到 `data/my_profile.md`（仅允许在全员全时段调用）。
pub fn mirror_global_profile(paths: &Paths, content_md: &str, manual_notes: &str) -> Result<()> {
    paths.ensure()?;
    let full = compose_legacy_profile_md(content_md, manual_notes);
    let tmp = paths.profile().with_extension("md.tmp");
    fs::write(&tmp, full.as_bytes())?;
    fs::rename(&tmp, paths.profile())?;
    Ok(())
}

/// 为指定范围生成可读标题，如「全员心象」「全员心象 · 2025年」「我和小满 · 2025年」。
pub fn resolve_scope_title(
    conn: Option<&Connection>,
    scope: &ProfileScope,
    include_groups: bool,
) -> String {
    resolve_scope_title_with_person(conn, scope, None, include_groups)
}

/// 为指定范围生成可读标题；若携带跨平台人物 ID，优先使用人物名称以保持单人视图体验。
pub fn resolve_scope_title_with_person(
    conn: Option<&Connection>,
    scope: &ProfileScope,
    person_id: Option<&str>,
    include_groups: bool,
) -> String {
    let year_suffix = scope.year.map(|y| format!(" · {}年", y)).unwrap_or_default();
    if let (Some(c), Some(pid)) = (conn, person_id.map(str::trim).filter(|s| !s.is_empty())) {
        if let Ok(Some(person)) = get_person(c, pid, include_groups) {
            return format!("我和{}{}", person.name, year_suffix);
        }
    }
    match scope.scope_type {
        ScopeType::All => format!("全员心象{}", year_suffix),
        ScopeType::Empty => "未选择对象".to_string(),
        ScopeType::Single | ScopeType::Multi => {
            let names = lookup_conv_names(conn, &scope.conv_ids, include_groups);
            if scope.scope_type == ScopeType::Single {
                let name = names
                    .first()
                    .map(String::as_str)
                    .unwrap_or("TA");
                format!("我和{}{}", name, year_suffix)
            } else if names.is_empty() {
                format!("多人圈子（{} 人）{}", scope.conv_ids.len(), year_suffix)
            } else if names.len() <= 3 {
                format!("{}{}", names.join("、"), year_suffix)
            } else {
                format!(
                    "{}、{} 等 {} 人{}",
                    names[0],
                    names[1],
                    names.len(),
                    year_suffix
                )
            }
        }
    }
}

fn lookup_conv_names(
    conn: Option<&Connection>,
    conv_ids: &[String],
    include_groups: bool,
) -> Vec<String> {
    let Some(c) = conn else {
        return Vec::new();
    };
    if conv_ids.is_empty() || !db::table_exists(c, "conversations").unwrap_or(false) {
        return Vec::new();
    }
    let ph = vec!["?"; conv_ids.len()].join(",");
    let group_clause = if include_groups {
        ""
    } else {
        " AND type != 'group'"
    };
    let sql = format!(
        "SELECT id, name FROM conversations WHERE id IN ({}){} ORDER BY msg_count DESC, id ASC",
        ph, group_clause
    );
    let Ok(mut stmt) = c.prepare(&sql) else {
        return Vec::new();
    };
    let rows = stmt
        .query_map(rusqlite::params_from_iter(conv_ids.iter()), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .ok();
    let Some(iter) = rows else {
        return Vec::new();
    };
    iter.filter_map(|r| r.ok()).map(|(_, name)| name).collect()
}

pub fn get_profile_record(conn: &Connection, scope: &ProfileScope) -> Result<Option<ProfileRecord>> {
    if scope.is_empty() || !db::table_exists(conn, "profiles")? {
        return Ok(None);
    }
    let row = if let Some(y) = scope.year {
        conn.query_row(
            "SELECT id, scope_type, scope_key, conv_ids_json, year, title, content_md, manual_notes, updated_at \
             FROM profiles WHERE scope_type = ?1 AND scope_key = ?2 AND year = ?3",
            params![scope.scope_type.as_str(), scope.scope_key, y],
            row_to_profile,
        )
        .optional()?
    } else {
        conn.query_row(
            "SELECT id, scope_type, scope_key, conv_ids_json, year, title, content_md, manual_notes, updated_at \
             FROM profiles WHERE scope_type = ?1 AND scope_key = ?2 AND year IS NULL",
            params![scope.scope_type.as_str(), scope.scope_key],
            row_to_profile,
        )
        .optional()?
    };
    Ok(row)
}

/// 供栖语 AI 在明确选中单个联系人时读取其专属画像：优先全时段快照，缺失时回退最近一年快照。
pub fn get_single_contact_profile_for_agent(
    conn: &Connection,
    conv_id: &str,
) -> Result<Option<ProfileRecord>> {
    let single_ids = [conv_id.to_string()];
    let all_time = ProfileScope::from_input(Some(&single_ids), None);
    if all_time.is_empty() || !db::table_exists(conn, "profiles")? {
        return Ok(None);
    }
    if let Some(rec) = get_profile_record(conn, &all_time)? {
        if !rec.content_md.trim().is_empty() || !rec.manual_notes.trim().is_empty() {
            return Ok(Some(rec));
        }
    }
    let latest_yearly = conn
        .query_row(
            "SELECT id, scope_type, scope_key, conv_ids_json, year, title, content_md, manual_notes, updated_at \
             FROM profiles WHERE scope_type = 'single' AND scope_key = ?1 AND year IS NOT NULL \
             ORDER BY year DESC, updated_at DESC LIMIT 1",
            params![all_time.scope_key],
            row_to_profile,
        )
        .optional()?;
    Ok(latest_yearly.filter(|r| !r.content_md.trim().is_empty() || !r.manual_notes.trim().is_empty()))
}

fn row_to_profile(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProfileRecord> {
    let json_str: String = r.get(3)?;
    let conv_ids: Vec<String> = serde_json::from_str(&json_str).unwrap_or_default();
    Ok(ProfileRecord {
        id: r.get(0)?,
        scope_type: r.get(1)?,
        scope_key: r.get(2)?,
        conv_ids,
        year: r.get(4)?,
        title: r.get(5)?,
        content_md: r.get(6)?,
        manual_notes: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

/// 读取指定范围的心象快照；全员全时段未入库时兼容回退 `data/my_profile.md`。
pub fn load_scoped_profile(
    conn: Option<&Connection>,
    paths: &Paths,
    scope: &ProfileScope,
) -> Result<Option<ProfileRecord>> {
    if scope.is_empty() {
        return Ok(None);
    }
    if let Some(c) = conn {
        if let Some(rec) = get_profile_record(c, scope)? {
            return Ok(Some(rec));
        }
    }
    if scope.is_all_time_global() {
        if let Ok(raw) = fs::read_to_string(paths.profile()) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let (content_md, manual_notes) = extract_body_and_manual(trimmed);
                let mtime = fs::metadata(paths.profile())
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or_else(now_secs);
                return Ok(Some(ProfileRecord {
                    id: "legacy-my-profile".to_string(),
                    scope_type: "all".to_string(),
                    scope_key: "all".to_string(),
                    conv_ids: Vec::new(),
                    year: None,
                    title: "全员心象".to_string(),
                    content_md,
                    manual_notes,
                    updated_at: mtime,
                }));
            }
        }
    }
    Ok(None)
}

pub fn upsert_profile_record(
    conn: &Connection,
    scope: &ProfileScope,
    title: &str,
    content_md: &str,
    manual_notes: &str,
) -> Result<ProfileRecord> {
    if scope.is_empty() {
        return Err(CoreError::Config("未选择聊天对象，无法保存心象".to_string()));
    }
    let now = now_secs();
    let json_str = serde_json::to_string(&scope.conv_ids)?;
    let existing = get_profile_record(conn, scope)?;
    let id = existing
        .map(|r| r.id)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    if let Some(y) = scope.year {
        conn.execute(
            "INSERT INTO profiles (id, scope_type, scope_key, conv_ids_json, year, title, content_md, manual_notes, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
             ON CONFLICT(scope_type, scope_key, year) WHERE year IS NOT NULL DO UPDATE SET \
                conv_ids_json = excluded.conv_ids_json, \
                title = excluded.title, \
                content_md = excluded.content_md, \
                manual_notes = excluded.manual_notes, \
                updated_at = excluded.updated_at",
            params![
                id,
                scope.scope_type.as_str(),
                scope.scope_key,
                json_str,
                y,
                title,
                content_md,
                manual_notes,
                now
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO profiles (id, scope_type, scope_key, conv_ids_json, year, title, content_md, manual_notes, updated_at) \
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8) \
             ON CONFLICT(scope_type, scope_key) WHERE year IS NULL DO UPDATE SET \
                conv_ids_json = excluded.conv_ids_json, \
                title = excluded.title, \
                content_md = excluded.content_md, \
                manual_notes = excluded.manual_notes, \
                updated_at = excluded.updated_at",
            params![
                id,
                scope.scope_type.as_str(),
                scope.scope_key,
                json_str,
                title,
                content_md,
                manual_notes,
                now
            ],
        )?;
    }

    Ok(ProfileRecord {
        id,
        scope_type: scope.scope_type.as_str().to_string(),
        scope_key: scope.scope_key.clone(),
        conv_ids: scope.conv_ids.clone(),
        year: scope.year,
        title: title.to_string(),
        content_md: content_md.to_string(),
        manual_notes: manual_notes.to_string(),
        updated_at: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn scope_normalization_is_order_independent_and_handles_empty() {
        let s1 = ProfileScope::from_input(Some(&["c2".into(), "c1".into(), "c2".into()]), Some(2025));
        let s2 = ProfileScope::from_input(Some(&["c1".into(), "c2".into()]), Some(2025));
        assert_eq!(s1.scope_type, ScopeType::Multi);
        assert_eq!(s1.conv_ids, vec!["c1", "c2"]);
        assert_eq!(s1.scope_key, s2.scope_key);

        let empty = ProfileScope::from_input(Some(&[]), None);
        assert_eq!(empty.scope_type, ScopeType::Empty);
        assert!(empty.is_empty());

        let all = ProfileScope::from_input(None, None);
        assert!(all.is_all_time_global());
        assert_eq!(all.scope_key, "all");
    }

    #[test]
    fn contact_groups_and_profiles_persist_with_unique_constraints() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let conn = db::connect(&paths).unwrap();

        let g = save_contact_group(&conn, None, "大学室友", &["c2".into(), "c1".into()]).unwrap();
        assert_eq!(g.conv_ids, vec!["c1", "c2"]);
        let g2 = save_contact_group(&conn, Some(&g.id), "室友圈", &["c1".into(), "c2".into(), "c3".into()]).unwrap();
        assert_eq!(g2.id, g.id);
        assert_eq!(list_contact_groups(&conn).unwrap().len(), 1);
        delete_contact_group(&conn, &g.id).unwrap();
        assert!(list_contact_groups(&conn).unwrap().is_empty());

        // 同范围交换顺序应命中同一条记录，且 year IS NULL 唯一约束生效
        let scope_ab = ProfileScope::from_input(Some(&["c1".into(), "c2".into()]), None);
        let scope_ba = ProfileScope::from_input(Some(&["c2".into(), "c1".into()]), None);
        let r1 = upsert_profile_record(&conn, &scope_ab, "A、B", "第一版", "我的备注").unwrap();
        let r2 = upsert_profile_record(&conn, &scope_ba, "A、B", "第二版", "我的备注").unwrap();
        assert_eq!(r1.id, r2.id);
        let loaded = get_profile_record(&conn, &scope_ab).unwrap().unwrap();
        assert_eq!(loaded.content_md, "第二版");
        assert_eq!(loaded.manual_notes, "我的备注");

        // 同范围按年份独立存储，互不覆盖
        let scope_2025 = ProfileScope::from_input(Some(&["c1".into(), "c2".into()]), Some(2025));
        upsert_profile_record(&conn, &scope_2025, "A、B · 2025年", "2025版", "").unwrap();
        assert_eq!(
            get_profile_record(&conn, &scope_ab).unwrap().unwrap().content_md,
            "第二版"
        );
        assert_eq!(
            get_profile_record(&conn, &scope_2025).unwrap().unwrap().content_md,
            "2025版"
        );
    }

    #[test]
    fn legacy_profile_fallback_and_mirror_isolation() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        paths.ensure().unwrap();
        fs::write(
            paths.profile(),
            "# 心象\n\n旧版正文\n\n## 手动补充\n\n喜欢骑车\n",
        )
        .unwrap();

        let conn = db::connect(&paths).unwrap();
        let global = ProfileScope::all(None);
        let rec = load_scoped_profile(Some(&conn), &paths, &global).unwrap().unwrap();
        assert!(rec.content_md.contains("旧版正文"));
        assert_eq!(rec.manual_notes, "喜欢骑车");

        // 写入单人或年度快照不得修改 my_profile.md
        let yearly = ProfileScope::all(Some(2025));
        upsert_profile_record(&conn, &yearly, "全员心象 · 2025年", "2025正文", "").unwrap();
        assert!(fs::read_to_string(paths.profile()).unwrap().contains("旧版正文"));

        // 全员全时段镜像会同步写入
        mirror_global_profile(&paths, "新版全员正文", "喜欢骑车与咖啡").unwrap();
        let mirrored = fs::read_to_string(paths.profile()).unwrap();
        assert!(mirrored.contains("新版全员正文"));
        assert!(mirrored.contains("喜欢骑车与咖啡"));
    }

    #[test]
    fn persons_merge_split_keeps_platform_sources_and_messages_intact() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let conn = db::connect(&paths).unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('douyin:1001', '林夏抖音', 'private', 12)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('wechat:1001', '林夏微信', 'private', 28)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, msg_count) VALUES ('telegram:1001', 'LinXia', 'private', 5)",
            [],
        )
        .unwrap();

        // 合并三个平台的同一人
        let merged = save_person(
            &conn,
            None,
            "林夏",
            Some("大学同窗"),
            &[
                "wechat:1001".into(),
                "douyin:1001".into(),
                "telegram:1001".into(),
            ],
            false,
        )
        .unwrap();
        assert_eq!(merged.conv_ids.len(), 3);
        let platforms: Vec<&str> = merged
            .conversations
            .iter()
            .map(|c| c.platform.as_str())
            .collect();
        assert_eq!(platforms, vec!["douyin", "telegram", "wechat"]);

        // 传入 person_id 时，多平台会话仍保持 Single 单人视图和「我和林夏」标题
        let scope = ProfileScope::from_input_with_person(
            Some(&merged.conv_ids),
            Some(&merged.id),
            Some(2025),
        );
        assert_eq!(scope.scope_type, ScopeType::Single);
        assert_eq!(
            resolve_scope_title_with_person(Some(&conn), &scope, Some(&merged.id), false),
            "我和林夏 · 2025年"
        );

        // 拆出 Telegram 会话，仍保留抖音与微信
        let after_split = remove_conversation_from_person(&conn, &merged.id, "telegram:1001", false)
            .unwrap()
            .unwrap();
        assert_eq!(after_split.conv_ids, vec!["douyin:1001", "wechat:1001"]);

        // 彻底删除人物映射，底层 3 个平台会话毫发无损
        delete_person(&conn, &merged.id).unwrap();
        assert!(list_persons(&conn, false).unwrap().is_empty());
        let conv_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM conversations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(conv_count, 3);
    }
}
