"""安装版的启动器：双击桌面图标 → 启动界面服务（不弹黑色命令行窗口）→ 打开浏览器。

由安装目录里的 `python\\pythonw.exe launcher.pyw` 运行（见 installer/douyin-agent.iss）：

- 已经在运行（或正在启动）就直接打开那个，不会再起第二个；
- Windows 上用 Edge 打开界面，不用默认浏览器（见 open_in_browser）；
- 启动期间显示一个小窗口「正在启动……」，就绪后自动打开浏览器、关掉小窗口；
- 界面服务是独立的后台进程，启动器退出后继续运行；在界面侧边栏点「退出程序」结束；
- 启动失败时弹窗说明原因，日志在 data/logs/ui.log。

开发时仍然用 `uv run douyin-agent ui`（有命令行窗口，关掉窗口即退出）。
"""
from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
import urllib.request
import webbrowser
from pathlib import Path

from core.config import ROOT_DIR, Paths, get_paths

LAUNCHER_ENV = "DOUYIN_AGENT_LAUNCHER"  # 界面据此显示「退出程序」按钮
START_TIMEOUT = 120  # 秒；第一次启动时杀毒软件会扫描新文件，可能比较慢
APP_TITLE = "栖语"
APP_ICON = str(ROOT_DIR / "frontend" / "public" / "icon-192.png")


def state_file(paths: Paths) -> Path:
    return paths.data / "ui.json"


def log_file(paths: Paths) -> Path:
    return paths.logs / "ui.log"


def url(port: int) -> str:
    return f"http://localhost:{port}"


def healthy(port: int, timeout: float = 1.0) -> bool:
    """Streamlit 的健康检查接口返回 ok 才算界面可用。"""
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/_stcore/health", timeout=timeout) as r:
            return r.status == 200 and r.read().strip() == b"ok"
    except (OSError, ValueError):
        return False


def free_port(start: int = 8501) -> int:
    for port in range(start, start + 50):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            if s.connect_ex(("127.0.0.1", port)) != 0:
                return port
    raise RuntimeError("8501～8550 端口都被占用了，请关掉一些程序后再试")


def pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    if sys.platform == "win32":
        # 不能用 os.kill(pid, 0)：Windows 上信号 0 是 CTRL_C_EVENT，会把对方打断
        import ctypes

        kernel32 = ctypes.windll.kernel32
        handle = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not handle:
            return False
        try:
            code = ctypes.c_ulong()
            return bool(kernel32.GetExitCodeProcess(handle, ctypes.byref(code))) and code.value == 259  # STILL_ACTIVE
        finally:
            kernel32.CloseHandle(handle)
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    try:  # Linux：已经结束、还没被回收的僵尸进程也算结束了
        with open(f"/proc/{pid}/stat", encoding="utf-8") as f:
            return f.read().rsplit(")", 1)[1].split()[0] != "Z"
    except (OSError, IndexError):
        return True


def read_state(paths: Paths) -> dict | None:
    """上次启动的界面服务 {pid, port, started_at}；进程已经不在了返回 None。"""
    try:
        state = json.loads(state_file(paths).read_text(encoding="utf-8"))
        pid, port = int(state["pid"]), int(state["port"])
    except (OSError, ValueError, KeyError, TypeError):
        return None
    return {**state, "pid": pid, "port": port} if pid_alive(pid) else None


def write_state(paths: Paths, pid: int, port: int) -> None:
    target = state_file(paths)
    tmp = target.with_suffix(".json.tmp")
    tmp.write_text(json.dumps({"pid": pid, "port": port, "started_at": int(time.time())}), encoding="utf-8")
    os.replace(tmp, target)


def clear_state(paths: Paths) -> None:
    state_file(paths).unlink(missing_ok=True)


def clean_env(base: dict[str, str] | None = None) -> dict[str, str]:
    """界面服务（以及它启动的后台任务、采集进程，都继承这份环境）用的环境变量。

    去掉所有 PYTHON* 变量：有的电脑全局设置了 PYTHONHOME / PYTHONPATH（装过某些地理信息、科学计算软件），
    会让安装包自带的 Python 找错标准库或混进别的包，直接启动失败。用户自己 pip --user 装的包也不加载。
    桌面图标那一层由快捷方式的 -E -s 参数负责（见 installer/douyin-agent.iss）。
    """
    env = {k: v for k, v in (os.environ if base is None else base).items() if not k.upper().startswith("PYTHON")}
    env.update({LAUNCHER_ENV: "1", "PYTHONUTF8": "1", "PYTHONUNBUFFERED": "1", "PYTHONNOUSERSITE": "1"})
    return env


def start_server(paths: Paths, port: int) -> subprocess.Popen:
    """以后台进程启动 Streamlit；输出写进 data/logs/ui.log。"""
    paths.logs.mkdir(parents=True, exist_ok=True)
    log = log_file(paths)
    if log.exists() and log.stat().st_size > 5 * 1024 * 1024:
        log.unlink()
    env = clean_env()
    kwargs: dict = {}
    if sys.platform == "win32":
        # 不弹命令行窗口；新进程组：启动器退出、或者收到 Ctrl+C 时不连带结束界面服务
        kwargs["creationflags"] = subprocess.CREATE_NO_WINDOW | subprocess.CREATE_NEW_PROCESS_GROUP
    else:
        kwargs["start_new_session"] = True
    with open(log, "a", encoding="utf-8") as out:
        out.write(f"\n===== {time.strftime('%Y-%m-%d %H:%M:%S')} 启动，端口 {port} =====\n")
        out.flush()
        return subprocess.Popen(
            [sys.executable, "-m", "streamlit", "run", str(ROOT_DIR / "app.py"),
             "--server.port", str(port), "--server.headless", "true"],
            cwd=ROOT_DIR, env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT, **kwargs,
        )


def edge_exe() -> str | None:
    """系统里的 Edge（Windows 10/11 自带）；不是 Windows 或找不到时返回 None。"""
    if sys.platform != "win32":
        return None
    import winreg

    for root in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
        try:
            with winreg.OpenKey(root, r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\msedge.exe") as key:
                path = str(winreg.QueryValue(key, None)).strip().strip('"')
        except OSError:
            continue
        if path and Path(path).is_file():
            return path
    for var in ("ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"):
        base = os.environ.get(var)
        if base and (path := Path(base) / "Microsoft" / "Edge" / "Application" / "msedge.exe").is_file():
            return str(path)
    return None


def open_in_browser(target: str) -> None:
    """打开界面或年度报告：Windows 上固定用 Edge，找不到 Edge 或不是 Windows 才用默认浏览器。

    不用默认浏览器：有的电脑的默认浏览器显示不出图表里的柱子和格子（坐标轴和文字都在），
    同一个页面在 Edge 里正常（2026-12 实际遇到）。Windows 10/11 都自带 Edge，采集本来也用它，
    固定用它，所有人看到的界面都一样。
    """
    edge = edge_exe()
    if edge:
        try:
            subprocess.Popen([edge, target], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, close_fds=True)
            return
        except OSError:
            pass
    webbrowser.open(target)


def log_tail(paths: Paths, lines: int = 12) -> str:
    try:
        text = log_file(paths).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""
    return "\n".join(text.splitlines()[-lines:])


class Startup:
    """一次启动：复用已有的界面服务，或者新起一个。poll() 返回 ready / waiting / failed。"""

    def __init__(self, paths: Paths):
        self.paths = paths
        self.error = ""
        self.proc: subprocess.Popen | None = None
        self.deadline = time.time() + START_TIMEOUT
        existing = read_state(paths)
        if existing:  # 已经在运行，或者上一次双击正在启动
            self.port, self.pid = existing["port"], existing["pid"]
        else:
            self.port = free_port()
            self.proc = start_server(paths, self.port)
            self.pid = self.proc.pid
            write_state(paths, self.pid, self.port)

    def poll(self) -> str:
        if healthy(self.port):
            return "ready"
        exited = self.proc.poll() is not None if self.proc else not pid_alive(self.pid)
        if exited:
            clear_state(self.paths)
            self.error = "界面服务启动失败。"
        elif time.time() > self.deadline:
            self.error = f"等了 {START_TIMEOUT} 秒界面还没有启动好。"
        else:
            return "waiting"
        tail = log_tail(self.paths)
        self.error += f"\n\n最近的日志（完整日志在 {log_file(self.paths)}）：\n{tail}" if tail else ""
        return "failed"


def _message_box(text: str, title: str = APP_TITLE) -> None:
    if sys.platform == "win32":
        import ctypes

        ctypes.windll.user32.MessageBoxW(None, text, title, 0x10)  # MB_ICONERROR
    else:
        print(f"{title}：{text}", file=sys.stderr)


def _splash(startup: Startup) -> str:
    """显示「正在启动」小窗口直到就绪或失败；没有 tkinter 时静默等待。"""
    try:
        import tkinter as tk
        from tkinter import ttk
    except ImportError:
        while (status := startup.poll()) == "waiting":
            time.sleep(0.5)
        return status

    result = {"status": "waiting"}
    root = tk.Tk()
    root.title(APP_TITLE)
    root.iconphoto(True, tk.PhotoImage(file=APP_ICON))
    root.resizable(False, False)
    root.attributes("-topmost", True)
    frame = ttk.Frame(root, padding=24)
    frame.pack()
    ttk.Label(frame, text=f"正在启动{APP_TITLE}……", font=("Microsoft YaHei UI", 12)).pack(anchor="w")
    ttk.Label(frame, text="好了会自动打开浏览器。第一次启动可能要等半分钟。", foreground="#555").pack(anchor="w", pady=(6, 12))
    bar = ttk.Progressbar(frame, mode="indeterminate", length=320)
    bar.pack()
    bar.start(12)
    root.update_idletasks()
    w, h = root.winfo_width(), root.winfo_height()
    root.geometry(f"+{(root.winfo_screenwidth() - w) // 2}+{(root.winfo_screenheight() - h) // 3}")

    def tick():
        status = startup.poll()
        if status == "waiting":
            root.after(400, tick)
        else:
            result["status"] = status
            root.destroy()

    def on_close():  # 关掉小窗口不影响后台继续启动，只是不再等它
        result["status"] = "closed"
        root.destroy()

    root.protocol("WM_DELETE_WINDOW", on_close)
    root.after(200, tick)
    root.mainloop()
    return result["status"]


def main() -> int:
    paths = get_paths().ensure()
    try:
        startup = Startup(paths)
        status = startup.poll()
        if status == "waiting":
            status = _splash(startup)
    except Exception as e:  # noqa: BLE001 - 启动器没有命令行窗口，任何错误都要弹窗告诉用户
        _message_box(f"启动失败：{e}")
        return 1
    if status == "ready":
        open_in_browser(url(startup.port))
        return 0
    if status == "failed":
        _message_box(startup.error)
        return 1
    return 0  # 用户关掉了「正在启动」窗口


def shutdown(paths: Paths | None = None, delay: float = 1.0) -> None:
    """界面里点「退出程序」：清掉状态文件，稍等让页面显示完提示，再结束界面服务进程。"""
    import threading

    clear_state(paths or get_paths())
    threading.Timer(delay, os._exit, (0,)).start()


def stop(paths: Paths | None = None) -> bool:
    """结束正在运行的界面服务及其后台任务（安装新版本、卸载前调用）。返回是否结束了什么。"""
    paths = paths or get_paths()
    state = read_state(paths)
    clear_state(paths)
    if not state:
        return False
    if sys.platform == "win32":
        subprocess.run(["taskkill", "/PID", str(state["pid"]), "/T", "/F"], capture_output=True,
                       creationflags=subprocess.CREATE_NO_WINDOW)
    else:
        import signal

        os.kill(state["pid"], signal.SIGTERM)
    return True


if __name__ == "__main__":
    # python -m core.launcher stop：给安装程序用；不带参数等同双击启动
    if sys.argv[1:] == ["stop"]:
        stop()
        sys.exit(0)
    sys.exit(main())
