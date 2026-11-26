"""测试用的假向量模型和假大模型：不联网、不花钱、结果确定。"""
from __future__ import annotations

import hashlib
import json

import numpy as np

from core.config import AppConfig


class FakeEmbedder:
    """字二元组哈希成 256 维向量：用字相近的文本向量也相近，足够测试检索流程。"""

    model_id = "fake:bigram-256"
    remote = False

    def __init__(self, remote: bool = False):
        self.remote = remote
        self.seen: list[str] = []

    def _vec(self, text: str) -> np.ndarray:
        v = np.zeros(256, dtype=np.float32)
        for a, b in zip(text, text[1:], strict=False):
            v[int(hashlib.md5((a + b).encode()).hexdigest(), 16) % 256] += 1
        return v if v.any() else np.ones(256, dtype=np.float32)

    def embed_documents(self, texts, on_progress=None):
        self.seen.extend(texts)
        if on_progress:
            on_progress(len(texts), len(texts))
        return np.vstack([self._vec(t) for t in texts]) if texts else np.zeros((0, 256), np.float32)

    def embed_query(self, text):
        return self._vec(text)


class FakeLLM:
    """chat_json 按标题关键词归类；stream 返回预设回答。记录所有收到的 messages。"""

    def __init__(self, answer: str = "你们约了周六去香山 [1]", topic_rules: dict | None = None, fail: Exception | None = None):
        self.cfg = AppConfig().llm
        self.answer = answer
        default = {"爬山": ("旅行户外", ["徒步"]), "猫": ("萌宠", ["猫"])}
        self.topic_rules = default if topic_rules is None else topic_rules
        self.fail = fail
        self.calls: list[list[dict]] = []

    def chat_json(self, messages, **kw):
        self.calls.append(messages)
        if self.fail:
            raise self.fail
        items = []
        for line in messages[-1]["content"].splitlines():
            idx, _, title = line.partition(". ")
            topic, tags = next(((t, g) for k, (t, g) in self.topic_rules.items() if k in title), ("不存在的分类", []))
            items.append({"i": int(idx), "topic": topic, "tags": tags})
        return json.loads(json.dumps({"items": items}))

    def stream(self, messages, **kw):
        self.calls.append(messages)
        if self.fail:
            raise self.fail
        # 故意把占位符切成两半，测试流式还原
        for i in range(0, len(self.answer), 3):
            yield self.answer[i : i + 3]

    def map(self, fn, items):
        return [fn(x) for x in items]
