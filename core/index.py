"""向量库（SQLite + numpy）与关键词库（SQLite FTS5），都存在 app.db 里。

个人聊天记录一般不超过 10 万块，numpy 直接算全部相似度只要几毫秒，
不需要专门的向量数据库；备份、清空也都只涉及 app.db 一个文件。
"""
from __future__ import annotations

import sqlite3
import threading

import numpy as np

from core.db import get_meta, set_meta

_VERSION_KEY = "vectors_version"
_cache: dict[str, tuple[str, list[str], np.ndarray]] = {}
_cache_lock = threading.Lock()


def _normalize(mat: np.ndarray) -> np.ndarray:
    norms = np.linalg.norm(mat, axis=-1, keepdims=True)
    return mat / np.where(norms == 0, 1, norms)


def _db_key(conn: sqlite3.Connection) -> str:
    return conn.execute("PRAGMA database_list").fetchone()[2] or f"memory:{id(conn)}"


class VectorStore:
    def __init__(self, conn: sqlite3.Connection):
        self.conn = conn

    def _bump_version(self) -> None:
        set_meta(self.conn, _VERSION_KEY, str(int(get_meta(self.conn, _VERSION_KEY) or 0) + 1))

    def dim(self) -> int | None:
        row = self.conn.execute("SELECT vec FROM chunk_vectors LIMIT 1").fetchone()
        return len(row[0]) // 4 if row else None

    def count(self) -> int:
        return self.conn.execute("SELECT COUNT(*) FROM chunk_vectors").fetchone()[0]

    def existing_ids(self) -> set[str]:
        return {r[0] for r in self.conn.execute("SELECT chunk_id FROM chunk_vectors")}

    def upsert(self, ids: list[str], vectors) -> None:
        if not ids:
            return
        mat = _normalize(np.asarray(vectors, dtype=np.float32))
        current = self.dim()
        if current is not None and current != mat.shape[1]:
            raise ValueError(
                f"向量维度不一致（库里 {current}，新的 {mat.shape[1]}），换了 Embedding 模型后请重建知识库"
            )
        self.conn.executemany(
            "INSERT OR REPLACE INTO chunk_vectors(chunk_id, vec) VALUES (?, ?)",
            [(i, v.tobytes()) for i, v in zip(ids, mat, strict=True)],
        )
        self._bump_version()

    def delete(self, ids) -> None:
        ids = list(ids)
        if not ids:
            return
        self.conn.executemany("DELETE FROM chunk_vectors WHERE chunk_id = ?", [(i,) for i in ids])
        self._bump_version()

    def clear(self) -> None:
        self.conn.execute("DELETE FROM chunk_vectors")
        self._bump_version()

    def _matrix(self) -> tuple[list[str], np.ndarray]:
        """整库向量常驻内存，库有写入（版本号变化）时才重新加载。"""
        key, version = _db_key(self.conn), get_meta(self.conn, _VERSION_KEY) or "0"
        with _cache_lock:
            hit = _cache.get(key)
            if hit and hit[0] == version:
                return hit[1], hit[2]
            rows = self.conn.execute("SELECT chunk_id, vec FROM chunk_vectors").fetchall()
            ids = [r[0] for r in rows]
            mat = (
                np.vstack([np.frombuffer(r[1], dtype=np.float32) for r in rows])
                if rows
                else np.zeros((0, 0), dtype=np.float32)
            )
            _cache[key] = (version, ids, mat)
            return ids, mat

    def preload(self) -> int:
        """提前把整库向量读进内存（界面启动时在后台调用），第一次提问就不用等。返回向量个数。"""
        return len(self._matrix()[0])

    def search(self, query_vec, k: int, allowed: set[str] | None = None) -> list[tuple[str, float]]:
        """余弦相似度 Top-K；allowed 不为 None 时只在这些 chunk_id 里找（联系人、时间过滤）。"""
        ids, mat = self._matrix()
        if not ids or k <= 0:
            return []
        q = _normalize(np.asarray(query_vec, dtype=np.float32))
        scores = mat @ q
        if allowed is not None:
            mask = np.fromiter((i in allowed for i in ids), dtype=bool, count=len(ids))
            scores = np.where(mask, scores, -np.inf)
        k = min(k, len(ids))
        top = np.argpartition(-scores, k - 1)[:k]
        top = top[np.argsort(-scores[top])]
        return [(ids[i], float(scores[i])) for i in top if np.isfinite(scores[i])]


class KeywordStore:
    """jieba 分词后存进 FTS5，用 FTS5 自带的 bm25() 排序。"""

    def __init__(self, conn: sqlite3.Connection):
        self.conn = conn

    def upsert(self, items: list[tuple[str, str]]) -> None:
        from core.textutil import tokenize

        self.delete([cid for cid, _ in items])
        self.conn.executemany(
            "INSERT INTO chunks_fts(chunk_id, tokens) VALUES (?, ?)",
            [(cid, " ".join(tokenize(text))) for cid, text in items],
        )

    def delete(self, ids) -> None:
        self.conn.executemany("DELETE FROM chunks_fts WHERE chunk_id = ?", [(i,) for i in ids])

    def clear(self) -> None:
        self.conn.execute("DELETE FROM chunks_fts")

    def existing_ids(self) -> set[str]:
        return {r[0] for r in self.conn.execute("SELECT chunk_id FROM chunks_fts")}

    def search(self, query: str, k: int, allowed: set[str] | None = None) -> list[tuple[str, float]]:
        from core.textutil import fts_query

        match = fts_query(query)
        if not match or k <= 0:
            return []
        # allowed 可能很大，不拼进 SQL；多取一些再在 Python 里过滤
        limit = k if allowed is None else k * 20
        rows = self.conn.execute(
            "SELECT chunk_id, bm25(chunks_fts) AS score FROM chunks_fts WHERE chunks_fts MATCH ? "
            "ORDER BY score LIMIT ?",
            (match, limit),
        ).fetchall()
        hits = [(r[0], -float(r[1])) for r in rows if allowed is None or r[0] in allowed]
        return hits[:k]
