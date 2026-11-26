"""消息清洗（PLAN 6.2）。

输入一条 ChatLab 消息的 (type, content)，输出 Cleaned(kind, text)；返回 None 表示丢弃。
判断以**内容为主、类型为辅**：导出工具标错类型时（上游把语音、视频、系统消息都标成 TEXT），
仍能靠内容特征识别出表情、语音、聊天。任何输入都不会抛异常。

内容格式参照上游 exporter._resolve_message，类型编号参照 ChatLab v0.0.2。
"""
from __future__ import annotations

import json
import re
from dataclasses import dataclass

# ChatLab 消息类型
TEXT, IMAGE, VOICE, VIDEO, FILE, EMOJI = 0, 1, 2, 3, 4, 5
LINK, LOCATION = 7, 8
RED_PACKET, TRANSFER, POKE, CALL, SHARE, REPLY, FORWARD, CONTACT = 20, 21, 22, 23, 24, 25, 26, 27
SYSTEM, RECALL, OTHER = 80, 81, 99

# 清洗后的类别，统计和画像按它区分
KINDS = ("text", "emoji", "voice", "image", "video", "share", "card", "forward", "call", "file", "location", "money", "other")

MAX_FORWARD_CHARS = 1000

_INVISIBLE_RE = re.compile(r"[\u200b-\u200f\u2028\u2029\u202a-\u202e\u2060-\u2064\ufeff\x00-\x08\x0b\x0c\x0e-\x1f\x7f]")
_BLANK_LINES_RE = re.compile(r"\n\s*\n+")
_SPACES_RE = re.compile(r"[ \t　]+")
_URL_RE = re.compile(r"https?://\S+")
_DATA_URL_RE = re.compile(r"data:[\w/+.-]+;base64,[A-Za-z0-9+/=]+")
_PATH_RE = re.compile(r"^(?:[A-Za-z]:\\|/|\.{1,2}/)\S+\.\w{2,5}$")

_BRACKET = r"\[[^\[\]\n]{1,20}\]"
_UNICODE_EMOJI = r"\U0001f000-\U0001faff\u2600-\u27bf\u2b00-\u2bff\ufe0f\u200d\U0001f3fb-\U0001f3ff"
_EMOJI_ONLY_RE = re.compile(rf"^(?:{_BRACKET}|[{_UNICODE_EMOJI}]|\s)+$")
_BRACKET_ONLY_RE = re.compile(rf"^(?:{_BRACKET})+$")

_VOICE_RE = re.compile(r"^\[语音(?:\s*\d+(?:\.\d+)?\s*(?:秒|s|″|\"))?\]\s*")
_VIDEO_RE = re.compile(r"^\[视频(?:\s*\d+(?:\.\d+)?\s*(?:秒|s))?\]\s*")
_IMAGE_LABELS = ("[图片]", "[图片未下载]", "[照片]")
_CALL_LABELS = ("[通话成功]", "[视频通话邀请]", "[语音通话]", "[视频通话]", "[通话]")
_SYSTEM_EXACT = ("[系统消息]",)
_SYSTEM_PREFIX = ("[系统] ", "[系统]")
_RECALL_RE = re.compile(r"^.{0,30}撤回了一条消息[。.]?$")
_SHARE_PREFIX = ("[分享", "[一起看视频]", "[链接]")
_LABEL_PREFIX_RE = re.compile(r"^\[[^\[\]\n]{1,8}\]")
_NUMERIC_LABEL_RE = re.compile(r"^\[\d{6,}\]$")
_GENERIC_EMOJI = ("[sticker]", "[Sticker]", "[动画表情]", "[自定义表情]")


_VIDEO_URL_RE = re.compile(r"douyin\.com/(?:video|note)/(\d+)")
_HASHTAG_RE = re.compile(r"#([^\s#@|，。！？,!?]{1,30})")


@dataclass(frozen=True)
class ShareInfo:
    """分享视频的基本信息：来自消息本身。主题分类和视频详情在建库、采集时另外补充。"""

    item_id: str
    title: str
    author: str
    hashtags: tuple[str, ...] = ()


@dataclass(frozen=True)
class Cleaned:
    kind: str
    text: str
    share: ShareInfo | None = None


def normalize_text(value) -> str:
    """任意值 → 干净的字符串：去不可见字符、统一换行、压缩空白。"""
    if value is None:
        return ""
    if not isinstance(value, str):
        value = json.dumps(value, ensure_ascii=False) if isinstance(value, dict | list) else str(value)
    s = _INVISIBLE_RE.sub("", value.replace("\r\n", "\n").replace("\r", "\n"))
    s = _SPACES_RE.sub(" ", s)
    s = _BLANK_LINES_RE.sub("\n", s)
    return "\n".join(line.strip() for line in s.split("\n")).strip()


def strip_links(text: str) -> str:
    """去掉链接和 data URL，并清理留下的分隔符：`标题 | @作者 | https://...` → `标题 @作者`。"""
    text = _DATA_URL_RE.sub("", _URL_RE.sub("", text))
    lines = []
    for line in text.split("\n"):
        parts = [p.strip() for p in line.split("|")]
        line = " ".join(p for p in parts if p)
        if line:
            lines.append(line)
    return "\n".join(lines).strip()


def parse_share(content: str) -> ShareInfo | None:
    """解析上游格式 `[分享视频] 标题 | @作者 | https://www.douyin.com/video/<id>`（后面可能还有评论行）。

    标题里本身可能含有 ` | `，所以按「链接段」「@作者段」识别，剩下的才是标题。
    """
    m = _VIDEO_URL_RE.search(content)
    if not m:
        return None
    first = _LABEL_PREFIX_RE.sub("", content.split("\n", 1)[0], count=1)
    segments = [seg.strip() for seg in first.split("|")]
    author = ""
    title_parts = []
    for seg in segments:
        if not seg or _URL_RE.search(seg):
            continue
        if seg.startswith("@") and len(seg) > 1:
            author = seg[1:].strip()
        else:
            title_parts.append(seg)
    title = " | ".join(title_parts).strip()
    return ShareInfo(m.group(1), title, author, tuple(dict.fromkeys(_HASHTAG_RE.findall(title))))


def _is_url_or_path(s: str) -> bool:
    return bool(_URL_RE.fullmatch(s) or _PATH_RE.match(s) or s.startswith("data:"))


def is_emoji_only(text: str) -> bool:
    return bool(text) and bool(_EMOJI_ONLY_RE.match(text))


def _emoji_label(c: str) -> str:
    if not c or _is_url_or_path(c) or c.startswith("{") or _NUMERIC_LABEL_RE.match(c) or c in _GENERIC_EMOJI:
        # 纯数字标签：贴纸链接里编码的名字本身就是数字，对理解内容没有帮助
        return "[表情]"
    if _BRACKET_ONLY_RE.match(c) or is_emoji_only(c):
        return c
    return f"[{c[:20]}]"


def _text_from_json(c: str) -> str | None:
    """上游没解析掉的 JSON 残留：尽量捞出里面的文字。"""
    try:
        obj = json.loads(c)
    except (json.JSONDecodeError, ValueError):
        return None
    if not isinstance(obj, dict):
        return None
    for key in ("text", "content", "description", "content_title", "title"):
        v = obj.get(key)
        if isinstance(v, str) and v.strip() and not v.strip().startswith("{"):
            return v
    return None


def clean_message(msg_type, content) -> Cleaned | None:
    try:
        t = int(msg_type)
    except (TypeError, ValueError):
        t = TEXT
    c = normalize_text(content)

    # 1. 系统消息、撤回提示：丢弃
    if t in (SYSTEM, RECALL) or c in _SYSTEM_EXACT or c.startswith(_SYSTEM_PREFIX) or _RECALL_RE.match(c):
        return None

    # 2. 语音：保留转写文字
    if _VOICE_RE.match(c) or t == VOICE:
        text = _VOICE_RE.sub("", c).strip()
        if _is_url_or_path(text) or text.startswith("{"):
            text = ""
        return Cleaned("voice", f"[语音] {text}" if text else "[语音]")

    # 3. 视频
    if _VIDEO_RE.match(c) or t == VIDEO:
        rest = strip_links(_VIDEO_RE.sub("", c))
        if _is_url_or_path(rest):
            rest = ""
        return Cleaned("video", f"[视频] {rest}" if rest else "[视频]")

    # 4. 图片（包括嵌在 JSONL 里的 base64 图片）
    if t == IMAGE or c in _IMAGE_LABELS or c.startswith("data:image"):
        return Cleaned("image", "[图片]")

    # 5. 表情包
    if t == EMOJI:
        return Cleaned("emoji", _emoji_label(c))

    # 6. 通话
    if t == CALL or c in _CALL_LABELS:
        return Cleaned("call", "[通话]")

    # 7. 分享视频 / 商品 / 链接卡片：去链接保留标题和作者
    if t in (SHARE, LINK) or c.startswith(_SHARE_PREFIX):
        text = strip_links(c)
        # 上游无法识别的分享卡片会写成「[分享内容]」
        return Cleaned("share", "[分享]" if text in ("", "[分享内容]") else text, parse_share(c))

    # 8. 名片、合并转发、文件、位置、红包转账
    if t == CONTACT or c.startswith("[用户名片]"):
        return Cleaned("card", strip_links(c) or "[名片]")
    if t == FORWARD:
        text = strip_links(c)
        return Cleaned("forward", text[:MAX_FORWARD_CHARS] or "[聊天记录]")
    if t == FILE:
        return Cleaned("file", f"[文件] {c}" if c and not _is_url_or_path(c) else "[文件]")
    if t == LOCATION:
        return Cleaned("location", f"[位置] {strip_links(c)}".strip())
    if t in (RED_PACKET, TRANSFER):
        return Cleaned("money", "[红包]" if t == RED_PACKET else "[转账]")
    if t == POKE:
        return None

    # 9. 普通聊天
    if c.startswith("{"):
        extracted = _text_from_json(c)
        if extracted is None:
            return None
        c = normalize_text(extracted)
    if _DATA_URL_RE.search(c):
        c = _DATA_URL_RE.sub("[图片]", c)
    quoted = None
    if "[引用视频]" in c:
        quoted = parse_share(c[c.index("[引用视频]"):])
        c = strip_links(c)
    if not c:
        return None
    if is_emoji_only(c):
        return Cleaned("emoji", _emoji_label(c))
    return Cleaned("text" if t in (TEXT, REPLY) else "other", c, quoted)


_EMOJI_TOKEN_RE = re.compile(r"\[[^\[\]\n]{1,20}\]|[\U0001F300-\U0001FAFF]")


def emoji_tokens(text: str) -> list[str]:
    """拆出一条消息里的每个表情：方括号标签和常见 emoji 图形字符。"""
    return _EMOJI_TOKEN_RE.findall(text)


def is_low_value(text: str) -> bool:
    """画像抽样时跳过：短句、纯表情、纯占位符。"""
    return len(text) < 4 or is_emoji_only(text)


def normalize_ts(ts) -> int:
    """统一成秒：兼容毫秒、微秒时间戳和数字字符串。"""
    try:
        v = float(ts or 0)
    except (TypeError, ValueError):
        return 0
    if v != v or v <= 0:  # NaN 或非正数
        return 0
    if v > 1e14:
        v /= 1e6
    elif v > 1e11:
        v /= 1e3
    return int(v)
