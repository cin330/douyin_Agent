"""Phase 2：切块、建库（增量）、检索、视频主题、问答。全部用假模型，不联网。"""
import json

import pytest

from core import db
from core.agent import ask
from core.build import build
from core.chunker import build_chunks
from core.config import AppConfig, ChunkConfig
from core.llm import LLMError
from core.loader import import_paths
from tests.fakes import FakeEmbedder, FakeLLM
from tests.fixtures.fake_chat import records, write_jsonl

HOUR = 3600
CHAT = [
    # 第 1 段：约爬山
    (False, 0, 0, "周末一起去爬山吗？", {}),
    (True, 30, 0, "好啊去哪", {}),
    (False, 60, 5, "[捂脸]", {}),
    (False, 61, 5, "[捂脸]", {}),
    (False, 62, 5, "[捂脸]", {}),
    (False, 120, 0, "[语音 3秒] 去香山吧，人少一点，电话 13812345678", {}),
    (True, 150, 24, "[分享视频] 香山爬山攻略 #徒步 | @户外君 | https://www.douyin.com/video/42", {}),
    # 第 2 段（隔了 5 小时）：猫
    (False, 5 * HOUR, 24, "[分享视频] 这只猫太胖了 #萌宠 | @猫咪日记 | https://www.douyin.com/video/43", {}),
    (True, 5 * HOUR + 30, 0, "哈哈哈好可爱，我也想养猫", {}),
    # 第 3 段（隔了一天）：考试
    (False, 30 * HOUR, 0, "下周三考试复习了吗", {}),
    (True, 30 * HOUR + 60, 0, "还没，完蛋了", {}),
]


@pytest.fixture
def chat(paths, tmp_path):
    import_paths([write_jsonl(tmp_path / "xw.jsonl", records(messages=CHAT))], paths)
    return paths


def _cfg(**chunk):
    cfg = AppConfig()
    cfg.llm.api_key = "sk-test"
    for k, v in chunk.items():
        setattr(cfg.chunk, k, v)
    return cfg


# ---------- 切块 ----------

def test_chunks_split_by_gap_and_compress_emoji(chat):
    with db.session(chat) as conn:
        chunks = list(build_chunks(conn, ChunkConfig()))
    assert len(chunks) == 3
    first = chunks[0].text
    assert first.startswith("[与「小王」的私聊 | 2024-03-01 ")
    assert "小王: [捂脸]×3" in first and first.count("[捂脸]") == 1
    assert "我: 好啊去哪" in first and "[语音] 去香山吧" in first
    assert chunks[0].msg_count == 7
    assert "我也想养猫" in chunks[1].text and "考试" in chunks[2].text


def test_long_session_packs_with_overlap(chat):
    with db.session(chat) as conn:
        chunks = list(build_chunks(conn, ChunkConfig(gap_minutes=10_000, max_chars=120, overlap_messages=1)))
    assert len(chunks) > 1
    for a, b in zip(chunks, chunks[1:], strict=False):
        last_line = a.text.splitlines()[-1]
        assert last_line in b.text  # 下一块带上前一块的最后一条


def test_groups_excluded_by_default(paths, tmp_path):
    recs = records(messages=CHAT[:2])
    recs[0]["meta"]["type"] = "group"
    recs[0]["meta"]["name"] = "爬山群"
    import_paths([write_jsonl(tmp_path / "g.jsonl", recs)], paths)
    with db.session(paths) as conn:
        assert list(build_chunks(conn, ChunkConfig())) == []
        chunks = list(build_chunks(conn, ChunkConfig(), include_groups=True))
    assert chunks and chunks[0].text.startswith("[群聊「爬山群」")


# ---------- 建库 ----------

def test_build_classifies_videos_then_chunks_with_topic(chat):
    llm, emb = FakeLLM(), FakeEmbedder()
    report = build(chat, _cfg(), llm=llm, embedder=emb)
    assert report.videos_classified == 2 and report.chunks_total == 3 and report.embedded == 3
    with db.session(chat) as conn:
        topics = dict(conn.execute("SELECT item_id, topic FROM shared_videos").fetchall())
        text = conn.execute("SELECT text FROM chunks WHERE text LIKE '%香山爬山攻略%'").fetchone()[0]
        n_vec = conn.execute("SELECT COUNT(*) FROM chunk_vectors").fetchone()[0]
        n_fts = conn.execute("SELECT COUNT(*) FROM chunks_fts").fetchone()[0]
    assert topics == {"42": "旅行户外", "43": "萌宠"}
    assert "（主题：旅行户外·徒步）" in text
    assert n_vec == n_fts == 3


def test_build_is_incremental(chat, tmp_path):
    emb = FakeEmbedder()
    build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    again = build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    assert again.chunks_added == again.chunks_removed == again.embedded == again.videos_classified == 0
    # 新增一条消息：只影响最后一段
    more = [*CHAT, (False, 30 * HOUR + 120, 0, "那一起复习吧", {})]
    import_paths([write_jsonl(tmp_path / "xw.jsonl", records(messages=more))], chat)
    third = build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    assert (third.chunks_added, third.chunks_removed, third.embedded) == (1, 1, 1)


def test_build_without_key_still_builds_index(chat):
    cfg = AppConfig()  # 没有 Key
    report = build(chat, cfg, embedder=FakeEmbedder())
    assert report.chunks_total == 3 and "API Key" in report.videos_skipped_reason


def test_build_survives_llm_failure(chat):
    report = build(chat, _cfg(), llm=FakeLLM(fail=LLMError("API Key 不对")), embedder=FakeEmbedder())
    assert report.chunks_total == 3 and report.videos_skipped_reason == "API Key 不对"


def test_build_resumes_after_interruption(chat):
    emb = FakeEmbedder()
    build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    with db.session(chat) as conn:
        conn.execute("DELETE FROM chunk_vectors WHERE rowid IN (SELECT rowid FROM chunk_vectors LIMIT 2)")
    report = build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    assert report.embedded == 2


def test_changing_embedding_model_rebuilds(chat):
    build(chat, _cfg(), llm=FakeLLM(), embedder=FakeEmbedder())
    other = FakeEmbedder()
    other.model_id = "fake:other"
    report = build(chat, _cfg(), llm=FakeLLM(), embedder=other)
    assert report.embedded == 3


def test_remote_embedder_gets_masked_text(chat):
    emb = FakeEmbedder(remote=True)
    build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    assert not any("13812345678" in t for t in emb.seen)
    assert any("[手机号1]" in t for t in emb.seen)


def test_video_topic_falls_back_to_other(chat):
    llm = FakeLLM(topic_rules={})  # 返回不在固定分类里的主题
    build(chat, _cfg(), llm=llm, embedder=FakeEmbedder())
    with db.session(chat) as conn:
        assert {r[0] for r in conn.execute("SELECT topic FROM shared_videos")} == {"其他"}


# ---------- 检索 ----------

def test_search_finds_and_filters(chat):
    from core.retriever import resolve_contacts, search

    emb = FakeEmbedder()
    cfg = _cfg()
    build(chat, cfg, llm=FakeLLM(), embedder=emb)
    with db.session(chat) as conn:
        hits = search(conn, emb, "爬山去哪", cfg.retrieval, k=1)
        assert hits and "香山" in hits[0].text
        assert resolve_contacts(conn, ["小王"]) and resolve_contacts(conn, ["王"]) and not resolve_contacts(conn, ["不存在"])
        late = search(conn, emb, "爬山", cfg.retrieval, since=1709298000 + 20 * HOUR)
        assert late and all("考试" in h.text for h in late)
        assert search(conn, emb, "爬山", cfg.retrieval, conv_ids=[]) == []


# ---------- 问答 ----------

def test_ask_masks_prompt_and_unmasks_answer(chat):
    emb = FakeEmbedder()
    build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    llm = FakeLLM(answer="他说的电话是 [手机号1]，你们约了去香山 [1]")
    ans = ask("小王的电话是多少", paths=chat, cfg=_cfg(), llm=llm, embedder=emb)
    text = "".join(ans.stream)
    assert text == "他说的电话是 13812345678，你们约了去香山 [1]"
    prompt = json.dumps(llm.calls[-1], ensure_ascii=False)
    assert "13812345678" not in prompt and "[手机号1]" in prompt
    assert "【片段 1】" in prompt and ans.sources


def test_ask_unknown_contact_falls_back(chat):
    emb = FakeEmbedder()
    build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    ans = ask("爬山", contacts=["查无此人"], paths=chat, cfg=_cfg(), llm=FakeLLM(), embedder=emb)
    assert "没有找到联系人" in ans.note and ans.sources
    "".join(ans.stream)


def test_ask_includes_profile_when_present(chat):
    emb = FakeEmbedder()
    build(chat, _cfg(), llm=FakeLLM(), embedder=emb)
    chat.profile.write_text("## 兴趣\n爱爬山", encoding="utf-8")
    llm = FakeLLM()
    "".join(ask("我喜欢什么", paths=chat, cfg=_cfg(), llm=llm, embedder=emb).stream)
    assert "爱爬山" in llm.calls[-1][0]["content"]


def test_overview_question_adds_recent_chunks(chat):
    from core.retriever import wants_overview

    assert wants_overview("我和小王最近在聊什么") and not wants_overview("小王的电话是多少")
    emb = FakeEmbedder()
    cfg = _cfg()
    cfg.retrieval.final_k = 1
    build(chat, cfg, llm=FakeLLM(), embedder=emb)
    ans = ask("最近聊了什么", contacts=["小王"], paths=chat, cfg=cfg, llm=FakeLLM(), embedder=emb)
    "".join(ans.stream)
    assert any("考试" in h.text for h in ans.sources)  # 最新的一段一定在里面
    assert len(ans.sources) >= 2


def test_local_embedder_sorts_by_length_and_keeps_order(paths):
    """本地模型按长度排序分批（少算补齐的空位），返回的向量要和输入顺序一一对应。"""
    from core.embedder import LocalEmbedder

    class _Model:  # 假模型：向量第一维是文本长度，记下每次收到的文本
        def __init__(self):
            self.seen: list[str] = []

        def embed(self, texts, batch_size):
            self.seen.extend(texts)
            return [[float(len(t)), 1.0] for t in texts]

    emb = LocalEmbedder(AppConfig(), paths)
    emb.batch_size = 2  # 每 8 条调一次模型，跨越多次调用
    emb._model = _Model()
    texts = ["x" * n for n in (9, 3, 15, 1, 12, 7, 2, 20, 5, 11, 4)]
    progress = []
    vecs = emb.embed_documents(texts, on_progress=lambda d, t: progress.append((d, t)))
    assert [v[0] for v in vecs] == [len(t) for t in texts]
    assert [len(t) for t in emb._model.seen] == sorted(len(t) for t in texts)
    assert progress[-1] == (len(texts), len(texts))
    assert emb.embed_documents([]).shape == (0, 0)


def test_video_batch_size_balances_rounds():
    from core.video_topics import MAX_BATCH, batch_size

    # 377 个、并发 8：两轮发完，每批平均 24 个（原来固定 40 个一批也要两轮，但每批回复更长）
    assert batch_size(377, 8) == 24
    # 少量新视频：一轮发完，每批不少于 10 个，不会拆成一堆很小的请求
    assert batch_size(30, 8) == 10
    # 很多视频：每批封顶 40 个
    assert batch_size(10_000, 8) == MAX_BATCH
    # 并发 1（或配错成 0）：50 个分两批，每批 25 个，不是 40 + 10
    assert batch_size(50, 0) == batch_size(50, 1) == 25
    assert batch_size(0, 8) >= 1


def test_build_summary_shows_slow_stages():
    from core.build import BuildReport

    slow = BuildReport(seconds=40, seconds_videos=25, seconds_embed=12).summary()
    assert "其中视频主题归类 25 秒，向量化 12 秒" in slow
    assert "其中" not in BuildReport(seconds=3).summary()
