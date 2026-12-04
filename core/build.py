"""建库：视频主题 → 切块 → 关键词索引 → 向量化。增量、可中断续跑。

- 块 ID 由内容算出，和库里对比：新的加、消失的删、没变的不动；
- 向量每批写完就提交，中途关掉程序下次接着算；
- 换了 Embedding 模型（meta.embedding_model 变了）会自动清空向量重算。
"""
from __future__ import annotations

import time
from collections.abc import Callable
from dataclasses import dataclass

from core import db
from core.chunker import build_chunks
from core.config import AppConfig, Paths, get_paths, load_config
from core.embedder import get_embedder
from core.index import KeywordStore, VectorStore
from core.textutil import add_words

Progress = Callable[[str, int, int], None]  # (阶段, 已完成, 总数)
EMBED_BATCH = 256


@dataclass
class BuildReport:
    chunks_total: int = 0
    chunks_added: int = 0
    chunks_removed: int = 0
    embedded: int = 0
    videos_classified: int = 0
    videos_no_title: int = 0
    videos_skipped_reason: str | None = None
    seconds: float = 0.0
    seconds_videos: float = 0.0  # 其中视频主题归类（调大模型）
    seconds_embed: float = 0.0   # 其中向量化

    def summary(self) -> str:
        lines = [
            f"✅ 建库完成（{self.seconds:.0f} 秒）：共 {self.chunks_total} 个聊天块，"
            f"新增 {self.chunks_added}，删除 {self.chunks_removed}，向量化 {self.embedded}"
        ]
        if self.seconds >= 10:  # 慢的时候说清楚时间花在哪
            lines.append(f"   其中视频主题归类 {self.seconds_videos:.0f} 秒，向量化 {self.seconds_embed:.0f} 秒")
        if self.videos_skipped_reason:
            lines.append(f"⚠️ 分享视频主题没有归类：{self.videos_skipped_reason}")
        elif self.videos_classified or self.videos_no_title:
            lines.append(
                f"分享视频主题：本次归类 {self.videos_classified} 个；{self.videos_no_title} 个没有标题，"
                "等采集时查视频详情再补"
            )
        return "\n".join(lines)


def build(
    paths: Paths | None = None,
    cfg: AppConfig | None = None,
    on_progress: Progress | None = None,
    rebuild: bool = False,
    classify_videos: bool = True,
    llm=None,
    embedder=None,
) -> BuildReport:
    started = time.time()
    paths = (paths or get_paths()).ensure()
    cfg = cfg or load_config(paths)
    embedder = embedder or get_embedder(cfg, paths)
    progress = on_progress or (lambda *_: None)
    report = BuildReport()
    conn = db.connect(paths)
    try:
        vectors, keywords = VectorStore(conn), KeywordStore(conn)
        if rebuild or db.get_meta(conn, "embedding_model") not in (None, embedder.model_id):
            vectors.clear()
            keywords.clear()
            conn.execute("DELETE FROM chunks")
            conn.commit()

        # 1. 分享视频主题（方案 A）：要在切块之前，块文本里要带上主题
        t = time.time()
        if classify_videos:
            if not cfg.llm_ready:
                report.videos_skipped_reason = "还没配置大模型 API Key（data/config.yaml 的 llm.api_key）"
            else:
                from core.llm import LLMClient, LLMError
                from core.video_topics import classify_pending

                try:
                    report.videos_classified, report.videos_no_title = classify_pending(
                        conn, llm or LLMClient(cfg), lambda d, t: progress("视频主题", d, t)
                    )
                except LLMError as e:
                    report.videos_skipped_reason = str(e)
        report.seconds_videos = time.time() - t

        # 2. 切块，和库里对比
        add_words(r[0] for r in conn.execute("SELECT name FROM conversations"))
        new = {c.id: c for c in build_chunks(conn, cfg.chunk, cfg.privacy.include_groups)}
        old = {r[0] for r in conn.execute("SELECT id FROM chunks")}
        removed, added = old - new.keys(), [new[i] for i in new.keys() - old]
        conn.executemany("DELETE FROM chunks WHERE id = ?", [(i,) for i in removed])
        vectors.delete(removed)
        keywords.delete(removed)
        conn.executemany(
            "INSERT INTO chunks (id, conv_id, contact, is_group, start_ts, end_ts, msg_count, text) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            [(c.id, c.conv_id, c.contact, int(c.is_group), c.start_ts, c.end_ts, c.msg_count, c.text) for c in added],
        )
        keywords.upsert([(c.id, c.text) for c in added])
        conn.commit()
        report.chunks_total, report.chunks_added, report.chunks_removed = len(new), len(added), len(removed)

        # 3. 向量化：所有还没有向量的块（包括上次中断没算完的）。
        # 按长度排序，每批长短相近，本地模型少算补齐的空位（见 LocalEmbedder.embed_documents）
        todo = conn.execute(
            "SELECT id, text FROM chunks WHERE id NOT IN (SELECT chunk_id FROM chunk_vectors) "
            "ORDER BY length(text), id"
        ).fetchall()
        t = time.time()
        masker = None
        if embedder.remote and cfg.privacy.masking:
            from core.masking import Masker

            masker = Masker(conn)
        for i in range(0, len(todo), EMBED_BATCH):
            batch = todo[i : i + EMBED_BATCH]
            texts = [masker.mask(r["text"]) if masker else r["text"] for r in batch]
            vectors.upsert([r["id"] for r in batch], embedder.embed_documents(texts))
            if masker:
                masker.save()
            db.set_meta(conn, "embedding_model", embedder.model_id)
            conn.commit()
            report.embedded += len(batch)
            progress("向量化", report.embedded, len(todo))
        if not todo:
            db.set_meta(conn, "embedding_model", embedder.model_id)
        report.seconds_embed = time.time() - t

        # 4. 统计卡片：问答时给模型的「整体」数字
        from core.stats import compute, stats_card

        db.set_meta(conn, "stats_card", stats_card(compute(conn, include_groups=cfg.privacy.include_groups)))
        db.set_meta(conn, "built_at", str(int(time.time())))
        conn.commit()
    finally:
        conn.close()
    report.seconds = time.time() - started
    return report
