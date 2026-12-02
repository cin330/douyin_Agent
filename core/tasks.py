"""后台任务：界面上的耗时操作（采集、建库、生成画像……）都在子进程里跑。

- 每个任务 = 依次执行的若干条 `douyin-agent` 命令，输出写进 data/logs/tasks/<id>.log；
- 状态写在 <id>.json，任务结束时由子进程自己写入结果，所以刷新页面、甚至重启界面都不影响任务；
- 同一时间只允许一个任务（采集和建库都要独占数据库和浏览器登录态）。

子进程入口：python -m core.tasks <id>
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import time
import uuid
from dataclasses import asdict, dataclass, field
from pathlib import Path

from core.config import ROOT_DIR, Paths, get_paths

_PROGRESS_RE = re.compile(r"(\d+)/(\d+)")
STALE_SECONDS = 30 * 60  # 日志超过 30 分钟没动静，就当任务已经中断


@dataclass
class Task:
    id: str
    title: str
    steps: list[list[str]]
    status: str = "running"          # running / done / failed
    step: int = 0
    started_at: float = field(default_factory=time.time)
    finished_at: float | None = None
    exit_code: int | None = None

    @property
    def running(self) -> bool:
        return self.status == "running"


def _dir(paths: Paths) -> Path:
    d = paths.logs / "tasks"
    d.mkdir(parents=True, exist_ok=True)
    return d


def _save(task: Task, paths: Paths) -> None:
    target = _dir(paths) / f"{task.id}.json"
    tmp = target.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(asdict(task), ensure_ascii=False), encoding="utf-8")
    os.replace(tmp, target)


def load(task_id: str, paths: Paths | None = None) -> Task | None:
    paths = paths or get_paths()
    try:
        data = json.loads((_dir(paths) / f"{task_id}.json").read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        return None
    task = Task(**data)
    log = _dir(paths) / f"{task_id}.log"
    if task.running and log.exists() and time.time() - log.stat().st_mtime > STALE_SECONDS:
        task.status = "failed"  # 子进程被强制结束，没来得及写结果
    return task


def latest(paths: Paths | None = None) -> Task | None:
    paths = paths or get_paths()
    files = sorted(_dir(paths).glob("*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
    return load(files[0].stem, paths) if files else None


def current(paths: Paths | None = None) -> Task | None:
    task = latest(paths)
    return task if task and task.running else None


def log_tail(task_id: str, lines: int = 12, paths: Paths | None = None) -> list[str]:
    try:
        text = (_dir(paths or get_paths()) / f"{task_id}.log").read_text(encoding="utf-8", errors="replace")
    except FileNotFoundError:
        return []
    out = [ln for ln in text.splitlines() if ln.strip() and "warning" not in ln.lower()]
    return out[-lines:]


def hints(task_id: str, paths: Paths | None = None) -> list[str]:
    """任务日志里所有「💡 」开头的中文提示（见 core/collector/errors.py），去重、保持顺序。"""
    from core.collector.errors import HINT_PREFIX

    try:
        text = (_dir(paths or get_paths()) / f"{task_id}.log").read_text(encoding="utf-8", errors="replace")
    except FileNotFoundError:
        return []
    found = [ln[len(HINT_PREFIX):].strip() for ln in text.splitlines() if ln.startswith(HINT_PREFIX)]
    return list(dict.fromkeys(found))


def progress(task_id: str, paths: Paths | None = None) -> float | None:
    """从日志最后一个「已完成/总数」估算进度。"""
    for line in reversed(log_tail(task_id, 40, paths)):
        m = _PROGRESS_RE.search(line)
        if m and int(m.group(2)) > 0:
            return min(int(m.group(1)) / int(m.group(2)), 1.0)
    return None


class TaskBusy(RuntimeError):
    pass


def start(title: str, steps: list[list[str]], paths: Paths | None = None) -> Task:
    paths = (paths or get_paths()).ensure()
    running = current(paths)
    if running:
        raise TaskBusy(f"「{running.title}」还在进行中，请等它完成")
    task = Task(id=time.strftime("%Y%m%d-%H%M%S-") + uuid.uuid4().hex[:6], title=title, steps=steps)
    _save(task, paths)
    env = {**os.environ, "PYTHONUTF8": "1", "PYTHONUNBUFFERED": "1"}
    kwargs: dict = {}
    if sys.platform == "win32":
        kwargs["creationflags"] = subprocess.CREATE_NO_WINDOW  # 不弹黑色命令行窗口
    else:
        kwargs["start_new_session"] = True  # 界面进程退出时任务继续跑
    subprocess.Popen(
        [sys.executable, "-m", "core.tasks", task.id],
        cwd=ROOT_DIR, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        **kwargs,
    )
    return task


def _run(task_id: str) -> int:
    paths = get_paths()
    task = load(task_id, paths)
    if task is None:
        return 2
    code = 0
    with open(_dir(paths) / f"{task_id}.log", "a", encoding="utf-8") as log:
        for i, step in enumerate(task.steps):
            task.step = i
            _save(task, paths)
            log.write(f"▶ 第 {i + 1}/{len(task.steps)} 步：douyin-agent {' '.join(step)}\n")
            log.flush()
            proc = subprocess.run(
                [sys.executable, "-m", "core.cli", *step], cwd=ROOT_DIR, stdout=log, stderr=subprocess.STDOUT,
                env={**os.environ, "PYTHONUTF8": "1", "PYTHONUNBUFFERED": "1"},
            )
            code = proc.returncode
            if code != 0:
                log.write(f"✖ 这一步失败（退出码 {code}）\n")
                break
    task.status, task.exit_code, task.finished_at = ("done" if code == 0 else "failed"), code, time.time()
    _save(task, paths)
    return code


if __name__ == "__main__":
    sys.exit(_run(sys.argv[1]))
