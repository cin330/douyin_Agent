"""Phase 3：统计指标的精确定义、图表、年度报告、个人画像。全部用假数据和假模型。"""
import re
import xml.etree.ElementTree as ET
from datetime import datetime

import pytest

from core import charts, db
from core.config import AppConfig
from core.loader import import_paths
from core.profiler import MANUAL_HEADER, build_profile, estimate
from core.report import narrative, render
from core.stats import compute, stats_card, year_range
from tests.fakes import FakeLLM
from tests.fixtures.fake_chat import records, write_jsonl

BASE = int(datetime(2024, 3, 1, 21, 0).timestamp())  # 本地时间，测试与时区无关
H = 3600
D = 24 * H
MSGS = [
    (False, 0, 0, "周末一起去爬山吗？电话 13812345678", {}),       # 对方开启话题
    (True, 30, 0, "好啊[憨笑]去哪爬山", {}),                      # 我回复：30 秒
    (False, 90, 0, "香山", {}),                                   # 对方回复：60 秒
    (True, 7 * H, 5, "[捂脸][捂脸]", {}),                          # 沉默 7 小时 → 我开启话题（凌晨 4 点）
    (True, 7 * H + 10, 0, "[表情]", {}),
    (False, 7 * H + 10 + H, 0, "好的", {}),                       # 对方回复：3600 秒
    (True, D + 60, 24, "[分享视频] 香山攻略 #徒步 | @户外君 | https://www.douyin.com/video/42", {}),
    (False, 2 * D, 0, "明天见", {}),                               # 连续第 3 天
]


@pytest.fixture
def chat(paths, tmp_path):
    import_paths([write_jsonl(tmp_path / "xw.jsonl", records(messages=MSGS, base_ts=BASE))], paths)
    old = [(True, 0, 0, "去年的消息", {})]
    import_paths([write_jsonl(tmp_path / "old.jsonl", records(
        contact="老朋友", contact_id="3003", conv_id="c-old", messages=old, base_ts=BASE - 400 * D))], paths)
    with db.session(paths) as conn:
        conn.execute("UPDATE shared_videos SET topic = '旅行户外' WHERE item_id = '42'")
    return paths


def _stats(paths, **kw):
    with db.session(paths) as conn:
        return compute(conn, **kw)


# ---------- 统计 ----------

def test_reply_and_initiation_definitions(chat):
    s = _stats(chat, year=2024)
    c = s["contacts"][0]
    assert c["name"] == "小王" and c["messages"] == 8 and c["mine"] == 4
    assert c["my_reply_median"] == 30                       # 只有一次回复：30 秒
    assert c["their_reply_median"] == (60 + 3600) // 2      # 两次：60 秒和 1 小时
    # 我：凌晨那次 + 隔天的分享；对方：第一条 + 第三天的「明天见」（距上一条约 24 小时）
    assert (c["my_starts"], c["their_starts"]) == (2, 2)
    assert c["longest_streak"] == 3


def test_totals_emoji_words_topics(chat):
    s = _stats(chat, year=2024)
    t = s["totals"]
    assert (t["messages"], t["contacts"], t["shares"], t["videos"], t["active_days"]) == (8, 1, 1, 1, 3)
    assert dict(s["emoji_top"]) == {"[捂脸]": 2, "[憨笑]": 1}
    assert s["emoji_generic"] == 1                          # [表情] 单独计数，不进排行
    assert "爬山" in dict(s["words_top"])
    assert s["share_topics"] == [{"topic": "旅行户外", "sent": 1, "received": 0}]
    assert s["latest_night"]["time"] == "04:00"
    # 21:00 + 7 小时已是第二天凌晨：3 月 2 日有 04:00、04:00、05:00、21:01 四条
    assert s["busiest_day"]["count"] == 4 and s["busiest_day"]["contact"] == "小王"
    assert sum(s["hours"]) == 8 and sum(map(sum, s["heatmap"])) == 8


def test_year_filter_and_all_time(chat):
    assert _stats(chat, year=2024)["totals"]["contacts"] == 1
    assert _stats(chat)["totals"]["contacts"] == 2
    since, until = year_range(2024)
    assert datetime.fromtimestamp(since).strftime("%m-%d %H:%M") == "01-01 00:00"
    assert datetime.fromtimestamp(until).strftime("%m-%d %H:%M") == "12-31 23:59"


def test_stats_card_mentions_key_facts(chat):
    card = stats_card(_stats(chat))
    assert "小王：8 条" in card and "旅行户外 1" in card and "[捂脸] 2" in card


def test_empty_stats():
    import sqlite3

    from core.db import SCHEMA

    conn = sqlite3.connect(":memory:")
    conn.row_factory = sqlite3.Row
    conn.executescript(SCHEMA)
    s = compute(conn)
    assert s["totals"]["messages"] == 0 and s["busiest_day"] is None
    assert stats_card(s) == "（还没有聊天数据）"


# ---------- 图表 ----------

def _svgs(html: str) -> list[ET.Element]:
    return [ET.fromstring(m) for m in re.findall(r"<svg.*?</svg>", html, flags=re.S)]


def test_charts_are_well_formed_and_escaped():
    evil = '<script>alert("x")</script>'
    parts = [
        charts.hbar("排行", [(evil, 10), ("小王", 3)]),
        charts.grouped_hbar("主题", ["美食", evil], [("我发出", [3, 0]), ("我收到", [1, 7])]),
        charts.stacked_columns("每月", ["1月", "2月"], [("我", [5, 0]), ("对方", [3, 2])]),
        charts.heatmap("热力", ["周一", "周二"], ["0点", "1点"], [[0, 5], [10, 1]]),
        charts.stat_tiles([(evil, "1", None)]),
    ]
    for html in parts:
        assert "<script>" not in html
        for svg in _svgs(html):
            assert svg.tag.endswith("svg")
    assert len(_svgs("".join(parts))) == 4


def test_nice_scale_gives_round_ticks():
    for vmax in (1, 3, 62, 237, 5653, 11380):
        top, step, n = charts.nice_scale(vmax)
        assert top >= vmax and n <= 6 and step == int(step) and top == step * n


def test_empty_charts_do_not_crash():
    assert "暂无数据" in charts.hbar("空", [])
    assert "暂无数据" in charts.stacked_columns("空", [], [])


# ---------- 年度报告 ----------

def test_report_without_ai_has_no_raw_messages(chat):
    s = _stats(chat, year=2024)
    html = render(s)
    assert html.startswith("<!doctype html>") and "我的抖音私信报告 · 2024 年" in html
    assert html.count("<svg") >= 4 and "查看数据表" in html
    assert "周末一起去爬山吗" not in html and "13812345678" not in html  # 不含聊天原文


def test_report_narrative_only_sends_stats(chat):
    s = _stats(chat, year=2024)
    llm = FakeLLM()
    story = narrative(s, AppConfig(), llm=llm)
    assert story.startswith("这是一段年度寄语")
    sent = llm.calls[-1][-1]["content"]
    assert "小王" in sent and "周末一起去爬山吗" not in sent
    assert "<p>第二段。</p>" in render(s, story)


# ---------- 个人画像 ----------

def _cfg():
    cfg = AppConfig()
    cfg.llm.api_key = "sk-test"
    return cfg


def test_profile_builds_and_masks(chat):
    llm = FakeLLM()
    result = build_profile(chat, _cfg(), llm=llm)
    text = chat.profile.read_text(encoding="utf-8")
    assert text.startswith("# AI 眼中的你") and "## 基本信息" in text and MANUAL_HEADER in text
    assert result["windows_new"] == 2 and result["contacts"] == 2
    sent = str(llm.calls)
    assert "13812345678" not in sent and "[手机号1]" in sent


def test_profile_reuses_cache_and_keeps_manual_section(chat):
    build_profile(chat, _cfg(), llm=FakeLLM())
    with open(chat.profile, "a", encoding="utf-8") as f:
        f.write("我其实在读研究生。\n")
    llm = FakeLLM()
    result = build_profile(chat, _cfg(), llm=llm)
    assert result["windows_new"] == 0 and len(llm.calls) == 1  # 只剩最后汇总这一次
    assert "我其实在读研究生。" in chat.profile.read_text(encoding="utf-8")


def test_profile_estimate(chat):
    plan = estimate(chat, _cfg())
    assert len(plan.contacts) == 2 and len(plan.todo) == 2
    assert "需要提炼 2 段" in plan.summary()
