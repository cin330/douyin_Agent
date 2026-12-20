//! SQLite 存储层（100% 兼容原 `data/app.db`）。
//!
//! 严格区分：
//! - 只读打开与校验（`open_readonly`、`read_overview`）：不写磁盘、不触发迁移、不重建索引；
//! - 读写打开与安全迁移（`connect`）：使用 WAL，增量补齐缺列与新表，不破坏已有向量和 FTS5；
//! - 一致性快照备份（`backup_to`）：使用 SQLite Online Backup API，安全兼容 WAL 模式。

use crate::config::Paths;
use crate::error::Result;
use chrono::{Datelike, Local, TimeZone};
use rusqlite::backup::Backup;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

pub const SCHEMA_VERSION: &str = "2";

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS conversations (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    type            TEXT NOT NULL,
    owner_id        TEXT,
    owner_from_file INTEGER NOT NULL DEFAULT 0,
    source          TEXT,
    msg_count       INTEGER DEFAULT 0,
    first_ts        INTEGER,
    last_ts         INTEGER,
    imported_at     INTEGER,
    avatar_sha      TEXT NOT NULL DEFAULT '',
    gender          TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS members (
    conv_id     TEXT NOT NULL,
    platform_id TEXT NOT NULL,
    name        TEXT,
    PRIMARY KEY (conv_id, platform_id)
);

CREATE TABLE IF NOT EXISTS messages (
    id          TEXT PRIMARY KEY,
    conv_id     TEXT NOT NULL,
    sender_id   TEXT,
    sender_name TEXT,
    is_me       INTEGER NOT NULL DEFAULT 0,
    ts          INTEGER NOT NULL,
    type        INTEGER NOT NULL,
    kind        TEXT NOT NULL,
    content     TEXT NOT NULL,
    item_id     TEXT
);
CREATE INDEX IF NOT EXISTS idx_messages_conv_ts ON messages(conv_id, ts);
CREATE INDEX IF NOT EXISTS idx_messages_kind ON messages(kind);

CREATE INDEX IF NOT EXISTS idx_archive_cursor ON messages(conv_id, ts, id);
CREATE INDEX IF NOT EXISTS idx_archive_global ON messages(ts, id);
CREATE TABLE IF NOT EXISTS media_assets (
    sha256 TEXT PRIMARY KEY, kind TEXT NOT NULL, mime TEXT NOT NULL, rel_path TEXT NOT NULL,
    width INTEGER, height INTEGER, bytes INTEGER NOT NULL DEFAULT 0,
    label TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS message_media (
    msg_id TEXT NOT NULL, slot INTEGER NOT NULL DEFAULT 0, media_sha256 TEXT NOT NULL,
    PRIMARY KEY(msg_id, slot)
);
CREATE INDEX IF NOT EXISTS idx_message_media_sha ON message_media(media_sha256);
CREATE TRIGGER IF NOT EXISTS archive_remove_media AFTER DELETE ON messages
BEGIN DELETE FROM message_media WHERE msg_id=OLD.id; END;
CREATE TABLE IF NOT EXISTS excluded_conversations (
    conv_id TEXT PRIMARY KEY, reason TEXT NOT NULL DEFAULT '', excluded_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS shared_videos (
    item_id     TEXT PRIMARY KEY,
    title       TEXT NOT NULL DEFAULT '',
    author      TEXT NOT NULL DEFAULT '',
    hashtags    TEXT NOT NULL DEFAULT '[]',
    topic       TEXT,
    tags        TEXT,
    detail      TEXT,
    first_seen  INTEGER
);

CREATE TABLE IF NOT EXISTS chunks (
    id          TEXT PRIMARY KEY,
    conv_id     TEXT NOT NULL,
    contact     TEXT NOT NULL,
    is_group    INTEGER NOT NULL DEFAULT 0,
    start_ts    INTEGER NOT NULL,
    end_ts      INTEGER NOT NULL,
    msg_count   INTEGER NOT NULL,
    text        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chunks_conv ON chunks(conv_id, start_ts);

CREATE TABLE IF NOT EXISTS chunk_vectors (
    chunk_id    TEXT PRIMARY KEY,
    vec         BLOB NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(chunk_id UNINDEXED, tokens);

CREATE TABLE IF NOT EXISTS conv_summaries (
    conv_id     TEXT NOT NULL,
    window_hash TEXT NOT NULL,
    summary     TEXT NOT NULL,
    created_at  INTEGER,
    PRIMARY KEY (conv_id, window_hash)
);

CREATE TABLE IF NOT EXISTS mask_map (
    placeholder TEXT PRIMARY KEY,
    original    TEXT NOT NULL UNIQUE,
    kind        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT
);

CREATE TABLE IF NOT EXISTS chat_sessions (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_messages (
    id           TEXT PRIMARY KEY,
    session_id   TEXT NOT NULL,
    seq          INTEGER NOT NULL,
    role         TEXT NOT NULL,
    content      TEXT NOT NULL,
    sources_json TEXT,
    skills_json  TEXT,
    ids_json     TEXT,
    note         TEXT,
    created_at   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_messages_session ON chat_messages(session_id, seq);

CREATE TABLE IF NOT EXISTS llm_usage (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    ts                INTEGER NOT NULL,
    task              TEXT NOT NULL,
    tier              TEXT NOT NULL,
    model             TEXT NOT NULL,
    prompt_tokens     INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    total_tokens      INTEGER NOT NULL DEFAULT 0,
    latency_ms        INTEGER NOT NULL DEFAULT 0,
    ok                INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_llm_usage_ts ON llm_usage(ts);
CREATE INDEX IF NOT EXISTS idx_llm_usage_task ON llm_usage(task, tier);

CREATE TABLE IF NOT EXISTS contact_groups (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    conv_ids_json TEXT NOT NULL,
    updated_at    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS profiles (
    id            TEXT PRIMARY KEY,
    scope_type    TEXT NOT NULL,
    scope_key     TEXT NOT NULL,
    conv_ids_json TEXT NOT NULL,
    year          INTEGER,
    title         TEXT NOT NULL,
    content_md    TEXT NOT NULL,
    manual_notes  TEXT NOT NULL DEFAULT '',
    updated_at    INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_profiles_scope_year
    ON profiles(scope_type, scope_key, year) WHERE year IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_profiles_scope_alltime
    ON profiles(scope_type, scope_key) WHERE year IS NULL;

CREATE TABLE IF NOT EXISTS memory_items (
    id           TEXT PRIMARY KEY,
    conv_id      TEXT NOT NULL,
    category     TEXT NOT NULL,
    summary      TEXT NOT NULL,
    quote_msg_id TEXT NOT NULL,
    ts           INTEGER NOT NULL,
    status       TEXT NOT NULL DEFAULT 'open'
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_memory_items_source
    ON memory_items(conv_id, quote_msg_id);
CREATE INDEX IF NOT EXISTS idx_memory_items_conv_status
    ON memory_items(conv_id, status, ts);

CREATE TABLE IF NOT EXISTS user_facts (
    id                TEXT PRIMARY KEY,
    conv_id           TEXT NOT NULL DEFAULT '',
    content           TEXT NOT NULL,
    source_session_id TEXT NOT NULL DEFAULT '',
    created_at        INTEGER NOT NULL,
    enabled           INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_user_facts_conv
    ON user_facts(conv_id, enabled);

CREATE TABLE IF NOT EXISTS episodes (
    id            TEXT PRIMARY KEY,
    conv_id       TEXT NOT NULL,
    contact_name  TEXT NOT NULL,
    start_ts      INTEGER NOT NULL,
    end_ts        INTEGER NOT NULL,
    msg_count     INTEGER NOT NULL,
    title         TEXT NOT NULL,
    summary       TEXT NOT NULL,
    updated_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_episodes_conv_ts
    ON episodes(conv_id, start_ts);

CREATE TABLE IF NOT EXISTS persons (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    note       TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS person_conversations (
    person_id TEXT NOT NULL,
    conv_id   TEXT NOT NULL,
    PRIMARY KEY (person_id, conv_id)
);
CREATE INDEX IF NOT EXISTS idx_person_conversations_conv
    ON person_conversations(conv_id);

CREATE TABLE IF NOT EXISTS sync_schedules (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    conv_names_json TEXT NOT NULL,
    frequency       TEXT NOT NULL DEFAULT 'daily',
    hour            INTEGER NOT NULL DEFAULT 22,
    weekday         INTEGER,
    enabled         INTEGER NOT NULL DEFAULT 1,
    auto_build      INTEGER NOT NULL DEFAULT 1,
    last_run_at     INTEGER,
    next_run_at     INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS sync_runs (
    id           TEXT PRIMARY KEY,
    schedule_id  TEXT,
    started_at   INTEGER NOT NULL,
    finished_at  INTEGER,
    status       TEXT NOT NULL,
    total_convs  INTEGER NOT NULL DEFAULT 0,
    ok_convs     INTEGER NOT NULL DEFAULT 0,
    failed_convs INTEGER NOT NULL DEFAULT 0,
    summary      TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_sync_runs_started
    ON sync_runs(started_at DESC);

CREATE TABLE IF NOT EXISTS sync_attempts (
    id             TEXT PRIMARY KEY,
    run_id         TEXT NOT NULL,
    conv_name      TEXT NOT NULL,
    status         TEXT NOT NULL,
    added_messages INTEGER NOT NULL DEFAULT 0,
    error_message  TEXT NOT NULL DEFAULT '',
    finished_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sync_attempts_run
    ON sync_attempts(run_id, finished_at);
"#;

const MIGRATIONS: &[(&str, &str, &str)] = &[
    (
        "conversations",
        "owner_from_file",
        "INTEGER NOT NULL DEFAULT 0",
    ),
    ("conversations", "avatar_sha", "TEXT NOT NULL DEFAULT ''"),
    ("conversations", "gender", "TEXT NOT NULL DEFAULT ''"),
    ("messages", "item_id", "TEXT"),
];

const POST_MIGRATION: &str = "CREATE INDEX IF NOT EXISTS idx_messages_item ON messages(item_id);";

/// 只读概览统计结果（不修改数据库）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct OverviewData {
    pub messages: i64,
    pub conversations: i64,
    pub vectors: i64,
    pub built_at: Option<i64>,
    pub years: Vec<i32>,
}

/// 严格只读打开已有数据库（不建表、不迁移、不写 WAL）。
pub fn open_readonly(paths: &Paths) -> Result<Option<Connection>> {
    let db_path = paths.db();
    if !db_path.exists() {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(&db_path, flags)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    Ok(Some(conn))
}

/// 只读读取概览信息（兼容旧库，不写入任何字节）。
pub fn read_overview(paths: &Paths, include_groups: bool) -> Result<OverviewData> {
    let Some(conn) = open_readonly(paths)? else {
        return Ok(OverviewData::default());
    };
    read_overview_from_conn(&conn, include_groups)
}

pub fn read_overview_from_conn(conn: &Connection, include_groups: bool) -> Result<OverviewData> {
    if !table_exists(conn, "messages")? {
        return Ok(OverviewData::default());
    }
    let group_filter = if include_groups {
        ""
    } else {
        " AND c.type != 'group'"
    };
    let messages: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE 1=1{}",
            group_filter
        ),
        [],
        |r| r.get(0),
    )?;
    let conversations: i64 = conn.query_row(
        if include_groups {
            "SELECT COUNT(*) FROM conversations"
        } else {
            "SELECT COUNT(*) FROM conversations WHERE type != 'group'"
        },
        [],
        |r| r.get(0),
    )?;
    let vectors: i64 = if table_exists(conn, "chunk_vectors")? {
        conn.query_row("SELECT COUNT(*) FROM chunk_vectors", [], |r| r.get(0))?
    } else {
        0
    };
    let built_at: Option<i64> = if table_exists(conn, "meta")? {
        get_meta(conn, "built_at")?.and_then(|s| s.parse::<i64>().ok())
    } else {
        None
    };

    // 按本机时区汇总消息覆盖年份（降序排列）
    let mut stmt = conn.prepare(&format!(
        "SELECT DISTINCT CAST(strftime('%Y', m.ts, 'unixepoch', 'localtime') AS INTEGER) \
         FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE m.ts > 0{} \
         ORDER BY 1 DESC",
        group_filter
    ))?;
    let mut years_set: BTreeSet<i32> = BTreeSet::new();
    let rows = stmt.query_map([], |r| r.get::<_, Option<i32>>(0))?;
    for row in rows {
        if let Some(y) = row? {
            years_set.insert(y);
        }
    }
    // 兜底：若 SQLite localtime 与 chrono 有边界差异，按最小/最大时间戳检查
    if years_set.is_empty() && messages > 0 {
        let mut ts_stmt = conn.prepare(&format!(
            "SELECT MIN(m.ts), MAX(m.ts) FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE m.ts > 0{}",
            group_filter
        ))?;
        let (min_ts, max_ts): (Option<i64>, Option<i64>) =
            ts_stmt.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if let (Some(a), Some(b)) = (min_ts, max_ts) {
            if let Some(dt_a) = Local.timestamp_opt(a, 0).single() {
                years_set.insert(dt_a.year());
            }
            if let Some(dt_b) = Local.timestamp_opt(b, 0).single() {
                years_set.insert(dt_b.year());
            }
        }
    }
    let years: Vec<i32> = years_set.into_iter().rev().collect();

    Ok(OverviewData {
        messages,
        conversations,
        vectors,
        built_at,
        years,
    })
}

pub fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type IN ('table', 'view') AND name = ?1 LIMIT 1",
            params![table],
            |r| r.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}

pub fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    if !table
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Ok(false);
    }
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({})", table))?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(cols.iter().any(|c| c == column))
}

/// 读写打开数据库并初始化/迁移表结构（兼容原 Python v1 库）。
pub fn connect(paths: &Paths) -> Result<Connection> {
    paths.ensure()?;
    connect_path(&paths.db())
}

/// 按指定文件路径打开并初始化数据库。
pub fn connect_path(db_path: &Path) -> Result<Connection> {
    if let Some(parent) = db_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let conn = Connection::open(db_path)?;
    if table_exists(&conn, "messages")? && !table_exists(&conn, "media_assets")? {
        let snapshot = db_path.with_extension("before-archive.db");
        if !snapshot.exists() {
            let tmp = db_path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
            backup_to(db_path, &tmp)?;
            if let Err(err) = std::fs::rename(&tmp, &snapshot) {
                if !snapshot.exists() { return Err(err.into()); }
                let _ = std::fs::remove_file(tmp);
            }
        }
    }
    init_connection(&conn)?;
    Ok(conn)
}

/// 打开内存数据库（测试用）。
pub fn connect_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    init_connection(&conn)?;
    Ok(conn)
}

pub fn init_connection(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(30))?;
    // 内存库设置 WAL 会返回 memory，不报错
    let _ = conn.pragma_update(None, "journal_mode", "WAL");
    let tx = conn.unchecked_transaction()?;
    conn.execute_batch(SCHEMA)?;
    conn.execute("INSERT OR IGNORE INTO meta(key,value) VALUES ('archive_version','1')", [])?;
    migrate(conn)?;
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES ('schema_version', ?1)",
        params![SCHEMA_VERSION],
    )?;
    tx.commit()?;
    Ok(())
}

fn migrate(conn: &Connection) -> Result<()> {
    for &(table, column, decl) in MIGRATIONS {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({})", table))?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<std::result::Result<_, _>>()?;
        if !cols.iter().any(|c| c == column) {
            conn.execute(
                &format!("ALTER TABLE {} ADD COLUMN {} {}", table, column, decl),
                [],
            )?;
        }
    }
    conn.execute_batch(POST_MIGRATION)?;
    Ok(())
}

/// 使用 SQLite 在线备份接口创建一致性快照（安全兼容 WAL 模式）。
pub fn backup_to(src_path: &Path, dst_path: &Path) -> Result<()> {
    if let Some(parent) = dst_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let src = Connection::open_with_flags(
        src_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut dst = Connection::open(dst_path)?;
    let backup = Backup::new(&src, &mut dst)?;
    backup.run_to_completion(256, Duration::from_millis(10), None)?;
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    let val = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    Ok(val)
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn refresh_conversation_stats(conn: &Connection, conv_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE conversations SET \
            msg_count = (SELECT COUNT(*) FROM messages WHERE conv_id = ?1), \
            first_ts  = (SELECT MIN(ts) FROM messages WHERE conv_id = ?1), \
            last_ts   = (SELECT MAX(ts) FROM messages WHERE conv_id = ?1) \
         WHERE id = ?1",
        params![conv_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn readonly_overview_does_not_modify_db_file() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        {
            let conn = connect(&paths).unwrap();
            conn.execute(
                "INSERT INTO conversations(id, name, type) VALUES ('douyin:1', '小王', 'private')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content) \
                 VALUES ('m1', 'douyin:1', 'u1', '小王', 0, 1767225600, 0, 'text', '新年快乐')",
                [],
            )
            .unwrap();
            set_meta(&conn, "built_at", "1767229999").unwrap();
        }
        let mtime_before = std::fs::metadata(paths.db()).unwrap().modified().unwrap();
        let ov = read_overview(&paths, false).unwrap();
        let mtime_after = std::fs::metadata(paths.db()).unwrap().modified().unwrap();

        assert_eq!(ov.messages, 1);
        assert_eq!(ov.conversations, 1);
        assert_eq!(ov.vectors, 0);
        assert_eq!(ov.built_at, Some(1767229999));
        assert!(!ov.years.is_empty());
        assert_eq!(mtime_before, mtime_after);
    }

    #[test]
    fn wal_safe_backup_creates_consistent_snapshot() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        let conn = connect(&paths).unwrap();
        set_meta(&conn, "test_key", "test_val").unwrap();
        let snap = dir.path().join("snapshot.db");
        backup_to(&paths.db(), &snap).unwrap();

        let snap_conn = Connection::open(&snap).unwrap();
        assert_eq!(get_meta(&snap_conn, "test_key").unwrap().as_deref(), Some("test_val"));
    }
}
