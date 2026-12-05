"""抖音记忆助手 · 图形界面入口：uv run douyin-agent ui（或 streamlit run app.py）。"""
import os
from datetime import datetime

import streamlit as st

from core import tasks, ui
from core.launcher import LAUNCHER_ENV

st.set_page_config(page_title="抖音记忆助手", page_icon="💬", layout="wide")
ui.global_style()

cfg = ui.config()
info = ui.overview()
ready = cfg.llm_ready and info["vectors"] > 0
ui.warm_up(info["vectors"] > 0)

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
    if os.environ.get(LAUNCHER_ENV):  # 安装版没有命令行窗口可关，在这里退出
        if st.button("退出程序", icon=":material/power_settings_new:", width="stretch"):
            if running:
                st.caption("后台任务会继续在后台跑完，下次打开能看到结果。")
            st.success("已退出，可以关掉这个网页了。")
            from core.launcher import shutdown

            shutdown(ui.paths(), delay=2)

nav.run()
