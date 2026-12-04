"""分享视频主题归类（PLAN 6.9 方案 A）：把标题分批交给大模型，归到固定分类 + 自由标签。

只处理有标题、还没归类的视频；没标题的留给采集时查视频详情（方案 B）。
标题是视频作者公开发布的文案，不含聊天内容，所以不做脱敏。
"""
from __future__ import annotations

import json
import math
import sqlite3
from collections.abc import Callable

from core.config import ROOT_DIR
from core.llm import LLMClient, LLMError

TOPICS = (
    "美食", "旅行户外", "搞笑娱乐", "影视综艺", "音乐舞蹈", "游戏", "科技数码", "知识教育", "情感生活",
    "时尚美妆", "运动健身", "萌宠", "母婴亲子", "汽车", "财经职场", "新闻时事", "动漫二次元", "其他",
)
MAX_BATCH = 40  # 一次最多交给模型的标题数：再多回复太长，一个出错整批白费
MIN_BATCH = 10


def batch_size(total: int, concurrency: int) -> int:
    """每批几个标题。耗时主要看模型要写多长的回复：在同样的轮数里把标题平均分给每个并发，
    每批越小，一轮越快。例如 377 个、并发 8：分 16 批每批 24 个，两轮发完（原来 40 个一批要 10 批、两轮）。"""
    concurrency = max(1, concurrency)
    rounds = max(1, math.ceil(total / (MAX_BATCH * concurrency)))
    return max(MIN_BATCH, min(MAX_BATCH, math.ceil(total / (rounds * concurrency))))


def _system_prompt() -> str:
    tpl = (ROOT_DIR / "prompts" / "video_topics.md").read_text(encoding="utf-8")
    return tpl.format(topics="、".join(TOPICS))


def _classify_batch(llm: LLMClient, batch: list[sqlite3.Row]) -> dict[str, tuple[str, list[str]]]:
    lines = []
    for i, r in enumerate(batch, 1):
        tags = " ".join(f"#{t}" for t in json.loads(r["hashtags"] or "[]"))
        lines.append(f"{i}. {r['title'][:120]}" + (f"  话题：{tags}" if tags and tags not in r["title"] else ""))
    data = llm.chat_json(
        [{"role": "system", "content": _system_prompt()}, {"role": "user", "content": "\n".join(lines)}],
        temperature=0,
    )
    out: dict[str, tuple[str, list[str]]] = {}
    for item in data.get("items") or []:
        try:
            idx = int(item.get("i")) - 1
        except (TypeError, ValueError):
            continue
        if not 0 <= idx < len(batch):
            continue
        topic = item.get("topic") if item.get("topic") in TOPICS else "其他"
        tags = [str(t).strip()[:8] for t in (item.get("tags") or []) if isinstance(t, str | int) and str(t).strip()]
        out[batch[idx]["item_id"]] = (topic, tags[:3])
    return out


def classify_pending(
    conn: sqlite3.Connection, llm: LLMClient, on_progress: Callable[[int, int], None] | None = None
) -> tuple[int, int]:
    """返回 (这次归类了几个, 因为没标题而跳过几个)。单批失败只影响这一批，下次建库会重试。"""
    rows = conn.execute(
        "SELECT item_id, title, hashtags FROM shared_videos WHERE topic IS NULL AND title != '' ORDER BY first_seen"
    ).fetchall()
    no_title = conn.execute("SELECT COUNT(*) FROM shared_videos WHERE topic IS NULL AND title = ''").fetchone()[0]
    size = batch_size(len(rows), llm.cfg.max_concurrency)
    batches = [rows[i : i + size] for i in range(0, len(rows), size)]
    done = 0
    errors: list[str] = []

    def run(batch):
        try:
            return _classify_batch(llm, batch)
        except LLMError as e:
            errors.append(str(e))
            return {}

    # 每完成一组并发就写库，中途中断也不浪费已经花的钱
    group = max(1, llm.cfg.max_concurrency)
    for g in range(0, len(batches), group):
        for result in llm.map(run, batches[g : g + group]):
            conn.executemany(
                "UPDATE shared_videos SET topic = ?, tags = ? WHERE item_id = ?",
                [(t, json.dumps(tags, ensure_ascii=False), vid) for vid, (t, tags) in result.items()],
            )
            done += len(result)
        conn.commit()
        if on_progress:
            on_progress(min((g + group) * size, len(rows)), len(rows))
        if errors and not done:
            raise LLMError(errors[0])  # 第一组就全失败（比如 Key 不对），没必要继续
    return done, no_title
