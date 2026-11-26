"""app.db：本项目自己的 SQLite 主库。

与上游采集器的 chat.db 分开：采集器的库只是中间产物，这里只存经过 ChatLab 契约导入的数据。
"""
from __future__ import annotations

import sqlite3
from collections.abc import Iterator
from contextlib import contextmanager

from core.config import Paths, get_paths

SCHEMA_VERSION = "1"

SCHEMA = """
CREATE TABLE IF NOT EXISTS conversations (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,            -- 私聊为对方昵称，群聊为群名
    type        TEXT NOT NULL,            -- private / group
    owner_id    TEXT,
    owner_from_file INTEGER NOT NULL DEFAULT 0,  -- 1：文件里标明了 ownerId；0：推断或手动指定
    source      TEXT,                     -- 导入来源文件名
    msg_count   INTEGER DEFAULT 0,
    first_ts    INTEGER,
    last_ts     INTEGER,
    imported_at INTEGER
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
    ts          INTEGER NOT NULL,         -- 秒
    type        INTEGER NOT NULL,         -- ChatLab 原始类型
    kind        TEXT NOT NULL,            -- 清洗后的类别：text / emoji / voice / image ...（见 etl.KINDS）
    content     TEXT NOT NULL             -- 清洗后的文本
);
CREATE INDEX IF NOT EXISTS idx_messages_conv_ts ON messages(conv_id, ts);
CREATE INDEX IF NOT EXISTS idx_messages_kind ON messages(kind);

CREATE TABLE IF NOT EXISTS chunks (
    id          TEXT PRIMARY KEY,
    conv_id     TEXT NOT NULL,
    contact     TEXT NOT NULL,
    is_group    INTEGER NOT NULL DEFAULT 0,
    start_ts    INTEGER NOT NULL,
    end_ts      INTEGER NOT NULL,
    msg_count   INTEGER NOT NULL,
    text        TEXT NOT NULL             -- 原文（只存本地）
);
CREATE INDEX IF NOT EXISTS idx_chunks_conv ON chunks(conv_id, start_ts);

CREATE TABLE IF NOT EXISTS chunk_vectors (
    chunk_id    TEXT PRIMARY KEY,
    vec         BLOB NOT NULL             -- float32，已归一化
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
"""


def connect(paths: Paths | None = None) -> sqlite3.Connection:
    paths = (paths or get_paths()).ensure()
    conn = sqlite3.connect(paths.db, timeout=30)
    conn.row_factory = sqlite3.Row
    conn.execute("PRAGMA journal_mode=WAL")
    conn.executescript(SCHEMA)
    conn.execute("INSERT OR IGNORE INTO meta(key, value) VALUES ('schema_version', ?)", (SCHEMA_VERSION,))
    return conn


@contextmanager
def session(paths: Paths | None = None) -> Iterator[sqlite3.Connection]:
    """自动提交并关闭连接。Windows 上不关闭连接就删不掉 app.db。"""
    conn = connect(paths)
    try:
        yield conn
        conn.commit()
    finally:
        conn.close()


def get_meta(conn: sqlite3.Connection, key: str) -> str | None:
    row = conn.execute("SELECT value FROM meta WHERE key = ?", (key,)).fetchone()
    return row[0] if row else None


def set_meta(conn: sqlite3.Connection, key: str, value: str) -> None:
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (key, value),
    )


def refresh_conversation_stats(conn: sqlite3.Connection, conv_id: str) -> None:
    conn.execute(
        """UPDATE conversations SET
             msg_count = (SELECT COUNT(*) FROM messages WHERE conv_id = :c),
             first_ts  = (SELECT MIN(ts) FROM messages WHERE conv_id = :c),
             last_ts   = (SELECT MAX(ts) FROM messages WHERE conv_id = :c)
           WHERE id = :c""",
        {"c": conv_id},
    )
