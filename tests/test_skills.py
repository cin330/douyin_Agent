"""回答技能：加载、自定义覆盖、按问题挑选、接进问答（假模型，不联网）。"""
import time

import pytest

from core.agent import ask
from core.build import build
from core.config import AppConfig
from core.loader import import_paths
from core.skills import load_skills, render, select
from tests.fakes import FakeEmbedder, FakeLLM
from tests.fixtures.fake_chat import records, write_jsonl

BUILTIN = {"tone", "beyond_records", "empathy", "advice", "memories", "people", "small_talk"}


def _keys(skills):
    return {s.key for s in skills}


def test_builtin_skills_all_load(paths):
    errors: list[str] = []
    skills = load_skills(paths, errors)
    assert errors == []
    assert _keys(skills) == BUILTIN
    assert {s.key for s in skills if s.always} == {"tone", "beyond_records"}
    assert all(s.name and s.description and s.body.startswith("## ") for s in skills)
    assert [s.order for s in skills] == sorted(s.order for s in skills)


@pytest.mark.parametrize(("question", "extra"), [
    ("我们约过去哪里爬山", set()),
    ("你好", {"small_talk"}),
    ("好的谢谢！", {"small_talk"}),
    ("你是谁？", {"small_talk"}),
    ("你好，我和小王最近聊了什么", set()),  # 带着正经问题就不算闲聊
    ("最近心情不好，有点想小王了", {"empathy"}),
    ("小王生日快到了，送什么好", {"advice"}),
    ("还记得我和小王第一次聊天吗", {"memories"}),
    ("小王是个什么样的人", {"people"}),
    ("EMO 了", {"empathy"}),  # 不区分大小写
])
def test_select_by_question(paths, question, extra):
    picked = _keys(select(load_skills(paths), question))
    assert picked == {"tone", "beyond_records"} | extra


def test_small_talk_skips_search_and_regex_is_fast(paths):
    small = next(s for s in load_skills(paths) if s.key == "small_talk")
    assert small.search is False
    start = time.perf_counter()
    for ch in "哈嗯谢":
        assert not small.matches(ch * 5000 + "爬山")
    assert time.perf_counter() - start < 1  # 不能有灾难性回溯


def test_disabled_skills_are_skipped(paths):
    picked = select(load_skills(paths), "你好", disabled=["tone", "small_talk"])
    assert _keys(picked) == {"beyond_records"}
    assert "没有启用回答技能" in render([])


def test_custom_skill_overrides_and_adds(paths):
    paths.skills.mkdir(parents=True)
    # 记事本风格：带 BOM、CRLF 换行
    (paths.skills / "empathy.md").write_bytes(
        "﻿---\r\nname: 关掉共情\r\nenabled: false\r\ntriggers: [难过]\r\n---\r\n## 不用\r\n".encode()
    )
    (paths.skills / "food.md").write_text(
        "---\nname: 吃货模式\ndescription: 聊吃的\ntriggers: ['火锅', '(烧烤']\n---\n## 吃货模式\n多聊吃的。\n",
        encoding="utf-8",
    )
    (paths.skills / "_draft.md").write_text("还没写完", encoding="utf-8")  # 下划线开头的不算
    (paths.skills / "broken.md").write_text("---\nname: [坏掉\n---\n正文\n", encoding="utf-8")
    (paths.skills / "never.md").write_text("---\nname: 永远用不到\n---\n正文\n", encoding="utf-8")
    errors: list[str] = []
    skills = {s.key: s for s in load_skills(paths, errors)}
    assert skills["empathy"].custom and not skills["empathy"].enabled and skills["empathy"].name == "关掉共情"
    assert skills["food"].custom and "_draft" not in skills
    assert len(errors) == 2 and any("broken.md" in e for e in errors) and any("never.md" in e for e in errors)
    picked = _keys(select(list(skills.values()), "好难过，想吃(烧烤"))  # 非法正则按普通文字匹配
    assert "empathy" not in picked and "food" in picked


class _KwLLM(FakeLLM):
    def stream(self, messages, **kw):
        self.kw = kw
        yield from super().stream(messages, **kw)


@pytest.fixture
def built(paths, tmp_path):
    import_paths([write_jsonl(tmp_path / "xw.jsonl", records())], paths)
    cfg = AppConfig()
    cfg.llm.api_key = "sk-test"
    emb = FakeEmbedder()
    build(paths, cfg, llm=FakeLLM(), embedder=emb)
    return paths, cfg, emb


def test_ask_puts_skills_in_system_prompt(built):
    paths, cfg, emb = built
    llm = _KwLLM()
    ans = ask("我好难过，小王最近都不理我", paths=paths, cfg=cfg, llm=llm, embedder=emb)
    "".join(ans.stream)
    system = llm.calls[-1][0]["content"]
    assert "## 说人话" in system and "## 不只靠记录" in system and "## 先接住情绪" in system
    assert "## 出主意" not in system and "{skills}" not in system
    assert [s.key for s in ans.skills] == ["tone", "beyond_records", "empathy"]
    assert ans.sources and "不一定都相关" in llm.calls[-1][-1]["content"]
    assert llm.kw["temperature"] == cfg.answer.temperature


def test_small_talk_does_not_search(built):
    paths, cfg, emb = built
    llm = FakeLLM(answer="嗨～")
    ans = ask("你好呀", contacts=["小王"], paths=paths, cfg=cfg, llm=llm, embedder=emb)
    assert "".join(ans.stream) == "嗨～"
    assert ans.sources == [] and "没有翻聊天记录" in llm.calls[-1][-1]["content"]


def test_ask_respects_disabled_skills(built):
    paths, cfg, emb = built
    cfg.answer.disabled_skills = ["tone", "beyond_records", "small_talk"]
    llm = FakeLLM()
    ans = ask("你好", paths=paths, cfg=cfg, llm=llm, embedder=emb)
    "".join(ans.stream)
    assert ans.skills == [] and ans.sources  # 闲聊技能关了就照常检索
    assert "没有启用回答技能" in llm.calls[-1][0]["content"]
