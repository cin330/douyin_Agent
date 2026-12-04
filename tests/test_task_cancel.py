"""取消后台任务：执行器怎么停（自己收尾 / 强制结束整个进程树），以及采集中途取消时不能丢掉旧聊天记录。"""
import asyncio
import importlib
import json
import os
import subprocess
import sys
import threading
import time

import pytest

from core import tasks
from core.collector import worker
from core.config import ROOT_DIR
from core.launcher import pid_alive

UPSTREAM_DIR = ROOT_DIR / "core" / "collector" / "upstream"
UPSTREAM_PACKAGES = ("common", "extractor", "backend")
CONV_ID = "0:1:1001:2002"

# 上游用了 datetime.utcfromtimestamp（3.12 起弃用），每条消息一个警告
pytestmark = pytest.mark.filterwarnings("ignore::DeprecationWarning")


def _wait_until(cond, timeout=20.0):
    end = time.time() + timeout
    while time.time() < end:
        if cond():
            return True
        time.sleep(0.1)
    return False


def _start_in_thread(paths, steps, monkeypatch, scripts: dict[str, str]):
    """在本进程的线程里跑执行器；每一步换成 scripts 里对应的 Python 代码（不跑真正的 douyin-agent 命令）。"""
    monkeypatch.setattr(tasks, "_step_cmd", lambda step: [sys.executable, "-c", scripts[step[0]]])
    task = tasks.Task(id="t-cancel", title="采集并建库（1 个会话）", steps=steps)
    tasks._save(task, paths)
    result = {}
    thread = threading.Thread(target=lambda: result.setdefault("code", tasks._run(task.id)), daemon=True)
    thread.start()
    log = tasks._dir(paths) / f"{task.id}.log"
    assert _wait_until(lambda: log.exists() and "▶" in log.read_text(encoding="utf-8"))
    return task, thread, log


SLEEPY = "import time; time.sleep(60)"
# 守规矩的采集步骤：看到取消文件就收尾退出（真正的 worker 是在 page.evaluate 时检查，见 worker.guard_page）
COOPERATIVE = (
    "import os, sys, time\n"
    "flag = os.environ['DOUYIN_AGENT_CANCEL_FILE']\n"
    "while not os.path.exists(flag): time.sleep(0.1)\n"
    "print('收尾：把旧消息合并回去、关闭浏览器', flush=True)\n"
    "sys.exit(130)\n"
)


def test_cancel_stops_other_steps_immediately(paths, monkeypatch):
    task, thread, log = _start_in_thread(paths, [["build"], ["profile"]], monkeypatch,
                                         {"build": SLEEPY, "profile": "print('不该运行')"})
    began = time.time()
    assert tasks.cancel(task.id, paths) and tasks.cancelling(task.id, paths)
    thread.join(timeout=20)
    assert not thread.is_alive() and time.time() - began < 15  # 建库不在宽限表里：直接结束
    task = tasks.load(task.id, paths)
    assert task.status == "cancelled" and task.step == 0
    text = log.read_text(encoding="utf-8")
    assert "已取消" in text and "不该运行" not in text
    assert not tasks.cancelling(task.id, paths)  # 取消文件已清理
    assert tasks.current(paths) is None and not tasks.cancel(task.id, paths)  # 已结束的任务不能再取消


def test_cancel_lets_collector_clean_up(paths, monkeypatch):
    task, thread, log = _start_in_thread(paths, [["export", "--name=小王"], ["build"]], monkeypatch,
                                         {"export": COOPERATIVE, "build": "print('不该运行')"})
    tasks.cancel(task.id, paths)
    thread.join(timeout=30)
    assert tasks.load(task.id, paths).status == "cancelled"
    text = log.read_text(encoding="utf-8")
    # 它自己收尾退出（不用等执行器写「正在安全地停下」——那行出不出现取决于谁先发现取消）
    assert "收尾" in text and "已取消" in text
    assert "强制结束" not in text and "不该运行" not in text


def test_cancel_force_kills_whole_tree_after_grace(paths, monkeypatch, tmp_path):
    """采集不肯停（比如卡住了）：宽限时间到就结束整个进程树，包括它启动的浏览器等子进程。"""
    pid_file = tmp_path / "child.pid"
    spawns_child = (
        "import subprocess, sys, time\n"
        "p = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
        f"open({str(pid_file)!r}, 'w').write(str(p.pid))\n"
        "time.sleep(60)\n"
    )
    monkeypatch.setitem(tasks.CANCEL_GRACE, "export", 1)
    task, thread, log = _start_in_thread(paths, [["export"]], monkeypatch, {"export": spawns_child})
    assert _wait_until(pid_file.exists)
    child = int(pid_file.read_text())
    assert pid_alive(child)
    tasks.cancel(task.id, paths)
    thread.join(timeout=30)
    assert tasks.load(task.id, paths).status == "cancelled"
    assert "强制结束" in log.read_text(encoding="utf-8")
    assert _wait_until(lambda: not pid_alive(child), timeout=10), "子进程（相当于弹出的 Edge）没有被结束"


def test_cancel_unknown_task():
    assert not tasks.cancel("不存在的任务")


# ── worker：在 page.evaluate 时检查取消 ───────────────────────────


class _Page:
    def __init__(self):
        self.calls = 0

    async def evaluate(self, script, arg=None):
        self.calls += 1
        return "ok"


class _Scraper:
    def __init__(self):
        self.page = _Page()
        self._fetch_aborted = False


def test_guard_page_raises_uncatchable_cancel(tmp_path, monkeypatch):
    flag = tmp_path / "t.cancel"
    monkeypatch.setenv(worker.CANCEL_ENV, str(flag))
    s = _Scraper()
    worker.guard_page(s)
    assert asyncio.run(s.page.evaluate("1")) == "ok"
    flag.write_text("1", encoding="utf-8")

    async def upstream_style():
        try:  # 上游到处这样写：出错就重试、跳过这个会话
            await s.page.evaluate("2")
        except Exception:  # noqa: BLE001
            return "被当成普通错误吞掉了"

    with pytest.raises(worker.Cancelled):
        asyncio.run(upstream_style())
    assert s._fetch_aborted and s.page.calls == 1  # 取消后不再真的执行页面脚本
    assert issubclass(worker.Cancelled, BaseException) and not issubclass(worker.Cancelled, Exception)


def test_worker_exits_130_when_cancelled(paths, tmp_path):
    """还没打开浏览器就已经取消：直接以 130 退出并发出 cancelled 事件。"""
    flag = tmp_path / "t.cancel"
    flag.write_text("1", encoding="utf-8")
    env = {**os.environ, "DOUYIN_COLLECTOR_DATA_DIR": str(paths.collector), "PYTHONUTF8": "1",
           worker.CANCEL_ENV: str(flag)}
    proc = subprocess.run([sys.executable, "-m", "core.collector.worker", "extract", "--name=小王"],
                          capture_output=True, text=True, encoding="utf-8", env=env, cwd=ROOT_DIR, timeout=60)
    assert proc.returncode == 130, proc.stdout + proc.stderr
    events = [json.loads(line[2:]) for line in proc.stdout.splitlines() if line.startswith("@@")]
    assert {"event": "cancelled"} in events and "已取消" in proc.stdout


# ── 和真正的上游采集代码一起：全量采集拉到一半取消，旧消息不能丢 ──────────


@pytest.fixture
def ws(tmp_path, monkeypatch):
    """在临时数据目录下重新导入上游 web_scraper（上游在 import 时读取数据目录）。"""
    monkeypatch.setenv("DOUYIN_COLLECTOR_DATA_DIR", str(tmp_path / "collector"))
    monkeypatch.syspath_prepend(str(UPSTREAM_DIR))
    saved = {k: v for k, v in sys.modules.items() if k.split(".")[0] in UPSTREAM_PACKAGES}
    for k in saved:
        del sys.modules[k]
    yield importlib.import_module("extractor.web_scraper")
    for k in [k for k in sys.modules if k.split(".")[0] in UPSTREAM_PACKAGES]:
        del sys.modules[k]
    sys.modules.update(saved)


def _msg(i: int) -> dict:
    ts = 1709298000 + i * 60
    return {"conv_id": CONV_ID, "server_id": str((ts << 32) + i), "created_at_us": str(ts * 1_000_000),
            "sender_uid": "2002", "content_json": json.dumps({"aweType": 700, "text": f"第{i}条"}, ensure_ascii=False)}


class _HistoryPage:
    """按从新到旧分页返回消息（每页 50 条）；serve_batches 批之后模拟用户点了取消。"""

    def __init__(self, msgs, flag=None, serve_batches=None):
        self.msgs, self.flag, self.serve_batches, self.batches = msgs, flag, serve_batches, 0

    async def evaluate(self, script, arg=None):
        if "__imApi.fetchBatch(" not in script:
            return None
        _conv, _cursor, ts, max_pages = arg
        self.batches += 1
        if self.serve_batches is not None and self.batches >= self.serve_batches:
            self.flag.write_text("1", encoding="utf-8")  # 这一批返回之后，用户点了「取消」
        start = 0 if ts == "9999999999999999" else int(ts)
        end = start + 50 * max_pages
        return {"msgs": self.msgs[start:end], "nextTs": str(end), "hasMore": int(end < len(self.msgs))}


def test_cancel_mid_full_fetch_keeps_old_history(ws, tmp_path, monkeypatch):
    async def instant(*_a, **_k):
        return None

    monkeypatch.setattr(asyncio, "sleep", instant)  # 批与批之间的限速等待
    from common.db import init_db, upsert_conversation
    from extractor.models import get_db

    init_db()
    s = ws.WebChatScraper()
    s._db_conn = get_db()
    upsert_conversation(s._db_conn, CONV_ID, name="小王")
    s._db_conn.commit()
    s.page = _HistoryPage([_msg(i) for i in range(1500, 0, -1)])
    assert asyncio.run(s._api_fetch_all_messages(CONV_ID, "777")) == 1500  # 之前采过的 1500 条

    # 这次全量重采（多了 10 条新消息）：上游先备份、删掉旧消息再拉；拉完第 1 批（1000 条）用户点了取消
    flag = tmp_path / "t.cancel"
    monkeypatch.setenv(worker.CANCEL_ENV, str(flag))
    s.page = _HistoryPage([_msg(i) for i in range(1510, 0, -1)], flag=flag, serve_batches=1)
    worker.guard_page(s)
    backed_up = s._backup_conv_messages(CONV_ID)
    s._db_conn.execute("DELETE FROM messages WHERE conv_id = ?", (CONV_ID,))
    s._fetch_aborted = False
    with pytest.raises(worker.Cancelled):
        asyncio.run(s._api_fetch_all_messages(CONV_ID, "777"))
    s._restore_conv_messages_if_empty(CONV_ID, backed_up)  # 上游 _extract_conversation 的 finally 做的事
    count = s._db_conn.execute("SELECT COUNT(*) FROM messages WHERE conv_id = ?", (CONV_ID,)).fetchone()[0]
    s._db_conn.close()
    assert count == 1510  # 新拉到的 1000 条 + 合并回来的更早历史，一条不少
