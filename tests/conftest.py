import pytest

from core.config import DATA_DIR_ENV, get_paths
from core.ui import WARMUP_ENV


@pytest.fixture(autouse=True)
def _no_warm_up(monkeypatch):
    """界面的后台预热会加载真的向量模型（要联网下载），测试里关掉。"""
    monkeypatch.setenv(WARMUP_ENV, "1")


@pytest.fixture
def paths(tmp_path, monkeypatch):
    """每个测试一个独立的 data 目录，绝不碰真实数据。"""
    monkeypatch.setenv(DATA_DIR_ENV, str(tmp_path / "data"))
    return get_paths().ensure()
