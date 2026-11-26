"""导出与同步：扫码登录 → 选会话 → 采集并建库；或者导入已有的 ChatLab 文件。"""
import json
import time

import streamlit as st

from core import ui

paths = ui.paths()
info = ui.overview()

st.title("导出与同步")
ui.task_area()

# ---------- ① 登录 ----------
st.subheader("① 登录抖音")
st.caption("点「扫码登录」会在这台电脑上弹出一个浏览器窗口，用手机抖音扫码即可。登录状态保存在本机，之后不用重复登录。")
profile_dir = paths.collector / "browser_profile"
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

# ---------- ② 选择会话并采集 ----------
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
    # 昵称里有逗号的会话暂时选不了：采集命令用逗号分隔多个昵称（PLAN Phase 5 待修）
    selectable = [c["nickname"] for c in items if "," not in c["nickname"]]
    skipped = len(items) - len(selectable)
    imported = set(info["contacts"])
    chosen = st.multiselect(
        "选择会话（建议先选聊得最多的几个；官方号、直播间一般不用选）",
        selectable,
        default=[n for n in selectable if n in imported],
        format_func=lambda n: f"{n}（已导入）" if n in imported else n,
        placeholder="点这里选择会话",
    )
    if skipped:
        st.caption(f"有 {skipped} 个会话的名字里带逗号，暂时不能采集。")
    incremental = st.checkbox("只拉取新消息（已导入过的会话会快很多）", value=bool(imported))
    st.caption("采集时浏览器会自动打开私信页、逐个点开会话拉取记录，期间不要操作那个窗口。")
    if st.button("采集并建库", type="primary", disabled=not chosen):
        export = ["export", "--names", ",".join(chosen)] + (["--incremental"] if incremental else [])
        ui.start_task(f"采集并建库（{len(chosen)} 个会话）", [export, ["build"]])
elif profile_dir.exists():
    st.caption("点「刷新会话列表」获取你的私信会话。")

# ---------- ③ 导入文件 ----------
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

# ---------- ④ 维护 ----------
st.subheader("④ 知识库维护")
st.caption("清洗规则或设置改了以后，点「重新建库」只会重算有变化的部分；换了向量模型会自动全部重算。")
c1, c2, _ = st.columns([1, 1, 3])
if c1.button("重新建库", width="stretch", disabled=not info["messages"]):
    ui.start_task("重新建库", [["import", str(paths.raw_jsonl), "--no-copy"], ["build"]])
if c2.button("清空后全部重建", width="stretch", disabled=not info["messages"]):
    ui.start_task("全部重建", [["build", "--rebuild"]])
