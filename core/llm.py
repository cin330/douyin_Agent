"""大模型客户端：OpenAI 兼容接口（DeepSeek、通义、Kimi、Ollama……）。

所有对外请求都经过这里，错误统一翻译成新手看得懂的中文（LLMError）。
"""
from __future__ import annotations

import json
import re
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor

from core.config import AppConfig, LLMConfig


class LLMError(RuntimeError):
    pass


def _translate(e: Exception, cfg: LLMConfig) -> LLMError:
    import openai

    if isinstance(e, openai.AuthenticationError):
        return LLMError("API Key 不对或已失效，请在 data/config.yaml 里检查 llm.api_key")
    if isinstance(e, openai.PermissionDeniedError):
        return LLMError("没有权限调用这个模型，请检查账号状态")
    if isinstance(e, openai.NotFoundError):
        return LLMError(f"找不到模型「{cfg.model}」，请检查 llm.model 和 llm.base_url")
    if isinstance(e, openai.RateLimitError):
        return LLMError("请求太频繁或账户余额不足，请稍后再试或检查余额")
    if isinstance(e, openai.APITimeoutError):
        return LLMError("模型服务响应超时，请稍后再试")
    if isinstance(e, openai.APIConnectionError):
        return LLMError(f"连不上模型服务（{cfg.base_url}），请检查网络")
    if isinstance(e, openai.APIStatusError):
        return LLMError(f"模型服务返回错误 {e.status_code}：{str(e)[:200]}")
    return LLMError(f"{type(e).__name__}: {e}")


_FENCE_RE = re.compile(r"^```(?:json)?\s*|\s*```$")


def parse_json(text: str) -> dict:
    """模型偶尔会给 JSON 包一层 ``` 代码块，先去掉再解析。"""
    text = _FENCE_RE.sub("", text.strip())
    try:
        obj = json.loads(text)
    except json.JSONDecodeError:
        start, end = text.find("{"), text.rfind("}")
        if start < 0 or end <= start:
            raise LLMError("模型没有按要求返回 JSON") from None
        obj = json.loads(text[start : end + 1])
    if not isinstance(obj, dict):
        raise LLMError("模型返回的 JSON 不是对象")
    return obj


class LLMClient:
    def __init__(self, cfg: AppConfig):
        self.cfg = cfg.llm
        self._client = None

    @property
    def client(self):
        if self._client is None:
            from openai import OpenAI

            self._client = OpenAI(
                base_url=self.cfg.base_url, api_key=self.cfg.api_key or "not-needed", max_retries=3, timeout=180
            )
        return self._client

    def _kwargs(self, max_tokens: int | None, json_mode: bool, temperature: float | None) -> dict:
        kw: dict = {"model": self.cfg.model, "temperature": self.cfg.temperature if temperature is None else temperature}
        if max_tokens:
            kw["max_tokens"] = max_tokens
        if json_mode:
            kw["response_format"] = {"type": "json_object"}
        if "deepseek" in self.cfg.base_url:
            # DeepSeek 默认开思考模式，用 extra_body 传 thinking 开关（官方文档写法）
            kw["extra_body"] = {"thinking": {"type": "enabled" if self.cfg.thinking else "disabled"}}
        return kw

    def chat(self, messages: list[dict], *, max_tokens: int | None = None, json_mode: bool = False,
             temperature: float | None = None) -> str:
        try:
            resp = self.client.chat.completions.create(
                messages=messages, **self._kwargs(max_tokens, json_mode, temperature)
            )
        except LLMError:
            raise
        except Exception as e:  # noqa: BLE001 - 统一翻译成中文错误
            raise _translate(e, self.cfg) from e
        return resp.choices[0].message.content or ""

    def chat_json(self, messages: list[dict], **kw) -> dict:
        return parse_json(self.chat(messages, json_mode=True, **kw))

    def stream(self, messages: list[dict], *, max_tokens: int | None = None,
               temperature: float | None = None) -> Iterator[str]:
        try:
            resp = self.client.chat.completions.create(
                messages=messages, stream=True, **self._kwargs(max_tokens, False, temperature)
            )
            for chunk in resp:
                if chunk.choices and chunk.choices[0].delta.content:
                    yield chunk.choices[0].delta.content
        except LLMError:
            raise
        except Exception as e:  # noqa: BLE001
            raise _translate(e, self.cfg) from e

    def map(self, fn: Callable, items: list) -> list:
        """并发调用（受 max_concurrency 限制），结果顺序与输入一致。"""
        if len(items) <= 1:
            return [fn(x) for x in items]
        with ThreadPoolExecutor(max_workers=max(1, self.cfg.max_concurrency)) as pool:
            return list(pool.map(fn, items))
