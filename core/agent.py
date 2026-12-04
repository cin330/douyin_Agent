"""问答（PLAN 6.5）：挑回答技能 → 检索相关片段 → 脱敏 → 交给大模型 → 流式输出（占位符在本机还原）+ 出处。

回答技能（core/skills.py，prompts/skills/）约束语气和资料的用法：聊天片段只是参考，
记录之外的常识、建议可以由模型自己补；闲聊这类技能会让这次提问不翻聊天记录。"""
from __future__ import annotations

import re
from collections.abc import Iterator
from dataclasses import dataclass, field

from core import db
from core.config import ROOT_DIR, AppConfig, Paths, get_paths, load_config
from core.embedder import get_embedder
from core.llm import LLMClient
from core.masking import Masker, StreamUnmasker
from core.retriever import Hit, fetch, recent, resolve_contacts, search, wants_overview
from core.skills import Skill, load_skills, render, select

NO_PROFILE = "（还没有生成画像）"


@dataclass
class Answer:
    stream: Iterator[str]
    sources: list[Hit] = field(default_factory=list)
    note: str | None = None  # 给用户的提示，比如「指定的联系人不存在」
    skills: list[Skill] = field(default_factory=list)  # 这次用到的回答技能


def _system_prompt(paths: Paths, conn, skills: list[Skill]) -> str:
    tpl = (ROOT_DIR / "prompts" / "answer_system.md").read_text(encoding="utf-8")
    try:
        profile = paths.profile.read_text(encoding="utf-8").strip() or NO_PROFILE
    except FileNotFoundError:
        profile = NO_PROFILE
    stats = db.get_meta(conn, "stats_card") or "（还没有统计数据，运行一次建库即可生成）"
    # 技能先替换：画像和统计卡片里万一出现 {skills} 字样也不会被误替换
    return tpl.replace("{skills}", render(skills)).replace("{profile}", profile).replace("{stats}", stats)


_CITE_RE = re.compile(r"\[\d+\]")  # [3] 这种片段编号；[手机号1] 这类占位符不受影响


CARRY_LIMIT = 4  # 追问时最多带上上一轮引用过的几个片段


def cited_chunks(answer: str, chunk_ids: list[str], limit: int = CARRY_LIMIT) -> list[str]:
    """上一轮回答里引用过的片段（按 [n] 编号对回块 ID），按引用顺序去重。"""
    out: list[str] = []
    for m in _CITE_RE.finditer(answer):
        n = int(m.group()[1:-1])
        if 1 <= n <= len(chunk_ids) and chunk_ids[n - 1] not in out:
            out.append(chunk_ids[n - 1])
    return out[:limit]


def trim_history(history: list[tuple[str, str]] | None, turns: int, max_chars: int) -> list[tuple[str, str]]:
    """最近 turns 轮，总字数超过 max_chars 就从最早的丢起；最近一轮总会保留（回答太长就截掉后面）。

    回答里的 [3] 指的是当时那一轮的片段，和这一轮的编号对不上，去掉免得模型张冠李戴。
    """
    kept: list[tuple[str, str]] = []
    total = 0
    for q, a in reversed((history or [])[-turns:] if turns > 0 else []):
        a = _CITE_RE.sub("", a)
        size = len(q) + len(a)
        if kept and total + size > max_chars:
            break
        if not kept and size > max_chars:
            a = a[: max(0, max_chars - len(q) - 2)] + "……"
        kept.append((q, a))
        total += size
    return kept[::-1]


def build_messages(
    question: str, hits: list[Hit], system: str, masker: Masker | None, history: list[tuple[str, str]] | None = None,
    searched: bool = True,
) -> list[dict]:
    """history 应该已经用 trim_history 裁好。"""
    mask = masker.mask if masker else (lambda s: s)
    if hits:
        context = "\n\n".join(f"【片段 {i}】\n{mask(h.text)}" for i, h in enumerate(hits, 1))
    elif searched:
        context = "（没有检索到相关片段）"
    else:
        context = "（这句是闲聊，没有翻聊天记录）"
    user = f"## 聊天片段（检索系统按问题自动找的，不一定都相关）\n{context}\n\n## 问题\n{mask(question)}"
    turns = []
    for q, a in history or []:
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
    last_sources: list[str] | None = None,
) -> Answer:
    """history 是之前的 (问题, 回答)；last_sources 是上一轮回答的片段块 ID（按编号顺序），
    追问「她当时怎么回的」时，上一轮引用过的片段会再带上，不用指望检索重新找到。"""
    paths = paths or get_paths()
    cfg = cfg or load_config(paths)
    embedder = embedder or get_embedder(cfg, paths)
    conn = db.connect(paths)
    try:
        skills = select(load_skills(paths), question, cfg.answer.disabled_skills)
        searched = all(s.search for s in skills)  # 闲聊之类的技能说不用翻记录，就不检索
        conv_ids = resolve_contacts(conn, contacts) if contacts else None
        note = None
        if contacts and not conv_ids:
            note = f"没有找到联系人「{'、'.join(contacts)}」，已改为在全部聊天里查找"
            conv_ids = None
        carry = cited_chunks(history[-1][1], last_sources) if history and last_sources else []
        history = trim_history(history, cfg.answer.history_turns, cfg.answer.history_chars)
        context = history[-1][0] if history else None  # 上一个问题，帮追问找回话题
        hits = (search(conn, embedder, question, cfg.retrieval, conv_ids, since, until, context=context)
                if searched else [])
        if searched and carry:
            seen = {h.chunk_id for h in hits}
            extra = fetch(conn, [c for c in carry if c not in seen], conv_ids, since, until)
            hits = sorted(hits + extra, key=lambda h: h.start_ts)
        # 「最近聊了什么」类问题，且限定了联系人或时间：再补上范围内最近的几段聊天
        if searched and wants_overview(question) and (conv_ids is not None or since is not None or until is not None):
            seen = {h.chunk_id for h in hits}
            extra = [h for h in recent(conn, conv_ids, since, until, cfg.retrieval.final_k) if h.chunk_id not in seen]
            hits = sorted(hits + extra, key=lambda h: h.start_ts)
        masker = Masker(conn) if cfg.privacy.masking else None
        messages = build_messages(question, hits, _system_prompt(paths, conn, skills), masker, history, searched)
        if masker:
            masker.save()
            conn.commit()
    finally:
        conn.close()

    return Answer(_stream(llm or LLMClient(cfg), messages, masker, cfg.answer.temperature), hits, note, skills)


def _stream(llm: LLMClient, messages: list[dict], masker: Masker | None, temperature: float) -> Iterator[str]:
    unmasker = StreamUnmasker(masker)
    for delta in llm.stream(messages, temperature=temperature):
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
    return Answer(_stream(llm or LLMClient(cfg), messages, masker, cfg.answer.temperature), [])
