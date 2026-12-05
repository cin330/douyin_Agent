"""「智能对话」聊天记录的保存和读回（data/chat_history.json）。"""
import json

from core import chatlog


def _turn(i: int) -> list[dict]:
    return [
        {"role": "user", "content": f"第{i}个问题：我们约过去哪里爬山"},
        {"role": "assistant", "content": f"第{i}个回答：香山 [1]", "skills": ["讲回忆"],
         "sources": [{"head": "[与「小王」的私聊 | 2024-03-01]", "body": "小王: 去香山吧"}], "ids": ["c1", "c2"]},
    ]


def test_roundtrip_keeps_chinese_and_fields(paths):
    assert chatlog.load(paths) == []  # 还没聊过
    msgs = _turn(1) + _turn(2)
    chatlog.save(msgs, paths)
    assert chatlog.load(paths) == msgs
    assert "香山" in paths.chat_history.read_text(encoding="utf-8")  # 中文不转义，方便用户自己打开看
    assert not paths.chat_history.with_suffix(".json.tmp").exists()


def test_only_recent_messages_are_kept(paths, monkeypatch):
    monkeypatch.setattr(chatlog, "MAX_MESSAGES", 4)
    chatlog.save([m for i in range(5) for m in _turn(i)], paths)
    assert [m["content"][:3] for m in chatlog.load(paths)] == ["第3个", "第3个", "第4个", "第4个"]


def test_broken_or_odd_file_is_ignored(paths):
    paths.ensure()
    paths.chat_history.write_text("{写到一半", encoding="utf-8")
    assert chatlog.load(paths) == []
    paths.chat_history.write_text(json.dumps([1, 2]), encoding="utf-8")
    assert chatlog.load(paths) == []
    paths.chat_history.write_text(json.dumps({"messages": [
        {"role": "user", "content": "留下"}, {"role": "system", "content": "丢掉"}, {"role": "assistant"}, "丢掉",
    ]}, ensure_ascii=False), encoding="utf-8")
    assert chatlog.load(paths) == [{"role": "user", "content": "留下"}]


def test_clear(paths):
    chatlog.clear(paths)  # 没有文件也不报错
    chatlog.save(_turn(1), paths)
    chatlog.clear(paths)
    assert not paths.chat_history.exists() and chatlog.load(paths) == []
