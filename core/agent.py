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


def build_messages(question: str, hits: list[Hit], system: str, masker: Masker | None) -> list[dict]:
    mask = masker.mask if masker else (lambda s: s)
    if hits:
        context = "\n\n".join(f"【片段 {i}】\n{mask(h.text)}" for i, h in enumerate(hits, 1))
    else:
        context = "（没有检索到相关片段）"
    user = f"## 相关聊天片段\n{context}\n\n## 问题\n{mask(question)}"
    return [{"role": "system", "content": system}, {"role": "user", "content": user}]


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
        messages = build_messages(question, hits, _system_prompt(paths, conn), masker)
        if masker:
            masker.save()
            conn.commit()
    finally:
        conn.close()

    llm = llm or LLMClient(cfg)

    def stream() -> Iterator[str]:
        unmasker = StreamUnmasker(masker)
        for delta in llm.stream(messages):
            out = unmasker.feed(delta)
            if out:
                yield out
        rest = unmasker.flush()
        if rest:
            yield rest

    return Answer(stream(), hits, note)
