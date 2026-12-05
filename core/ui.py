"""Streamlit 界面共用的小工具。

依赖瘦身的代价（PLAN 3.1）：pyarrow / pandas 被去掉了，界面里不能用 st.write_stream、st.dataframe、
st.*_chart 等组件（tests/test_streamlit_rules.py 会检查）。流式输出用 stream_markdown，图表用 chart()。

流畅度：页面里只影响一小块的控件（开关、输入框、单独的按钮）放进 @st.fragment，点了只重跑那一块，
不用把整页图表重新发一遍；第一次用到才加载的东西（向量模型、分词词典……）由 warm_up() 在后台提前加载。
"""
from __future__ import annotations

import os
import threading
import time
from collections.abc import Iterable
from pathlib import Path

import streamlit as st

from core import charts, db, tasks
from core.config import AppConfig, Paths, get_paths, load_config

WARMUP_ENV = "DOUYIN_AGENT_NO_WARMUP"  # 测试里设置：不在后台线程里加载真的向量模型

# 页面重跑时，Streamlit 会把还没刷新到的元素标成「过期」，0.5 秒后开始变淡；新出现的过期元素则直接闪成半透明。
# 改成过期 0.8 秒后才慢慢变淡：快的操作完全不闪，慢的操作（检查登录状态等）仍能看出「正在处理」
_GLOBAL_CSS = """<style>
[data-testid="stElementContainer"][data-stale="true"] {
  transition: none !important;
  animation: dy-stale .4s ease-in .8s both;
}
@keyframes dy-stale { from { opacity: 1; } to { opacity: .35; } }
</style>"""


def paths() -> Paths:
    return get_paths().ensure()


def config() -> AppConfig:
    return load_config(paths())


def data_version() -> float:
    """app.db（含 WAL）的修改时间，用作缓存键：数据一变缓存就失效。"""
    p = paths().db
    return max((f.stat().st_mtime for f in (p, p.with_name(p.name + "-wal")) if f.exists()), default=0.0)


def global_style() -> None:
    """每次运行都要调用（app.py）：只含 <style> 的 st.html 不占页面空间。"""
    st.html(_GLOBAL_CSS)


def warm_up(has_vectors: bool) -> None:
    """界面服务启动后，在后台把「第一次用到才加载」的东西准备好，第一次提问、第一次打开记忆库不用干等。

    每个服务进程只做一次（建好知识库后会再做一次，加载向量模型）；失败了也没关系，真正用到时会照常加载。
    """
    if os.environ.get(WARMUP_ENV):
        return
    _start_warm_up(str(paths().data), has_vectors)


@st.cache_resource(show_spinner=False)
def _start_warm_up(data_dir: str, has_vectors: bool) -> None:
    threading.Thread(target=_warm_up, args=(Paths(Path(data_dir)), has_vectors),
                     name="douyin-agent-warm-up", daemon=True).start()


def _warm_up(p: Paths, has_vectors: bool) -> None:
    try:
        from core.textutil import keywords

        keywords("预热分词词典")  # jieba 第一次分词要加载词典（统计、高频词、关键词检索都用）
        import openai  # noqa: F401 - 第一次提问时才 import，要半秒左右

        if not has_vectors:
            return
        from core.embedder import get_embedder
        from core.index import VectorStore

        emb = get_embedder(load_config(p), p)  # 和问答共用同一个实例
        if not emb.remote:
            emb.embed_query("预热")  # 加载本地向量模型，约 1 秒
        with db.session(p) as conn:
            VectorStore(conn).preload()
    except Exception:  # noqa: BLE001 - 预热只是提前做，失败了等真正用到时再加载、再报错
        pass


@st.cache_data(show_spinner=False, max_entries=4)
def _overview(_version: float, data_dir: str) -> dict:
    with db.session(Paths(Path(data_dir))) as conn:
        q = lambda sql: conn.execute(sql).fetchone()[0]  # noqa: E731
        return {
            "conversations": q("SELECT COUNT(*) FROM conversations"),
            "messages": q("SELECT COUNT(*) FROM messages"),
            "chunks": q("SELECT COUNT(*) FROM chunks"),
            "vectors": q("SELECT COUNT(*) FROM chunk_vectors"),
            "built_at": db.get_meta(conn, "built_at"),
            "contacts": [r[0] for r in conn.execute("SELECT name FROM conversations ORDER BY msg_count DESC")],
            "years": [int(r[0]) for r in conn.execute(
                "SELECT DISTINCT strftime('%Y', ts, 'unixepoch', 'localtime') FROM messages ORDER BY 1 DESC")],
        }


def overview() -> dict:
    return _overview(data_version(), str(paths().data))


@st.cache_data(show_spinner=False, max_entries=16)
def _stats(_version: float, data_dir: str, year: int | None, include_groups: bool) -> dict:
    from core.stats import compute

    with db.session(Paths(Path(data_dir))) as conn:
        return compute(conn, year=year, include_groups=include_groups)


def stats(year: int | None = None) -> dict:
    return _stats(data_version(), str(paths().data), year, config().privacy.include_groups)


@st.cache_data(show_spinner=False, max_entries=4)
def _profile_estimate(_version: float, data_dir: str, cfg_json: str) -> str:
    from core.profiler import estimate

    return estimate(Paths(Path(data_dir)), AppConfig.model_validate_json(cfg_json)).summary()


def profile_estimate() -> str:
    """「生成 / 更新画像」里的预估：要把聊得最多的几十个人的记录全读出来切窗口，数据或设置变了才重算。"""
    return _profile_estimate(data_version(), str(paths().data), config().model_dump_json())


def chart(fragment: str) -> None:
    """嵌入 core.charts 生成的图表（界面固定浅色主题，所以用浅色样式）。

    不能用 st.html：它的安全过滤会把 SVG 整个删掉（实测）。图表里的文字都已 html.escape，
    用 markdown 嵌入是安全的；整段 HTML 不能有空行，否则 markdown 会把后半段当普通文本。
    """
    st.markdown(f"<style>{charts.CSS_LIGHT}</style><div class='viz-root'>{fragment}</div>", unsafe_allow_html=True)


def stream_markdown(placeholder, chunks: Iterable[str]) -> str:
    """逐段刷新同一个占位符，代替 st.write_stream（后者会触发 pandas）。"""
    text = ""
    for piece in chunks:
        text += piece
        placeholder.markdown(text + " ▌")
    placeholder.markdown(text or "（没有回答）")
    return text


def start_task(title: str, steps: list[list[str]]) -> None:
    try:
        tasks.start(title, steps, paths())
    except tasks.TaskBusy as e:
        st.warning(str(e))
        return
    st.rerun()


def _render_task(task: tasks.Task) -> None:
    log = tasks.log_view(task.id, 10, paths())  # 任务运行时每秒调用一次：日志只读一遍
    lines = log.tail
    if task.running:
        pct = log.progress
        elapsed = f"已用 {time.time() - task.started_at:.0f} 秒"
        if tasks.cancelling(task.id, paths()):
            st.info(f"⏹ 正在取消：{task.title}（会在安全的地方停下，采集最多等 1 分钟左右，{elapsed}）")
        else:
            st.info(f"⏳ 正在进行：{task.title}（第 {task.step + 1}/{len(task.steps)} 步，{elapsed}）")
            # 用回调：点击后先请求取消，这次刷新就直接显示「正在取消」
            st.button("取消", key=f"cancel-{task.id}", icon=":material/stop_circle:",
                      on_click=tasks.cancel, args=(task.id, paths()))
        if pct is not None:
            st.progress(pct)
    elif task.status == "done":
        st.success(f"✅ 已完成：{task.title}")
    elif task.status == "cancelled":
        note = "已经采完的会话保存在本机，下次采集或点「重新建库」时会导入。" if task.title.startswith("采集") else ""
        st.warning(f"⏹ 已取消：{task.title}。{note}")
    else:
        st.error(f"❌ 没有成功：{task.title}。可以看下面的提示和日志找原因，修正后再试一次。")
    for hint in log.hints:  # 采集器报错翻译成的中文提示，比日志醒目
        st.warning(hint, icon="💡")
    if lines:
        with st.expander("运行日志", expanded=task.running):
            st.code("\n".join(lines), language=None)


@st.fragment(run_every=1)
def _poll(task_id: str) -> None:
    task = tasks.load(task_id, paths())
    if task is None:
        return
    if not task.running:
        st.cache_data.clear()  # 任务改了数据，统计缓存作废
        st.rerun(scope="app")
    _render_task(task)


def task_area(kinds: tuple[str, ...] | None = None) -> None:
    """页面顶部的任务面板：有任务在跑就每秒刷新；否则显示最近一次任务的结果（10 分钟内）。"""
    task = tasks.latest(paths())
    if task is None or (kinds and not any(task.title.startswith(k) for k in kinds)):
        return
    if task.running:
        _poll(task.id)
    elif task.finished_at and time.time() - task.finished_at < 600:
        _render_task(task)


def need_data() -> bool:
    """还没有导入数据时给出引导；返回 False 表示页面应该到此为止。"""
    if overview()["messages"]:
        return True
    st.info("还没有聊天记录。先去「导出与同步」采集抖音私信，或者导入已有的 ChatLab 文件。")
    st.page_link("views/sync.py", label="去导出与同步", icon=":material/sync:")
    return False
