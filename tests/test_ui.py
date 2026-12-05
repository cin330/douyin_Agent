"""Phase 4：用 Streamlit AppTest 把每个页面跑一遍（假模型、临时数据目录），以及后台任务。

这些测试也守着依赖瘦身：页面里一旦用了会触发 pyarrow / pandas 的组件，这里就会报 ModuleNotFoundError。
"""
import json
import time

import pytest
from streamlit.testing.v1 import AppTest

from core import tasks
from core.build import build
from core.config import ROOT_DIR, AppConfig, load_config, save_config
from core.loader import import_paths
from tests.fakes import FakeEmbedder, FakeLLM
from tests.fixtures.fake_chat import records, write_jsonl

PAGES = ["views/setup.py", "views/sync.py", "views/memory.py", "views/chat.py"]


def _app(page: str | None = None) -> AppTest:
    at = AppTest.from_file(str(ROOT_DIR / "app.py"), default_timeout=60).run()
    if page:
        at.switch_page(page).run()
    return at


def _errors(at: AppTest) -> list[str]:
    return [e.value for e in at.exception]


@pytest.fixture
def fakes(monkeypatch):
    emb = FakeEmbedder()
    monkeypatch.setattr("core.agent.get_embedder", lambda *a, **k: emb)
    monkeypatch.setattr("core.agent.LLMClient", lambda *a, **k: FakeLLM(answer="你们约了周六去香山 [1]"))
    return emb


@pytest.fixture
def with_data(paths, tmp_path, fakes):
    import_paths([write_jsonl(tmp_path / "xw.jsonl", records())], paths)
    cfg = AppConfig()
    cfg.llm.api_key = "sk-test"
    save_config(cfg, paths)
    build(paths, cfg, llm=FakeLLM(), embedder=fakes)
    return paths


@pytest.mark.parametrize("page", PAGES)
def test_pages_render_without_data(paths, fakes, page):
    at = _app(page)
    assert _errors(at) == []


@pytest.mark.parametrize("page", PAGES)
def test_pages_render_with_data(with_data, page):
    at = _app(page)
    assert _errors(at) == []


def test_default_page_is_setup_until_ready(paths, fakes):
    assert _app().title[0].value == "初始配置"


def test_default_page_is_chat_when_ready(with_data):
    assert _app().title[0].value == "智能对话"


def test_setup_saves_key(paths, fakes):
    at = _app("views/setup.py")
    at.text_input[2].input("sk-from-ui").run()  # base_url、模型名、API Key
    next(b for b in at.button if b.label == "保存").click().run()
    assert _errors(at) == []
    assert load_config(paths).llm.api_key == "sk-from-ui"


def test_chat_answers_with_sources(with_data):
    at = _app("views/chat.py")
    at.chat_input[0].set_value("我们约过去哪里爬山").run()
    assert _errors(at) == []
    assert any("你们约了周六去香山" in m.value for m in at.markdown)
    assert any(e.label.startswith("出处") for e in at.expander)


def test_chat_shows_triggered_skills(with_data):
    at = _app("views/chat.py")
    at.chat_input[0].set_value("最近心情不好，我们约过去哪里爬山").run()
    assert _errors(at) == []
    assert any("用到的回答技能：先接住情绪" in c.value for c in at.caption)


def test_chat_follow_up_gets_last_sources(with_data, monkeypatch):
    import core.agent

    seen = []
    real_ask = core.agent.ask
    monkeypatch.setattr(core.agent, "ask", lambda *a, **k: seen.append(k.get("last_sources")) or real_ask(*a, **k))
    at = _app("views/chat.py")
    at.chat_input[0].set_value("我们约过去哪里爬山").run()
    at.chat_input[0].set_value("然后呢").run()
    assert _errors(at) == []
    first_ids = at.session_state["chat"][1]["ids"]
    assert first_ids and seen == [None, first_ids]


def test_chat_history_survives_refresh(with_data):
    from core import chatlog

    at = _app("views/chat.py")
    at.chat_input[0].set_value("我们约过去哪里爬山").run()
    saved = chatlog.load(with_data)
    assert [m["role"] for m in saved] == ["user", "assistant"] and saved[1]["ids"]
    at = _app("views/chat.py")  # 新会话 = 刷新网页 / 重启程序
    assert _errors(at) == []
    assert any("你们约了周六去香山" in m.value for m in at.markdown)
    assert at.session_state["chat"] == saved  # 片段 ID 也读回来了，追问能接上
    next(b for b in at.button if b.label == "清空对话").click().run()
    assert not with_data.chat_history.exists()
    assert not any("你们约了周六去香山" in m.value for m in _app("views/chat.py").markdown)


def test_clear_data_removes_chat_history(with_data):
    from core import chatlog

    chatlog.save([{"role": "user", "content": "我们约过去哪里爬山"}], with_data)
    at = _app("views/memory.py")
    at.text_input[0].input("删除").run()
    next(b for b in at.button if b.label == "永久删除").click().run()
    assert _errors(at) == []
    assert not with_data.chat_history.exists()  # 刷新后会重新建出空的 app.db，所以不查它


def test_chat_skill_switch_saves_config(with_data):
    at = _app("views/chat.py")
    assert at.checkbox(key="skill_empathy").value
    at.checkbox(key="skill_empathy").uncheck().run()
    assert _errors(at) == []
    assert load_config(with_data).answer.disabled_skills == ["empathy"]
    at.checkbox(key="skill_empathy").check().run()
    assert load_config(with_data).answer.disabled_skills == []


def test_sync_lists_conversations(with_data):
    conv = with_data.collector / "conversations.json"
    conv.write_text(json.dumps({"discovered_at": int(time.time()), "items": [
        {"nickname": "小王", "time": "刚刚", "preview": ""},
        {"nickname": "甲, 乙, 丙", "time": "昨天", "preview": ""},
    ]}, ensure_ascii=False), encoding="utf-8")
    at = _app("views/sync.py")
    assert _errors(at) == []
    picker = at.multiselect[0]
    assert picker.options == ["小王（已导入）", "甲, 乙, 丙"]  # 名字带逗号的群聊也能选


def test_background_task_runs_cli(paths):
    task = tasks.start("测试任务", [["info"]], paths)
    with pytest.raises(tasks.TaskBusy):
        tasks.start("第二个任务", [["info"]], paths)
    for _ in range(120):
        task = tasks.load(task.id, paths)
        if not task.running:
            break
        time.sleep(0.25)
    assert task.status == "done" and task.exit_code == 0
    assert any("还没有导入" in line for line in tasks.log_tail(task.id, paths=paths))
    assert tasks.current(paths) is None


def test_failed_task_is_reported(paths):
    task = tasks.start("会失败的任务", [["import", "/不存在的文件.jsonl"], ["info"]], paths)
    for _ in range(120):
        task = tasks.load(task.id, paths)
        if not task.running:
            break
        time.sleep(0.25)
    assert task.status == "failed" and task.step == 0


def test_memory_page_renders_svg_charts(with_data):
    """st.html 会把 SVG 过滤掉，图表必须走 st.markdown（回归测试）。"""
    at = _app("views/memory.py")
    svgs = sum(m.value.count("<svg") for m in at.markdown)
    assert svgs >= 3 and _errors(at) == []


def test_sync_cookie_login_rejects_bad_input(paths, fakes):
    at = _app("views/sync.py")
    assert any(e.label.startswith("扫码登录不了") for e in at.expander)
    at.text_area[0].input("ttwid=abc").run()
    next(b for b in at.button if b.label == "导入 Cookie").click().run()
    assert _errors(at) == []
    assert any("sessionid" in e.value for e in at.error)


def test_quit_button_only_in_installed_app(paths, fakes, monkeypatch):
    assert not any(b.label == "退出程序" for b in _app().sidebar.button)  # 开发时用命令行窗口退出
    calls = []
    monkeypatch.setenv("DOUYIN_AGENT_LAUNCHER", "1")
    monkeypatch.setattr("core.launcher.shutdown", lambda *a, **k: calls.append(1))  # 真的调用会结束测试进程
    at = _app()
    next(b for b in at.sidebar.button if b.label == "退出程序").click().run()
    assert calls == [1] and any("已退出" in s.value for s in at.success)


def _fake_task(paths, status="running", title="采集并建库（1 个会话）"):
    task = tasks.Task(id="20990101-000000-ui0001", title=title, steps=[["export", "--name=小王"], ["build"]],
                      status=status, finished_at=None if status == "running" else time.time())
    tasks._save(task, paths)
    (tasks._dir(paths) / f"{task.id}.log").write_text("▶ 第 1/2 步：douyin-agent export\n", encoding="utf-8")
    return task


def test_running_task_can_be_cancelled(paths, fakes):
    task = _fake_task(paths)
    at = _app("views/sync.py")
    assert any("正在进行" in i.value for i in at.info)
    next(b for b in at.button if b.label == "取消").click().run()
    assert _errors(at) == []
    assert tasks.cancelling(task.id, paths)  # 执行器看到这个文件就会停下
    assert any("正在取消" in i.value for i in at.info)
    assert not any(b.label == "取消" for b in at.button)  # 不用再点第二次


def test_cancelled_task_is_not_shown_as_failure(paths, fakes):
    _fake_task(paths, status="cancelled")
    at = _app("views/sync.py")
    assert _errors(at) == [] and not at.error
    assert any("已取消" in w.value and "重新建库" in w.value for w in at.warning)
