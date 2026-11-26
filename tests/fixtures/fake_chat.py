"""生成假的 ChatLab 聊天记录。仓库里只允许出现这种假数据。"""
from __future__ import annotations

import json
from pathlib import Path

OWNER = "1001"
BASE_TS = 1709298000  # 2024-03-01 21:00 (UTC+8)

# (是否我发的, 相对秒数, ChatLab 类型, 内容, 额外字段)
SAMPLE = [
    (False, 0, 0, "周末一起去爬山吗？", {}),
    (True, 30, 0, "好啊[捂脸]去哪", {}),
    (False, 60, 5, "[续火花]", {}),
    (True, 90, 0, "[微笑][微笑]", {}),
    (False, 100, 0, "😂😂", {}),
    (False, 120, 0, "[语音 3秒] 去香山吧，人少一点", {}),
    (True, 150, 0, "[语音 2秒]", {}),
    (False, 180, 0, "[视频 12秒]", {}),
    (True, 200, 1, "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQ==", {}),
    (False, 220, 24, "[分享视频] 香山爬山攻略 | @户外君 | https://www.douyin.com/video/42", {}),
    (False, 240, 0, "[系统] 对方赞了你分享的视频", {}),
    (False, 250, 0, "对方撤回了一条消息", {}),
    (True, 260, 0, "[通话成功]", {}),
    (True, 300, 0, "那就周六早上八点", {"replyTo": {"replyToAuthor": "小王", "replyToContent": "去香山吧，人少一点"}}),
    (False, 320, 0, '{"text": "残留在JSON里的话"}', {}),
    (False, 340, 0, "好\u200b的\ufeff，不见不散", {}),
    (True, 350, 24, "[分享视频] 京郊徒步路线 #徒步 #周末去哪儿 | @户外君 | https://www.douyin.com/video/7300000000000000001", {}),
    (False, 360, 0, "这个好！\n[引用视频] https://www.douyin.com/video/7300000000000000001", {}),
]


def records(
    *,
    contact: str = "小王",
    contact_id: str = "2002",
    owner_id: str = OWNER,
    conv_id: str | None = "c-xiaowang",
    include_owner: bool = True,
    messages=None,
    base_ts: int = BASE_TS,
    ts_scale: int = 1,
) -> list[dict]:
    meta = {"name": f"与{contact}的对话", "platform": "douyin", "type": "private"}
    if include_owner:
        meta["ownerId"] = owner_id
    if conv_id:
        meta["convId"] = conv_id
    out = [
        {"_type": "header", "chatlab": {"version": "0.0.2", "exportedAt": base_ts, "generator": "test"}, "meta": meta},
        {"_type": "member", "platformId": owner_id, "accountName": "我自己"},
        {"_type": "member", "platformId": contact_id, "accountName": contact},
    ]
    for i, (mine, offset, mtype, content, extra) in enumerate(messages if messages is not None else SAMPLE):
        sender = owner_id if mine else contact_id
        out.append({
            "_type": "message",
            "sender": sender,
            "accountName": "我自己" if mine else contact,
            "timestamp": (base_ts + offset) * ts_scale,
            "type": mtype,
            "content": content,
            "platformMessageId": f"srv_{contact_id}_{i}",
            **extra,
        })
    return out


def write_jsonl(path: Path, recs: list[dict], *, bom: bool = False) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    text = "\n".join(json.dumps(r, ensure_ascii=False) for r in recs) + "\n"
    path.write_text(text, encoding="utf-8-sig" if bom else "utf-8")
    return path


def write_json(path: Path, recs: list[dict], *, bom: bool = False) -> Path:
    header = next(r for r in recs if r["_type"] == "header")
    doc = {
        "chatlab": header["chatlab"],
        "meta": header["meta"],
        "members": [{k: v for k, v in r.items() if k != "_type"} for r in recs if r["_type"] == "member"],
        "messages": [{k: v for k, v in r.items() if k != "_type"} for r in recs if r["_type"] == "message"],
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(doc, ensure_ascii=False, indent=2), encoding="utf-8-sig" if bom else "utf-8")
    return path
