import pytest

from core import db
from core.masking import Masker, StreamUnmasker


@pytest.fixture
def conn(paths):
    c = db.connect(paths)
    yield c
    c.close()


@pytest.mark.parametrize(
    ("text", "masked"),
    [
        ("我电话 13812345678 有事打", "我电话 [手机号1] 有事打"),
        ("+86 138-1234-5678", "[手机号1]"),
        ("身份证 11010519491231002X", "身份证 [身份证1]"),
        ("卡号6222020200112233445", "卡号6222020200112233445"),  # 不满足 Luhn 校验，不是银行卡
        ("卡号4111111111111111", "卡号[银行卡1]"),
        ("邮箱 a.b@example.com 收", "邮箱 [邮箱1] 收"),
        ("看这个 https://example.com/test/ 好玩", "看这个 [链接1] 好玩"),
        ("加我vx：zhang_san88 吧", "加我vx：[微信号1] 吧"),
        ("视频ID 7300000000000000001 不该被当成手机号", "视频ID 7300000000000000001 不该被当成手机号"),
        ("普通聊天没有隐私", "普通聊天没有隐私"),
    ],
)
def test_mask(conn, text, masked):
    assert Masker(conn).mask(text) == masked


def test_same_value_same_placeholder_and_persisted(conn):
    m = Masker(conn)
    a = m.mask("13812345678 和 13900001111 还有 13812345678")
    assert a == "[手机号1] 和 [手机号2] 还有 [手机号1]"
    m.save()
    conn.commit()
    m2 = Masker(conn)
    assert m2.mask("再说一次 13812345678") == "再说一次 [手机号1]"
    assert m2.mask("新号码 13700002222") == "新号码 [手机号3]"
    assert m2.unmask("打 [手机号1] 或 [手机号9]") == "打 13812345678 或 [手机号9]"


def test_stream_unmasker_handles_split_placeholder(conn):
    m = Masker(conn)
    m.mask("13812345678")
    su = StreamUnmasker(m)
    pieces = ["他的号码是 [手", "机号", "1]，记一", "下 [1]"]
    out = "".join(su.feed(p) for p in pieces) + su.flush()
    assert out == "他的号码是 13812345678，记一下 [1]"


def test_stream_unmasker_without_masker():
    su = StreamUnmasker(None)
    assert su.feed("[手机号1]") == "[手机号1]" and su.flush() == ""
