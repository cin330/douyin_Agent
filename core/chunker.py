"""切块（PLAN 6.3）：把一条条短消息合成「一段对话」，作为检索的最小单位。

- 同一会话里相邻消息间隔超过 gap_minutes 就算新的一段；
- 一段太长就按消息边界拆开，相邻两块重叠 overlap_messages 条；
- 同一个人连续发的表情包压成一行（[捂脸]×3）；
- 分享视频那一行带上建库时归类出的主题；
- 块 ID 由会话 + 内容算出：内容一变（清洗规则改了、视频主题有了）就是新块，旧块会被删掉重算。
"""
from __future__ import annotations

import hashlib
import json
import sqlite3
from collections.abc import Iterator
from dataclasses import dataclass
from datetime import datetime

from core.config import ChunkConfig


@dataclass(frozen=True)
class Chunk:
    id: str
    conv_id: str
    contact: str
    is_group: bool
    start_ts: int
    end_ts: int
    msg_count: int
    text: str


@dataclass
class _Line:
    ts: int
    speaker: str
    kind: str
    text: str
    count: int = 1  # 压缩进这一行的消息条数


def fmt_dt(ts: int, fmt: str = "%Y-%m-%d %H:%M") -> str:
    return datetime.fromtimestamp(ts).strftime(fmt)


def _share_text(text: str, topic: str | None, tags: str | None) -> str:
    if not topic:
        return text
    try:
        tag_list = [t for t in json.loads(tags or "[]") if isinstance(t, str)]
    except (json.JSONDecodeError, TypeError):
        tag_list = []
    label = topic + ("·" + "、".join(tag_list[:3]) if tag_list else "")
    first, sep, rest = text.partition("\n")
    return f"{first}（主题：{label}）{sep}{rest}"


def _merge_emoji(lines: list[_Line]) -> list[_Line]:
    out: list[_Line] = []
    for line in lines:
        prev = out[-1] if out else None
        if prev and line.kind == prev.kind == "emoji" and line.speaker == prev.speaker:
            base = prev.text.split("×")[0]
            if line.text == base:
                prev.count += 1
                prev.text = f"{base}×{prev.count}"
            else:
                prev.text += line.text
                prev.count += 1
            continue
        out.append(_Line(line.ts, line.speaker, line.kind, line.text, line.count))
    return out


def _render(lines: list[_Line], contact: str, is_group: bool) -> tuple[str, int]:
    start, end = lines[0].ts, lines[-1].ts
    same_day = fmt_dt(start, "%Y-%m-%d") == fmt_dt(end, "%Y-%m-%d")
    end_fmt = "%H:%M" if same_day else "%Y-%m-%d %H:%M"
    title = f"群聊「{contact}」" if is_group else f"与「{contact}」的私聊"
    header = f"[{title} | {fmt_dt(start)} ~ {fmt_dt(end, end_fmt)}]"
    time_fmt = "%H:%M" if same_day else "%m-%d %H:%M"
    body = "\n".join(f"{fmt_dt(x.ts, time_fmt)} {x.speaker}: {x.text}" for x in lines)
    return f"{header}\n{body}", sum(x.count for x in lines)


def _split_long(line: _Line, max_chars: int) -> list[_Line]:
    if len(line.text) <= max_chars:
        return [line]
    return [_Line(line.ts, line.speaker, line.kind, line.text[i : i + max_chars])
            for i in range(0, len(line.text), max_chars)]


def _pack(session: list[_Line], cfg: ChunkConfig) -> Iterator[list[_Line]]:
    """按字数装块；装满后下一块带上前一块最后几条，保证上下文不断。"""
    cur: list[_Line] = []
    size = 0
    for line in session:
        n = len(line.text) + len(line.speaker) + 8
        if cur and size + n > cfg.max_chars:
            yield cur
            keep = cur[-cfg.overlap_messages :] if cfg.overlap_messages > 0 else []
            # 重叠部分本身就超长时不带，避免死循环式地重复
            if sum(len(x.text) for x in keep) > cfg.max_chars // 2:
                keep = []
            cur, size = list(keep), sum(len(x.text) + len(x.speaker) + 8 for x in keep)
        cur.append(line)
        size += n
    if cur:
        yield cur


def build_chunks(conn: sqlite3.Connection, cfg: ChunkConfig, include_groups: bool = False) -> Iterator[Chunk]:
    convs = conn.execute("SELECT id, name, type FROM conversations ORDER BY id").fetchall()
    for conv in convs:
        is_group = conv["type"] == "group"
        if is_group and not include_groups:
            continue
        rows = conn.execute(
            """SELECT m.ts, m.is_me, m.sender_name, m.kind, m.content, v.topic, v.tags
               FROM messages m LEFT JOIN shared_videos v ON v.item_id = m.item_id
               WHERE m.conv_id = ? ORDER BY m.ts, m.id""",
            (conv["id"],),
        ).fetchall()
        lines: list[_Line] = []
        for r in rows:
            speaker = "我" if r["is_me"] else (r["sender_name"] or conv["name"])
            text = _share_text(r["content"], r["topic"], r["tags"]) if r["kind"] == "share" else r["content"]
            lines.extend(_split_long(_Line(r["ts"], speaker, r["kind"], text), cfg.max_chars))

        session: list[_Line] = []
        sessions: list[list[_Line]] = []
        for line in lines:
            if session and line.ts - session[-1].ts > cfg.gap_minutes * 60:
                sessions.append(session)
                session = []
            session.append(line)
        if session:
            sessions.append(session)

        for sess in sessions:
            for part in _pack(_merge_emoji(sess), cfg):
                text, count = _render(part, conv["name"], is_group)
                cid = hashlib.sha1(f"{conv['id']}\n{text}".encode()).hexdigest()[:20]
                yield Chunk(cid, conv["id"], conv["name"], is_group, part[0].ts, part[-1].ts, count, text)
