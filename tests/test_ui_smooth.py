"""界面流畅度相关：任务面板一次读完日志、旧任务记录清理、后台预热。"""
import os
import time

from core import index, tasks, ui
from core.build import build
from core.config import AppConfig, save_config
from core.loader import import_paths
from tests.fakes import FakeEmbedder, FakeLLM
from tests.fixtures.fake_chat import records, write_jsonl


def _write_task(paths, task_id: str, log: str, mtime: float) -> None:
    tasks._save(tasks.Task(id=task_id, title="测试", steps=[["info"]], status="done"), paths)
    log_file = tasks._dir(paths) / f"{task_id}.log"
    log_file.write_text(log, encoding="utf-8")
    for f in (log_file, log_file.with_suffix(".json")):
        os.utime(f, (mtime, mtime))


def test_log_view_matches_separate_reads(paths):
    log = "▶ 第 1/2 步\n采集 3/10\nSome warning here\n💡 登录已失效，请重新扫码\n采集 6/10\n💡 登录已失效，请重新扫码\n"
    _write_task(paths, "t1", log, time.time())
    view = tasks.log_view("t1", 10, paths)
    assert view.tail == tasks.log_tail("t1", 10, paths)
    assert view.progress == tasks.progress("t1", paths) == 0.6
    assert view.hints == tasks.hints("t1", paths) == ["登录已失效，请重新扫码"]
    assert tasks.log_view("不存在", 10, paths) == tasks.LogView([], None, [])


def test_prune_keeps_latest_tasks(paths):
    now = time.time()
    for i in range(5):
        _write_task(paths, f"t{i}", "日志\n", now - 100 + i)  # t4 最新
    (tasks._dir(paths) / "t0.cancel").write_text("1", encoding="utf-8")
    tasks._prune(paths, keep=2)
    left = sorted(p.name for p in tasks._dir(paths).iterdir())
    assert left == ["t3.json", "t3.log", "t4.json", "t4.log"]


def test_warm_up_preloads_vectors(paths, tmp_path, monkeypatch):
    emb = FakeEmbedder()
    import_paths([write_jsonl(tmp_path / "xw.jsonl", records())], paths)
    cfg = AppConfig()
    cfg.llm.api_key = "sk-test"
    save_config(cfg, paths)
    build(paths, cfg, llm=FakeLLM(), embedder=emb)
    monkeypatch.setattr("core.embedder.get_embedder", lambda *a, **k: emb)
    index._cache.clear()

    ui._warm_up(paths, has_vectors=True)  # 正式运行时在后台线程里跑，这里直接调用
    assert len(index._cache) == 1
    _, ids, mat = next(iter(index._cache.values()))
    assert ids and mat.shape[0] == len(ids)  # 整库向量已经在内存里，第一次提问不用再读


def test_memory_fragments_edit_profile_and_clear(paths, tmp_path):
    """记忆库里放进 fragment 的几块：编辑画像能保存，清空数据要输对确认词。"""
    from streamlit.testing.v1 import AppTest

    from core.config import ROOT_DIR

    import_paths([write_jsonl(tmp_path / "xw.jsonl", records())], paths)
    paths.profile.write_text("# 画像\n喜欢爬山\n", encoding="utf-8")
    at = AppTest.from_file(str(ROOT_DIR / "app.py"), default_timeout=60).run()
    at.switch_page("views/memory.py").run()
    assert not at.exception
    at.toggle[0].set_value(True).run()  # 编辑模式
    at.text_area[0].input("# 画像\n喜欢爬山和看海\n").run()
    next(b for b in at.button if b.label == "保存修改").click().run()
    assert not at.exception
    assert "看海" in paths.profile.read_text(encoding="utf-8")
    delete = next(b for b in at.button if b.label == "永久删除")
    assert delete.disabled
    at.text_input[0].input("删除").run()
    assert not next(b for b in at.button if b.label == "永久删除").disabled


def test_chat_clear_and_style_reply(paths, tmp_path, monkeypatch):
    """对话页：「清空对话」改成回调后一次就清空；「按我的语气回复」放进 fragment 后照常可用。"""
    from streamlit.testing.v1 import AppTest

    from core.config import ROOT_DIR

    emb = FakeEmbedder()
    monkeypatch.setattr("core.agent.get_embedder", lambda *a, **k: emb)
    monkeypatch.setattr("core.agent.LLMClient", lambda *a, **k: FakeLLM(answer="你们约了周六去香山 [1]"))
    import_paths([write_jsonl(tmp_path / "xw.jsonl", records())], paths)
    cfg = AppConfig()
    cfg.llm.api_key = "sk-test"
    save_config(cfg, paths)
    build(paths, cfg, llm=FakeLLM(), embedder=emb)

    at = AppTest.from_file(str(ROOT_DIR / "app.py"), default_timeout=60).run()
    at.switch_page("views/chat.py").run()
    at.chat_input[0].set_value("我们约过去哪里爬山").run()
    assert any("香山" in m.value for m in at.markdown)
    next(b for b in at.button if b.label == "清空对话").click().run()
    assert not at.exception
    assert at.session_state["chat"] == []
    assert not any(b.label == "清空对话" for b in at.button)

    next(t for t in at.toggle if t.label == "按我的语气回复").set_value(True).run()
    at.text_input[0].input("周末有空吗").run()
    next(b for b in at.button if b.label == "生成回复").click().run()
    assert not at.exception


def test_warm_up_never_raises(paths, monkeypatch):
    def broken(*a, **k):
        raise RuntimeError("模型下载失败")

    monkeypatch.setattr("core.embedder.get_embedder", broken)
    ui._warm_up(paths, has_vectors=True)  # 预热失败不能影响界面
