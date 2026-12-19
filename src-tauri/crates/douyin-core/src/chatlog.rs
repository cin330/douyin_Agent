//! 对话会话持久化（SQLite `chat_sessions` / `chat_messages` + 一次性兼容导入旧版 `data/chat_history.json`）。

use crate::config::Paths;
use crate::db;
use crate::error::{CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const MIGRATED_KEY: &str = "chat_history_migrated";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSource {
    pub chunk_id: String,
    pub sender: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub id: String,
    pub role: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<StoredSource>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing)]
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSession {
    pub id: String,
    pub title: String,
    pub messages: Vec<StoredMessage>,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// 一次性将旧版 `data/chat_history.json` 导入 `chat_sessions` / `chat_messages`。
///
/// 安全保证：
/// - 读取或 JSON 解析失败时返回错误，绝不写入 `MIGRATED_KEY`，待源文件修复后下次启动可自动重试；
/// - 写库前先生成 `chat_history.json.bak` 与 WAL 安全的数据库一致性快照 `app.db.before-chat-migrate.bak`（备份失败立即中止）；
/// - 整段导入与成功标记包在同一 `SAVEPOINT` 事务内，任一步异常自动完整回滚。
pub fn migrate_legacy_chat_history(conn: &Connection, paths: &Paths) -> Result<bool> {
    if db::get_meta(conn, MIGRATED_KEY)?.is_some() {
        return Ok(false);
    }
    let path = paths.chat_history();
    if !path.exists() {
        return Ok(false);
    }
    let raw = fs::read_to_string(&path).map_err(|e| {
        CoreError::Import(format!(
            "读取旧版对话记录 {} 失败：{}",
            path.display(),
            e
        ))
    })?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        CoreError::Import(format!(
            "旧版对话记录 {} JSON 格式损坏（未标记已迁移，修复后重启可重试）：{}",
            path.display(),
            e
        ))
    })?;
    let Some(obj) = val.as_object() else {
        return Err(CoreError::Import(
            "旧版对话记录格式异常：根节点不是 JSON 对象；未修改数据库，请检查或移走该文件后重试"
                .to_string(),
        ));
    };
    let items = match obj.get("messages") {
        None => Vec::new(),
        Some(Value::Array(arr)) => arr.clone(),
        Some(_) => {
            return Err(CoreError::Import(
                "旧版对话记录格式异常：messages 不是数组；未修改数据库，请检查或移走该文件后重试"
                    .to_string(),
            ));
        }
    };

    let valid: Vec<&serde_json::Map<String, Value>> = items
        .iter()
        .filter_map(Value::as_object)
        .filter(|m| {
            matches!(m.get("role").and_then(Value::as_str), Some("user" | "assistant"))
                && m.get("content").and_then(Value::as_str).is_some()
        })
        .collect();

    if valid.is_empty() {
        db::set_meta(conn, MIGRATED_KEY, "1")?;
        return Ok(false);
    }

    let existing_sessions: i64 =
        conn.query_row("SELECT COUNT(*) FROM chat_sessions", [], |r| r.get(0))?;
    if existing_sessions > 0 {
        db::set_meta(conn, MIGRATED_KEY, "1")?;
        return Ok(false);
    }

    // 迁移前强制完成源文件与数据库一致性备份（不覆盖已有备份），失败则中止迁移
    let backup_path = path.with_extension("json.bak");
    if backup_path.is_dir() {
        return Err(CoreError::Import(format!(
            "备份旧版对话记录失败：{} 是同名目录；已中止迁移以保护原数据",
            backup_path.display()
        )));
    }
    if !backup_path.exists() {
        fs::copy(&path, &backup_path).map_err(|e| {
            CoreError::Import(format!(
                "迁移前备份旧对话文件 {} 失败：{}",
                backup_path.display(),
                e
            ))
        })?;
    }
    if paths.db().exists() {
        let db_bak = paths.data.join("app.db.before-chat-migrate.bak");
        if db_bak.is_dir() {
            return Err(CoreError::Import(format!(
                "迁移前备份数据库失败：{} 是同名目录；已中止迁移以保护原数据",
                db_bak.display()
            )));
        }
        if !db_bak.exists() {
            db::backup_to(&paths.db(), &db_bak)?;
        }
    }

    let now = now_secs();
    let session_id = "legacy-history".to_string();
    let title = valid
        .iter()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|m| m.get("content").and_then(Value::as_str))
        .map(|s| s.chars().take(24).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "历史对话".to_string());

    conn.execute_batch("SAVEPOINT migrate_chat_history")?;
    let migrate_res: Result<()> = (|| {
        conn.execute(
            "INSERT OR IGNORE INTO chat_sessions (id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?4)",
            params![session_id, title, now, now],
        )?;

        let mut stmt = conn.prepare(
            "INSERT INTO chat_messages (id, session_id, seq, role, content, sources_json, skills_json, ids_json, note, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for (seq, m) in valid.iter().enumerate() {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            let content = m.get("content").and_then(Value::as_str).unwrap_or("");
            let ids: Vec<String> = m
                .get("ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let skills: Vec<String> = m
                .get("skills")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let sources: Vec<StoredSource> = ids
                .iter()
                .enumerate()
                .map(|(i, cid)| {
                    let raw_src = m
                        .get("sources")
                        .and_then(Value::as_array)
                        .and_then(|a| a.get(i));
                    let sender = raw_src
                        .and_then(|v| {
                            v.get("contact")
                                .or_else(|| v.get("sender"))
                                .and_then(Value::as_str)
                        })
                        .unwrap_or("聊天片段")
                        .to_string();
                    let time = raw_src
                        .and_then(|v| v.get("time").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_string();
                    StoredSource {
                        chunk_id: cid.clone(),
                        sender,
                        time,
                    }
                })
                .collect();

            let sources_json = if sources.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&sources)?)
            };
            let skills_json = if skills.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&skills)?)
            };
            let ids_json = if ids.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&ids)?)
            };
            let note = m.get("note").and_then(Value::as_str);

            stmt.execute(params![
                Uuid::new_v4().to_string(),
                session_id,
                seq as i64,
                role,
                content,
                sources_json,
                skills_json,
                ids_json,
                note,
                now + seq as i64,
            ])?;
        }

        db::set_meta(conn, MIGRATED_KEY, "1")?;
        Ok(())
    })();

    match migrate_res {
        Ok(()) => {
            conn.execute_batch("RELEASE SAVEPOINT migrate_chat_history")?;
            Ok(true)
        }
        Err(e) => {
            let _ = conn.execute_batch(
                "ROLLBACK TO SAVEPOINT migrate_chat_history; RELEASE SAVEPOINT migrate_chat_history",
            );
            Err(e)
        }
    }
}

pub fn list_sessions(conn: &Connection) -> Result<Vec<ChatSession>> {
    let mut s_stmt =
        conn.prepare("SELECT id, title FROM chat_sessions ORDER BY updated_at DESC, created_at DESC")?;
    let sessions: Vec<(String, String)> = s_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;

    let mut m_stmt = conn.prepare(
        "SELECT id, role, content, sources_json, skills_json, ids_json, note \
         FROM chat_messages WHERE session_id = ?1 ORDER BY seq ASC",
    )?;

    let mut out = Vec::with_capacity(sessions.len());
    for (sid, title) in sessions {
        let msgs: Vec<StoredMessage> = m_stmt
            .query_map(params![sid], |r| {
                let sources_str: Option<String> = r.get(3)?;
                let skills_str: Option<String> = r.get(4)?;
                let ids_str: Option<String> = r.get(5)?;
                let sources = sources_str
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Vec<StoredSource>>(s).ok());
                let skills = skills_str
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok());
                let ids = ids_str
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                    .unwrap_or_default();
                Ok(StoredMessage {
                    id: r.get(0)?,
                    role: r.get(1)?,
                    text: r.get(2)?,
                    sources,
                    skills,
                    note: r.get(6)?,
                    ids,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        out.push(ChatSession {
            id: sid,
            title,
            messages: msgs,
        });
    }
    Ok(out)
}

/// 读取指定会话的历史问答对及最后一轮引用块 ID，供追问上下文使用。
pub fn load_session_history(
    conn: &Connection,
    session_id: &str,
) -> Result<(Vec<(String, String)>, Vec<String>)> {
    let mut stmt = conn.prepare(
        "SELECT role, content, ids_json, sources_json FROM chat_messages \
         WHERE session_id = ?1 ORDER BY seq ASC",
    )?;
    let rows: Vec<(String, String, Option<String>, Option<String>)> = stmt
        .query_map(params![session_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<std::result::Result<_, _>>()?;

    let mut pairs = Vec::new();
    let mut pending_user: Option<String> = None;
    let mut last_ids: Vec<String> = Vec::new();

    for (role, content, ids_json, sources_json) in rows {
        if role == "user" {
            pending_user = Some(content);
        } else if role == "assistant" {
            if let Some(q) = pending_user.take() {
                pairs.push((q, content));
            }
            if let Some(ref s) = ids_json {
                if let Ok(v) = serde_json::from_str::<Vec<String>>(s) {
                    last_ids = v;
                    continue;
                }
            }
            if let Some(ref s) = sources_json {
                if let Ok(v) = serde_json::from_str::<Vec<StoredSource>>(s) {
                    last_ids = v.into_iter().map(|x| x.chunk_id).collect();
                }
            }
        }
    }
    Ok((pairs, last_ids))
}

#[allow(clippy::too_many_arguments)]
pub fn append_turn(
    conn: &Connection,
    session_id: &str,
    question: &str,
    answer: &str,
    sources: &[StoredSource],
    skills: &[String],
    note: Option<&str>,
) -> Result<String> {
    let now = now_secs();
    let exists: Option<String> = conn
        .query_row(
            "SELECT id FROM chat_sessions WHERE id = ?1",
            params![session_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        let title: String = question.trim().chars().take(24).collect();
        conn.execute(
            "INSERT INTO chat_sessions (id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?4)",
            params![session_id, title, now, now],
        )?;
    } else {
        conn.execute(
            "UPDATE chat_sessions SET updated_at = ?1 WHERE id = ?2",
            params![now, session_id],
        )?;
    }

    let next_seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq) + 1, 0) FROM chat_messages WHERE session_id = ?1",
        params![session_id],
        |r| r.get(0),
    )?;

    let user_id = Uuid::new_v4().to_string();
    let assistant_id = Uuid::new_v4().to_string();
    let ids: Vec<&str> = sources.iter().map(|s| s.chunk_id.as_str()).collect();
    let sources_json = if sources.is_empty() {
        None
    } else {
        Some(serde_json::to_string(sources)?)
    };
    let skills_json = if skills.is_empty() {
        None
    } else {
        Some(serde_json::to_string(skills)?)
    };
    let ids_json = if ids.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&ids)?)
    };

    conn.execute(
        "INSERT INTO chat_messages (id, session_id, seq, role, content, created_at) \
         VALUES (?1, ?2, ?3, 'user', ?4, ?5)",
        params![user_id, session_id, next_seq, question, now],
    )?;
    conn.execute(
        "INSERT INTO chat_messages (id, session_id, seq, role, content, sources_json, skills_json, ids_json, note, created_at) \
         VALUES (?1, ?2, ?3, 'assistant', ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            assistant_id,
            session_id,
            next_seq + 1,
            answer,
            sources_json,
            skills_json,
            ids_json,
            note,
            now
        ],
    )?;
    Ok(assistant_id)
}

pub fn delete_session(conn: &Connection, session_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM chat_messages WHERE session_id = ?1",
        params![session_id],
    )?;
    conn.execute("DELETE FROM chat_sessions WHERE id = ?1", params![session_id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn legacy_chat_history_migrates_once_and_respects_clear() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        fs::write(
            paths.chat_history(),
            r#"{"version":1,"messages":[{"role":"user","content":"周末去哪玩"},{"role":"assistant","content":"去香山[1]","ids":["chk1"],"skills":["回忆"]}]}"#,
        )
        .unwrap();

        let conn = db::connect(&paths).unwrap();
        assert!(migrate_legacy_chat_history(&conn, &paths).unwrap());
        let sessions = list_sessions(&conn).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].messages.len(), 2);
        assert_eq!(sessions[0].messages[1].ids, vec!["chk1"]);

        // 再次调用不会重复导入，且迁移前备份均已创建
        assert!(paths.chat_history().with_extension("json.bak").exists());
        assert!(paths.data.join("app.db.before-chat-migrate.bak").exists());
        assert!(!migrate_legacy_chat_history(&conn, &paths).unwrap());

        // 清空会话后重启，仍不会把旧文件重新导入回来
        delete_session(&conn, &sessions[0].id).unwrap();
        assert!(!migrate_legacy_chat_history(&conn, &paths).unwrap());
        assert!(list_sessions(&conn).unwrap().is_empty());
    }

    #[test]
    fn corrupt_legacy_json_does_not_mark_migrated_and_succeeds_after_repair() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        fs::write(paths.chat_history(), "{broken json").unwrap();

        let conn = db::connect(&paths).unwrap();
        assert!(migrate_legacy_chat_history(&conn, &paths).is_err());
        assert!(db::get_meta(&conn, MIGRATED_KEY).unwrap().is_none());

        // 修复旧 JSON 后再次执行迁移应成功
        fs::write(
            paths.chat_history(),
            r#"{"version":1,"messages":[{"role":"user","content":"修复后的消息"}]}"#,
        )
        .unwrap();
        assert!(migrate_legacy_chat_history(&conn, &paths).unwrap());
        assert_eq!(
            db::get_meta(&conn, MIGRATED_KEY).unwrap().as_deref(),
            Some("1")
        );
        assert_eq!(list_sessions(&conn).unwrap().len(), 1);
    }

    #[test]
    fn migration_rolls_back_atomically_on_write_error() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        fs::write(
            paths.chat_history(),
            r#"{"version":1,"messages":[{"role":"user","content":"第一条"},{"role":"assistant","content":"第二条"}]}"#,
        )
        .unwrap();

        let conn = db::connect(&paths).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER abort_second_msg BEFORE INSERT ON chat_messages
             WHEN NEW.seq = 1
             BEGIN
               SELECT RAISE(ABORT, 'simulated write failure');
             END;",
        )
        .unwrap();

        assert!(migrate_legacy_chat_history(&conn, &paths).is_err());
        assert!(db::get_meta(&conn, MIGRATED_KEY).unwrap().is_none());
        assert!(list_sessions(&conn).unwrap().is_empty());
        let msg_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM chat_messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(msg_count, 0);
    }

    #[test]
    fn legacy_migration_failures_do_not_mark_migrated_and_can_recover() {
        // 1. 读取失败（同名目录占坑）：返回错误且不写迁移标记
        let dir2 = tempdir().unwrap();
        let paths2 = Paths::from_data_dir(dir2.path());
        fs::create_dir_all(paths2.chat_history()).unwrap();
        let conn2 = db::connect(&paths2).unwrap();
        assert!(migrate_legacy_chat_history(&conn2, &paths2).is_err());
        assert!(db::get_meta(&conn2, MIGRATED_KEY).unwrap().is_none());

        // 2. 备份失败（.json.bak 是目录）：返回错误、不写迁移标记、不写入数据库
        let dir3 = tempdir().unwrap();
        let paths3 = Paths::from_data_dir(dir3.path());
        fs::write(
            paths3.chat_history(),
            r#"{"version":1,"messages":[{"role":"user","content":"备份失败测试"}]}"#,
        )
        .unwrap();
        fs::create_dir_all(paths3.chat_history().with_extension("json.bak")).unwrap();
        let conn3 = db::connect(&paths3).unwrap();
        assert!(migrate_legacy_chat_history(&conn3, &paths3).is_err());
        assert!(db::get_meta(&conn3, MIGRATED_KEY).unwrap().is_none());
        assert!(list_sessions(&conn3).unwrap().is_empty());

        // 3. 根节点不是对象：返回错误且不写迁移标记
        let dir4 = tempdir().unwrap();
        let paths4 = Paths::from_data_dir(dir4.path());
        fs::write(paths4.chat_history(), "[1,2,3]").unwrap();
        let conn4 = db::connect(&paths4).unwrap();
        assert!(migrate_legacy_chat_history(&conn4, &paths4).is_err());
        assert!(db::get_meta(&conn4, MIGRATED_KEY).unwrap().is_none());
    }
}
