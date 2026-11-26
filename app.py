"""抖音记忆助手 · 图形界面入口：uv run douyin-agent ui（或 streamlit run app.py）。"""
from datetime import datetime

import streamlit as st

from core import tasks, ui

st.set_page_config(page_title="抖音记忆助手", page_icon="💬", layout="wide")

cfg = ui.config()
info = ui.overview()
ready = cfg.llm_ready and info["vectors"] > 0

pages = [
    st.Page("views/setup.py", title="初始配置", icon=":material/settings:", default=not ready),
    st.Page("views/sync.py", title="导出与同步", icon=":material/sync:"),
    st.Page("views/memory.py", title="我的记忆库", icon=":material/psychology:"),
    st.Page("views/chat.py", title="智能对话", icon=":material/chat:", default=ready),
]
nav = st.navigation(pages)

with st.sidebar:
    st.caption("数据状态")
    st.markdown(
        f"- 聊天对象：**{info['conversations']}**\n"
        f"- 消息：**{info['messages']:,}** 条\n"
        f"- 知识库：**{info['vectors']:,}** 个片段"
    )
    if info["built_at"]:
        st.caption(f"上次建库：{datetime.fromtimestamp(int(info['built_at'])):%m-%d %H:%M}")
    running = tasks.current(ui.paths())
    if running:
        st.info(f"⏳ {running.title}")
    st.caption("所有数据都保存在本机的 data/ 目录")

nav.run()
