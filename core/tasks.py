"""后台任务：界面上的耗时操作（采集、建库、生成画像……）都在子进程里跑。

- 每个任务 = 依次执行的若干条 `douyin-agent` 命令，输出写进 data/logs/tasks/<id>.log；
- 状态写在 <id>.json，任务结束时由子进程自己写入结果，所以刷新页面、甚至重启界面都不影响任务；
- 同一时间只允许一个任务（采集和建库都要独占数据库和浏览器登录态）；
- 可以取消（界面上的「取消」按钮 → cancel()）：创建 <id>.cancel 文件，执行器看到后结束当前这一步、不再跑后面的步骤。
  采集类的步骤先请它自己在安全的地方停下（见 core/collector/worker.py 的 Cancelled），超时再强制结束；
  建库、生成画像等本来就能中断后续跑，直接结束。

子进程入口：python -m core.tasks <id>
"""
from __future__ import annotations

import json
import os
import re
import signal
import subprocess
import sys
import time
import uuid
from dataclasses import asdict, dataclass, field
from pathlib import Path

from core.config import ROOT_DIR, Paths, get_paths

_PROGRESS_RE = re.compile(r"(\d+)/(\d+)")
STALE_SECONDS = 30 * 60  # 日志超过 30 分钟没动静，就当任务已经中断
CANCEL_ENV = "DOUYIN_AGENT_CANCEL_FILE"  # 和 core/collector/worker.py 的同名常量一致（worker 不 import 本模块）
# 取消时先等它自己收尾的秒数：采集要把拉到一半的会话的旧消息合并回去、关掉浏览器（拉完一批最多十几秒）。
# 不在表里的步骤（建库、画像、报告、导入……）可以中断后续跑，直接结束
CANCEL_GRACE = {"export": 90, "voices": 60, "conversations": 30, "login": 15}


@dataclass
class Task:
    id: str
    title: str
    steps: list[list[str]]
    status: str = "running"          # running / done / failed / cancelled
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


def _read_log(task_id: str, paths: Paths | None) -> list[str]:
    try:
        text = (_dir(paths or get_paths()) / f"{task_id}.log").read_text(encoding="utf-8", errors="replace")
    except FileNotFoundError:
        return []
    return text.splitlines()


def _tail(all_lines: list[str], lines: int) -> list[str]:
    out = [ln for ln in all_lines if ln.strip() and "warning" not in ln.lower()]
    return out[-lines:]


def _hints(all_lines: list[str]) -> list[str]:
    from core.collector.errors import HINT_PREFIX

    found = [ln[len(HINT_PREFIX):].strip() for ln in all_lines if ln.startswith(HINT_PREFIX)]
    return list(dict.fromkeys(found))


def _progress(all_lines: list[str]) -> float | None:
    for line in reversed(_tail(all_lines, 40)):
        m = _PROGRESS_RE.search(line)
        if m and int(m.group(2)) > 0:
            return min(int(m.group(1)) / int(m.group(2)), 1.0)
    return None


def log_tail(task_id: str, lines: int = 12, paths: Paths | None = None) -> list[str]:
    return _tail(_read_log(task_id, paths), lines)


def hints(task_id: str, paths: Paths | None = None) -> list[str]:
    """任务日志里所有「💡 」开头的中文提示（见 core/collector/errors.py），去重、保持顺序。"""
    return _hints(_read_log(task_id, paths))


def progress(task_id: str, paths: Paths | None = None) -> float | None:
    """从日志最后一个「已完成/总数」估算进度。"""
    return _progress(_read_log(task_id, paths))


@dataclass
class LogView:
    tail: list[str]
    progress: float | None
    hints: list[str]


def log_view(task_id: str, lines: int = 12, paths: Paths | None = None) -> LogView:
    """界面每秒刷新一次任务面板：日志只读一遍，同时算出末尾几行、进度和中文提示。"""
    all_lines = _read_log(task_id, paths)
    return LogView(_tail(all_lines, lines), _progress(all_lines), _hints(all_lines))


class TaskBusy(RuntimeError):
    pass


KEEP_TASKS = 50  # 界面每次刷新都要扫一遍任务目录，旧任务的记录只留最近这么多个


def _prune(paths: Paths, keep: int = KEEP_TASKS) -> None:
    """删掉较早任务的状态、日志和取消标记（只在没有任务运行时调用，见 start()）。"""
    files = sorted(_dir(paths).glob("*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
    for old in files[keep:]:
        for f in (old, old.with_suffix(".log"), old.with_suffix(".cancel")):
            try:
                f.unlink(missing_ok=True)
            except OSError:  # Windows 上文件被占用就下次再删
                pass


def cancel_file(task_id: str, paths: Paths | None = None) -> Path:
    return _dir(paths or get_paths()) / f"{task_id}.cancel"


def cancel(task_id: str, paths: Paths | None = None) -> bool:
    """请求取消正在运行的任务；任务已经结束（或不存在）返回 False。真正停下由执行器负责。"""
    task = load(task_id, paths)
    if task is None or not task.running:
        return False
    cancel_file(task_id, paths).write_text(str(int(time.time())), encoding="utf-8")
    return True


def cancelling(task_id: str, paths: Paths | None = None) -> bool:
    """已经点了取消、任务还没停下。"""
    return cancel_file(task_id, paths).exists()


def start(title: str, steps: list[list[str]], paths: Paths | None = None) -> Task:
    paths = (paths or get_paths()).ensure()
    running = current(paths)
    if running:
        raise TaskBusy(f"「{running.title}」还在进行中，请等它完成")
    _prune(paths)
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


def _step_cmd(step: list[str]) -> list[str]:
    return [sys.executable, "-m", "core.cli", *step]


def _kill_tree(proc: subprocess.Popen) -> None:
    """结束这一步和它启动的所有进程（采集子进程、Playwright、弹出的 Edge）。"""
    if sys.platform == "win32":
        subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"], capture_output=True,
                       creationflags=subprocess.CREATE_NO_WINDOW)
    else:
        try:
            os.killpg(proc.pid, signal.SIGKILL)  # 每一步都在自己的进程组里（start_new_session）
        except ProcessLookupError:
            pass


def _wait(proc: subprocess.Popen, step: list[str], flag: Path, log) -> int:
    """等这一步结束；中途收到取消：先给它 CANCEL_GRACE 秒自己收尾，还没结束就强制结束。"""
    grace = CANCEL_GRACE.get(step[0], 0) if step else 0
    asked_at = None
    while True:
        try:
            return proc.wait(timeout=0.5)
        except subprocess.TimeoutExpired:
            pass
        if not flag.exists():
            continue
        if asked_at is None:
            asked_at = time.time()
            log.write(f"⏹ 收到取消，正在安全地停下（最多等 {grace} 秒）……\n" if grace else "⏹ 收到取消，正在结束……\n")
            log.flush()
        if time.time() - asked_at >= grace:
            if grace:
                log.write("⏹ 等太久了，强制结束\n")
                log.flush()
            _kill_tree(proc)
            return proc.wait()


def _run(task_id: str) -> int:
    paths = get_paths()
    task = load(task_id, paths)
    if task is None:
        return 2
    code = 0
    flag = cancel_file(task_id, paths)
    cancelled = False
    env = {**os.environ, "PYTHONUTF8": "1", "PYTHONUNBUFFERED": "1", CANCEL_ENV: str(flag)}
    kwargs: dict = {}
    if sys.platform != "win32":
        kwargs["start_new_session"] = True  # 取消时能整组结束
    with open(_dir(paths) / f"{task_id}.log", "a", encoding="utf-8") as log:
        for i, step in enumerate(task.steps):
            if flag.exists():
                cancelled = True
                break
            task.step = i
            _save(task, paths)
            log.write(f"▶ 第 {i + 1}/{len(task.steps)} 步：douyin-agent {' '.join(step)}\n")
            log.flush()
            proc = subprocess.Popen(_step_cmd(step), cwd=ROOT_DIR, stdout=log, stderr=subprocess.STDOUT,
                                    stdin=subprocess.DEVNULL, env=env, **kwargs)
            code = _wait(proc, step, flag, log)
            if flag.exists():
                cancelled = True
                break
            if code != 0:
                log.write(f"✖ 这一步失败（退出码 {code}）\n")
                break
        if cancelled:
            log.write("⏹ 已取消，后面的步骤不再执行\n")
    task.status = "cancelled" if cancelled else ("done" if code == 0 else "failed")
    task.exit_code, task.finished_at = code, time.time()
    _save(task, paths)
    flag.unlink(missing_ok=True)
    return code


if __name__ == "__main__":
    sys.exit(_run(sys.argv[1]))
