"""导出与同步：扫码登录 → 选会话 → 采集并建库；或者导入已有的 ChatLab 文件。"""
import json
import time

import streamlit as st

from core import ui

paths = ui.paths()
info = ui.overview()

st.title("导出与同步")
ui.task_area()
profile_dir = paths.collector / "browser_profile"


# ---------- ① 登录 ----------
@st.fragment  # 检查登录状态要等几秒、粘贴 Cookie 会触发刷新：只重跑这一块
def login_section() -> None:
    st.subheader("① 登录抖音")
    st.caption("点「扫码登录」会在这台电脑上弹出一个浏览器窗口，用手机抖音扫码即可。登录状态保存在本机，之后不用重复登录。")
    c1, c2, _ = st.columns([1, 1, 3])
    if c1.button("扫码登录", type="primary", width="stretch"):
        ui.start_task("扫码登录", [["login"]])
    if c2.button("检查登录状态", width="stretch", disabled=not profile_dir.exists()):
        from core.collector.runner import run_worker

        result: dict = {}
        with st.spinner("正在检查……"):
            run_worker(["status"], on_event=lambda e: result.update(e) if e.get("event") == "status" else None)
        st.session_state["logged_in"] = bool(result.get("logged_in"))
    if "logged_in" in st.session_state:
        if st.session_state["logged_in"]:
            st.success("已登录")
        else:
            st.warning("登录已失效，请重新扫码")
    elif not profile_dir.exists():
        st.caption("还没有登录过。")

    with st.expander("扫码登录不了？用 Cookie 登录（备用）"):
        st.markdown(
            "1. 用电脑上的 Edge 或 Chrome 打开 **www.douyin.com** 并登录。\n"
            "2. 按 **F12** 打开开发者工具，切到「**网络**」（Network），按 **F5** 刷新页面。\n"
            "3. 在请求列表里点第一个 **www.douyin.com** 的请求，在右边「**请求标头**」里找到 **Cookie**，"
            "右键它的值 →「复制值」。\n"
            "4. 粘贴到下面的框里，点「导入 Cookie」。\n\n"
            "也可以粘贴 Cookie-Editor 等浏览器扩展导出的 JSON，或 cookies.txt 文件的内容。"
        )
        st.caption("⚠️ Cookie 等同于你的抖音账号密码：只粘贴到这里，不要发给任何人。导入后只保存在本机的浏览器登录目录里。")
        cookie_text = st.text_area("Cookie", height=100, placeholder="sessionid=...; ttwid=...; ...",
                                   label_visibility="collapsed")
        if st.button("导入 Cookie", disabled=not cookie_text.strip()):
            from core.collector.cookies import CookieError
            from core.collector.runner import import_cookies

            result: dict = {}
            try:
                with st.spinner("正在写入登录信息……"):
                    code = import_cookies(cookie_text, paths, on_event=lambda e: result.setdefault(e["event"], e))
            except CookieError as e:
                st.error(str(e))
            else:
                if code == 0:
                    st.session_state["logged_in"] = True
                    st.success("登录信息已导入，可以去下面刷新会话列表了。")
                else:
                    hint = result.get("hint") or result.get("error") or {}
                    st.error(hint.get("message") or "导入失败，请看看是不是还开着之前的采集浏览器窗口，关掉后再试。")


login_section()


# ---------- ② 选择会话并采集 ----------
@st.fragment  # 多选框每选一个会话都会刷新：只重跑这一块
def conversations_section() -> None:
    st.subheader("② 选择要采集的会话")
    conv_file = paths.collector / "conversations.json"
    c1, _ = st.columns([1, 4])
    if c1.button("刷新会话列表", width="stretch"):
        ui.start_task("刷新会话列表", [["conversations"]])
    items: list[dict] = []
    if conv_file.exists():
        data = json.loads(conv_file.read_text(encoding="utf-8"))
        items = data.get("items", [])
        st.caption(f"共 {len(items)} 个会话，更新于 {time.strftime('%m-%d %H:%M', time.localtime(data.get('discovered_at', 0)))}")
    if items:
        selectable = list(dict.fromkeys(c["nickname"] for c in items if c["nickname"]))
        imported = set(info["contacts"])
        chosen = st.multiselect(
            "选择会话（建议先选聊得最多的几个；官方号、直播间一般不用选）",
            selectable,
            default=[n for n in selectable if n in imported],
            format_func=lambda n: f"{n}（已导入）" if n in imported else n,
            placeholder="点这里选择会话",
        )
        incremental = st.checkbox("只拉取新消息（已导入过的会话会快很多）", value=bool(imported))
        st.caption("采集时浏览器会自动打开私信页、逐个点开会话拉取记录，期间不要操作那个窗口。")
        if st.button("采集并建库", type="primary", disabled=not chosen):
            # 一个昵称一个参数：昵称里可能有逗号
            export = ["export", *[f"--name={n}" for n in chosen]] + (["--incremental"] if incremental else [])
            ui.start_task(f"采集并建库（{len(chosen)} 个会话）", [export, ["build"]])
    elif profile_dir.exists():
        st.caption("点「刷新会话列表」获取你的私信会话。")


conversations_section()


# ---------- ③ 导入文件 ----------
@st.fragment
def import_section() -> None:
    st.subheader("③ 或者：导入已有的聊天记录文件")
    st.caption("支持 ChatLab 格式的 .jsonl / .json（例如 douyin-chat-export 导出的文件）。文件很大时，也可以直接放进 data/raw_jsonl/ 文件夹后点「重新建库」。")
    files = st.file_uploader("拖入文件", type=["jsonl", "json"], accept_multiple_files=True)
    if files and st.button("导入并建库", type="primary"):
        paths.raw_jsonl.mkdir(parents=True, exist_ok=True)
        saved = []
        for f in files:
            target = paths.raw_jsonl / f.name
            target.write_bytes(f.getbuffer())
            saved.append(str(target))
        ui.start_task(f"导入并建库（{len(saved)} 个文件）", [["import", *saved, "--no-copy"], ["build"]])


import_section()


# ---------- ④ 维护 ----------
st.subheader("④ 知识库维护")
st.caption("程序更新或设置改了以后，点「重新建库」会用新规则重新整理已采集的记录（不用重新采集），只重算有变化的部分；换了向量模型会自动全部重算。")
c1, c2, c3, _ = st.columns([1, 1, 1, 2])
if c1.button("重新建库", width="stretch", disabled=not info["messages"]):
    steps = [["import", str(paths.raw_jsonl), "--no-copy"], ["build"]]
    if (paths.collector / "chat.db").exists():  # 先用新的导出规则把已采集的记录重新导出一遍
        steps.insert(0, ["export", "--no-collect"])
    ui.start_task("重新建库", steps)
if c2.button("清空后全部重建", width="stretch", disabled=not info["messages"]):
    ui.start_task("全部重建", [["build", "--rebuild"]])
if c3.button("补全语音转写", width="stretch", disabled=not (paths.collector / "chat.db").exists(),
             help="采集时没转写成功的语音，再用抖音自带的语音转文字试一次（需要已登录，不会重新拉聊天记录）"):
    ui.start_task("补全语音转写", [["voices"], ["build"]])
