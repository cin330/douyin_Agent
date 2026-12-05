"""多家大模型服务商（core/providers.py）和 LLMClient 的兼容处理：用本机的假「OpenAI 兼容服务」测，不联网。

假服务模拟中转站常见的样子：接口在 /v1 下、要 Key、不支持某些参数（被拒时返回 400 和错误说明）。
"""
import http.server
import json
import threading

import pytest
from streamlit.testing.v1 import AppTest

from core import providers
from core.config import ROOT_DIR, AppConfig, load_config
from core.llm import LLMClient, LLMError

KEY = "sk-test"
MODELS = ["relay-chat", "gpt-x-mini", "claude-y"]
REJECT_MSG = {  # 仿照各家真实的报错写法
    "response_format": "response_format is not supported by this model",
    "temperature": "Unsupported value: 'temperature' does not support 0.3 with this model",
    "max_tokens": "Unsupported parameter: 'max_tokens' is not supported with this model. "
                  "Use 'max_completion_tokens' instead.",
    "thinking": "thinking.type disabled is not supported for this model",
}


class FakeRelay:
    def __init__(self):
        self.reject: set[str] = set()  # 不支持的参数
        self.requests: list[dict] = []
        relay = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def _send(self, code: int, obj) -> None:
                body = json.dumps(obj).encode()
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def _authorized(self) -> bool:
                if self.headers.get("Authorization") == f"Bearer {KEY}":
                    return True
                self._send(401, {"error": {"message": "invalid api key", "type": "invalid_request_error"}})
                return False

            def do_GET(self):  # noqa: N802 - http.server 的固定方法名
                if self.path != "/v1/models":
                    return self._send(404, {"error": {"message": "not found"}})
                if self._authorized():
                    self._send(200, {"object": "list", "data": [{"id": m, "object": "model"} for m in MODELS]})

            def do_POST(self):  # noqa: N802
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                if self.path != "/v1/chat/completions":
                    return self._send(404, {"error": {"message": "not found"}})
                if not self._authorized():
                    return
                relay.requests.append(body)
                for key in relay.reject:
                    if key in body:
                        return self._send(400, {"error": {"message": REJECT_MSG[key], "type": "invalid_request_error"}})
                if body["model"] == "bad-role":
                    return self._send(400, {"error": {"message": "messages[0].role is invalid"}})
                if body.get("stream"):
                    chunk = {"id": "1", "object": "chat.completion.chunk", "created": 0, "model": body["model"],
                             "choices": [{"index": 0, "delta": {"content": "你好"}, "finish_reason": None}]}
                    data = f"data: {json.dumps(chunk, ensure_ascii=False)}\n\ndata: [DONE]\n\n".encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    return self.wfile.write(data)
                self._send(200, {"id": "1", "object": "chat.completion", "created": 0, "model": body["model"],
                                 "choices": [{"index": 0, "finish_reason": "stop",
                                              "message": {"role": "assistant", "content": '{"ok": true}'}}]})

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"  # 故意不带 /v1，和用户随手粘贴的一样
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


@pytest.fixture
def relay():
    r = FakeRelay()
    yield r
    r.server.shutdown()


def _client(base_url: str, model: str = "relay-chat") -> LLMClient:
    cfg = AppConfig()
    cfg.llm.base_url, cfg.llm.api_key, cfg.llm.model = base_url, KEY, model
    return LLMClient(cfg)


# ---------- 地址和预设 ----------

@pytest.mark.parametrize("raw, expected", [
    ("https://api.example.com/v1/", "https://api.example.com/v1"),
    ("  https://api.example.com/v1/chat/completions ", "https://api.example.com/v1"),
    ("https://api.example.com/v1/models", "https://api.example.com/v1"),
    ("api.example.com/v1", "https://api.example.com/v1"),
    ("http://localhost:11434/v1", "http://localhost:11434/v1"),
    ("", ""),
])
def test_normalize_base_url(raw, expected):
    assert providers.normalize_base_url(raw) == expected


def test_candidates_try_v1_only_for_bare_host():
    assert providers.candidates("https://relay.example.com/") == ["https://relay.example.com",
                                                                 "https://relay.example.com/v1"]
    assert providers.candidates("https://relay.example.com/api/v1") == ["https://relay.example.com/api/v1"]


@pytest.mark.parametrize("url, expected", [
    ("https://api.deepseek.com", {"thinking": {"type": "disabled"}}),
    ("https://open.bigmodel.cn/api/paas/v4", {"thinking": {"type": "disabled"}}),
    ("https://ark.cn-beijing.volces.com/api/v3", {"thinking": {"type": "disabled"}}),
    ("https://dashscope.aliyuncs.com/compatible-mode/v1", {"enable_thinking": False}),
    ("https://api.siliconflow.cn/v1", {"enable_thinking": False}),
    # 中转站不知道转给了谁，不传；地址里带 deepseek 字样也不算
    ("https://relay.example.com/deepseek/v1", {}),
    ("https://deepseek.com.example.com/v1", {}),
    ("http://localhost:11434/v1", {}),
])
def test_thinking_params_by_host(url, expected):
    assert providers.thinking_params(url, False) == expected


def test_thinking_can_be_turned_on():
    assert providers.thinking_params("https://api.deepseek.com", True) == {"thinking": {"type": "enabled"}}
    assert providers.thinking_params("https://dashscope.aliyuncs.com/compatible-mode/v1", True) == {
        "enable_thinking": True}


def test_presets_are_well_formed():
    names = [p.name for p in providers.PRESETS]
    assert len(set(names)) == len(names) and providers.CUSTOM not in names
    for p in providers.PRESETS:
        assert providers.normalize_base_url(p.base_url) == p.base_url, p.name
        assert p.base_url.startswith(("https://", "http://localhost")), p.name
        assert p.site.startswith("https://"), p.name
        assert providers.preset_for(p.base_url + "/") == p
    assert providers.preset_for("https://relay.example.com/v1") is None


def test_default_config_uses_first_preset():
    assert providers.preset_for(AppConfig().llm.base_url) == providers.PRESETS[0]


# ---------- 获取模型列表 ----------

def test_find_models_adds_v1_for_bare_host(relay):
    url, models = providers.find_models(relay.url, KEY)
    assert url == relay.url + "/v1"
    assert models == sorted(MODELS)


def test_find_models_reports_wrong_key(relay):
    with pytest.raises(LLMError, match="Key"):  # /v1 走通了但 Key 不对：报 Key，而不是「列不出模型」
        providers.find_models(relay.url, "sk-wrong")


def test_find_models_wrong_address(relay):
    with pytest.raises(LLMError, match="列不出模型"):
        providers.find_models(relay.url + "/api/v9", KEY)


# ---------- 参数不支持时自动绕过 ----------

def test_unsupported_params_dropped_and_remembered(relay):
    relay.reject = {"response_format", "temperature"}
    client = _client(relay.url + "/v1")
    assert client.chat_json([{"role": "user", "content": "json"}]) == {"ok": True}
    assert client.dropped == {"response_format", "temperature"}
    assert len(relay.requests) == 3  # 被拒两次，各去掉一个参数
    relay.requests.clear()
    client.chat_json([{"role": "user", "content": "json"}])
    assert len(relay.requests) == 1  # 记住了，不再白发
    assert not {"response_format", "temperature"} & relay.requests[0].keys()


def test_max_tokens_renamed(relay):
    relay.reject = {"max_tokens"}
    client = _client(relay.url + "/v1")
    client.chat([{"role": "user", "content": "hi"}], max_tokens=5)
    assert relay.requests[-1]["max_completion_tokens"] == 5 and "max_tokens" not in relay.requests[-1]


def test_stream_also_adapts(relay):
    relay.reject = {"temperature"}
    client = _client(relay.url + "/v1")
    assert "".join(client.stream([{"role": "user", "content": "hi"}])) == "你好"
    assert client.dropped == {"temperature"}


def test_other_bad_requests_not_retried(relay):
    with pytest.raises(LLMError, match="400"):
        _client(relay.url + "/v1", model="bad-role").chat([{"role": "user", "content": "hi"}])
    assert len(relay.requests) == 1


def test_thinking_switch_dropped_when_model_refuses():
    """较新的模型不允许关思考：被拒后去掉开关重试。"""
    from types import SimpleNamespace

    import httpx
    import openai

    client = _client("https://api.deepseek.com")
    kw = client._kwargs(None, False, None)
    assert kw["extra_body"] == {"thinking": {"type": "disabled"}}
    calls = []

    def create(**kw):
        calls.append(kw)
        if "extra_body" in kw:
            resp = httpx.Response(400, request=httpx.Request("POST", "https://api.deepseek.com/chat/completions"))
            raise openai.BadRequestError(REJECT_MSG["thinking"], response=resp, body=None)
        return "ok"

    client._client = SimpleNamespace(chat=SimpleNamespace(completions=SimpleNamespace(create=create)))
    assert client._create(messages=[], **kw) == "ok"
    assert "extra_body" not in calls[-1] and client.dropped == {"extra_body"}


def test_relay_gets_no_thinking_param(relay):
    _client(relay.url + "/v1").chat([{"role": "user", "content": "hi"}])
    assert not {"extra_body", "thinking", "enable_thinking"} & relay.requests[-1].keys()


def test_base_url_with_suffix_still_works(relay):
    _client(relay.url + "/v1/chat/completions").chat([{"role": "user", "content": "hi"}])
    assert relay.requests


# ---------- 界面：选「其他」、填中转站、获取模型列表、测试连接、保存 ----------

def test_setup_page_with_relay(paths, relay):
    relay.reject = {"response_format"}
    at = AppTest.from_file(str(ROOT_DIR / "app.py"), default_timeout=60).run()
    at.switch_page("views/setup.py").run()
    at.selectbox(key="preset").set_value(providers.CUSTOM).run()
    assert at.text_input(key="base_url").value == "" and at.text_input(key="model").value == ""
    at.text_input(key="base_url").input(relay.url).run()  # 只写了域名
    at.text_input(key="api_key").input(KEY).run()
    next(b for b in at.button if b.label == "获取模型列表").click().run()
    assert not at.exception and not at.error
    assert at.text_input(key="base_url").value == relay.url + "/v1"  # 自动补上 /v1
    assert any("找到 3 个模型" in s.value for s in at.success)
    at.selectbox(key="model_pick").set_value("gpt-x-mini").run()
    assert at.text_input(key="model").value == "gpt-x-mini"
    next(b for b in at.button if b.label == "测试连接").click().run()
    assert not at.error, [e.value for e in at.error]
    assert any("连接成功" in s.value and "JSON 模式" in s.value for s in at.success)
    next(b for b in at.button if b.label == "保存").click().run()
    saved = load_config(paths).llm
    assert (saved.base_url, saved.model, saved.api_key) == (relay.url + "/v1", "gpt-x-mini", KEY)


def test_setup_page_switching_preset_fills_address(paths):
    at = AppTest.from_file(str(ROOT_DIR / "app.py"), default_timeout=60).run()
    at.switch_page("views/setup.py").run()
    qwen = next(p for p in providers.PRESETS if p.name.startswith("通义"))
    at.selectbox(key="preset").set_value(qwen.name).run()
    assert at.text_input(key="base_url").value == qwen.base_url
    assert at.text_input(key="model").value == qwen.model
    assert any(qwen.site in c.value for c in at.caption)
