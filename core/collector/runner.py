"""启动采集子进程，逐行转发输出，解析 @@ 事件。命令行和界面都通过这里调用采集器。"""
from __future__ import annotations

import json
import os
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path

from core.collector.browser import channel_kwarg, resolve_channel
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
    for raw in proc.stdout:
        line = raw.rstrip("\n")
        if line.startswith("@@"):
            try:
                evt = json.loads(line[2:])
            except json.JSONDecodeError:
                evt = None
            if evt is not None:
                if on_event:
                    on_event(evt)
                continue
        if on_line:
            on_line(line)
    return proc.wait()


def conversations_file(paths: Paths) -> Path:
    return paths.collector / "conversations.json"
