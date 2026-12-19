"""记忆空间：统计图表、个人画像（查看 / 编辑 / 生成）、年度报告、清空数据。"""
import html
import shutil
from datetime import datetime

import streamlit as st

from core import charts, tasks, ui
from core.report import facts_html, relationship_table
from core.stats import WEEKDAYS

paths = ui.paths()
cfg = ui.config()

st.title("记忆空间")
ui.task_area()
if not ui.need_data():
    st.stop()

info = ui.overview()
year_label = st.selectbox("时间范围", ["全部"] + [f"{y} 年" for y in info["years"]], index=0)
year = None if year_label == "全部" else int(year_label[:4])
s = ui.stats(year)
t = s["totals"]
if not t["messages"]:
    st.info("这个时间范围里没有聊天记录。")
    st.stop()

ui.chart(charts.stat_tiles([
    ("消息", f"{t['messages']:,}", f"我发出 {t['mine']:,}"),
    ("聊天对象", f"{t['contacts']}", None),
    ("活跃天数", f"{t['active_days']}", None),
    ("分享视频", f"{t['shares']:,}", f"{t['videos']:,} 个不同视频"),
    ("表情", f"{t['emoji']:,}", None),
    ("语音", f"{t['voice']:,}", None),
]))


def chips(pairs) -> str:
    return '<div class="chips">' + "".join(
        f'<span>{html.escape(str(a))}<small>{n}</small></span>' for a, n in pairs) + "</div>"


CHIP_CSS = (".chips{display:flex;flex-wrap:wrap;gap:8px}.chips span{background:var(--surface-2);border-radius:999px;"
            "padding:4px 12px;font-size:14px}.chips small{color:var(--text-muted);margin-left:4px}"
            ".facts{display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:12px;margin-bottom:16px}"
            ".fact{background:var(--surface-1);border:1px solid var(--border);border-radius:12px;padding:14px 16px;"
            "font-size:14px;color:var(--text-secondary)}.fact b{display:block;color:var(--text-primary);font-size:18px}")

tab_overview, tab_rel, tab_share, tab_expr, tab_profile, tab_report = st.tabs(
    ["聊天概览", "羁绊", "同频", "表达方式", "心象", "拾光"])

with tab_overview:
    months = s["monthly"]
    single = len({m["month"][:4] for m in months}) == 1
    ui.chart(charts.stacked_columns(
        "每月消息数", [f"{int(m['month'][5:])}月" if single else m["month"] for m in months],
        [("我", [m["mine"] for m in months]), ("对方", [m["theirs"] for m in months])],
        subtitle="蓝色是你发出的，橙色是对方发来的"))
    ui.chart(charts.heatmap("什么时候最爱聊天", WEEKDAYS, [f"{h}点" for h in range(24)], s["heatmap"],
                            subtitle="颜色越深，那个时段的消息越多"))
    ui.chart(f"<style>{CHIP_CSS}</style>" + facts_html(s))

with tab_rel:
    ui.chart(charts.hbar("消息数排行", [(c["name"], c["messages"]) for c in s["contacts"][:15]], unit="条"))
    ui.chart(relationship_table(s, limit=15))

with tab_share:
    if s["share_topics"]:
        topics = s["share_topics"][:10]
        ui.chart(charts.grouped_hbar(
            "分享视频的主题", [x["topic"] for x in topics],
            [("我发出", [x["sent"] for x in topics]), ("我收到", [x["received"] for x in topics])],
            subtitle="主题由 AI 根据视频标题归类；没有标题的视频暂不计入"))
        if s["share_authors_top"]:
            ui.chart(f"<style>{CHIP_CSS}</style><figure class='viz-card'><h3>你最常转发的作者</h3>"
                     + chips(s["share_authors_top"]) + "</figure>")
    else:
        st.info("还没有分享视频的主题数据。填好大模型 Key 后在「记忆同步」点「重新建库」即可归类。")

with tab_expr:
    if s["emoji_top"]:
        note = f"另有 {s['emoji_generic']:,} 个表情无法识别名字，未计入" if s["emoji_generic"] else None
        ui.chart(charts.hbar("最常用的表情", list(s["emoji_top"]), unit="次", subtitle=note, label_chars=12))
    if s["words_top"]:
        ui.chart(f"<style>{CHIP_CSS}</style><figure class='viz-card'><h3>你的高频词</h3>"
                 "<p class='viz-sub'>只统计你自己发的文字</p>" + chips(s["words_top"]) + "</figure>")

# 下面三块里的开关、输入框、按钮只影响自己那一块：放进 fragment，点了不用把整页图表重新发一遍


@st.fragment
def profile_section() -> None:
    st.caption("心象是栖语 AI 根据聊天记录生成的个人画像，回答问题时会参考它。可以直接修改；「手动补充」一节在重新生成时会保留。")
    if paths.profile.exists():
        text = paths.profile.read_text(encoding="utf-8")
        if st.toggle("编辑模式"):
            edited = st.text_area("my_profile.md", text, height=500, label_visibility="collapsed")
            if st.button("保存修改", type="primary"):
                paths.profile.write_text(edited, encoding="utf-8")
                st.toast("已保存")  # 不用重跑：输入框里就是刚保存的内容
        else:
            with st.container(border=True):
                st.markdown(text)
    else:
        st.info("还没有生成心象。")

    with st.expander("生成 / 更新心象", expanded=not paths.profile.exists()):
        st.text(ui.profile_estimate())
        if not cfg.llm_ready:
            st.warning("需要先在「初始配置」填写大模型 API Key。")
        elif st.button("开始生成", type="primary"):
            ui.start_task("生成心象", [["profile"]])


@st.fragment
def report_section() -> None:
    st.caption("拾光是可离线浏览的年度报告，包含上面所有图表和一段 AI 年度寄语（只把统计数字发给 AI）。")
    years = info["years"] or [datetime.now().year]
    c1, c2 = st.columns([1, 2])
    ry = c1.selectbox("年份", years)
    ai = c2.toggle("让 AI 写年度寄语", value=cfg.llm_ready, disabled=not cfg.llm_ready)
    if st.button("生成拾光", type="primary"):
        ui.start_task(f"生成拾光 · {ry}", [["report", "--year", str(ry)] + ([] if ai else ["--no-ai"])])
    report_file = paths.data / "reports" / f"拾光-{ry}.html"
    if not report_file.exists():  # 兼容更名前已生成的报告
        report_file = report_file.with_name(f"年度报告-{ry}.html")
    if report_file.exists():
        st.caption(f"上次生成：{datetime.fromtimestamp(report_file.stat().st_mtime):%Y-%m-%d %H:%M}")
        c1, c2, _ = st.columns([1, 1, 3])
        # 点下载时才读文件；下载不需要刷新页面
        c1.download_button("下载拾光", report_file.read_bytes, file_name=f"拾光-{ry}.html", mime="text/html",
                           width="stretch", on_click="ignore")
        if c2.button("在浏览器中打开", width="stretch"):
            from core.launcher import open_in_browser

            open_in_browser(report_file.as_uri())


@st.fragment
def clear_section() -> None:
    st.write("删除本机上导入的聊天记录、知识库、心象和拾光报告。API Key 等设置和已下载的模型会保留。")
    logout = st.checkbox("同时退出抖音登录（删除浏览器登录状态）")
    confirm = st.text_input("输入「删除」两个字确认")
    if st.button("永久删除", type="primary", disabled=confirm != "删除"):
        if tasks.current(paths):
            st.error("有任务正在进行，请等它完成后再删除。")
        else:
            targets = [paths.db, paths.db.with_name("app.db-wal"), paths.db.with_name("app.db-shm"),
                       paths.raw_jsonl, paths.profile, paths.data / "reports", paths.chat_history,
                       paths.collector / "chat.db", paths.collector / "chat.db-wal", paths.collector / "chat.db-shm",
                       paths.collector / "media", paths.collector / "conversations.json"]
            if logout:
                targets += [paths.collector / "browser_profile", paths.collector / "browser_channel.txt"]
            for target in targets:
                if target.is_dir():
                    shutil.rmtree(target, ignore_errors=True)
                elif target.exists():
                    target.unlink()
            st.cache_data.clear()
            st.session_state.pop("chat", None)  # 「栖语 AI」里还显示着的对话也清掉
            st.success("已删除。")
            st.rerun()  # 整页刷新：图表、侧边栏的数字都要清掉


with tab_profile:
    profile_section()

with tab_report:
    report_section()

# ---------- 清空数据 ----------
st.divider()
with st.expander("⚠️ 清空数据"):
    clear_section()
