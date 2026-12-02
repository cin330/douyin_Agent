"""采集器导出链路：上游 chat.db（按上游表结构造的假数据）→ worker export → ChatLab JSONL → 本项目导入。"""
import json
import os
import sqlite3
import subprocess
import sys

from core import db
from core.config import ROOT_DIR
from core.loader import import_paths

UPSTREAM_SCHEMA = """
CREATE TABLE users (uid TEXT PRIMARY KEY, nickname TEXT, avatar_url TEXT, unique_id TEXT);
CREATE TABLE conversations (conv_id TEXT PRIMARY KEY, conv_type INTEGER DEFAULT 1, name TEXT,
    participant_uids TEXT DEFAULT '[]', last_message_time INTEGER DEFAULT 0, message_count INTEGER DEFAULT 0,
    avatar_url TEXT);
CREATE TABLE messages (msg_id TEXT PRIMARY KEY, conv_id TEXT NOT NULL, sender_uid TEXT, sender_name TEXT,
    content TEXT, msg_type INTEGER DEFAULT 1, media_url TEXT, media_local_path TEXT, timestamp INTEGER,
    seq INTEGER DEFAULT 0, raw_data TEXT, ref_msg TEXT);
CREATE TABLE voice_transcriptions (msg_id TEXT PRIMARY KEY, message_id TEXT NOT NULL,
    text_result TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'success', error TEXT,
    updated_at INTEGER NOT NULL DEFAULT 0);
"""


def _raw(cj: dict) -> str:
    return json.dumps({"content_json": json.dumps(cj, ensure_ascii=False)}, ensure_ascii=False)


def _make_upstream_db(collector_dir):
    collector_dir.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(collector_dir / "chat.db")
    conn.executescript(UPSTREAM_SCHEMA)
    conn.execute("INSERT INTO users VALUES ('1001', '我自己', NULL, NULL), ('2002', '小王', NULL, NULL)")
    conn.execute("INSERT INTO conversations (conv_id, conv_type, name, participant_uids, last_message_time) "
                 "VALUES ('0:1:1001:2002', 1, '小王', '[\"1001\", \"2002\"]', 1709298300)")
    rows = [
        ("srv_1", "2002", "周末去爬山吗", 1, None, 0),
        ("srv_2", "1001", "[捂脸]", 2, {"display_name": "[捂脸]", "aweType": 500}, 30),
        ("srv_3", "2002", "", 0, {"resource_url": {"skey": ""}, "duration": 3000}, 60),
        ("srv_4", "1001", "", 4, {"itemId": "7300000000000000009", "content_title": "香山攻略 #徒步",
                                  "content_name": "户外君"}, 90),
        ("srv_5", "2002", "", 0, {"tips": "{{1}}赞了你", "template": [{"key": 1, "name": "小王"}]}, 120),
        # 新分享卡片（aweType 11054）：item_id 是下划线写法，作者名在 im_dynamic_patch 里
        ("srv_6", "2002", "[分享图文]我的小猫。#猫", 0, {
            "aweType": 11054, "item_id": "7300000000000000010", "description": "[分享图文]我的小猫。#猫",
            "aweme_info": {"author_uid": "1", "item_id": "7300000000000000010"},
            "cover_url": {"url_list": ["https://p3.example.com/cover.jpg"]},
            "im_dynamic_patch": {"raw_data": json.dumps({
                "top_bottom_top": {"content": "我的小猫。#猫", "type": "im-text"},
                "top_bottom_content_right": {"content": "撸猫日记", "type": "im-text"}}, ensure_ascii=False)},
        }, 150),
        # 直播分享：上游会写成「[分享内容]」
        ("srv_7", "1001", "", 0, {"aweType": 0, "room_id": "10001", "room_owner_name": "游戏主播小明",
                                  "room_description": "游戏主播小明正在直播"}, 180),
    ]
    for seq, (mid, uid, content, mtype, cj, dt) in enumerate(rows):
        conn.execute(
            "INSERT INTO messages (msg_id, conv_id, sender_uid, sender_name, content, msg_type, timestamp, seq, raw_data)"
            " VALUES (?, '0:1:1001:2002', ?, NULL, ?, ?, ?, ?, ?)",
            (mid, uid, content, mtype, 1709298000 + dt, seq, _raw(cj) if cj else None),
        )
    conn.execute("INSERT INTO voice_transcriptions (msg_id, message_id, text_result) VALUES ('srv_3', '3', '去香山吧')")
    conn.commit()
    conn.close()


def test_worker_export_roundtrip(paths):
    _make_upstream_db(paths.collector)
    out_dir = paths.raw_jsonl
    env = {**os.environ, "DOUYIN_COLLECTOR_DATA_DIR": str(paths.collector), "PYTHONUTF8": "1"}
    proc = subprocess.run(
        [sys.executable, "-m", "core.collector.worker", "export", "--out-dir", str(out_dir)],
        capture_output=True, text=True, encoding="utf-8", env=env, cwd=ROOT_DIR, timeout=60,
    )
    assert proc.returncode == 0, proc.stdout + proc.stderr
    files = list(out_dir.glob("*.jsonl"))
    assert len(files) == 1 and files[0].name.startswith("小王_")

    lines = [json.loads(x) for x in files[0].read_text(encoding="utf-8").splitlines()]
    assert lines[0]["meta"]["convId"] == "0:1:1001:2002" and lines[0]["meta"]["ownerId"] == "1001"
    assert not any(str(x.get("content", "")).startswith("data:") for x in lines)

    reports, owner = import_paths(files, paths, copy=False)
    assert reports[0].error is None and owner == "1001"
    with db.session(paths) as conn:
        rows = {r["id"].split("#")[1]: dict(r) for r in conn.execute("SELECT * FROM messages")}
        all_videos = [dict(v) for v in conn.execute("SELECT * FROM shared_videos")]
    assert rows["srv_1"]["kind"] == "text" and rows["srv_1"]["is_me"] == 0
    assert rows["srv_2"]["kind"] == "emoji" and rows["srv_2"]["is_me"] == 1
    assert rows["srv_3"]["kind"] == "voice" and rows["srv_3"]["content"] == "[语音] 去香山吧"
    assert rows["srv_4"]["kind"] == "share" and rows["srv_4"]["item_id"] == "7300000000000000009"
    assert "srv_5" not in rows  # 系统消息被过滤
    videos = {v["item_id"]: v for v in all_videos}
    assert videos["7300000000000000009"]["title"] == "香山攻略 #徒步"
    assert videos["7300000000000000009"]["author"] == "户外君"
    card = videos["7300000000000000010"]
    assert card["title"] == "我的小猫。#猫" and card["author"] == "撸猫日记" and json.loads(card["hashtags"]) == ["猫"]
    assert rows["srv_6"]["kind"] == "share" and rows["srv_6"]["content"] == "[分享图文] 我的小猫。#猫 @撸猫日记"
    assert rows["srv_7"]["kind"] == "share" and rows["srv_7"]["content"] == "[分享直播] 游戏主播小明正在直播 @游戏主播小明"
    assert rows["srv_7"]["item_id"] is None
    card_line = next(x for x in lines if x.get("platformMessageId") == "srv_6")
    assert card_line["douyinShare"]["coverUrl"] == "https://p3.example.com/cover.jpg"


def test_worker_refuses_without_env(tmp_path):
    env = {k: v for k, v in os.environ.items() if k != "DOUYIN_COLLECTOR_DATA_DIR"}
    proc = subprocess.run(
        [sys.executable, "-m", "core.collector.worker", "status"],
        capture_output=True, text=True, encoding="utf-8", env=env, cwd=ROOT_DIR, timeout=60,
    )
    assert proc.returncode == 64


def test_worker_export_by_name_with_comma(paths):
    """会话名带逗号（群聊名常见）：--name 整个匹配，不会被拆开。"""
    _make_upstream_db(paths.collector)
    conn = sqlite3.connect(paths.collector / "chat.db")
    conn.execute("INSERT INTO conversations (conv_id, conv_type, name, last_message_time) "
                 "VALUES ('7300000000000000001', 2, '成员A, 成员B', 1709299000)")
    conn.execute("INSERT INTO messages (msg_id, conv_id, sender_uid, content, msg_type, timestamp, seq) "
                 "VALUES ('srv_g1', '7300000000000000001', '2002', '周末聚餐', 1, 1709299000, 0)")
    conn.commit()
    conn.close()
    env = {**os.environ, "DOUYIN_COLLECTOR_DATA_DIR": str(paths.collector), "PYTHONUTF8": "1"}

    def run(*names):
        out = paths.raw_jsonl / str(len(names))
        proc = subprocess.run(
            [sys.executable, "-m", "core.collector.worker", "export", "--out-dir", str(out),
             *[f"--name={n}" for n in names]],
            capture_output=True, text=True, encoding="utf-8", env=env, cwd=ROOT_DIR, timeout=60,
        )
        assert proc.returncode == 0, proc.stdout + proc.stderr
        headers = [json.loads(f.read_text(encoding="utf-8").splitlines()[0]) for f in out.glob("*.jsonl")]
        return sorted(h["meta"]["convId"] for h in headers)

    assert run("成员A, 成员B") == ["7300000000000000001"]
    assert run("成员A, 成员B", "小王") == ["0:1:1001:2002", "7300000000000000001"]


def test_resolve_names():
    from core.cli import resolve_names

    known = ["小王", "成员A, 成员B", "成员A"]
    assert resolve_names("小王,成员A", None, known) == ["小王", "成员A"]
    # 整个 --names 恰好是一个带逗号的会话名：不拆开
    assert resolve_names("成员A, 成员B", None, known) == ["成员A, 成员B"]
    assert resolve_names(None, ["成员A, 成员B"], known) == ["成员A, 成员B"]
    assert resolve_names("小王", ["小王", "成员A"], []) == ["小王", "成员A"]
    assert resolve_names(" , ", None, known) == []


def test_export_without_names_fails_fast(paths):
    from typer.testing import CliRunner

    from core.cli import app

    out = CliRunner().invoke(app, ["export"])
    assert out.exit_code == 2 and "请指定会话" in out.output
