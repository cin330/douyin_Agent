"""Streamlit 界面共用的小工具。

依赖瘦身的代价（PLAN 3.1）：pyarrow / pandas 被去掉了，界面里不能用 st.write_stream、st.dataframe、
st.*_chart 等组件（tests/test_streamlit_rules.py 会检查）。流式输出用 stream_markdown，图表用 chart()。
"""
from __future__ import annotations

import time
from collections.abc import Iterable
from pathlib import Path

import streamlit as st

from core import charts, db, tasks
from core.config import AppConfig, Paths, get_paths, load_config


def paths() -> Paths:
    return get_paths().ensure()


def config() -> AppConfig:
    return load_config(paths())


def data_version() -> float:
    """app.db（含 WAL）的修改时间，用作缓存键：数据一变缓存就失效。"""
    p = paths().db
    return max((f.stat().st_mtime for f in (p, p.with_name(p.name + "-wal")) if f.exists()), default=0.0)


@st.cache_data(show_spinner=False)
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


@st.cache_data(show_spinner=False)
def _stats(_version: float, data_dir: str, year: int | None, include_groups: bool) -> dict:
    from core.stats import compute

    with db.session(Paths(Path(data_dir))) as conn:
        return compute(conn, year=year, include_groups=include_groups)


def stats(year: int | None = None) -> dict:
    return _stats(data_version(), str(paths().data), year, config().privacy.include_groups)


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
    lines = tasks.log_tail(task.id, 10, paths())
    if task.running:
        pct = tasks.progress(task.id, paths())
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
    for hint in tasks.hints(task.id, paths()):  # 采集器报错翻译成的中文提示，比日志醒目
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
