"""栖语 AI：带出处的问答、一键分析卡片、按我的语气回复、回答技能开关。"""
from datetime import datetime, timedelta

import streamlit as st

from core import chatlog, ui
from core.config import save_config
from core.launcher import APP_ICON

cfg = ui.config()
info = ui.overview()

st.title("栖语 AI")
if not ui.need_data():
    st.stop()
if not cfg.llm_ready:
    st.warning("还没有填写大模型 API Key。")
    st.page_link("views/setup.py", label="去初始配置", icon=":material/settings:")
    st.stop()
if not info["vectors"]:
    st.warning("知识库还没建好。去「记忆同步」点「重新建库」。")
    st.stop()

# ---------- 筛选（作用于下面所有提问） ----------
c1, c2, c3, c4 = st.columns([3, 2, 1, 1], vertical_alignment="bottom")
contacts = c1.multiselect("只看这些聊天对象（不选 = 全部）", info["contacts"], placeholder="全部聊天对象")
period = c2.selectbox("时间范围", ["全部时间", "最近 7 天", "最近 30 天", "最近 90 天", "今年"])
show_sources = c3.toggle("显示出处", value=True)


def _toggle_skill(key: str) -> None:
    c = ui.config()
    off = [k for k in c.answer.disabled_skills if k != key]
    if not st.session_state[f"skill_{key}"]:
        off.append(key)
    c.answer.disabled_skills = off
    save_config(c, ui.paths())


@st.fragment  # 开关技能只重跑弹出框，不用把整段对话重画一遍
def skills_panel() -> None:
    from core.skills import load_skills

    st.caption("回答技能决定 AI 怎么说话、怎么用聊天记录。标着「每次回答」的始终生效，其它的在问题里出现对应的词时才用。")
    skill_errors: list[str] = []
    for sk in load_skills(ui.paths(), skill_errors):
        label = f"{sk.name}{'（自定义）' if sk.custom else ''}"
        st.checkbox(label, value=sk.enabled and sk.key not in cfg.answer.disabled_skills, key=f"skill_{sk.key}",
                    disabled=not sk.enabled, on_change=_toggle_skill, args=(sk.key,))
        st.caption(f"{sk.description}（{sk.when if sk.enabled else '技能文件里写了 enabled: false'}）")
    for err in skill_errors:
        st.warning(f"这个技能文件没读进来：{err}")
    st.caption(f"想自己加技能：在 `{ui.paths().skills}` 里放一个 .md 文件，格式照着内置技能（安装目录下的 "
               "`prompts/skills/`）写；文件名和内置技能相同就会替换它。")


with c4.popover("回答技能", icon=":material/psychology:", width="stretch"):
    skills_panel()
now = datetime.now()
since = {
    "最近 7 天": now - timedelta(days=7), "最近 30 天": now - timedelta(days=30),
    "最近 90 天": now - timedelta(days=90), "今年": datetime(now.year, 1, 1),
}.get(period)
since_ts = int(since.timestamp()) if since else None

# ---------- 一键分析 ----------
CARDS = {
    "羁绊 · 关系分析": "结合统计卡片和聊天片段，分析我和{who}的关系：亲密程度、谁更主动、聊天频率的变化、重要的转折点，最后给一句温和的建议。",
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
style_mode = cols[-1].toggle("语伴", help="按我的语气回复")

if "chat" not in st.session_state:  # 打开页面时接上次的对话（刷新网页、重启程序都不丢）
    st.session_state["chat"] = chatlog.load(ui.paths())
history = st.session_state["chat"]


def render_skills(names) -> None:
    if names:
        st.caption(f"用到的回答技能：{'、'.join(names)}")


def render_sources(sources) -> None:
    if not (show_sources and sources):
        return
    with st.expander(f"出处（{len(sources)} 段聊天）"):
        for i, src in enumerate(sources, 1):
            st.markdown(f"**[{i}]** {src['head']}")
            st.text(src["body"])


for msg in history:
    with st.chat_message(msg["role"], avatar=APP_ICON if msg["role"] == "assistant" else None):
        st.markdown(msg["content"])
        render_skills(msg.get("skills"))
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
    with st.chat_message("assistant", avatar=APP_ICON):
        placeholder = st.empty()
        pairs = [(a["content"], b["content"]) for a, b in zip(history[:-1:2], history[1::2], strict=False)
                 if a["role"] == "user" and b["role"] == "assistant"]
        last = history[-2] if len(history) >= 2 and history[-2]["role"] == "assistant" else {}
        try:
            ans = ask(question, contacts=contacts or None, since=since_ts, history=pairs,
                      last_sources=last.get("ids"))
            if ans.note:
                st.caption(f"⚠️ {ans.note}")
            text = ui.stream_markdown(placeholder, ans.stream)
        except LLMError as e:
            placeholder.error(str(e))
            history.pop()
            return
        sources = [{"head": h.text.split("\n", 1)[0], "body": h.text.split("\n", 1)[-1]} for h in ans.sources]
        skills = [s.name for s in ans.skills if not s.always]  # 每次都用的技能就不提了
        render_skills(skills)
        render_sources(sources)
    history.append({"role": "assistant", "content": text, "sources": sources, "skills": skills,
                    "ids": [h.chunk_id for h in ans.sources]})
    chatlog.save(history, ui.paths())


@st.fragment  # 选人、输入、生成都只重跑这一块，不用把整段对话重画一遍
def style_reply() -> None:
    with st.container(border=True):
        st.markdown("**语伴 · 按我的语气回复**：参考你平时发给这个人的消息，给出 3 条候选回复。")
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


def _clear_chat() -> None:
    st.session_state["chat"] = []  # 回调在页面重跑之前执行：点一次只刷新一次
    chatlog.clear(ui.paths())


if style_mode:
    style_reply()

question = st.chat_input("问问你的聊天记录……")
if card_question:
    answer(card_question)
elif question:
    answer(question)

if history:
    c1, _ = st.columns([1, 5])
    c1.button("清空对话", width="stretch", on_click=_clear_chat)
    st.caption(f"提问范围：{'、'.join(contacts) if contacts else '全部聊天对象'} · {period}"
               f" · AI 记得最近 {cfg.answer.history_turns} 轮对话 · 对话保存在本机，刷新后还在")
