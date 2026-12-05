"""大模型服务商：几家主流厂商的预设，其它服务（包括中转站）按 OpenAI 兼容接口直接接。

- 预设只写接口地址和去哪儿申请 Key。模型名各家更新很快（2026 年 Kimi 的 K2 系列就下线了），
  默认模型只写长期有效的别名，其它让用户在界面上点「获取模型列表」，从对方的 /models 接口里选；
- 各家关思考模式的参数不一样，按接口地址的域名识别（thinking_params）；中转站不知道转给了谁，不传；
- 对方不支持的参数（JSON 模式、temperature……）由 core/llm.py 在被拒时自动去掉重试，这里不用管。

接口地址核对于 2026-12（各家官方文档）。
"""
from __future__ import annotations

from dataclasses import dataclass
from urllib.parse import urlparse


@dataclass(frozen=True)
class Provider:
    name: str        # 界面上显示的名字
    base_url: str
    model: str = ""  # 默认模型：只写长期有效的别名，没有就空着让用户从列表里选
    site: str = ""   # 去哪儿申请 Key
    note: str = ""   # 给新手的一句提示


PRESETS = [
    Provider("DeepSeek（推荐）", "https://api.deepseek.com", "deepseek-flash", "https://platform.deepseek.com",
             "便宜，中文好，新用户先用这个"),
    Provider("通义千问（阿里云百炼）", "https://dashscope.aliyuncs.com/compatible-mode/v1", "qwen-plus",
             "https://bailian.console.aliyun.com", "qwen-plus 性价比高；新账号有免费额度"),
    Provider("智谱 GLM", "https://open.bigmodel.cn/api/paas/v4", "", "https://open.bigmodel.cn",
             "名字带 flash 的模型便宜或免费"),
    Provider("Kimi（月之暗面）", "https://api.moonshot.cn/v1", "", "https://platform.moonshot.cn", ""),
    Provider("豆包（火山方舟）", "https://ark.cn-beijing.volces.com/api/v3", "", "https://console.volcengine.com/ark",
             "模型要先在方舟控制台里开通才能调用"),
    Provider("本地 Ollama（数据不出电脑）", "http://localhost:11434/v1", "", "https://ollama.com",
             "先装好 Ollama 并下载模型，不需要 Key；电脑配置低的话回答会很慢"),
]
CUSTOM = "其他（中转站 / 任意 OpenAI 兼容接口）"
CUSTOM_NOTE = ("填服务商或中转站给的接口地址（一般以 /v1 结尾）和 Key，再点「获取模型列表」。"
               "OpenAI、Claude、Gemini 等在国内一般通过中转站使用。")

# 关思考模式的参数（放进 extra_body）：域名 → 生成参数。思考对建库归类和问答没帮助，只会更慢更贵
_THINKING = [
    (("deepseek.com", "bigmodel.cn", "volces.com"),
     lambda on: {"thinking": {"type": "enabled" if on else "disabled"}}),
    (("aliyuncs.com", "siliconflow.cn", "siliconflow.com"), lambda on: {"enable_thinking": on}),
]


def _host(url: str) -> str:
    return (urlparse(url).hostname or "").lower()


def thinking_params(base_url: str, on: bool) -> dict:
    """这家服务开关思考模式的参数；不认识的服务（中转站、Ollama……）返回空，什么也不传。"""
    host = _host(base_url)
    for domains, make in _THINKING:
        if any(host == d or host.endswith("." + d) for d in domains):
            return make(on)
    return {}


def preset_for(base_url: str) -> Provider | None:
    url = normalize_base_url(base_url)
    return next((p for p in PRESETS if p.base_url == url), None)


def normalize_base_url(url: str) -> str:
    """用户粘贴的地址常带多余的部分：去掉空白、结尾的 /、误带的 /chat/completions；没写协议补 https://。"""
    url = (url or "").strip().rstrip("/")
    for suffix in ("/chat/completions", "/completions", "/models"):
        if url.lower().endswith(suffix):
            url = url[: -len(suffix)].rstrip("/")
    if url and "://" not in url:
        url = "https://" + url
    return url


def candidates(url: str) -> list[str]:
    """要试的接口地址：只写了域名的（中转站常见），再试一下加 /v1。"""
    url = normalize_base_url(url)
    return [url, url + "/v1"] if url and urlparse(url).path in ("", "/") else [url]


def list_models(base_url: str, api_key: str) -> list[str]:
    """对方 /models 接口里的模型名（排好序）。大部分厂商、中转站和 Ollama 都支持；不支持时抛 LLMError。"""
    import openai

    from core.llm import LLMError, translate_error

    client = openai.OpenAI(base_url=base_url, api_key=api_key or "not-needed", max_retries=1, timeout=30)
    try:
        return sorted({m.id for m in client.models.list()})
    except openai.NotFoundError as e:
        raise LLMError("这个地址列不出模型：可能地址不对，也可能对方不支持列出模型，那样的话直接填模型名") from e
    except Exception as e:  # noqa: BLE001 - 统一翻译成中文错误
        raise translate_error(e, base_url, "") from e


def find_models(base_url: str, api_key: str) -> tuple[str, list[str]]:
    """获取模型列表；只写了域名时自动试加 /v1。返回实际能用的地址和模型名。"""
    import openai

    from core.llm import LLMError

    errors: list[LLMError] = []
    for url in candidates(base_url):
        try:
            return url, list_models(url, api_key)
        except LLMError as e:
            errors.append(e)
    # 报「走得最远」的那个错：/v1 地址对了但 Key 不对，比「这个地址列不出模型」更有用
    raise next((e for e in errors if not isinstance(e.__cause__, openai.NotFoundError)), errors[0])
