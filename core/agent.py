"""问答（PLAN 6.5）：检索相关片段 → 脱敏 → 交给大模型 → 流式输出（占位符在本机还原）+ 出处。"""
from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass, field

from core import db
from core.config import ROOT_DIR, AppConfig, Paths, get_paths, load_config
from core.embedder import get_embedder
from core.llm import LLMClient
from core.masking import Masker, StreamUnmasker
from core.retriever import Hit, recent, resolve_contacts, search, wants_overview

NO_PROFILE = "（还没有生成画像）"


@dataclass
class Answer:
    stream: Iterator[str]
    sources: list[Hit] = field(default_factory=list)
    note: str | None = None  # 给用户的提示，比如「指定的联系人不存在」


def _system_prompt(paths: Paths, conn) -> str:
    tpl = (ROOT_DIR / "prompts" / "answer_system.md").read_text(encoding="utf-8")
    try:
        profile = paths.profile.read_text(encoding="utf-8").strip() or NO_PROFILE
    except FileNotFoundError:
        profile = NO_PROFILE
    stats = db.get_meta(conn, "stats_card") or "（还没有统计数据，运行一次建库即可生成）"
    return tpl.replace("{profile}", profile).replace("{stats}", stats)


def build_messages(
    question: str, hits: list[Hit], system: str, masker: Masker | None, history: list[tuple[str, str]] | None = None
) -> list[dict]:
    mask = masker.mask if masker else (lambda s: s)
    if hits:
        context = "\n\n".join(f"【片段 {i}】\n{mask(h.text)}" for i, h in enumerate(hits, 1))
    else:
        context = "（没有检索到相关片段）"
    user = f"## 相关聊天片段\n{context}\n\n## 问题\n{mask(question)}"
    turns = []
    for q, a in (history or [])[-2:]:  # 最近两轮，让追问能接上
        turns += [{"role": "user", "content": mask(q)}, {"role": "assistant", "content": mask(a)}]
    return [{"role": "system", "content": system}, *turns, {"role": "user", "content": user}]


def ask(
    question: str,
    *,
    contacts: list[str] | None = None,
    since: int | None = None,
    until: int | None = None,
    paths: Paths | None = None,
    cfg: AppConfig | None = None,
    llm: LLMClient | None = None,
    embedder=None,
    history: list[tuple[str, str]] | None = None,
) -> Answer:
    paths = paths or get_paths()
    cfg = cfg or load_config(paths)
    embedder = embedder or get_embedder(cfg, paths)
    conn = db.connect(paths)
    try:
        conv_ids = resolve_contacts(conn, contacts) if contacts else None
        note = None
        if contacts and not conv_ids:
            note = f"没有找到联系人「{'、'.join(contacts)}」，已改为在全部聊天里查找"
            conv_ids = None
        hits = search(conn, embedder, question, cfg.retrieval, conv_ids, since, until)
        # 「最近聊了什么」类问题，且限定了联系人或时间：再补上范围内最近的几段聊天
        if wants_overview(question) and (conv_ids is not None or since is not None or until is not None):
            seen = {h.chunk_id for h in hits}
            extra = [h for h in recent(conn, conv_ids, since, until, cfg.retrieval.final_k) if h.chunk_id not in seen]
            hits = sorted(hits + extra, key=lambda h: h.start_ts)
        masker = Masker(conn) if cfg.privacy.masking else None
        messages = build_messages(question, hits, _system_prompt(paths, conn), masker, history)
        if masker:
            masker.save()
            conn.commit()
    finally:
        conn.close()

    return Answer(_stream(llm or LLMClient(cfg), messages, masker), hits, note)


def _stream(llm: LLMClient, messages: list[dict], masker: Masker | None) -> Iterator[str]:
    unmasker = StreamUnmasker(masker)
    for delta in llm.stream(messages):
        out = unmasker.feed(delta)
        if out:
            yield out
    rest = unmasker.flush()
    if rest:
        yield rest


def _style_section(paths: Paths) -> str:
    try:
        text = paths.profile.read_text(encoding="utf-8")
    except FileNotFoundError:
        return "（还没有生成画像）"
    start = text.find("## 说话风格")
    if start < 0:
        return "（画像里没有这一节）"
    end = text.find("\n## ", start + 1)
    return text[start : end if end > 0 else None].strip()


def reply_in_my_style(
    message: str,
    contact: str,
    *,
    paths: Paths | None = None,
    cfg: AppConfig | None = None,
    llm: LLMClient | None = None,
    samples: int = 40,
) -> Answer:
    """模仿用户本人的语气回复某个联系人：用他发给这个人的真实消息做风格样本。"""
    paths = paths or get_paths()
    cfg = cfg or load_config(paths)
    conn = db.connect(paths)
    try:
        conv_ids = resolve_contacts(conn, [contact])
        if not conv_ids:
            return Answer(iter(()), [], f"没有找到联系人「{contact}」")
        rows = conn.execute(
            f"""SELECT content FROM messages WHERE is_me = 1 AND kind IN ('text', 'emoji')
                AND conv_id IN ({','.join('?' * len(conv_ids))}) ORDER BY ts DESC LIMIT ?""",
            [*conv_ids, samples],
        ).fetchall()
        masker = Masker(conn) if cfg.privacy.masking else None
        mask = masker.mask if masker else (lambda s: s)
        lines = "\n".join(f"- {mask(r[0][:80])}" for r in reversed(rows)) or "（没有找到你发给对方的文字消息）"
        tpl = (ROOT_DIR / "prompts" / "style_reply.md").read_text(encoding="utf-8")
        prompt = tpl.replace("{contact}", contact).replace("{samples}", lines).replace("{style}", _style_section(paths))
        messages = [{"role": "system", "content": prompt}, {"role": "user", "content": f"对方说：{mask(message)}"}]
        if masker:
            masker.save()
            conn.commit()
    finally:
        conn.close()
    return Answer(_stream(llm or LLMClient(cfg), messages, masker), [])
