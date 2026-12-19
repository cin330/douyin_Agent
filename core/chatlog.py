"""「栖语 AI」的聊天记录：存在 data/chat_history.json，刷新网页、重启程序后对话还在。

和其它私人数据一样只在本机；「清空对话」「清空数据」时删除。单独一个文件而不是放进 app.db：
界面用 app.db 的修改时间做缓存键（core.ui.data_version），每问一次就写库会让统计缓存全部失效。

每条消息就是界面里 st.session_state["chat"] 的一项：{"role", "content"}，回答还带 "sources"（出处）、
"skills"（用到的回答技能）、"ids"（片段的块 ID，追问时带上上一轮引用过的片段；重新建库后旧 ID 会被自动跳过）。
"""
from __future__ import annotations

import json
import os

from core.config import Paths

MAX_MESSAGES = 200  # 只留最近 100 轮，文件不会越存越大


def load(paths: Paths) -> list[dict]:
    try:
        raw = json.loads(paths.chat_history.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return []
    except (OSError, ValueError):  # 文件坏了（比如写到一半断电）就当没有，下次保存时覆盖
        return []
    items = raw.get("messages") if isinstance(raw, dict) else None
    if not isinstance(items, list):
        return []
    return [m for m in items if isinstance(m, dict) and m.get("role") in ("user", "assistant")
            and isinstance(m.get("content"), str)]


def save(messages: list[dict], paths: Paths) -> None:
    paths.ensure()
    data = {"version": 1, "messages": messages[-MAX_MESSAGES:]}
    # 先写临时文件再替换，避免写到一半崩溃留下坏文件
    tmp = paths.chat_history.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
    os.replace(tmp, paths.chat_history)


def clear(paths: Paths) -> None:
    paths.chat_history.unlink(missing_ok=True)
