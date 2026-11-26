"""统计（PLAN 6.7）：全部由代码精确计算，不经过大模型——数字不会被「编」出来。

compute() 返回一个可以直接转 JSON 的 dict，给命令行、年度报告、界面图表和问答的「统计卡片」共用。
时间按本机时区计算。
"""
from __future__ import annotations

import re
import sqlite3
import statistics
from collections import Counter, defaultdict
from datetime import date, datetime, timedelta

from core.etl import emoji_tokens
from core.textutil import keywords

REPLY_MAX_GAP = 12 * 3600      # 超过 12 小时不算「回复」
SILENCE_GAP = 6 * 3600         # 沉默 6 小时后的第一条消息算「主动开启话题」
LATE_NIGHT_HOURS = range(0, 5)
WEEKDAYS = ("周一", "周二", "周三", "周四", "周五", "周六", "周日")
_REPLY_PREFIX_RE = re.compile(r"^（回复.*?」）")


def year_range(year: int) -> tuple[int, int]:
    return int(datetime(year, 1, 1).timestamp()), int(datetime(year + 1, 1, 1).timestamp()) - 1


def _median(xs: list[int]) -> int | None:
    return int(statistics.median(xs)) if xs else None


def _longest_streak(days: set[date]) -> tuple[int, date | None]:
    best, best_end, run, prev = 0, None, 0, None
    for d in sorted(days):
        run = run + 1 if prev and d - prev == timedelta(days=1) else 1
        if run > best:
            best, best_end = run, d
        prev = d
    return best, best_end


def fmt_duration(seconds: int | None) -> str:
    if seconds is None:
        return "-"
    if seconds < 60:
        return f"{seconds} 秒"
    if seconds < 3600:
        return f"{seconds // 60} 分钟"
    return f"{seconds / 3600:.1f} 小时"


def compute(
    conn: sqlite3.Connection,
    *,
    year: int | None = None,
    since: int | None = None,
    until: int | None = None,
    conv_ids: list[str] | None = None,
    include_groups: bool = False,
) -> dict:
    if year is not None:
        since, until = year_range(year)
    sql = """SELECT m.conv_id, c.name, m.ts, m.is_me, m.kind, m.content, v.topic, v.author, m.item_id
             FROM messages m JOIN conversations c ON c.id = m.conv_id
             LEFT JOIN shared_videos v ON v.item_id = m.item_id WHERE 1=1"""
    args: list = []
    if not include_groups:
        sql += " AND c.type != 'group'"
    if since is not None:
        sql += " AND m.ts >= ?"
        args.append(since)
    if until is not None:
        sql += " AND m.ts <= ?"
        args.append(until)
    if conv_ids is not None:
        sql += f" AND m.conv_id IN ({','.join('?' * len(conv_ids))})" if conv_ids else " AND 0"
        args += conv_ids
    rows = conn.execute(sql + " ORDER BY m.conv_id, m.ts, m.id", args).fetchall()

    totals = Counter()
    monthly: dict[str, Counter] = defaultdict(Counter)
    heatmap = [[0] * 24 for _ in range(7)]
    days_all: Counter = Counter()
    day_contact: dict[str, Counter] = defaultdict(Counter)
    emoji_mine: Counter = Counter()
    words_mine: Counter = Counter()
    topics: dict[str, Counter] = defaultdict(Counter)
    authors_mine: Counter = Counter()
    videos: set[str] = set()
    latest_night = None
    per: dict[str, dict] = {}

    for r in rows:
        dt = datetime.fromtimestamp(r["ts"])
        me = bool(r["is_me"])
        side = "mine" if me else "theirs"
        totals["messages"] += 1
        totals[side] += 1
        totals[r["kind"]] += 1
        if r["kind"] == "text":
            totals[f"chars_{side}"] += len(r["content"])
        monthly[dt.strftime("%Y-%m")][side] += 1
        heatmap[dt.weekday()][dt.hour] += 1
        day = dt.strftime("%Y-%m-%d")
        days_all[day] += 1
        day_contact[day][r["name"]] += 1

        c = per.setdefault(r["conv_id"], {
            "name": r["name"], "conv_id": r["conv_id"], "messages": 0, "mine": 0, "theirs": 0,
            "my_replies": [], "their_replies": [], "my_starts": 0, "their_starts": 0,
            "days": set(), "first_ts": r["ts"], "last_ts": r["ts"], "shares_sent": 0, "shares_received": 0,
            "_prev": None,
        })
        c["messages"] += 1
        c[side] += 1
        c["days"].add(dt.date())
        c["last_ts"] = r["ts"]
        prev = c["_prev"]
        if prev is None or r["ts"] - prev[0] >= SILENCE_GAP:
            c["my_starts" if me else "their_starts"] += 1
        elif prev[1] != me and r["ts"] - prev[0] <= REPLY_MAX_GAP:
            c["my_replies" if me else "their_replies"].append(r["ts"] - prev[0])
        c["_prev"] = (r["ts"], me)

        if r["kind"] == "share":
            c["shares_sent" if me else "shares_received"] += 1
            if r["item_id"]:
                videos.add(r["item_id"])
            if r["topic"]:
                topics[r["topic"]]["sent" if me else "received"] += 1
            if me and r["author"]:
                authors_mine[r["author"]] += 1
        if me:
            if r["kind"] == "emoji":
                emoji_mine.update(emoji_tokens(r["content"]))
            elif r["kind"] in ("text", "voice"):
                text = _REPLY_PREFIX_RE.sub("", r["content"]).replace("[语音]", "")
                emoji_mine.update(emoji_tokens(text))
                words_mine.update(keywords(re.sub(r"\[[^\[\]]*\]", " ", text)))
            if dt.hour in LATE_NIGHT_HOURS:
                minute = dt.hour * 60 + dt.minute
                if latest_night is None or minute > latest_night[0]:
                    latest_night = (minute, dt, r["name"])

    contacts = []
    for c in per.values():
        streak, streak_end = _longest_streak(c["days"])
        starts = c["my_starts"] + c["their_starts"]
        contacts.append({
            "name": c["name"], "conv_id": c["conv_id"], "messages": c["messages"], "mine": c["mine"],
            "theirs": c["theirs"], "my_ratio": round(c["mine"] / c["messages"], 3),
            "my_reply_median": _median(c["my_replies"]), "their_reply_median": _median(c["their_replies"]),
            "my_starts": c["my_starts"], "their_starts": c["their_starts"],
            "my_start_ratio": round(c["my_starts"] / starts, 3) if starts else None,
            "active_days": len(c["days"]), "longest_streak": streak,
            "streak_end": streak_end.isoformat() if streak_end else None,
            "first_ts": c["first_ts"], "last_ts": c["last_ts"],
            "shares_sent": c["shares_sent"], "shares_received": c["shares_received"],
        })
    contacts.sort(key=lambda x: -x["messages"])

    busiest = max(days_all.items(), key=lambda kv: kv[1]) if days_all else None
    hours = [sum(heatmap[d][h] for d in range(7)) for h in range(24)]
    generic_emoji = emoji_mine.pop("[表情]", 0)
    return {
        "range": {"since": since, "until": until, "year": year},
        "totals": {
            "messages": totals["messages"], "mine": totals["mine"], "theirs": totals["theirs"],
            "chars_mine": totals["chars_mine"], "chars_theirs": totals["chars_theirs"],
            "active_days": len(days_all), "contacts": len(contacts),
            "voice": totals["voice"], "emoji": totals["emoji"], "shares": totals["share"], "images": totals["image"],
            "videos": len(videos),
            "first_ts": min((c["first_ts"] for c in contacts), default=None),
            "last_ts": max((c["last_ts"] for c in contacts), default=None),
        },
        "monthly": [{"month": m, "mine": v["mine"], "theirs": v["theirs"]} for m, v in sorted(monthly.items())],
        "heatmap": heatmap,
        "hours": hours,
        "late_night_ratio": round(sum(hours[h] for h in LATE_NIGHT_HOURS) / totals["messages"], 3) if rows else 0,
        "busiest_day": {"date": busiest[0], "count": busiest[1],
                        "contact": day_contact[busiest[0]].most_common(1)[0][0]} if busiest else None,
        "latest_night": {"time": latest_night[1].strftime("%H:%M"), "date": latest_night[1].strftime("%Y-%m-%d"),
                         "contact": latest_night[2]} if latest_night else None,
        "contacts": contacts,
        "emoji_top": emoji_mine.most_common(10),
        "emoji_generic": generic_emoji,
        "words_top": words_mine.most_common(20),
        "share_topics": sorted(
            ({"topic": t, "sent": v["sent"], "received": v["received"]} for t, v in topics.items()),
            key=lambda x: -(x["sent"] + x["received"]),
        ),
        "share_authors_top": authors_mine.most_common(10),
    }


def stats_card(s: dict, max_contacts: int = 8) -> str:
    """给问答用的统计摘要：模型回答「整体」类问题时以这里的数字为准。"""
    t = s["totals"]
    if not t["messages"]:
        return "（还没有聊天数据）"
    lines = [
        f"- 共 {t['contacts']} 个聊天对象、{t['messages']} 条消息（我发 {t['mine']} 条），"
        f"活跃 {t['active_days']} 天；语音 {t['voice']}、表情 {t['emoji']}、分享视频 {t['shares']} 次",
        f"- 最活跃的时段：{max(range(24), key=lambda h: s['hours'][h])} 点；"
        f"凌晨 0～5 点的消息占 {s['late_night_ratio']:.0%}",
    ]
    lines.append("- 聊天对象（按消息数）：")
    for c in s["contacts"][:max_contacts]:
        start = f"我主动开启话题占 {c['my_start_ratio']:.0%}" if c["my_start_ratio"] is not None else ""
        lines.append(
            f"  - {c['name']}：{c['messages']} 条（我占 {c['my_ratio']:.0%}），{start}，"
            f"我回复中位数 {fmt_duration(c['my_reply_median'])}、对方 {fmt_duration(c['their_reply_median'])}，"
            f"最长连续聊天 {c['longest_streak']} 天"
        )
    if s["share_topics"]:
        sent = sorted(s["share_topics"], key=lambda x: -x["sent"])[:6]
        recv = sorted(s["share_topics"], key=lambda x: -x["received"])[:6]
        lines.append("- 我分享出去的视频主题：" + "、".join(f"{x['topic']} {x['sent']}" for x in sent if x["sent"]))
        lines.append("- 我收到的视频主题：" + "、".join(f"{x['topic']} {x['received']}" for x in recv if x["received"]))
    if s["emoji_top"]:
        lines.append("- 我最常用的表情：" + "、".join(f"{e} {n}" for e, n in s["emoji_top"][:6]))
    if s["words_top"]:
        lines.append("- 我的高频词：" + "、".join(w for w, _ in s["words_top"][:15]))
    return "\n".join(lines)
