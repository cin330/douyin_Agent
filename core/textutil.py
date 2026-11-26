"""中文分词相关的小工具：FTS5 索引、检索词、高频词统计共用。"""
from __future__ import annotations

import logging
import re
from collections.abc import Iterable
from functools import cache

_WORD_RE = re.compile(r"\w", re.UNICODE)

STOPWORDS = frozenset(
    """的 了 吗 呢 吧 啊 呀 哦 噢 嗯 哈 哈哈 哈哈哈 嘿 诶 欸 么 嘛 啦 喔 哇 我 你 他 她 它 我们 你们 他们
    是 在 有 和 就 都 也 还 又 很 太 好 不 没 没有 这 那 这个 那个 一个 什么 怎么 为什么 然后 但是 所以
    因为 如果 可以 可能 知道 觉得 就是 还是 或者 而且 不是 一下 一样 这样 那样 现在 今天 明天 昨天
    要 会 能 想 去 来 说 看 给 让 把 被 对 到 从 跟 与 及 等 着 过 个 吗 么 上 下 里 中 图片 视频 语音 表情""".split()
)


@cache
def _jieba():
    import jieba

    jieba.setLogLevel(logging.WARNING)
    return jieba


def add_words(words: Iterable[str]) -> None:
    """把联系人昵称加进词典，避免被切碎。"""
    jb = _jieba()
    for w in words:
        if w and len(w) >= 2:
            jb.add_word(w)


def tokenize(text: str) -> list[str]:
    """索引用：搜索引擎模式切得更细，召回率更高。"""
    return [t.lower() for t in _jieba().cut_for_search(text) if _WORD_RE.search(t)]


def keywords(text: str) -> list[str]:
    """检索 / 统计用：精确模式，去掉停用词和单字。"""
    out = []
    for t in _jieba().cut(text):
        t = t.strip().lower()
        if len(t) >= 2 and _WORD_RE.search(t) and t not in STOPWORDS:
            out.append(t)
    return out


def fts_query(text: str) -> str:
    """把用户问题转成 FTS5 查询：关键词之间 OR，逐个加引号防止语法错误。"""
    terms = dict.fromkeys(keywords(text))
    return " OR ".join('"' + t.replace('"', '""') + '"' for t in terms)
