"""ChatLab JSONL / JSON → app.db。

一个文件对应一个会话。逐行解析、边读边清洗，只在内存里留清洗后的文本，
所以即使 JSONL 里嵌着大量 base64 图片也不会占太多内存。坏行跳过并计数，不中断导入。
"""
from __future__ import annotations

import dataclasses
import hashlib
import json
import re
import shutil
import time
from collections import Counter
from collections.abc import Iterator
from dataclasses import dataclass, field
from pathlib import Path

from core import db
from core.config import AppConfig, Paths, get_paths, load_config
from core.etl import Cleaned, ShareInfo, clean_message, normalize_text, normalize_ts, parse_share

_PRIVATE_NAME_RE = re.compile(r"^与(.+)的对话$")
SUFFIXES = (".jsonl", ".json")


@dataclass
class ImportReport:
    source: str
    conv_id: str = ""
    conv_name: str = ""
    conv_type: str = "private"
    total: int = 0          # 文件里的消息条数
    added: int = 0
    updated: int = 0        # 之前导入过、这次内容有变化（比如清洗规则改进了）
    duplicates: int = 0     # 之前导入过、内容没变
    dropped: int = 0        # 清洗后丢弃：系统消息、撤回提示等
    removed: int = 0        # 之前导入过、按现在的规则应该丢弃，已删除（比如抖音 AI 宠物的发言）
    bad_lines: int = 0      # 无法解析的行
    no_timestamp: int = 0
    kinds: Counter = field(default_factory=Counter)
    voice_with_text: int = 0
    videos: int = 0         # 分享 / 引用到的不同视频数
    owner_known: bool = False
    error: str | None = None

    def summary(self) -> str:
        if self.error:
            return f"❌ {self.source}：{self.error}"
        kinds = "、".join(f"{KIND_NAMES.get(k, k)} {n}" for k, n in self.kinds.most_common())
        parts = [f"✅ {self.conv_name}：新增 {self.added} 条"]
        if self.updated:
            parts.append(f"更新 {self.updated} 条")
        if self.duplicates:
            parts.append(f"已存在 {self.duplicates} 条")
        if self.dropped:
            parts.append(f"过滤系统消息 {self.dropped} 条")
        if self.removed:
            parts.append(f"删除以前导入的无效消息 {self.removed} 条")
        if self.bad_lines or self.no_timestamp:
            parts.append(f"跳过损坏 {self.bad_lines + self.no_timestamp} 条")
        line = "，".join(parts)
        if kinds:
            line += f"\n   其中 {kinds}"
        voice = self.kinds.get("voice", 0)
        if voice:
            line += f"；语音有转写文字的 {self.voice_with_text}/{voice} 条"
        if self.videos:
            line += f"；涉及 {self.videos} 个不同的分享视频"
        if not self.owner_known:
            line += "\n   ⚠️ 文件里没有标明哪个账号是「你」，导入全部文件后会自动推断，推断不出时请手动指定"
        return line


KIND_NAMES = {
    "text": "文字", "emoji": "表情", "voice": "语音", "image": "图片", "video": "视频", "share": "分享",
    "card": "名片", "forward": "转发", "call": "通话", "file": "文件", "location": "位置", "money": "红包转账",
    "other": "其它",
}


@dataclass
class _Msg:
    pmid: str
    sender: str
    sender_name: str
    ts: int
    type: int
    cleaned: Cleaned


@dataclass
class _Parsed:
    header: dict = field(default_factory=dict)
    members: dict[str, str] = field(default_factory=dict)
    messages: list[_Msg] = field(default_factory=list)
    dropped_ids: list[str] = field(default_factory=list)  # 被丢弃消息的 platformMessageId


def _iter_records(path: Path, report: ImportReport) -> Iterator[dict]:
    """依次产出 header / member / message 记录；兼容 JSONL 和整体 JSON 两种格式。"""
    # utf-8-sig 去掉 Windows 记事本加的 BOM；errors="replace" 防止个别坏字节导致整个文件读不了
    with open(path, encoding="utf-8-sig", errors="replace") as f:
        first = ""
        for line in f:
            if line.strip():
                first = line
                break
        try:
            obj = json.loads(first) if first else None
        except json.JSONDecodeError:
            obj = None
        if obj is None or (isinstance(obj, dict) and "messages" in obj and "_type" not in obj):
            # 整体 JSON（可能是多行格式化的），重新整体读取
            f.seek(0)
            doc = json.load(f)
            if not isinstance(doc, dict):
                raise ValueError("JSON 顶层应该是对象")
            yield {"_type": "header", **{k: v for k, v in doc.items() if k not in ("members", "messages")}}
            for m in doc.get("members") or []:
                if isinstance(m, dict):
                    yield {"_type": "member", **m}
            for m in doc.get("messages") or []:
                if isinstance(m, dict):
                    yield {"_type": "message", **m}
            return
        yield obj
        for line in f:
            if not line.strip():
                continue
            try:
                rec = json.loads(line)
            except json.JSONDecodeError:
                report.bad_lines += 1
                continue
            if isinstance(rec, dict):
                yield rec
            else:
                report.bad_lines += 1


def _structured_share(value) -> ShareInfo | None:
    """本项目采集器导出时附带的 douyinShare 字段，比从文本里解析更可靠。"""
    if not isinstance(value, dict) or value.get("type") != "video" or not value.get("itemId"):
        return None
    title = normalize_text(value.get("title"))
    parsed = parse_share(f"[分享视频] {title} | https://www.douyin.com/video/{value['itemId']}")
    return ShareInfo(str(value["itemId"]), title, normalize_text(value.get("author")),
                     parsed.hashtags if parsed else ())


def _reply_prefix(m: dict) -> str:
    reply = m.get("replyTo")
    if not isinstance(reply, dict):
        return ""
    quoted = clean_message(0, reply.get("replyToContent"))
    if not quoted:
        return ""
    author = normalize_text(reply.get("replyToAuthor"))
    snippet = quoted.text[:30] + ("…" if len(quoted.text) > 30 else "")
    return f"（回复{author}「{snippet}」）"


def _parse(path: Path, report: ImportReport) -> _Parsed:
    parsed = _Parsed()
    for rec in _iter_records(path, report):
        kind = rec.get("_type") or ("message" if "content" in rec or "sender" in rec else "")
        if kind == "header":
            parsed.header = rec
        elif kind == "member":
            pid = str(rec.get("platformId") or "")
            if pid:
                parsed.members[pid] = normalize_text(rec.get("accountName") or rec.get("groupNickname")) or pid
        elif kind == "message":
            report.total += 1
            ts = normalize_ts(rec.get("timestamp"))
            if not ts:
                report.no_timestamp += 1
                continue
            cleaned = clean_message(rec.get("type", 0), rec.get("content"))
            if cleaned is None:
                report.dropped += 1
                pmid = str(rec.get("platformMessageId") or rec.get("id") or "")
                if pmid:
                    parsed.dropped_ids.append(pmid)
                continue
            structured = _structured_share(rec.get("douyinShare"))
            if structured:
                cleaned = dataclasses.replace(cleaned, share=structured)
            prefix = _reply_prefix(rec)
            if prefix and cleaned.kind in ("text", "emoji", "voice", "other"):
                cleaned = dataclasses.replace(cleaned, text=prefix + cleaned.text)
            sender = str(rec.get("sender") or "")
            name = normalize_text(rec.get("accountName") or rec.get("groupNickname"))
            if sender and name:
                parsed.members.setdefault(sender, name)
            try:
                mtype = int(rec.get("type") or 0)
            except (TypeError, ValueError):
                mtype = 0
            parsed.messages.append(
                _Msg(str(rec.get("platformMessageId") or rec.get("id") or ""), sender, name, ts, mtype, cleaned)
            )
    return parsed


def _conv_identity(parsed: _Parsed, path: Path, owner: str | None) -> tuple[str, str, str]:
    """返回 (conv_id, 会话名, private/group)。"""
    meta = parsed.header.get("meta") if isinstance(parsed.header.get("meta"), dict) else {}
    platform = normalize_text(meta.get("platform")) or "chat"
    conv_type = "group" if meta.get("type") == "group" else "private"
    raw_name = normalize_text(meta.get("name")) or path.stem
    raw_id = meta.get("convId") or meta.get("groupId")
    if raw_id:
        conv_id = f"{platform}:{raw_id}"
    else:
        # 第三方导出的私聊没有会话 ID：用平台 + 会话名生成稳定 ID，重复导入能对上
        conv_id = f"{platform}:n_" + hashlib.sha1(f"{conv_type}|{raw_name}".encode()).hexdigest()[:16]
    name = raw_name
    if conv_type == "private":
        m = _PRIVATE_NAME_RE.match(raw_name)
        if m:
            name = m.group(1)
        elif owner:
            others = [n for pid, n in parsed.members.items() if pid != owner]
            if len(others) == 1:
                name = others[0]
    return conv_id, name, conv_type


def _message_id(conv_id: str, m: _Msg) -> str:
    if m.pmid:
        return f"{conv_id}#{m.pmid}"
    digest = hashlib.sha1(f"{m.ts}|{m.sender}|{m.type}|{m.cleaned.text}".encode()).hexdigest()[:16]
    return f"{conv_id}#h{digest}"


def import_file(path: Path, conn, owner_hint: str | None = None) -> ImportReport:
    report = ImportReport(source=path.name)
    try:
        parsed = _parse(path, report)
    except (OSError, ValueError, json.JSONDecodeError) as e:
        report.error = f"无法读取：{e}"
        return report
    if not parsed.messages and not parsed.header:
        report.error = "文件里没有找到 ChatLab 格式的聊天记录"
        return report

    meta = parsed.header.get("meta") if isinstance(parsed.header.get("meta"), dict) else {}
    owner = str(meta.get("ownerId") or "") or None
    report.owner_known = owner is not None
    owner = owner or owner_hint
    conv_id, name, conv_type = _conv_identity(parsed, path, owner)
    report.conv_id, report.conv_name, report.conv_type = conv_id, name, conv_type

    conn.execute(
        """INSERT INTO conversations (id, name, type, owner_id, owner_from_file, source, imported_at)
           VALUES (?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT(id) DO UPDATE SET
             name = excluded.name, type = excluded.type,
             owner_id = COALESCE(excluded.owner_id, conversations.owner_id),
             owner_from_file = MAX(excluded.owner_from_file, conversations.owner_from_file),
             source = excluded.source, imported_at = excluded.imported_at""",
        (
            conv_id, name, conv_type, owner if report.owner_known else None, int(report.owner_known),
            path.name, int(time.time()),
        ),
    )
    conn.executemany(
        "INSERT INTO members (conv_id, platform_id, name) VALUES (?, ?, ?) "
        "ON CONFLICT(conv_id, platform_id) DO UPDATE SET name = excluded.name",
        [(conv_id, pid, n) for pid, n in parsed.members.items()],
    )
    count_sql = "SELECT COUNT(*) FROM messages WHERE conv_id = ?"
    existing = conn.execute(count_sql, (conv_id,)).fetchone()[0]
    before = conn.total_changes
    # 已存在的消息只在清洗结果有变化时更新，这样改进清洗规则后重新导入就能修正旧数据
    conn.executemany(
        """INSERT INTO messages (id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content, item_id)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT(id) DO UPDATE SET
             sender_name = excluded.sender_name, type = excluded.type, kind = excluded.kind,
             content = excluded.content, item_id = excluded.item_id
           WHERE messages.content IS NOT excluded.content OR messages.kind IS NOT excluded.kind
              OR messages.item_id IS NOT excluded.item_id OR messages.sender_name IS NOT excluded.sender_name""",
        [
            (
                _message_id(conv_id, m), conv_id, m.sender, m.sender_name or parsed.members.get(m.sender, ""),
                int(bool(owner) and m.sender == owner), m.ts, m.type, m.cleaned.kind, m.cleaned.text,
                m.cleaned.share.item_id if m.cleaned.share else None,
            )
            for m in parsed.messages
        ],
    )
    changes = conn.total_changes - before
    report.added = conn.execute(count_sql, (conv_id,)).fetchone()[0] - existing
    report.updated = changes - report.added
    report.duplicates = len(parsed.messages) - changes
    # 之前导入过、现在按规则应该丢弃的消息（规则改进了，或者采集器导出时新标成了系统消息）：删掉旧记录
    if parsed.dropped_ids:
        before = conn.total_changes
        conn.executemany("DELETE FROM messages WHERE id = ?", [(f"{conv_id}#{p}",) for p in parsed.dropped_ids])
        report.removed = conn.total_changes - before
    report.kinds = Counter(m.cleaned.kind for m in parsed.messages)
    report.voice_with_text = sum(1 for m in parsed.messages if m.cleaned.kind == "voice" and m.cleaned.text != "[语音]")
    report.videos = _save_shared_videos(conn, parsed.messages)
    db.refresh_conversation_stats(conn, conv_id)
    return report


def _save_shared_videos(conn, messages: list[_Msg]) -> int:
    """同一个视频可能被分享多次：标题、作者取第一个非空的，first_seen 取最早的。

    只补空字段，不覆盖建库时归类出的 topic/tags 和采集时查到的 detail。
    """
    videos: dict[str, list] = {}
    for m in messages:
        sh = m.cleaned.share
        if not sh:
            continue
        v = videos.setdefault(sh.item_id, [sh.title, sh.author, list(sh.hashtags), m.ts])
        v[0] = v[0] or sh.title
        v[1] = v[1] or sh.author
        v[2] = list(dict.fromkeys(v[2] + list(sh.hashtags)))
        v[3] = min(v[3], m.ts)
    conn.executemany(
        """INSERT INTO shared_videos (item_id, title, author, hashtags, first_seen) VALUES (?, ?, ?, ?, ?)
           ON CONFLICT(item_id) DO UPDATE SET
             title = CASE WHEN shared_videos.title = '' THEN excluded.title ELSE shared_videos.title END,
             author = CASE WHEN shared_videos.author = '' THEN excluded.author ELSE shared_videos.author END,
             hashtags = CASE WHEN shared_videos.hashtags = '[]' THEN excluded.hashtags ELSE shared_videos.hashtags END,
             first_seen = MIN(COALESCE(shared_videos.first_seen, excluded.first_seen), excluded.first_seen)""",
        [(vid, t, a, json.dumps(h, ensure_ascii=False), ts) for vid, (t, a, h, ts) in videos.items()],
    )
    return len(videos)


def resolve_owner(conn, owner_hint: str | None = None) -> str | None:
    """给没有 ownerId 的会话补上「我」，并重算 is_me。返回推断出的 owner（推断不出为 None）。

    优先级：用户手动指定 > 其它会话文件里标明的 ownerId > 出现在最多会话里的发送者（必须唯一领先）。
    """
    known = Counter(r[0] for r in conn.execute("SELECT owner_id FROM conversations WHERE owner_id IS NOT NULL"))
    guess = owner_hint or (known.most_common(1)[0][0] if known else None)
    if not guess:
        rows = conn.execute(
            "SELECT sender_id, COUNT(DISTINCT conv_id) AS n FROM messages WHERE sender_id != '' "
            "GROUP BY sender_id HAVING n >= 2 ORDER BY n DESC LIMIT 2"
        ).fetchall()
        if rows and (len(rows) == 1 or rows[0][1] > rows[1][1]):
            guess = rows[0][0]
    if guess:
        conn.execute("UPDATE conversations SET owner_id = ? WHERE owner_id IS NULL", (guess,))
    # 会话还不知道 owner 时比较结果是 NULL，按「不是我」处理
    conn.execute(
        "UPDATE messages SET is_me = COALESCE("
        "sender_id = (SELECT owner_id FROM conversations c WHERE c.id = messages.conv_id), 0)"
    )
    return guess


def discover(target: Path) -> list[Path]:
    if target.is_dir():
        return sorted(p for p in target.rglob("*") if p.is_file() and p.suffix.lower() in SUFFIXES)
    return [target]


def import_paths(
    targets: list[Path], paths: Paths | None = None, cfg: AppConfig | None = None, copy: bool = True
) -> tuple[list[ImportReport], str | None]:
    """导入文件或目录。每个文件单独一个事务，坏文件不影响其它文件。

    copy=True 时把 data/raw_jsonl 之外的文件复制一份进去，之后重建知识库不依赖原文件位置。
    """
    paths = (paths or get_paths()).ensure()
    cfg = cfg or load_config(paths)
    reports = []
    conn = db.connect(paths)
    try:
        for target in targets:
            for f in discover(Path(target)):
                if copy and paths.raw_jsonl.resolve() not in f.resolve().parents:
                    dest = paths.raw_jsonl / f.name
                    if not dest.exists():
                        shutil.copy2(f, dest)
                try:
                    reports.append(import_file(f, conn, cfg.owner_id))
                    conn.commit()
                except Exception as e:  # noqa: BLE001 - 单个文件失败不影响其它文件
                    conn.rollback()
                    reports.append(ImportReport(source=f.name, error=f"{type(e).__name__}: {e}"))
        owner = resolve_owner(conn, cfg.owner_id)
        conn.commit()
    finally:
        conn.close()
    return reports, owner
