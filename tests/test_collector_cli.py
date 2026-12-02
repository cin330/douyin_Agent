"""采集相关命令的编排：报错翻译成中文提示（core/collector/errors.py）、致命提示时停止、语音补全后重新导入。"""
from typer.testing import CliRunner

from core import tasks
from core.cli import app
from core.collector import errors


def test_match_known_errors():
    cases = {
        "playwright._impl._errors.Error: BrowserType.launch_persistent_context: Failed to create a ProcessSingleton":
            "浏览器还开着",
        "Chromium distribution 'msedge' is not found at C:/Edge": "没找到可用的浏览器",
        "Page.goto: net::ERR_INTERNET_DISCONNECTED at https://www.douyin.com/": "连不上抖音",
        "Target page, context or browser has been closed": "浏览器窗口被关掉了",
        "[!] 页面有二维码 → 登录态实际无效，请重新扫码或导入新 Cookie": "登录已失效",
        "[!] 页面有验证码/滑块 → 触发了风控，需要人工通过": "人工验证",
        "  [!] 抖音接口拒绝了请求（HTTP 429），后面的会话不再采集": "频率限制",
        "[-] 未找到会话": "改版",
        "[-] 没有匹配的会话。全部会话名称:": "刷新会话列表",
        "  [!] 无法找到会话「小王」，跳过 (DOM中有 3 个会话: [])": "已跳过",
    }
    for line, expected in cases.items():
        hint = errors.match(line)
        assert hint and expected in hint.message, line
    assert errors.match("  [*] batch #1: fetched=50 saved=50") is None
    # 「无法找到会话」不能被「未找到会话」规则误认成整个页面打不开
    assert not errors.match("  [!] 无法找到会话「小王」，跳过").fatal


def test_only_final_outcomes_are_fatal():
    fatal = {line for line in ("[-] 登录超时", "[-] 未找到会话", "[-] 没有匹配的会话。")
             if errors.match(line).fatal}
    assert len(fatal) == 3
    # 诊断信息可能出现在「第一次没加载出来、重试成功」的过程中，不能让整个采集算失败
    for line in ("[!] 页面有登录按钮 → 大概率未登录", "[!] 等待会话列表超时，第 1 次重试...",
                 "[!] 等待会话列表超时（已重试 3 次），页面可能未完全加载"):
        hint = errors.match(line)
        assert hint is None or not hint.fatal, line


def test_friendly_keeps_unknown_errors():
    assert "浏览器窗口被关掉了" in errors.friendly(RuntimeError("Browser has been closed"))
    assert errors.friendly(ValueError("奇怪的错误")) == "采集出错：ValueError: 奇怪的错误"


def test_export_stops_after_fatal_hint(paths, monkeypatch):
    calls = []

    def fake_run_worker(args, on_line=None, on_event=None, paths=None):
        calls.append(args[0])
        on_event({"event": "hint", "message": "在会话列表里没找到你选的会话", "fatal": True})
        return 0

    monkeypatch.setattr("core.collector.runner.run_worker", fake_run_worker)
    out = CliRunner().invoke(app, ["export", "--name", "小王"])
    assert out.exit_code == 3
    assert calls == ["extract"]  # 没有继续导出、导入旧数据
    assert "💡 在会话列表里没找到你选的会话" in out.output


def test_task_hints_from_log(paths):
    log_dir = paths.logs / "tasks"
    log_dir.mkdir(parents=True)
    (log_dir / "t1.log").write_text("▶ 第 1/2 步\n💡 浏览器窗口被关掉了\n[*] 其它\n💡 浏览器窗口被关掉了\n💡 连不上抖音\n",
                                    encoding="utf-8")
    assert tasks.hints("t1", paths) == ["浏览器窗口被关掉了", "连不上抖音"]
    assert tasks.hints("missing", paths) == []


def test_voices_reexports_only_when_something_new(paths, monkeypatch):
    calls = []
    succeeded = {"n": 0}

    def fake_run_worker(args, on_line=None, on_event=None, paths=None):
        calls.append(args)
        if args[0] == "voices":
            on_event({"event": "voices", "voices": 3, "succeeded": succeeded["n"]})
        return 0

    monkeypatch.setattr("core.collector.runner.run_worker", fake_run_worker)
    out = CliRunner().invoke(app, ["voices"])
    assert out.exit_code == 0 and "没有新转写出的语音" in out.output
    assert [c[0] for c in calls] == ["voices"]

    calls.clear()
    succeeded["n"] = 2
    out = CliRunner().invoke(app, ["voices", "--name", "成员A, 成员B"])
    assert out.exit_code == 0, out.output
    assert calls[0] == ["voices", "--name=成员A, 成员B"]
    assert calls[1][0] == "export" and calls[1][-1] == "--name=成员A, 成员B"


def test_export_no_collect_reexports_without_browser(paths, monkeypatch):
    calls = []
    monkeypatch.setattr("core.collector.runner.run_worker",
                        lambda args, on_line=None, on_event=None, paths=None: calls.append(args) or 0)
    out = CliRunner().invoke(app, ["export", "--no-collect"])
    assert out.exit_code == 2 and "还没有采集过" in out.output and calls == []

    (paths.collector / "chat.db").write_bytes(b"")
    out = CliRunner().invoke(app, ["export", "--no-collect"])
    assert out.exit_code == 0, out.output
    assert [c[0] for c in calls] == ["export"]  # 没有 extract：不打开浏览器
