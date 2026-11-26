"""智能对话：带出处的问答、一键分析卡片、按我的语气回复。"""
from datetime import datetime, timedelta

import streamlit as st

from core import ui

cfg = ui.config()
info = ui.overview()

st.title("智能对话")
if not ui.need_data():
    st.stop()
if not cfg.llm_ready:
    st.warning("还没有填写大模型 API Key。")
    st.page_link("views/setup.py", label="去初始配置", icon=":material/settings:")
    st.stop()
if not info["vectors"]:
    st.warning("知识库还没建好。去「导出与同步」点「重新建库」。")
    st.stop()

# ---------- 筛选（作用于下面所有提问） ----------
c1, c2, c3 = st.columns([3, 2, 1])
contacts = c1.multiselect("只看这些聊天对象（不选 = 全部）", info["contacts"], placeholder="全部聊天对象")
period = c2.selectbox("时间范围", ["全部时间", "最近 7 天", "最近 30 天", "最近 90 天", "今年"])
show_sources = c3.toggle("显示出处", value=True)
now = datetime.now()
since = {
    "最近 7 天": now - timedelta(days=7), "最近 30 天": now - timedelta(days=30),
    "最近 90 天": now - timedelta(days=90), "今年": datetime(now.year, 1, 1),
}.get(period)
since_ts = int(since.timestamp()) if since else None

# ---------- 一键分析 ----------
CARDS = {
    "关系温度报告": "结合统计卡片和聊天片段，分析我和{who}的关系：亲密程度、谁更主动、聊天频率的变化、重要的转折点，最后给一句温和的建议。",
    "近期聊天复盘": "我最近都在和{who}聊些什么？有哪些值得注意的事情或变化？按时间顺序总结。",
    "我的聊天习惯": "根据统计卡片和用户画像，总结我的聊天习惯：活跃时间、回复速度、常用表情和口头禅、分享视频的口味。",
}
st.caption("一键分析")
cols = st.columns(len(CARDS) + 1)
card_question = None
for col, (name, tpl) in zip(cols, CARDS.items(), strict=False):
    if col.button(name, width="stretch"):
        who = "、".join(contacts) if contacts else "大家"
        card_question = tpl.format(who=who)
        if name == "近期聊天复盘" and since_ts is None:
            since_ts = int((now - timedelta(days=30)).timestamp())
style_mode = cols[-1].toggle("按我的语气回复")

st.session_state.setdefault("chat", [])
history = st.session_state["chat"]


def render_sources(sources) -> None:
    if not (show_sources and sources):
        return
    with st.expander(f"出处（{len(sources)} 段聊天）"):
        for i, src in enumerate(sources, 1):
            st.markdown(f"**[{i}]** {src['head']}")
            st.text(src["body"])


for msg in history:
    with st.chat_message(msg["role"]):
        st.markdown(msg["content"])
        render_sources(msg.get("sources"))
if not history:
    st.caption("试试问：「我和某某最近在聊什么？」「我们聊过去哪里玩吗？」「我平时喜欢分享什么视频？」")


def answer(question: str, label: str | None = None) -> None:
    from core.agent import ask
    from core.llm import LLMError

    shown = label or question
    history.append({"role": "user", "content": shown})
    with st.chat_message("user"):
        st.markdown(shown)
    with st.chat_message("assistant"):
        placeholder = st.empty()
        pairs = [(a["content"], b["content"]) for a, b in zip(history[:-1:2], history[1::2], strict=False)
                 if a["role"] == "user" and b["role"] == "assistant"]
        try:
            ans = ask(question, contacts=contacts or None, since=since_ts, history=pairs)
            if ans.note:
                st.caption(f"⚠️ {ans.note}")
            text = ui.stream_markdown(placeholder, ans.stream)
        except LLMError as e:
            placeholder.error(str(e))
            history.pop()
            return
        sources = [{"head": h.text.split("\n", 1)[0], "body": h.text.split("\n", 1)[-1]} for h in ans.sources]
        render_sources(sources)
    history.append({"role": "assistant", "content": text, "sources": sources})


if style_mode:
    with st.container(border=True):
        st.markdown("**按我的语气回复**：参考你平时发给这个人的消息，给出 3 条候选回复。")
        c1, c2 = st.columns([1, 3])
        who = c1.selectbox("回复谁", contacts or info["contacts"])
        incoming = c2.text_input("对方发来的消息")
        if st.button("生成回复", type="primary", disabled=not incoming):
            from core.agent import reply_in_my_style
            from core.llm import LLMError

            placeholder = st.empty()
            try:
                result = reply_in_my_style(incoming, who)
                if result.note:
                    st.warning(result.note)
                else:
                    ui.stream_markdown(placeholder, result.stream)
            except LLMError as e:
                placeholder.error(str(e))

question = st.chat_input("问问你的聊天记录……")
if card_question:
    answer(card_question)
elif question:
    answer(question)

if history:
    c1, _ = st.columns([1, 5])
    if c1.button("清空对话", width="stretch"):
        st.session_state["chat"] = []
        st.rerun()
    st.caption(f"提问范围：{'、'.join(contacts) if contacts else '全部聊天对象'} · {period}")
