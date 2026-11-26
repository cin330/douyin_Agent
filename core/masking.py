"""脱敏（PLAN 6.8）：文本离开本机之前，把手机号、身份证、银行卡、邮箱、链接、微信号换成占位符。

- 同一个原值在整个知识库里始终对应同一个占位符（映射存进 app.db 的 mask_map），模型能看出「同一个号码」；
- 模型回答里的占位符在本机还原后再给用户看；
- 只能识别有固定格式的信息。人名、地址和聊天内容本身照样会发出去，真正不出电脑要用本地模型。
"""
from __future__ import annotations

import re
import sqlite3
import threading

# (类别, 占位符前缀, 正则, 取哪个分组)。顺序有意义：身份证要在银行卡之前
_RULES = [
    ("url", "链接", re.compile(r"https?://[^\s，。！？、）)\]】]+"), 0),
    ("email", "邮箱", re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}"), 0),
    ("idcard", "身份证", re.compile(r"(?<![0-9A-Za-z])[1-9]\d{5}(?:19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx](?![0-9A-Za-z])"), 0),
    ("phone", "手机号", re.compile(r"(?<!\d)(?:\+?86[- ]?)?1[3-9]\d[- ]?\d{4}[- ]?\d{4}(?!\d)"), 0),
    ("bankcard", "银行卡", re.compile(r"(?<!\d)\d{16,19}(?!\d)"), 0),
    ("wechat", "微信号", re.compile(r"(?:微信|威信|v信|vx|VX|Vx|wx|WX|wechat|WeChat)(?:号)?[\s:：]*([A-Za-z][-_A-Za-z0-9]{5,19})"), 1),
]
_PLACEHOLDER_RE = re.compile(r"\[(链接|邮箱|身份证|手机号|银行卡|微信号)(\d+)\]")


def _luhn_ok(digits: str) -> bool:
    total = 0
    for i, ch in enumerate(reversed(digits)):
        d = int(ch)
        if i % 2:
            d = d * 2 - 9 if d > 4 else d * 2
        total += d
    return total % 10 == 0


class Masker:
    def __init__(self, conn: sqlite3.Connection):
        self.conn = conn
        self._lock = threading.Lock()
        self._to_ph: dict[str, str] = {}
        self._to_orig: dict[str, str] = {}
        self._counter: dict[str, int] = {}
        self._pending: list[tuple[str, str, str]] = []
        for ph, orig, kind in conn.execute("SELECT placeholder, original, kind FROM mask_map"):
            self._remember(ph, orig)
            m = _PLACEHOLDER_RE.fullmatch(ph)
            if m:
                self._counter[kind] = max(self._counter.get(kind, 0), int(m.group(2)))

    def _remember(self, ph: str, orig: str) -> None:
        self._to_ph[orig] = ph
        self._to_orig[ph] = orig

    def _placeholder(self, kind: str, label: str, original: str) -> str:
        with self._lock:
            ph = self._to_ph.get(original)
            if ph is None:
                self._counter[kind] = self._counter.get(kind, 0) + 1
                ph = f"[{label}{self._counter[kind]}]"
                self._remember(ph, original)
                self._pending.append((ph, original, kind))
            return ph

    def mask(self, text: str) -> str:
        for kind, label, pattern, group in _RULES:
            def repl(m: re.Match, kind=kind, label=label, group=group) -> str:
                value = m.group(group)
                if kind == "bankcard" and not _luhn_ok(value):
                    return m.group(0)
                ph = self._placeholder(kind, label, value)
                return m.group(0).replace(value, ph) if group else ph

            text = pattern.sub(repl, text)
        return text

    def unmask(self, text: str) -> str:
        return _PLACEHOLDER_RE.sub(lambda m: self._to_orig.get(m.group(0), m.group(0)), text)

    def save(self) -> None:
        """把新出现的映射写进 app.db（调用方负责 commit）。"""
        with self._lock:
            pending, self._pending = self._pending, []
        self.conn.executemany(
            "INSERT OR IGNORE INTO mask_map (placeholder, original, kind) VALUES (?, ?, ?)", pending
        )


class StreamUnmasker:
    """流式输出时占位符可能被切成两半（「[手机」+「号1]」），没闭合的部分先压着不输出。"""

    def __init__(self, masker: Masker | None):
        self.masker = masker
        self.buf = ""

    def feed(self, delta: str) -> str:
        if self.masker is None:
            return delta
        self.buf += delta
        cut = self.buf.rfind("[")
        if cut >= 0 and "]" not in self.buf[cut:] and len(self.buf) - cut <= 8:
            ready, self.buf = self.buf[:cut], self.buf[cut:]
        else:
            ready, self.buf = self.buf, ""
        return self.masker.unmask(ready)

    def flush(self) -> str:
        rest, self.buf = self.buf, ""
        return self.masker.unmask(rest) if self.masker else rest
