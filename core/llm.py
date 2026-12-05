"""大模型客户端：OpenAI 兼容接口（DeepSeek、通义、智谱、Kimi、豆包、Ollama、中转站……，见 core/providers.py）。

所有对外请求都经过这里，错误统一翻译成新手看得懂的中文（LLMError）。
各家对参数的支持不一样：可选参数被对方拒绝（400）时自动去掉重试，见 LLMClient._create。
"""
from __future__ import annotations

import json
import re
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor

from core.config import AppConfig, LLMConfig
from core.providers import normalize_base_url, thinking_params


class LLMError(RuntimeError):
    pass


def translate_error(e: Exception, base_url: str, model: str) -> LLMError:
    import openai

    if isinstance(e, openai.AuthenticationError):
        return LLMError("API Key 不对或已失效，请在「初始配置」里重新填写")
    if isinstance(e, openai.PermissionDeniedError):
        return LLMError("没有权限调用这个模型：检查账号状态，有的服务商要先在控制台里开通模型")
    if isinstance(e, openai.NotFoundError):
        return LLMError(f"找不到模型「{model}」或接口地址不对：在「初始配置」点「获取模型列表」挑一个，并检查接口地址")
    if isinstance(e, openai.RateLimitError):
        return LLMError("请求太频繁或账户余额不足：检查余额；用中转站或免费额度的话，"
                        "在「初始配置 → 高级」里把同时请求数调小")
    if isinstance(e, openai.APITimeoutError):
        return LLMError("模型服务响应超时，请稍后再试")
    if isinstance(e, openai.APIConnectionError):
        return LLMError(f"连不上模型服务（{base_url}），请检查网络和接口地址")
    if isinstance(e, openai.APIStatusError):
        return LLMError(f"模型服务返回错误 {e.status_code}：{str(e)[:200]}")
    return LLMError(f"{type(e).__name__}: {e}")


def _translate(e: Exception, cfg: LLMConfig) -> LLMError:
    return translate_error(e, cfg.base_url, cfg.model)


# 可以不传的参数：对方报 400 且错误信息提到这些词，就去掉这个参数重试，同一个客户端之后也不再传
_OPTIONAL = {
    "response_format": ("response_format", "json_object", "json mode", "json_schema"),  # 不支持 JSON 模式：靠提示词
    "extra_body": ("thinking",),           # 不认识思考开关，或这个模型不允许关（包括 enable_thinking）
    "temperature": ("temperature",),       # 有的推理模型只允许默认值
    "max_tokens": ("max_tokens",),         # 较新的 OpenAI 模型要改叫 max_completion_tokens
}


def _rejected_param(e: Exception, kw: dict) -> str | None:
    import openai

    if not isinstance(e, (openai.BadRequestError, openai.UnprocessableEntityError)):
        return None
    msg = str(e).lower()
    return next((k for k, words in _OPTIONAL.items() if k in kw and any(w in msg for w in words)), None)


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
        self.dropped: set[str] = set()  # 对方不支持、已经不再传的参数（见 _OPTIONAL）

    @property
    def client(self):
        if self._client is None:
            from openai import OpenAI

            self._client = OpenAI(base_url=normalize_base_url(self.cfg.base_url),
                                  api_key=self.cfg.api_key or "not-needed", max_retries=3, timeout=180)
        return self._client

    def _kwargs(self, max_tokens: int | None, json_mode: bool, temperature: float | None) -> dict:
        kw: dict = {"model": self.cfg.model, "temperature": self.cfg.temperature if temperature is None else temperature}
        if max_tokens:
            kw["max_tokens"] = max_tokens
        if json_mode:
            kw["response_format"] = {"type": "json_object"}
        # DeepSeek 等默认开思考模式，按服务商传关闭参数（core/providers.py）；中转站不传
        if extra := thinking_params(self.cfg.base_url, self.cfg.thinking):
            kw["extra_body"] = extra
        return kw

    def _create(self, **kw):
        """发请求；可选参数被拒时去掉重试（每个参数最多去一次）。"""
        while True:
            for key in self.dropped & kw.keys():
                value = kw.pop(key)
                if key == "max_tokens":
                    kw["max_completion_tokens"] = value
            try:
                return self.client.chat.completions.create(**kw)
            except Exception as e:  # noqa: BLE001 - 不是参数问题的原样抛出，由调用方翻译
                key = _rejected_param(e, kw)
                if key is None or key in self.dropped:
                    raise
                self.dropped.add(key)

    def chat(self, messages: list[dict], *, max_tokens: int | None = None, json_mode: bool = False,
             temperature: float | None = None) -> str:
        try:
            resp = self._create(messages=messages, **self._kwargs(max_tokens, json_mode, temperature))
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
            resp = self._create(messages=messages, stream=True, **self._kwargs(max_tokens, False, temperature))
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
