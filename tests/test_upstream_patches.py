"""本项目对上游采集器打的补丁（见 core/collector/upstream/UPSTREAM.md）：用假页面代替浏览器，不联网。

- 已登录时不打开抖音首页
- 私聊 short_id 缓存：有效就跳过「清缓存 → 重载页面」，失效自动重新获取
- 增量采集：没有新消息时只拉 4 页就停
- 会话过滤接受昵称列表（群聊名带逗号）
- 默认不下载语音音频；要采的会话找齐了就不再滚动会话列表
"""
import asyncio
import importlib
import json
import sys

import pytest

from core.config import ROOT_DIR

UPSTREAM_DIR = ROOT_DIR / "core" / "collector" / "upstream"
UPSTREAM_PACKAGES = ("common", "extractor", "backend")
CONV_ID = "0:1:1001:2002"
BASE_TS = 1709298000

# 上游用了 datetime.utcfromtimestamp（3.12 起弃用），每条消息一个警告
pytestmark = pytest.mark.filterwarnings("ignore::DeprecationWarning")


def _upstream_modules():
    return {k: v for k, v in sys.modules.items() if k.split(".")[0] in UPSTREAM_PACKAGES}


@pytest.fixture
def ws(tmp_path, monkeypatch):
    """在临时数据目录下重新导入上游 web_scraper（上游在 import 时读取数据目录）。"""
    monkeypatch.setenv("DOUYIN_COLLECTOR_DATA_DIR", str(tmp_path))
    monkeypatch.syspath_prepend(str(UPSTREAM_DIR))
    saved = _upstream_modules()
    for k in saved:
        del sys.modules[k]
    mod = importlib.import_module("extractor.web_scraper")
    yield mod
    for k in _upstream_modules():
        del sys.modules[k]
    sys.modules.update(saved)


def _msg(i: int, conv_id: str = CONV_ID) -> dict:
    ts = BASE_TS + i * 60
    return {
        "conv_id": conv_id,
        "server_id": str((ts << 32) + i),
        "created_at_us": str(ts * 1_000_000),
        "sender_uid": "2002",
        "content_json": json.dumps({"aweType": 700, "text": f"第{i}条"}, ensure_ascii=False),
    }


class FakePage:
    """只实现采集用到的 page.evaluate(fetchBatch) 和 goto；消息按从新到旧分页，每页 50 条。"""

    def __init__(self, msgs: list[dict], http_status_from_batch: int | None = None):
        self.msgs = msgs  # 从新到旧
        self.batch_calls: list[int] = []  # 每次 fetchBatch 的 maxPages
        self.gotos: list[str] = []
        self.http_status_from_batch = http_status_from_batch  # 从第几批（0 起）开始返回 HTTP 429

    async def evaluate(self, script, arg=None):
        if "__imApi.fetchBatch(" not in script:  # 注入工具函数等其它脚本
            return None
        _conv, _cursor, ts, max_pages = arg
        self.batch_calls.append(max_pages)
        if self.http_status_from_batch is not None and len(self.batch_calls) > self.http_status_from_batch:
            return {"msgs": [], "nextTs": ts, "hasMore": 1, "error": "HTTP 429", "httpStatus": 429}
        start = 0 if ts == "9999999999999999" else int(ts)
        end = start + 50 * max_pages
        return {"msgs": self.msgs[start:end], "nextTs": str(end), "hasMore": int(end < len(self.msgs))}

    async def goto(self, url, **kwargs):
        self.gotos.append(url)


class FakeContext:
    def __init__(self, cookie_rounds: list[list[dict]]):
        self.cookie_rounds = cookie_rounds

    async def cookies(self, *args):
        return self.cookie_rounds.pop(0) if len(self.cookie_rounds) > 1 else self.cookie_rounds[0]


def _scraper(ws, page, incremental=False):
    from common.db import init_db, upsert_conversation
    from extractor.models import get_db

    init_db()
    s = ws.WebChatScraper(incremental=incremental)
    s._db_conn = get_db()
    upsert_conversation(s._db_conn, CONV_ID, name="小王")  # 和 _extract_conversation 一样先建会话
    s._db_conn.commit()
    s.page = page
    return s


def test_logged_in_skips_home_page(ws):
    s = ws.WebChatScraper()
    s.page = FakePage([])
    s.context = FakeContext([[{"name": "sessionid", "value": "x"}]])
    assert asyncio.run(s.wait_for_login())
    assert s.page.gotos == []

    # 没登录（或 sessionid 是空值残留）才打开首页等扫码
    s.page = FakePage([])
    s.context = FakeContext([[{"name": "sessionid", "value": ""}], [{"name": "sessionid", "value": "x"}]])
    assert asyncio.run(s.wait_for_login())
    assert s.page.gotos == ["https://www.douyin.com/"]


def test_short_id_cache(ws):
    page = FakePage([_msg(i) for i in range(10, 0, -1)])
    s = _scraper(ws, page)
    steals = []

    async def fake_steal(conv_id, name):
        steals.append(conv_id)
        return "777"

    async def fake_scroll_info():
        return {"scrollable": True}

    s._steal_short_id_from_sdk = fake_steal
    s._get_scroll_info = fake_scroll_info

    # 第一次：没有缓存，走原来的「偷」流程，并记下来
    assert asyncio.run(s._acquire_short_id(CONV_ID, "小王")) == "777"
    assert steals == [CONV_ID]
    assert ws._load_short_ids() == {CONV_ID: "777"}

    # 第二次：验证缓存有效，不再重载页面
    assert asyncio.run(s._acquire_short_id(CONV_ID, "小王")) == "777"
    assert steals == [CONV_ID]

    # 缓存失效（拉到的是别的会话的消息）：重新获取
    page.msgs = [_msg(1, conv_id="0:1:1001:3003")]
    assert asyncio.run(s._acquire_short_id(CONV_ID, "小王")) == "777"
    assert steals == [CONV_ID, CONV_ID]

    # 群聊的 short_id 就是 conv_id，不用缓存
    assert asyncio.run(s._acquire_short_id("7300000000000000001", "群")) == "7300000000000000001"
    assert ws._load_short_ids() == {CONV_ID: "777"}


def test_incremental_stops_early(ws):
    history = [_msg(i) for i in range(500, 0, -1)]  # 500 条，从新到旧
    page = FakePage(history)
    full = _scraper(ws, page)
    assert asyncio.run(full._api_fetch_all_messages(CONV_ID, "777")) == 500
    assert page.batch_calls == [20]

    # 没有新消息：每批 2 页，连续 2 批没有新消息就停 → 只拉 4 页（原来要 40 页）
    page.batch_calls.clear()
    inc = _scraper(ws, page, incremental=True)
    assert asyncio.run(inc._api_fetch_all_messages(CONV_ID, "777", incremental=True)) == 0
    assert page.batch_calls == [2, 2]

    # 有 30 条新消息：第一批拿到新消息，后面两批没有新消息就停
    page.msgs = [_msg(i) for i in range(530, 500, -1)] + history
    page.batch_calls.clear()
    assert asyncio.run(inc._api_fetch_all_messages(CONV_ID, "777", incremental=True)) == 30
    assert page.batch_calls == [2, 2, 2]
    assert inc._db_conn.execute("SELECT COUNT(*) FROM messages").fetchone()[0] == 530
    inc._db_conn.close()
    full._db_conn.close()


def test_filter_accepts_name_list(ws):
    convs = [{"name": "小王", "nickname": "小王"}, {"name": "成员A, 成员B", "nickname": "成员A, 成员B"},
             {"name": "成员A", "nickname": "成员A"}]
    # 列表：带逗号的群聊名整个匹配，不会误选「成员A」
    assert [c["nickname"] for c in ws._filter_conversations(convs, ["成员A, 成员B"])] == ["成员A, 成员B"]
    # 上游原来的逗号字符串写法照常可用
    assert [c["nickname"] for c in ws._filter_conversations(convs, "小王, 成员A")] == ["小王", "成员A"]


@pytest.fixture
def no_sleep(monkeypatch):
    """限速用的 asyncio.sleep 在测试里不真等。"""
    async def instant(*_args, **_kwargs):
        return None

    monkeypatch.setattr(asyncio, "sleep", instant)


def test_blocked_stops_and_keeps_fetched(ws, no_sleep):
    # 1000 条历史，第 1 批（20 页 = 1000 条里的前 1000 条）正常，第 2 批开始 HTTP 429
    page = FakePage([_msg(i) for i in range(1500, 0, -1)], http_status_from_batch=1)
    s = _scraper(ws, page)
    with pytest.raises(ws.CollectorBlocked):
        asyncio.run(s._api_fetch_all_messages(CONV_ID, "777"))
    assert s._fetch_aborted
    assert s._db_conn.execute("SELECT COUNT(*) FROM messages").fetchone()[0] == 1000  # 被拒前拿到的已存好
    s._db_conn.close()


def test_aborted_full_fetch_merges_old_messages(ws, no_sleep):
    """全量模式先删后抓；中途被拒时只拿到最近一部分，要把更早的旧消息合并回去。"""
    page = FakePage([_msg(i) for i in range(1500, 0, -1)])
    s = _scraper(ws, page)
    assert asyncio.run(s._api_fetch_all_messages(CONV_ID, "777")) == 1500

    page.msgs = [_msg(i) for i in range(1510, 0, -1)]  # 多了 10 条新消息
    page.http_status_from_batch = len(page.batch_calls) + 1  # 这次的第 2 批开始被拒
    backed_up = s._backup_conv_messages(CONV_ID)
    s._db_conn.execute("DELETE FROM messages WHERE conv_id = ?", (CONV_ID,))
    s._fetch_aborted = False
    with pytest.raises(ws.CollectorBlocked):
        asyncio.run(s._api_fetch_all_messages(CONV_ID, "777"))
    s._restore_conv_messages_if_empty(CONV_ID, backed_up)
    assert s._db_conn.execute("SELECT COUNT(*) FROM messages").fetchone()[0] == 1510
    s._db_conn.close()


def test_voice_backfill_accepts_name_list(ws, monkeypatch):
    seen = []
    monkeypatch.setattr(ws, "pending_voice_rows", lambda conn, names: seen.append(names) or [])
    s = _scraper(ws, FakePage([]))
    total = asyncio.run(s.backfill_voice_transcriptions(["成员A, 成员B"]))
    assert seen == [["成员A, 成员B"]] and total["voices"] == 0
    asyncio.run(s.backfill_voice_transcriptions(None))
    asyncio.run(s.backfill_voice_transcriptions("小王, 小李"))  # 上游原来的写法
    assert seen[1:] == [None, ["小王", "小李"]]
    s._db_conn.close()


def test_user_info_saves_login_account(ws):
    users = [{"uid": "1001", "nickname": "我自己", "unique_id": "", "avatar_url": "", "is_me": True},
             {"uid": "2002", "nickname": "小王", "unique_id": "", "avatar_url": ""}]

    class UserPage(FakePage):
        async def evaluate(self, script, arg=None):
            return users if "curLoginUserInfo" in script else await super().evaluate(script, arg)

    s = _scraper(ws, UserPage([]))
    asyncio.run(s._extract_and_save_user_info(CONV_ID))
    assert json.loads(open(ws.OWNER_FILE, encoding="utf-8").read())["uid"] == "1001"
    s._db_conn.close()


def test_voice_files_not_downloaded_by_default(ws, monkeypatch):
    """本项目只用抖音自带的转写文字，语音音频默认不下载（原来每条语音同步下载一次）。"""
    import urllib.request

    calls = []

    class _Resp:
        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

        def read(self):
            return b"x" * 200

    def fake_urlopen(req, **kwargs):
        calls.append(req.full_url)
        return _Resp()

    monkeypatch.setattr(urllib.request, "urlopen", fake_urlopen)
    voice = {"msg_type": "other", "server_id": "7300000000000000001",
             "content_json": json.dumps({"resource_url": {"url_list": ["https://example.com/v.mpeg"]},
                                         "duration": 3000})}
    asyncio.run(ws.WebChatScraper()._download_voice_files([dict(voice)]))
    assert calls == []
    # 显式打开时照旧下载（证明上面没下载不是因为假消息格式不对）
    asyncio.run(ws.WebChatScraper(download_voices=True)._download_voice_files([dict(voice)]))
    assert calls == ["https://example.com/v.mpeg"]


class FakeListPage:
    """虚拟滚动的会话列表：每次只渲染 10 个，往下滚一次露出后面 5 个。"""

    def __init__(self, names: list[str]):
        self.names, self.top, self.scrolls = names, 0, 0

    async def evaluate(self, script, arg=None):
        if "scrollTop += 400" in script:
            if self.top + 10 >= len(self.names):
                return True  # 到底了
            self.top += 5
            self.scrolls += 1
            return False
        if "scrollTop = 0" in script:
            self.top = 0
            return None
        if "querySelectorAll" in script and "nickname" in script:
            return [{"name": n, "nickname": n, "time": "", "preview": ""} for n in self.names[self.top:self.top + 10]]
        return None


def test_conv_list_stops_when_wanted_found(ws, no_sleep):
    names = [f"小王{i}" for i in range(30)] + ["\xa0小李\xa0"]
    s = ws.WebChatScraper()
    s.page = FakeListPage(names)
    # 要采的会话在第一屏：不用往下滚
    convs = asyncio.run(s._load_all_conversations(wanted={"小王3"}))
    assert s.page.scrolls == 0 and "小王3" in [c["nickname"] for c in convs]
    # 在列表最后（名字带不间断空格，清理后再比）：照样滚到找着为止
    s.page = FakeListPage(names)
    convs = asyncio.run(s._load_all_conversations(wanted={"小王3", "小李"}))
    assert [c["nickname"] for c in ws._filter_conversations(convs, ["小王3", "小李"])] == ["小王3", "小李"]
    # 不指定会话（刷新会话列表）：读完整个列表
    s.page = FakeListPage(names)
    assert len(asyncio.run(s._load_all_conversations())) == len(names)
    # 有一个找不到：也读完整个列表，不会提前停
    s.page = FakeListPage(names)
    assert len(asyncio.run(s._load_all_conversations(wanted={"小王3", "不存在"}))) == len(names)
