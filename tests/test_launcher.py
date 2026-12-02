"""安装版启动器（core/launcher.py）：复用已在运行的界面、启动失败时的说明、退出；以及安装包自带模型的查找。"""
import http.server
import json
import os
import subprocess
import sys
import threading

import pytest

from core import embedder, launcher
from core.config import AppConfig


@pytest.fixture
def health_server():
    """一个只会回答 /_stcore/health 的假界面服务。"""

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):  # noqa: N802 - http.server 的固定方法名
            ok = self.path == "/_stcore/health"
            self.send_response(200 if ok else 404)
            self.end_headers()
            self.wfile.write(b"ok" if ok else b"")

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield server.server_address[1]
    server.shutdown()


def test_state_roundtrip_and_dead_pid(paths):
    paths.ensure()
    assert launcher.read_state(paths) is None
    launcher.write_state(paths, os.getpid(), 8501)
    assert launcher.read_state(paths)["port"] == 8501
    # 进程已经不在了：当作没有在运行
    proc = subprocess.Popen([sys.executable, "-c", "pass"])
    proc.wait()
    launcher.write_state(paths, proc.pid, 8502)
    assert launcher.read_state(paths) is None
    launcher.state_file(paths).write_text("坏掉的内容", encoding="utf-8")
    assert launcher.read_state(paths) is None


def test_reuses_running_server(paths, health_server, monkeypatch):
    paths.ensure()
    launcher.write_state(paths, os.getpid(), health_server)
    monkeypatch.setattr(launcher, "start_server", lambda *a: pytest.fail("不该再启动一个"))
    startup = launcher.Startup(paths)
    assert startup.port == health_server and startup.poll() == "ready"


def test_failed_start_explains_with_log(paths, monkeypatch):
    paths.ensure()

    def fake_start(paths_, port):
        paths_.logs.mkdir(parents=True, exist_ok=True)
        launcher.log_file(paths_).write_text("ModuleNotFoundError: No module named 'streamlit'\n", encoding="utf-8")
        return subprocess.Popen([sys.executable, "-c", "raise SystemExit(1)"])

    monkeypatch.setattr(launcher, "start_server", fake_start)
    startup = launcher.Startup(paths)
    startup.proc.wait()
    assert startup.poll() == "failed"
    assert "启动失败" in startup.error and "No module named 'streamlit'" in startup.error
    assert launcher.read_state(paths) is None  # 失败后不留状态，下次双击重新启动


def test_stop_ends_server(paths):
    paths.ensure()
    proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    launcher.write_state(paths, proc.pid, 8501)
    try:
        assert launcher.stop(paths)
        assert proc.wait(timeout=10) is not None
    finally:
        proc.kill()
    assert not launcher.state_file(paths).exists()
    assert not launcher.stop(paths)  # 没在运行：什么也不做


def test_pid_alive():
    assert launcher.pid_alive(os.getpid())
    assert not launcher.pid_alive(0)


def test_free_port_skips_used(health_server):
    assert launcher.free_port(health_server) != health_server


def test_bundled_model_preferred(paths, tmp_path, monkeypatch):
    name = AppConfig().embedding.local_model
    monkeypatch.setattr(embedder, "BUNDLED_MODELS", tmp_path / "models")
    assert embedder.model_cache_dir(name, paths) == paths.models  # 开发环境：下载到 data/models
    (tmp_path / "models").mkdir()
    marker = tmp_path / "models" / embedder.BUNDLED_MARKER
    marker.write_text(json.dumps({"model": name}), encoding="utf-8")
    assert embedder.model_cache_dir(name, paths) == tmp_path / "models"  # 安装包自带：直接用
    # 自带的是别的模型（用户在设置里换了模型）：照常下载到 data/models
    marker.write_text(json.dumps({"model": "其它/模型"}), encoding="utf-8")
    assert embedder.model_cache_dir(name, paths) == paths.models
