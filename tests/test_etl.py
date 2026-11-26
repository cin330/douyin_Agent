import random

import pytest

from core.etl import (
    CALL,
    EMOJI,
    FORWARD,
    IMAGE,
    SHARE,
    SYSTEM,
    VOICE,
    clean_message,
    is_emoji_only,
    normalize_text,
    normalize_ts,
    parse_share,
    strip_links,
)

CASES = [
    # 聊天
    (0, "周末一起去爬山吗？", "text", "周末一起去爬山吗？"),
    (0, "  好啊\r\n\r\n\r\n去哪  ", "text", "好啊\n去哪"),
    (0, "好\u200b的\ufeff，不见不散", "text", "好的，不见不散"),
    (0, "好啊[捂脸]去哪", "text", "好啊[捂脸]去哪"),
    (0, '{"text": "JSON 里的话"}', "text", "JSON 里的话"),
    (0, "哈哈 data:image/png;base64,iVBORw0KGgo= 看这个", "text", "哈哈 [图片] 看这个"),
    (99, "未知类型但有文字", "other", "未知类型但有文字"),
    # 表情包：专门的表情消息、纯表情文字、Unicode emoji
    (EMOJI, "[续火花]", "emoji", "[续火花]"),
    (EMOJI, "[表情]", "emoji", "[表情]"),
    (EMOJI, "捂脸", "emoji", "[捂脸]"),
    (EMOJI, "https://p3.douyinpic.com/sticker.webp", "emoji", "[表情]"),
    (EMOJI, "", "emoji", "[表情]"),
    (EMOJI, None, "emoji", "[表情]"),
    (EMOJI, "[1234567890123456789]", "emoji", "[表情]"),
    (EMOJI, "[sticker]", "emoji", "[表情]"),
    (0, "[sticker]", "emoji", "[表情]"),
    (EMOJI, "[晚上好-早点睡]", "emoji", "[晚上好-早点睡]"),
    (0, "[捂脸][捂脸][捂脸]", "emoji", "[捂脸][捂脸][捂脸]"),
    (0, "[憨笑]我也这么觉得", "text", "[憨笑]我也这么觉得"),
    (0, "[微笑][微笑]", "emoji", "[微笑][微笑]"),
    (0, "😂😂", "emoji", "😂😂"),
    (0, "👍🏻 ❤️", "emoji", "👍🏻 ❤️"),
    # 语音：带转写、不带转写、类型标对或标错
    (0, "[语音 3秒] 去香山吧，人少一点", "voice", "[语音] 去香山吧，人少一点"),
    (0, "[语音 2秒]", "voice", "[语音]"),
    (0, "[语音]", "voice", "[语音]"),
    (0, "[语音 60秒] 第一句\n第二句", "voice", "[语音] 第一句\n第二句"),
    (VOICE, "明天见", "voice", "[语音] 明天见"),
    (VOICE, "", "voice", "[语音]"),
    (VOICE, "https://cdn.example.com/a.mp3", "voice", "[语音]"),
    (VOICE, "C:\\Users\\a\\voice.amr", "voice", "[语音]"),
    # 其它媒体
    (0, "[视频 12秒]", "video", "[视频]"),
    (IMAGE, "data:image/jpeg;base64,/9j/4AAQ", "image", "[图片]"),
    (IMAGE, "", "image", "[图片]"),
    (0, "[图片未下载]", "image", "[图片]"),
    (SHARE, "[分享视频] 香山攻略 | @户外君 | https://www.douyin.com/video/42", "share", "[分享视频] 香山攻略 @户外君"),
    (0, "[分享视频] 标题 | @作者 | https://www.douyin.com/video/7", "share", "[分享视频] 标题 @作者"),
    (SHARE, "[分享商品] 登山杖 | https://www.douyin.com/product/1", "share", "[分享商品] 登山杖"),
    (0, "[一起看视频] 邀你一起看视频", "share", "[一起看视频] 邀你一起看视频"),
    (0, "[分享内容]", "share", "[分享]"),
    (24, "[分享直播] 游戏主播小明正在直播 | @游戏主播小明", "share", "[分享直播] 游戏主播小明正在直播 @游戏主播小明"),
    (24, "[分享图文] 我的小猫。#猫 | @撸猫日记 | https://www.douyin.com/note/77", "share", "[分享图文] 我的小猫。#猫 @撸猫日记"),
    (27, "[用户名片] 户外君 | 爱爬山 | https://www.douyin.com/user/x", "card", "[用户名片] 户外君 爱爬山"),
    (FORWARD, "小王: 去吗\n我: 去 https://a.com", "forward", "小王: 去吗\n我: 去"),
    (0, "[通话成功]", "call", "[通话]"),
    (CALL, "", "call", "[通话]"),
    (0, "好啊\n[引用视频] https://www.douyin.com/video/9", "text", "好啊\n[引用视频]"),
]

DROPPED = [
    (0, "[系统] 对方赞了你分享的视频"),
    (0, "[系统消息]"),
    (SYSTEM, "任何内容"),
    (0, "对方撤回了一条消息"),
    (0, "你撤回了一条消息"),
    (0, ""),
    (0, None),
    (0, "   \u200b  "),
    (0, '{"aweType": 9999}'),
]


@pytest.mark.parametrize(("mtype", "content", "kind", "text"), CASES)
def test_clean(mtype, content, kind, text):
    got = clean_message(mtype, content)
    assert got is not None, f"不应丢弃：{content!r}"
    assert (got.kind, got.text) == (kind, text)


@pytest.mark.parametrize(("mtype", "content"), DROPPED)
def test_dropped(mtype, content):
    assert clean_message(mtype, content) is None


def test_text_mentioning_recall_is_kept():
    got = clean_message(0, "我昨天不小心撤回了一条消息，你看到了吗？那条很重要的")
    assert got is not None and got.kind == "text"


def test_never_raises_on_junk():
    rng = random.Random(0)
    junk = [None, 0, 1.5, "", "[", "]", "{", "{}", "[]", {"a": 1}, [1, 2], "\x00\x01", "data:", "https://", "[语音"]
    types = [None, "", "abc", -1, 0, 1, 2, 3, 5, 24, 26, 80, 81, 99, 1000, 3.7]
    for _ in range(500):
        clean_message(rng.choice(types), rng.choice(junk))


def test_helpers():
    assert normalize_text({"a": "中"}) == '{"a": "中"}'
    assert strip_links("A | https://x.com/1 | B") == "A B"
    assert is_emoji_only("[a][b]") and not is_emoji_only("[a]哈") and not is_emoji_only("")


@pytest.mark.parametrize(
    ("raw", "sec"),
    [(1709298000, 1709298000), (1709298000123, 1709298000), (1709298000123456, 1709298000),
     ("1709298000", 1709298000), (None, 0), ("abc", 0), (-5, 0), (float("nan"), 0)],
)
def test_normalize_ts(raw, sec):
    assert normalize_ts(raw) == sec


@pytest.mark.parametrize(
    ("content", "item_id", "title", "author", "hashtags"),
    [
        ("[分享视频] 香山爬山攻略 #徒步 #北京周边 | @户外君 | https://www.douyin.com/video/7311",
         "7311", "香山爬山攻略 #徒步 #北京周边", "户外君", ("徒步", "北京周边")),
        ("[分享视频] A | B 两段标题 | @作者 | https://www.douyin.com/video/9\n小王: 好看",
         "9", "A | B 两段标题", "作者", ()),
        ("[分享视频]  | https://www.douyin.com/video/5", "5", "", "", ()),
        ("[分享视频] 图文笔记 #穿搭 | @博主 | https://www.douyin.com/note/66", "66", "图文笔记 #穿搭", "博主", ("穿搭",)),
        ("[分享视频] #重复 #重复 话题 | @a | https://www.douyin.com/video/1", "1", "#重复 #重复 话题", "a", ("重复",)),
        ("[分享动图] 猫猫 #萌宠 | @铲屎官 | https://www.douyin.com/note/8", "8", "猫猫 #萌宠", "铲屎官", ("萌宠",)),
    ],
)
def test_parse_share(content, item_id, title, author, hashtags):
    sh = parse_share(content)
    assert (sh.item_id, sh.title, sh.author, sh.hashtags) == (item_id, title, author, hashtags)


def test_share_without_video_link():
    assert parse_share("[分享商品] 登山杖 | https://www.douyin.com/product/1") is None
    got = clean_message(SHARE, "[分享视频] 没有链接的第三方格式")
    assert got.kind == "share" and got.share is None


def test_quoted_video_keeps_id():
    got = clean_message(0, "好啊\n[引用视频] https://www.douyin.com/video/9")
    assert got.text == "好啊\n[引用视频]" and got.share.item_id == "9"
