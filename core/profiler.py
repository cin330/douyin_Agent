"""个人画像（PLAN 6.6）：先分后合，生成 data/my_profile.md。

1. 分：消息最多的几个联系人，每人按时间切成若干窗口（约 window_chars 字），每个窗口让大模型提炼成 JSON 摘要；
2. 合（联系人）：一个联系人的所有窗口摘要 → 一段关系描述；
3. 合（总画像）：统计卡片 + 各联系人关系描述 + 本人发言抽样 → 固定结构的 Markdown。

- 每一步都按输入内容的哈希缓存在 conv_summaries 表，重新生成只算新增部分；
- 发给大模型的聊天内容先脱敏；
- my_profile.md 里「## 手动补充」这一节由用户自己写，重新生成时原样保留。
"""
from __future__ import annotations

import hashlib
import json
import os
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import datetime

from core import db
from core.chunker import fmt_dt
from core.config import ROOT_DIR, AppConfig, Paths, get_paths, load_config
from core.etl import is_low_value
from core.llm import LLMClient, LLMError
from core.masking import Masker
from core.stats import compute, stats_card

MANUAL_HEADER = "## 手动补充"
MANUAL_DEFAULT = f"{MANUAL_HEADER}\n\n（在这里写 AI 不知道或者说错的事，重新生成画像时这一节会原样保留）\n"
MAX_WINDOWS_PER_CONTACT = 24
Progress = Callable[[str, int, int], None]


def _prompt(name: str) -> str:
    return (ROOT_DIR / "prompts" / f"{name}.md").read_text(encoding="utf-8")


def _hash(*parts: str) -> str:
    return hashlib.sha1("\x1f".join(parts).encode()).hexdigest()[:20]


@dataclass
class Window:
    conv_id: str
    contact: str
    text: str
    start_ts: int
    end_ts: int

    @property
    def key(self) -> str:
        return _hash(self.conv_id, self.text)


@dataclass
class ProfilePlan:
    contacts: list[dict] = field(default_factory=list)   # [{conv_id, name, messages}]
    windows: list[Window] = field(default_factory=list)
    cached: set[str] = field(default_factory=set)
    sampled_out: int = 0                                  # 太长的会话被抽样跳过的窗口数

    @property
    def todo(self) -> list[Window]:
        return [w for w in self.windows if w.key not in self.cached]

    def summary(self) -> str:
        chars = sum(len(w.text) for w in self.todo)
        lines = [
            f"画像会覆盖 {len(self.contacts)} 个聊天对象：{'、'.join(c['name'] for c in self.contacts)}",
            f"共 {len(self.windows)} 段聊天窗口，其中 {len(self.cached)} 段已有缓存，这次需要提炼 {len(self.todo)} 段，"
            f"约 {chars / 10000:.1f} 万字",
            f"预计调用大模型约 {len(self.todo) + len(self.contacts) + 1} 次",
        ]
        if self.sampled_out:
            lines.append(f"（聊天特别多的会话按时间均匀抽样，跳过了 {self.sampled_out} 段）")
        return "\n".join(lines)


def _lines(conn, conv_id: str, contact: str) -> list[tuple[int, str]]:
    rows = conn.execute(
        """SELECT m.ts, m.is_me, m.sender_name, m.kind, m.content, v.topic
           FROM messages m LEFT JOIN shared_videos v ON v.item_id = m.item_id
           WHERE m.conv_id = ? ORDER BY m.ts, m.id""",
        (conv_id,),
    ).fetchall()
    out = []
    for r in rows:
        text = r["content"]
        if r["kind"] == "share" and r["topic"]:
            text = text.split("\n", 1)[0] + f"（主题：{r['topic']}）"
        speaker = "我" if r["is_me"] else (r["sender_name"] or contact)
        out.append((r["ts"], f"{fmt_dt(r['ts'])} {speaker}: {text}"))
    return out


def _windows(lines: list[tuple[int, str]], conv_id: str, contact: str, window_chars: int) -> list[Window]:
    windows, cur, size = [], [], 0
    for ts, line in lines:
        if cur and size + len(line) > window_chars:
            windows.append(Window(conv_id, contact, "\n".join(x for _, x in cur), cur[0][0], cur[-1][0]))
            cur, size = [], 0
        cur.append((ts, line[: window_chars // 2]))  # 单条超长消息截断
        size += len(line) + 1
    if cur:
        windows.append(Window(conv_id, contact, "\n".join(x for _, x in cur), cur[0][0], cur[-1][0]))
    return windows


def make_plan(conn, cfg: AppConfig) -> ProfilePlan:
    plan = ProfilePlan()
    type_filter = "" if cfg.privacy.include_groups else "WHERE type != 'group'"
    rows = conn.execute(
        f"SELECT id, name, msg_count FROM conversations {type_filter} ORDER BY msg_count DESC LIMIT ?",
        (cfg.profile.top_contacts,),
    ).fetchall()
    for r in rows:
        plan.contacts.append({"conv_id": r["id"], "name": r["name"], "messages": r["msg_count"]})
        ws = _windows(_lines(conn, r["id"], r["name"]), r["id"], r["name"], cfg.profile.window_chars)
        if len(ws) > MAX_WINDOWS_PER_CONTACT:
            # 均匀抽样：保留最早和最近，中间等间隔
            idx = sorted({round(i * (len(ws) - 1) / (MAX_WINDOWS_PER_CONTACT - 1)) for i in range(MAX_WINDOWS_PER_CONTACT)})
            plan.sampled_out += len(ws) - len(idx)
            ws = [ws[i] for i in idx]
        plan.windows.extend(ws)
    plan.cached = {r[0] for r in conn.execute("SELECT window_hash FROM conv_summaries")}
    return plan


def _owner_samples(conn, cfg: AppConfig, masker: Masker) -> str:
    rows = conn.execute(
        "SELECT ts, content FROM messages WHERE is_me = 1 AND kind IN ('text', 'voice') ORDER BY ts"
    ).fetchall()
    rows = [r for r in rows if not is_low_value(r["content"])]
    n = cfg.profile.owner_samples
    if len(rows) > n:  # 按时间分层：等间隔取，覆盖整个时间跨度
        rows = [rows[round(i * (len(rows) - 1) / (n - 1))] for i in range(n)]
    return "\n".join(f"- {fmt_dt(r['ts'], '%Y-%m')} {masker.mask(r['content'][:60])}" for r in rows) or "（无）"


def _save_summary(conn, conv_id: str, key: str, summary: str) -> None:
    conn.execute(
        "INSERT OR REPLACE INTO conv_summaries (conv_id, window_hash, summary, created_at) VALUES (?, ?, ?, ?)",
        (conv_id, key, summary, int(time.time())),
    )


def _manual_section(paths: Paths) -> str:
    try:
        text = paths.profile.read_text(encoding="utf-8")
    except FileNotFoundError:
        return MANUAL_DEFAULT
    idx = text.find(MANUAL_HEADER)
    return text[idx:].rstrip() + "\n" if idx >= 0 else MANUAL_DEFAULT


def build_profile(
    paths: Paths | None = None,
    cfg: AppConfig | None = None,
    llm: LLMClient | None = None,
    on_progress: Progress | None = None,
) -> dict:
    paths = (paths or get_paths()).ensure()
    cfg = cfg or load_config(paths)
    llm = llm or LLMClient(cfg)
    progress = on_progress or (lambda *_: None)
    conn = db.connect(paths)
    try:
        plan = make_plan(conn, cfg)
        if not plan.contacts:
            raise LLMError("还没有可用的聊天记录，请先导入")
        masker = Masker(conn)
        map_tpl = _prompt("profile_map")
        errors: list[str] = []

        def summarize(w: Window) -> tuple[Window, dict | None]:
            period = f"{fmt_dt(w.start_ts, '%Y-%m-%d')} ~ {fmt_dt(w.end_ts, '%Y-%m-%d')}"
            prompt = map_tpl.format(contact=w.contact, period=period)
            try:
                return w, llm.chat_json(
                    [{"role": "system", "content": prompt}, {"role": "user", "content": masker.mask(w.text)}],
                    temperature=0.2,
                )
            except LLMError as e:
                errors.append(str(e))
                return w, None

        # 1. 分：窗口摘要（每完成一组并发就写库，中断不浪费）
        todo, done = plan.todo, 0
        group = max(1, llm.cfg.max_concurrency)
        for g in range(0, len(todo), group):
            for w, data in llm.map(summarize, todo[g : g + group]):
                if data is not None:
                    _save_summary(conn, w.conv_id, w.key, json.dumps(data, ensure_ascii=False))
                    done += 1
            masker.save()
            conn.commit()
            progress("聊天窗口摘要", min(g + group, len(todo)), len(todo))
            if errors and not done and g == 0:
                raise LLMError(errors[0])

        # 2. 合：每个联系人一段关系描述
        contact_tpl = _prompt("profile_contact")
        contact_texts = []
        for i, c in enumerate(plan.contacts, 1):
            keys = [w.key for w in plan.windows if w.conv_id == c["conv_id"]]
            rows = conn.execute(
                f"SELECT window_hash, summary FROM conv_summaries WHERE window_hash IN ({','.join('?' * len(keys))})",
                keys,
            ).fetchall() if keys else []
            by_key = {r["window_hash"]: r["summary"] for r in rows}
            summaries = [by_key[k] for k in keys if k in by_key]
            if not summaries:
                continue
            ckey = "contact:" + _hash(c["conv_id"], *summaries)
            cached = conn.execute("SELECT summary FROM conv_summaries WHERE window_hash = ?", (ckey,)).fetchone()
            if cached:
                text = cached["summary"]
            else:
                text = llm.chat([{"role": "user", "content": contact_tpl.format(
                    contact=c["name"], summaries="\n".join(summaries))}], temperature=0.3).strip()
                _save_summary(conn, c["conv_id"], ckey, text)
                conn.commit()
            contact_texts.append(f"### {c['name']}（{c['messages']} 条消息）\n{text}")
            progress("联系人关系", i, len(plan.contacts))

        # 3. 合：总画像
        stats = stats_card(compute(conn, include_groups=cfg.privacy.include_groups))
        samples = _owner_samples(conn, cfg, masker)
        masker.save()
        conn.commit()
        body = llm.chat([{"role": "user", "content": _prompt("profile_reduce").format(
            stats=stats, contacts="\n\n".join(contact_texts), samples=samples)}], temperature=0.3, max_tokens=4000).strip()
        progress("总画像", 1, 1)
    finally:
        conn.close()

    header = (f"# AI 眼中的你\n\n> 生成于 {datetime.now():%Y-%m-%d %H:%M}，依据 {len(plan.contacts)} 个聊天对象的记录。"
              "可以直接修改这个文件；问答时 AI 会参考它。\n\n")
    # 先写临时文件再替换：任务被取消（直接结束进程）时，不会留下只写了一半、丢了「手动补充」的画像
    tmp = paths.profile.with_suffix(".md.tmp")
    tmp.write_text(header + body + "\n\n" + _manual_section(paths), encoding="utf-8")
    os.replace(tmp, paths.profile)
    return {"windows_new": done, "windows_failed": len(todo) - done, "contacts": len(contact_texts),
            "path": str(paths.profile), "errors": errors[:3]}


def estimate(paths: Paths | None = None, cfg: AppConfig | None = None) -> ProfilePlan:
    paths = paths or get_paths()
    cfg = cfg or load_config(paths)
    with db.session(paths) as conn:
        return make_plan(conn, cfg)
