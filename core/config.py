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
    def collector(self) -> Path:
        """采集器工作目录：浏览器登录态、上游 chat.db、会话列表。"""
        return self.data / "collector"

    @property
    def eval(self) -> Path:
        return self.data / "eval"

    def ensure(self) -> Paths:
        for p in (self.data, self.raw_jsonl, self.logs, self.collector):
            p.mkdir(parents=True, exist_ok=True)
        return self


def get_paths() -> Paths:
    return Paths(Path(os.environ.get(DATA_DIR_ENV) or ROOT_DIR / "data"))


class LLMConfig(BaseModel):
    base_url: str = "https://api.deepseek.com/v1"
    api_key: str = ""
    model: str = "deepseek-chat"
    temperature: float = 0.3
    max_concurrency: int = 4


class EmbeddingConfig(BaseModel):
    base_url: str = "https://api.siliconflow.cn/v1"
    api_key: str = ""
    model: str = "BAAI/bge-m3"
    batch_size: int = 32


class ChunkConfig(BaseModel):
    gap_minutes: int = 30
    max_chars: int = 500
    overlap_messages: int = 2


class RetrievalConfig(BaseModel):
    vector_k: int = 20
    keyword_k: int = 20
    final_k: int = 8
    rrf_k: int = 60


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
    profile: ProfileConfig = Field(default_factory=ProfileConfig)
    privacy: PrivacyConfig = Field(default_factory=PrivacyConfig)
    collector: CollectorConfig = Field(default_factory=CollectorConfig)
    # 导出文件里没有 ownerId 时，由用户在界面里指定「我」是谁
    owner_id: str | None = None

    @property
    def is_ready(self) -> bool:
        return bool(self.llm.api_key or _is_local(self.llm.base_url)) and bool(
            self.embedding.api_key or _is_local(self.embedding.base_url)
        )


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
    paths = (paths or get_paths()).ensure()
    # 先写临时文件再替换，避免写到一半崩溃留下坏文件
    tmp = paths.config.with_suffix(".yaml.tmp")
    with open(tmp, "w", encoding="utf-8") as f:
        yaml.safe_dump(cfg.model_dump(), f, allow_unicode=True, sort_keys=False)
    os.replace(tmp, paths.config)
