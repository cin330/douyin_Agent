"""路径与配置。

所有私人数据都放在 data/ 目录下（可用环境变量 DOUYIN_AGENT_DATA_DIR 改位置，测试用）。
删掉 data/ 等于清空全部数据，包括 API Key 和抖音登录态。
"""
from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path

import yaml
from pydantic import BaseModel, Field

ROOT_DIR = Path(__file__).resolve().parent.parent
DATA_DIR_ENV = "DOUYIN_AGENT_DATA_DIR"


@dataclass(frozen=True)
class Paths:
    data: Path

    @property
    def config(self) -> Path:
        return self.data / "config.yaml"

    @property
    def db(self) -> Path:
        return self.data / "app.db"

    @property
    def chroma(self) -> Path:
        return self.data / "chroma_db"

    @property
    def raw_jsonl(self) -> Path:
        return self.data / "raw_jsonl"

    @property
    def profile(self) -> Path:
        return self.data / "my_profile.md"

    @property
    def logs(self) -> Path:
        return self.data / "logs"

    @property
    def models(self) -> Path:
        """本地 Embedding 模型缓存。"""
        return self.data / "models"

    @property
    def collector(self) -> Path:
        """采集器工作目录：浏览器登录态、上游 chat.db、会话列表。"""
        return self.data / "collector"

    @property
    def eval(self) -> Path:
        return self.data / "eval"

    @property
    def chat_history(self) -> Path:
        """「智能对话」的聊天记录（core/chatlog.py），刷新、重启后接着聊。"""
        return self.data / "chat_history.json"

    @property
    def skills(self) -> Path:
        """用户自己写的回答技能（core/skills.py），同名覆盖内置技能。"""
        return self.data / "skills"

    def ensure(self) -> Paths:
        for p in (self.data, self.raw_jsonl, self.logs, self.collector):
            p.mkdir(parents=True, exist_ok=True)
        return self


def get_paths() -> Paths:
    return Paths(Path(os.environ.get(DATA_DIR_ENV) or ROOT_DIR / "data"))


class LLMConfig(BaseModel):
    # DeepSeek 官方文档（2026-11）：base_url 不带 /v1；模型 deepseek-flash（便宜）/ deepseek-v4-pro
    base_url: str = "https://api.deepseek.com"
    api_key: str = ""
    model: str = "deepseek-flash"
    # DeepSeek 默认开启思考模式；建库归类和问答用不着，关掉更快更省
    thinking: bool = False
    temperature: float = 0.3
    # 同时发几个请求（建库归类视频、生成画像）。DeepSeek 不限并发；换成有频率限制的服务报「请求太频繁」时调小
    max_concurrency: int = 8


class EmbeddingConfig(BaseModel):
    # local：本机 fastembed 计算，聊天内容不出电脑；api：OpenAI 兼容的 embeddings 接口
    provider: str = "local"
    local_model: str = "BAAI/bge-small-zh-v1.5"
    # 国内下载 HuggingFace 模型走镜像；海外用户可改成 https://huggingface.co
    hf_endpoint: str = "https://hf-mirror.com"
    base_url: str = "https://api.siliconflow.cn/v1"
    api_key: str = ""
    model: str = "BAAI/bge-m3"
    # 本地模型批太大会很吃内存（真实数据实测：64 → 1.9GB，16 → 0.66GB，速度一样）
    batch_size: int = 16


class ChunkConfig(BaseModel):
    gap_minutes: int = 30
    # bge-small-zh 一次最多 512 个 token，块头和时间戳也占位置，所以正文控制在 400 字左右
    max_chars: int = 400
    overlap_messages: int = 2


class RetrievalConfig(BaseModel):
    vector_k: int = 20
    keyword_k: int = 20
    final_k: int = 8
    rrf_k: int = 60


class AnswerConfig(BaseModel):
    # 问答和「按我的语气回复」的随机程度：高一点说话更自然、更有变化，太高容易说胡话
    temperature: float = 0.7
    # 关掉的回答技能（技能文件名，不带 .md），在「智能对话」页的「回答技能」里勾选
    disabled_skills: list[str] = Field(default_factory=list)
    # 对话记忆：最多带上最近几轮问答，总字数不超过 history_chars（太长的先丢最早的）
    history_turns: int = 8
    history_chars: int = 8000


class ProfileConfig(BaseModel):
    top_contacts: int = 20
    window_chars: int = 12000
    owner_samples: int = 200


class PrivacyConfig(BaseModel):
    masking: bool = True
    include_groups: bool = False


class CollectorConfig(BaseModel):
    # auto：Windows 优先系统 Edge，其它平台优先 Chrome，最后回退 Playwright 自带 Chromium
    browser_channel: str = "auto"


class AppConfig(BaseModel):
    llm: LLMConfig = Field(default_factory=LLMConfig)
    embedding: EmbeddingConfig = Field(default_factory=EmbeddingConfig)
    chunk: ChunkConfig = Field(default_factory=ChunkConfig)
    retrieval: RetrievalConfig = Field(default_factory=RetrievalConfig)
    answer: AnswerConfig = Field(default_factory=AnswerConfig)
    profile: ProfileConfig = Field(default_factory=ProfileConfig)
    privacy: PrivacyConfig = Field(default_factory=PrivacyConfig)
    collector: CollectorConfig = Field(default_factory=CollectorConfig)
    # 导出文件里没有 ownerId 时，由用户在界面里指定「我」是谁
    owner_id: str | None = None

    @property
    def llm_ready(self) -> bool:
        return bool(self.llm.api_key or _is_local(self.llm.base_url))

    @property
    def embedding_ready(self) -> bool:
        e = self.embedding
        return e.provider == "local" or bool(e.api_key or _is_local(e.base_url))

    @property
    def is_ready(self) -> bool:
        return self.llm_ready and self.embedding_ready


def _is_local(url: str) -> bool:
    return "localhost" in url or "127.0.0.1" in url


def load_config(paths: Paths | None = None) -> AppConfig:
    paths = paths or get_paths()
    try:
        with open(paths.config, encoding="utf-8") as f:
            raw = yaml.safe_load(f) or {}
    except FileNotFoundError:
        return AppConfig()
    return AppConfig.model_validate(raw)


def save_config(cfg: AppConfig, paths: Paths | None = None) -> None:
    """只写和默认值不同的项（外加大模型的几个必填项），这样以后改了默认值对老用户也生效。"""
    paths = (paths or get_paths()).ensure()
    data = cfg.model_dump(exclude_defaults=True)
    llm = data.setdefault("llm", {})
    for key in ("base_url", "model", "api_key"):
        llm.setdefault(key, getattr(cfg.llm, key))
    data["llm"] = {k: llm[k] for k in ("base_url", "model", "api_key")} | llm
    # 先写临时文件再替换，避免写到一半崩溃留下坏文件
    tmp = paths.config.with_suffix(".yaml.tmp")
    with open(tmp, "w", encoding="utf-8") as f:
        f.write("# 抖音记忆助手配置。只需要填 llm.api_key（DeepSeek 的 Key），其它保持默认即可。\n")
        yaml.safe_dump(data, f, allow_unicode=True, sort_keys=False)
    os.replace(tmp, paths.config)
