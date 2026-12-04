"""混合检索（PLAN 6.4）：向量 + 关键词两路，各取 Top-K，用 RRF 合并，最后按时间排序。"""
from __future__ import annotations

import re
import sqlite3
from dataclasses import dataclass

from core.config import RetrievalConfig
from core.index import KeywordStore, VectorStore


@dataclass(frozen=True)
class Hit:
    chunk_id: str
    score: float
    conv_id: str
    contact: str
    start_ts: int
    end_ts: int
    text: str


def resolve_contacts(conn: sqlite3.Connection, names: list[str]) -> list[str]:
    """联系人名 → 会话 ID。先精确匹配，没有再模糊匹配。"""
    ids: list[str] = []
    for name in names:
        rows = conn.execute("SELECT id FROM conversations WHERE name = ?", (name,)).fetchall() or conn.execute(
            "SELECT id FROM conversations WHERE name LIKE ?", (f"%{name}%",)
        ).fetchall()
        ids.extend(r[0] for r in rows)
    return ids


def _allowed(conn: sqlite3.Connection, conv_ids: list[str] | None, since: int | None, until: int | None) -> set[str] | None:
    if conv_ids is None and since is None and until is None:
        return None
    sql, args = "SELECT id FROM chunks WHERE 1=1", []
    if conv_ids is not None:
        sql += f" AND conv_id IN ({','.join('?' * len(conv_ids))})" if conv_ids else " AND 0"
        args += conv_ids
    if since is not None:
        sql += " AND end_ts >= ?"
        args.append(since)
    if until is not None:
        sql += " AND start_ts <= ?"
        args.append(until)
    return {r[0] for r in conn.execute(sql, args)}


def rrf(rankings: list[list[str]], k: int, weights: list[float] | None = None) -> dict[str, float]:
    scores: dict[str, float] = {}
    for ranking, w in zip(rankings, weights or [1.0] * len(rankings), strict=True):
        for rank, cid in enumerate(ranking):
            scores[cid] = scores.get(cid, 0.0) + w / (k + rank + 1)
    return scores


CONTEXT_WEIGHT = 0.5  # 「上一个问题 + 这个问题」那两路的权重：帮追问找回话题，又不压过这个问题本身


_OVERVIEW_RE = re.compile(r"最近|近期|这几天|这段时间|聊(了)?(些)?什么|聊啥|都说了|总结|概括|回顾|发生了什么")


def wants_overview(question: str) -> bool:
    """「最近聊了什么」这类问题要看一段时间的整体，光靠意思相似度找不全。"""
    return bool(_OVERVIEW_RE.search(question))


def recent(
    conn: sqlite3.Connection, conv_ids: list[str] | None, since: int | None, until: int | None, n: int
) -> list[Hit]:
    """范围内最新的 n 个块（按时间倒序取，再按时间正序返回）。"""
    sql, args = "SELECT id, conv_id, contact, start_ts, end_ts, text FROM chunks WHERE 1=1", []
    if conv_ids is not None:
        sql += f" AND conv_id IN ({','.join('?' * len(conv_ids))})" if conv_ids else " AND 0"
        args += conv_ids
    if since is not None:
        sql += " AND end_ts >= ?"
        args.append(since)
    if until is not None:
        sql += " AND start_ts <= ?"
        args.append(until)
    rows = conn.execute(sql + " ORDER BY end_ts DESC LIMIT ?", [*args, n]).fetchall()
    hits = [Hit(r["id"], 0.0, r["conv_id"], r["contact"], r["start_ts"], r["end_ts"], r["text"]) for r in rows]
    return sorted(hits, key=lambda h: h.start_ts)


def _hits(conn: sqlite3.Connection, ids: list[str], scores: dict[str, float] | None = None) -> list[Hit]:
    if not ids:
        return []
    rows = conn.execute(
        f"SELECT id, conv_id, contact, start_ts, end_ts, text FROM chunks WHERE id IN ({','.join('?' * len(ids))})",
        ids,
    ).fetchall()
    hits = [Hit(r["id"], (scores or {}).get(r["id"], 0.0), r["conv_id"], r["contact"], r["start_ts"], r["end_ts"],
                r["text"]) for r in rows]
    return sorted(hits, key=lambda h: h.start_ts)


def fetch(
    conn: sqlite3.Connection, ids: list[str], conv_ids: list[str] | None = None,
    since: int | None = None, until: int | None = None,
) -> list[Hit]:
    """按块 ID 取回（追问时带上上一轮引用过的片段）；同样受联系人和时间范围限制，重新建库后不存在的块自动跳过。"""
    allowed = _allowed(conn, conv_ids, since, until)
    return _hits(conn, [i for i in ids if allowed is None or i in allowed])


def search(
    conn: sqlite3.Connection,
    embedder,
    query: str,
    cfg: RetrievalConfig,
    conv_ids: list[str] | None = None,
    since: int | None = None,
    until: int | None = None,
    k: int | None = None,
    context: str | None = None,
) -> list[Hit]:
    """context 是对话里的上一个问题：「她当时怎么回的」这类追问单看本句找不到东西，
    所以再用「上一个问题 + 这个问题」查一遍，以较低的权重一起参与 RRF。"""
    allowed = _allowed(conn, conv_ids, since, until)
    if allowed is not None and not allowed:
        return []
    vectors, keywords = VectorStore(conn), KeywordStore(conn)
    rankings, weights = [], []
    queries = [(query, 1.0)] + ([(f"{context} {query}", CONTEXT_WEIGHT)] if context and context != query else [])
    for q, w in queries:
        rankings.append([cid for cid, _ in vectors.search(embedder.embed_query(q), cfg.vector_k, allowed)])
        rankings.append([cid for cid, _ in keywords.search(q, cfg.keyword_k, allowed)])
        weights += [w, w]
    scores = rrf(rankings, cfg.rrf_k, weights)
    top = sorted(scores, key=scores.get, reverse=True)[: k or cfg.final_k]
    return _hits(conn, top, scores)
