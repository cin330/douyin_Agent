"""启动采集子进程，逐行转发输出，解析 @@ 事件。命令行和界面都通过这里调用采集器。"""
from __future__ import annotations

import json
import os
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path

from core.collector.browser import channel_kwarg, resolve_channel
from core.collector.errors import match as match_hint
from core.config import ROOT_DIR, Paths, get_paths, load_config

LineHandler = Callable[[str], None]
EventHandler = Callable[[dict], None]


def browser_channel(paths: Paths) -> str:
    """第一次选定后记下来：登录态存在该浏览器的 profile 里，换浏览器会丢登录。"""
    saved = paths.collector / "browser_channel.txt"
    pref = load_config(paths).collector.browser_channel
    if pref == "auto" and saved.exists():
        return saved.read_text(encoding="utf-8").strip()
    channel = resolve_channel(pref)
    saved.write_text(channel, encoding="utf-8")
    return channel


def run_worker(
    args: list[str],
    on_line: LineHandler | None = None,
    on_event: EventHandler | None = None,
    paths: Paths | None = None,
) -> int:
    paths = (paths or get_paths()).ensure()
    env = {
        **os.environ,
        "DOUYIN_COLLECTOR_DATA_DIR": str(paths.collector),
        "DOUYIN_BROWSER_CHANNEL": channel_kwarg(browser_channel(paths)) or "",
        "PYTHONUTF8": "1",
        "PYTHONUNBUFFERED": "1",
    }
    proc = subprocess.Popen(
        [sys.executable, "-m", "core.collector.worker", *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
        cwd=ROOT_DIR,
    )
    assert proc.stdout is not None
    shown: set[str] = set()  # 同一句提示只说一次
    for raw in proc.stdout:
        line = raw.rstrip("\n")
        if line.startswith("@@"):
            try:
                evt = json.loads(line[2:])
            except json.JSONDecodeError:
                evt = None
            if evt is not None:
                # worker 兜底的 error 往往和刚才从异常堆栈里认出的提示是同一句，不重复
                if evt.get("event") == "error" and evt.get("message") in shown:
                    continue
                if on_event:
                    on_event(evt)
                continue
        if on_line:
            on_line(line)
        hint = match_hint(line)
        if hint and hint.message not in shown:
            shown.add(hint.message)
            if on_event:
                on_event({"event": "hint", "message": hint.message, "fatal": hint.fatal})
    return proc.wait()


def import_cookies(text: str, paths: Paths | None = None, on_line: LineHandler | None = None,
                   on_event: EventHandler | None = None) -> int:
    """解析用户粘贴的 Cookie 并写进采集用的浏览器 profile。内容不对时抛 cookies.CookieError（中文说明）。

    Cookie 不走命令行参数（会出现在任务日志和进程列表里），而是写成 data/collector/ 下的临时文件，
    worker 读完立即删除；worker 没能启动时这里兜底删除。
    """
    from core.collector.cookies import parse

    paths = (paths or get_paths()).ensure()
    cookies = parse(text)
    tmp = paths.collector / f".cookie_import_{os.getpid()}.json"
    tmp.write_text(json.dumps(cookies, ensure_ascii=False), encoding="utf-8")
    try:
        return run_worker(["cookie-login", "--file", str(tmp)], on_line=on_line, on_event=on_event, paths=paths)
    finally:
        tmp.unlink(missing_ok=True)


def conversations_file(paths: Paths) -> Path:
    return paths.collector / "conversations.json"


def known_nicknames(paths: Paths) -> list[str]:
    """上次「刷新会话列表」得到的会话昵称；没刷新过或文件损坏时为空。"""
    try:
        data = json.loads(conversations_file(paths).read_text(encoding="utf-8"))
        return [str(c.get("nickname") or "") for c in data.get("items", [])]
    except (OSError, ValueError, AttributeError):
        return []
