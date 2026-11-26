"""年度报告：统计 + 图表 + （可选）AI 年度寄语 → 一个独立的 HTML 文件，浏览器直接打开。

报告里只有统计数字、昵称、表情名和视频主题，没有聊天原文。AI 寄语也只把统计数字发给大模型。
"""
from __future__ import annotations

import html
import time
from datetime import datetime
from pathlib import Path

from core import charts
from core.config import ROOT_DIR, AppConfig, Paths
from core.stats import WEEKDAYS, fmt_duration, stats_card


def _period(s: dict) -> str:
    y = s["range"].get("year")
    t = s["totals"]
    if y:
        return f"{y} 年"
    if t["first_ts"]:
        return f"{datetime.fromtimestamp(t['first_ts']):%Y-%m-%d} ~ {datetime.fromtimestamp(t['last_ts']):%Y-%m-%d}"
    return "全部"


def facts(s: dict) -> list[tuple[str, str]]:
    facts = []
    if s["busiest_day"]:
        b = s["busiest_day"]
        facts.append((f"{b['count']} 条", f"最忙的一天是 {b['date']}，主要在和「{b['contact']}」聊天"))
    if s["latest_night"]:
        n = s["latest_night"]
        facts.append((n["time"], f"你最晚的一条消息，{n['date']} 发给「{n['contact']}」"))
    facts.append((f"{s['late_night_ratio']:.0%}", "的消息发生在凌晨 0～5 点"))
    if s["contacts"]:
        streak = max(s["contacts"], key=lambda c: c["longest_streak"])
        facts.append((f"{streak['longest_streak']} 天", f"和「{streak['name']}」最长连续每天都聊天"))
        fast = min((c for c in s["contacts"] if c["my_reply_median"] is not None),
                   key=lambda c: c["my_reply_median"], default=None)
        if fast:
            facts.append((fmt_duration(fast["my_reply_median"]), f"你回复「{fast['name']}」的中位数时间，回得最快"))
    return facts


def narrative(s: dict, cfg: AppConfig, llm=None) -> str:
    from core.llm import LLMClient

    tpl = (ROOT_DIR / "prompts" / "annual_report.md").read_text(encoding="utf-8")
    prompt = (tpl.replace("{period}", _period(s)).replace("{stats}", stats_card(s))
              .replace("{facts}", "\n".join(f"- {v}：{d}" for v, d in facts(s))))
    return (llm or LLMClient(cfg)).chat([{"role": "user", "content": prompt}], max_tokens=1200).strip()


def facts_html(s: dict) -> str:
    cells = "".join(f'<div class="fact"><b>{html.escape(v)}</b>{html.escape(d)}</div>' for v, d in facts(s))
    return f'<div class="facts">{cells}</div>'


def relationship_table(s: dict, limit: int = 10) -> str:
    """关系温度表：消息占比、主动开启、回复中位数、最长连续聊天。"""
    e = html.escape
    rows = "".join(
        f"<tr><td>{e(c['name'])}</td><td class='num'>{c['my_ratio']:.0%}</td>"
        f"<td class='num'>{'-' if c['my_start_ratio'] is None else format(c['my_start_ratio'], '.0%')}</td>"
        f"<td class='num'>{e(fmt_duration(c['my_reply_median']))}</td>"
        f"<td class='num'>{e(fmt_duration(c['their_reply_median']))}</td>"
        f"<td class='num'>{c['longest_streak']} 天</td></tr>"
        for c in s["contacts"][:limit]
    )
    return (
        '<figure class="viz-card"><h3>关系温度</h3><p class="viz-sub">「主动开启」= 沉默 6 小时以上后先发消息；'
        "回复时间取中位数，超过 12 小时的不算回复</p><div class='viz-table'><table>"
        "<tr><th>聊天对象</th><th class='num'>我的消息占比</th><th class='num'>我主动开启</th>"
        f"<th class='num'>我回复</th><th class='num'>对方回复</th><th class='num'>最长连续</th></tr>{rows}</table></div></figure>"
    )


def render(s: dict, story: str | None = None) -> str:
    e = html.escape
    t = s["totals"]
    period = _period(s)
    body = [
        f"<h1>我的抖音私信报告 · {e(period)}</h1>",
        f'<p class="muted">{t["contacts"]} 个聊天对象 · 生成于 {time.strftime("%Y-%m-%d %H:%M")} · 数据只在你的电脑上</p>',
        f'<div class="hero">{t["messages"]:,}</div><p class="muted">条私信消息</p>',
        charts.stat_tiles([
            ("我发出", f"{t['mine']:,}", f"占 {t['mine'] / t['messages']:.0%}" if t["messages"] else None),
            ("活跃天数", f"{t['active_days']}", None),
            ("分享视频", f"{t['shares']:,}", f"{t['videos']:,} 个不同视频"),
            ("表情", f"{t['emoji']:,}", None),
            ("语音", f"{t['voice']:,}", None),
        ]),
    ]
    if story:
        paras = "".join(f"<p>{e(p)}</p>" for p in story.split("\n") if p.strip())
        body.append(f'<h2>年度寄语</h2><div class="prose">{paras}</div>')

    body.append("<h2>一年的聊天节奏</h2>")
    months = s["monthly"]
    single_year = len({m["month"][:4] for m in months}) == 1
    labels = [f"{int(m['month'][5:])}月" if single_year else m["month"] for m in months]
    body.append(charts.stacked_columns(
        "每月消息数", labels,
        [("我", [m["mine"] for m in months]), ("对方", [m["theirs"] for m in months])],
        subtitle="蓝色是你发出的，橙色是对方发来的",
    ))
    body.append(charts.heatmap(
        "什么时候最爱聊天", WEEKDAYS, [f"{h}点" for h in range(24)], s["heatmap"],
        subtitle="颜色越深，那个时段的消息越多",
    ))
    body.append(facts_html(s))

    body.append("<h2>和谁聊得最多</h2>")
    body.append(charts.hbar("消息数排行", [(c["name"], c["messages"]) for c in s["contacts"][:10]], unit="条"))
    body.append(relationship_table(s))

    if s["share_topics"]:
        body.append("<h2>分享视频的口味</h2>")
        topics = s["share_topics"][:10]
        body.append(charts.grouped_hbar(
            "分享视频的主题", [x["topic"] for x in topics],
            [("我发出", [x["sent"] for x in topics]), ("我收到", [x["received"] for x in topics])],
            subtitle="按分享次数统计；主题由 AI 根据视频标题归类",
        ))
        if s["share_authors_top"]:
            chips = "".join(f"<span>{e(a)}<small>{n}</small></span>" for a, n in s["share_authors_top"])
            body.append(f'<figure class="viz-card"><h3>你最常转发的作者</h3><div class="chips">{chips}</div></figure>')

    body.append("<h2>你的表达方式</h2>")
    if s["emoji_top"]:
        note = f"另有 {s['emoji_generic']:,} 个表情无法识别名字，未计入" if s["emoji_generic"] else None
        body.append(charts.hbar("最常用的表情", list(s["emoji_top"]), unit="次", subtitle=note, label_chars=12))
    if s["words_top"]:
        chips = "".join(f"<span>{e(w)}<small>{n}</small></span>" for w, n in s["words_top"])
        body.append(f'<figure class="viz-card"><h3>你的高频词</h3><p class="viz-sub">只统计你自己发的文字，'
                    f'去掉了「的、了、吗」这类常见词</p><div class="chips">{chips}</div></figure>')
    body.append("<footer>由抖音记忆助手在本机生成。统计由代码计算；年度寄语由 AI 根据统计数字撰写。</footer>")
    return charts.page(f"我的抖音私信报告 · {period}", "".join(body))


def write(s: dict, paths: Paths, story: str | None = None) -> Path:
    out_dir = paths.data / "reports"
    out_dir.mkdir(parents=True, exist_ok=True)
    year = s["range"].get("year")
    target = out_dir / (f"年度报告-{year}.html" if year else "全部聊天报告.html")
    target.write_text(render(s, story), encoding="utf-8")
    return target
