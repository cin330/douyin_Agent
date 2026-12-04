"""Embedding：默认本机 fastembed（bge-small-zh），也可以用 OpenAI 兼容接口。"""
from __future__ import annotations

import json
import os
import threading
from collections.abc import Callable
from pathlib import Path
from typing import Protocol

import numpy as np

from core.config import ROOT_DIR, AppConfig, Paths

Progress = Callable[[int, int], None]


class Embedder(Protocol):
    # 写进 meta.embedding_model；变了就要重建向量
    model_id: str
    # 是否会把文本发出本机（决定建库时要不要先脱敏）
    remote: bool

    def embed_documents(self, texts: list[str], on_progress: Progress | None = None) -> np.ndarray: ...

    def embed_query(self, text: str) -> np.ndarray: ...


BUNDLED_MODELS = ROOT_DIR / "models"  # 离线安装包里预先放好的模型（scripts/build_installer.py）
BUNDLED_MARKER = "bundled.json"  # {"model": 模型名}；不按缓存目录名判断：fastembed 实际下载的仓库名和模型名不一样


def model_cache_dir(name: str, paths: Paths) -> Path:
    """安装包自带这个模型就直接用（不用联网下载），否则下载到 data/models。"""
    try:
        bundled = json.loads((BUNDLED_MODELS / BUNDLED_MARKER).read_text(encoding="utf-8")).get("model")
    except (OSError, ValueError, AttributeError):
        bundled = None
    return BUNDLED_MODELS if bundled == name else paths.models


class LocalEmbedder:
    remote = False

    def __init__(self, cfg: AppConfig, paths: Paths):
        self.name = cfg.embedding.local_model
        self.model_id = f"local:{self.name}"
        self.batch_size = cfg.embedding.batch_size
        self._cache_dir = model_cache_dir(self.name, paths)
        self._hf_endpoint = cfg.embedding.hf_endpoint
        self._model = None
        self._lock = threading.Lock()

    @property
    def model(self):
        with self._lock:
            if self._model is None:
                # huggingface_hub 在 import 时读取 HF_ENDPOINT，必须先设置
                if self._hf_endpoint:
                    os.environ.setdefault("HF_ENDPOINT", self._hf_endpoint)
                # Windows 默认不能建符号链接，huggingface_hub 会打印一大段英文警告（不影响使用），
                # 还会提示设置 HF_TOKEN。新手在任务日志里看到会以为出错，统一关掉
                os.environ.setdefault("HF_HUB_DISABLE_SYMLINKS_WARNING", "1")
                os.environ.setdefault("HF_HUB_VERBOSITY", "error")
                from fastembed import TextEmbedding

                self._cache_dir.mkdir(parents=True, exist_ok=True)
                try:
                    self._model = TextEmbedding(self.name, cache_dir=str(self._cache_dir))
                except Exception as e:  # noqa: BLE001 - 下载失败给出可操作的提示
                    raise RuntimeError(
                        f"本地向量模型 {self.name} 加载失败（第一次使用需要联网下载约 90MB）：{e}\n"
                        f"如果下载慢或失败，可在 data/config.yaml 里修改 embedding.hf_endpoint"
                    ) from e
            return self._model

    def embed_documents(self, texts: list[str], on_progress: Progress | None = None) -> np.ndarray:
        if not texts:
            return np.zeros((0, 0), np.float32)
        # 同一批里的文本要补齐到这批最长那条的长度，长短混在一起会白算很多补齐的空位。
        # 先按长度排序再分批，算完放回原来的顺序：向量不变，实测快一倍多
        order = sorted(range(len(texts)), key=lambda i: len(texts[i]))
        out = []
        step = max(self.batch_size, 1) * 4
        for i in range(0, len(texts), step):
            out.extend(self.model.embed([texts[j] for j in order[i : i + step]], batch_size=self.batch_size))
            if on_progress:
                on_progress(min(i + step, len(texts)), len(texts))
        vecs = np.asarray(out, dtype=np.float32).reshape(len(texts), -1)
        result = np.empty_like(vecs)
        result[order] = vecs
        return result

    def embed_query(self, text: str) -> np.ndarray:
        return np.asarray(next(iter(self.model.query_embed([text]))), dtype=np.float32)


class ApiEmbedder:
    remote = True

    def __init__(self, cfg: AppConfig):
        e = cfg.embedding
        self.model_id = f"api:{e.base_url}:{e.model}"
        self.cfg = e
        self._client = None

    @property
    def client(self):
        if self._client is None:
            from openai import OpenAI

            self._client = OpenAI(base_url=self.cfg.base_url, api_key=self.cfg.api_key or "not-needed", max_retries=3)
        return self._client

    def _embed(self, texts: list[str]) -> list[list[float]]:
        resp = self.client.embeddings.create(model=self.cfg.model, input=texts)
        return [d.embedding for d in sorted(resp.data, key=lambda d: d.index)]

    def embed_documents(self, texts: list[str], on_progress: Progress | None = None) -> np.ndarray:
        out: list[list[float]] = []
        for i in range(0, len(texts), self.cfg.batch_size):
            out.extend(self._embed(texts[i : i + self.cfg.batch_size]))
            if on_progress:
                on_progress(min(i + self.cfg.batch_size, len(texts)), len(texts))
        return np.asarray(out, dtype=np.float32)

    def embed_query(self, text: str) -> np.ndarray:
        return np.asarray(self._embed([text])[0], dtype=np.float32)


_instances: dict[str, Embedder] = {}
_instances_lock = threading.Lock()


def get_embedder(cfg: AppConfig, paths: Paths) -> Embedder:
    """同一进程里复用同一个实例：本地模型加载一次要一两秒。"""
    emb: Embedder = LocalEmbedder(cfg, paths) if cfg.embedding.provider == "local" else ApiEmbedder(cfg)
    with _instances_lock:
        return _instances.setdefault(emb.model_id, emb)
