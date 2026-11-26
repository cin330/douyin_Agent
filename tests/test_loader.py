import json

from typer.testing import CliRunner

from core import db
from core.cli import app
from core.loader import import_paths
from tests.fixtures.fake_chat import OWNER, SAMPLE, records, write_json, write_jsonl

DROPPED_IN_SAMPLE = 2  # 系统消息、撤回提示


def _messages(paths):
    with db.session(paths) as conn:
        return {r["id"].split("#")[1]: dict(r) for r in conn.execute("SELECT * FROM messages")}


def test_import_jsonl(paths, tmp_path):
    f = write_jsonl(tmp_path / "xw.jsonl", records())
    reports, owner = import_paths([f], paths)
    r = reports[0]
    assert r.error is None and owner == OWNER and r.owner_known
    assert r.conv_name == "小王" and r.conv_type == "private"
    assert r.total == len(SAMPLE)
    assert r.added == len(SAMPLE) - DROPPED_IN_SAMPLE and r.dropped == DROPPED_IN_SAMPLE
    assert r.kinds["emoji"] == 3 and r.kinds["voice"] == 2 and r.voice_with_text == 1

    msgs = _messages(paths)
    assert msgs["srv_2002_5"]["content"] == "[语音] 去香山吧，人少一点" and msgs["srv_2002_5"]["kind"] == "voice"
    assert msgs["srv_2002_2"]["content"] == "[续火花]" and msgs["srv_2002_2"]["kind"] == "emoji"
    assert msgs["srv_2002_1"]["is_me"] == 1 and msgs["srv_2002_0"]["is_me"] == 0
    assert msgs["srv_2002_13"]["content"] == "（回复小王「去香山吧，人少一点」）那就周六早上八点"
    assert "srv_2002_10" not in msgs and "srv_2002_11" not in msgs
    assert (paths.raw_jsonl / "xw.jsonl").exists()


def test_reimport_adds_nothing(paths, tmp_path):
    f = write_jsonl(tmp_path / "xw.jsonl", records())
    import_paths([f], paths)
    reports, _ = import_paths([f], paths)
    assert reports[0].added == 0 and reports[0].duplicates == len(SAMPLE) - DROPPED_IN_SAMPLE


def test_reimport_updates_changed_messages(paths, tmp_path):
    msgs = [(False, 0, 0, "第一版内容", {}), (True, 10, 0, "不变的内容", {})]
    import_paths([write_jsonl(tmp_path / "a.jsonl", records(messages=msgs))], paths)
    msgs = [(False, 0, 0, "第二版内容", {}), (True, 10, 0, "不变的内容", {}), (False, 20, 0, "新消息", {})]
    reports, _ = import_paths([write_jsonl(tmp_path / "a.jsonl", records(messages=msgs))], paths)
    r = reports[0]
    assert (r.added, r.updated, r.duplicates) == (1, 1, 1)
    assert "更新 1 条" in r.summary()
    assert _messages(paths)["srv_2002_0"]["content"] == "第二版内容"


def test_json_with_bom_and_millisecond_timestamps(paths, tmp_path):
    f = write_json(tmp_path / "xw.json", records(ts_scale=1000), bom=True)
    reports, _ = import_paths([f], paths)
    assert reports[0].error is None and reports[0].added == len(SAMPLE) - DROPPED_IN_SAMPLE
    with db.session(paths) as conn:
        first, last = conn.execute("SELECT first_ts, last_ts FROM conversations").fetchone()
    assert first == 1709298000 and last == 1709298000 + 360


def test_bad_lines_are_skipped(paths, tmp_path):
    f = write_jsonl(tmp_path / "xw.jsonl", records())
    with open(f, "a", encoding="utf-8") as fh:
        fh.write("{这一行坏了\n[1, 2]\n")
        fh.write('{"_type": "message", "sender": "2002", "content": "没有时间戳"}\n')
    reports, _ = import_paths([f], paths)
    r = reports[0]
    assert r.error is None and r.bad_lines == 2 and r.no_timestamp == 1
    assert r.added == len(SAMPLE) - DROPPED_IN_SAMPLE


def test_broken_file_does_not_stop_others(paths, tmp_path):
    bad = tmp_path / "in" / "bad.json"
    bad.parent.mkdir()
    bad.write_text("不是 JSON", encoding="utf-8")
    write_jsonl(tmp_path / "in" / "good.jsonl", records())
    reports, _ = import_paths([tmp_path / "in"], paths)
    by_name = {r.source: r for r in reports}
    assert by_name["bad.json"].error and by_name["good.jsonl"].added > 0


def test_owner_inferred_across_files(paths, tmp_path):
    a = write_jsonl(tmp_path / "a.jsonl", records(include_owner=False, conv_id=None))
    b = write_jsonl(
        tmp_path / "b.jsonl",
        records(contact="小李", contact_id="3003", include_owner=False, conv_id=None),
    )
    reports, owner = import_paths([a, b], paths)
    assert not reports[0].owner_known and owner == OWNER
    with db.session(paths) as conn:
        mine = conn.execute("SELECT COUNT(DISTINCT conv_id) FROM messages WHERE is_me = 1").fetchone()[0]
        names = {r[0] for r in conn.execute("SELECT name FROM conversations")}
    assert mine == 2 and names == {"小王", "小李"}


def test_single_file_without_owner_needs_manual_choice(paths, tmp_path):
    f = write_jsonl(tmp_path / "a.jsonl", records(include_owner=False, conv_id=None))
    _, owner = import_paths([f], paths)
    assert owner is None
    runner = CliRunner()
    out = runner.invoke(app, ["set-owner", OWNER])
    assert out.exit_code == 0, out.output
    with db.session(paths) as conn:
        assert conn.execute("SELECT COUNT(*) FROM messages WHERE is_me = 1").fetchone()[0] > 0


def test_conv_id_stable_without_conv_id_field(paths, tmp_path):
    recs = records(include_owner=False, conv_id=None)
    write_jsonl(tmp_path / "1.jsonl", recs)
    write_jsonl(tmp_path / "2.jsonl", recs)
    reports, _ = import_paths([tmp_path / "1.jsonl", tmp_path / "2.jsonl"], paths)
    assert reports[0].conv_id == reports[1].conv_id and reports[1].added == 0


def test_cli_import_and_info(paths, tmp_path):
    f = write_jsonl(tmp_path / "xw.jsonl", records())
    runner = CliRunner()
    out = runner.invoke(app, ["import", str(f)])
    assert out.exit_code == 0, out.output
    assert "小王" in out.output and "语音有转写文字的 1/2 条" in out.output
    out = runner.invoke(app, ["info"])
    assert out.exit_code == 0 and "[私聊] 小王" in out.output and "表情 3" in out.output


def test_cli_import_missing_file(paths, tmp_path):
    out = CliRunner().invoke(app, ["import", str(tmp_path / "nope.jsonl")])
    assert out.exit_code == 1 and "找不到文件" in out.output


def test_shared_videos(paths, tmp_path):
    f = write_jsonl(tmp_path / "xw.jsonl", records())
    reports, _ = import_paths([f], paths)
    assert reports[0].videos == 2
    with db.session(paths) as conn:
        videos = {r["item_id"]: dict(r) for r in conn.execute("SELECT * FROM shared_videos")}
        quoted = conn.execute("SELECT item_id FROM messages WHERE content LIKE '这个好！%'").fetchone()[0]
    v = videos["7300000000000000001"]
    assert v["title"] == "京郊徒步路线 #徒步 #周末去哪儿" and v["author"] == "户外君"
    assert json.loads(v["hashtags"]) == ["徒步", "周末去哪儿"] and v["first_seen"] == 1709298000 + 350
    assert videos["42"]["title"] == "香山爬山攻略"
    assert quoted == "7300000000000000001"


def test_cli_info_shows_videos(paths, tmp_path):
    import_paths([write_jsonl(tmp_path / "xw.jsonl", records())], paths)
    out = CliRunner().invoke(app, ["info"])
    assert "分享视频：2 个不同视频，其中 1 个标题里带 #话题" in out.output


def test_reimport_keeps_topic_and_fills_blanks(paths, tmp_path):
    msgs = [(False, 0, 24, "[分享视频]  | https://www.douyin.com/video/88", {})]
    import_paths([write_jsonl(tmp_path / "a.jsonl", records(messages=msgs))], paths)
    with db.session(paths) as conn:
        conn.execute("UPDATE shared_videos SET topic = '旅行户外' WHERE item_id = '88'")
    msgs = [(True, 10, 24, "[分享视频] 补上的标题 #露营 | @新作者 | https://www.douyin.com/video/88", {})]
    import_paths([write_jsonl(tmp_path / "b.jsonl", records(messages=msgs))], paths)
    with db.session(paths) as conn:
        v = dict(conn.execute("SELECT * FROM shared_videos WHERE item_id = '88'").fetchone())
    assert v["topic"] == "旅行户外" and v["title"] == "补上的标题 #露营" and v["author"] == "新作者"
    assert v["first_seen"] == 1709298000


def test_old_database_is_migrated(paths):
    import sqlite3

    old = sqlite3.connect(paths.db)
    old.executescript(
        "CREATE TABLE conversations (id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL, owner_id TEXT,"
        " source TEXT, msg_count INTEGER DEFAULT 0, first_ts INTEGER, last_ts INTEGER, imported_at INTEGER);"
        "CREATE TABLE messages (id TEXT PRIMARY KEY, conv_id TEXT NOT NULL, sender_id TEXT, sender_name TEXT,"
        " is_me INTEGER NOT NULL DEFAULT 0, ts INTEGER NOT NULL, type INTEGER NOT NULL, kind TEXT NOT NULL,"
        " content TEXT NOT NULL);"
    )
    old.close()
    with db.session(paths) as conn:
        msg_cols = {r[1] for r in conn.execute("PRAGMA table_info(messages)")}
        conv_cols = {r[1] for r in conn.execute("PRAGMA table_info(conversations)")}
    assert "item_id" in msg_cols and "owner_from_file" in conv_cols
