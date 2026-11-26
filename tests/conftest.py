import pytest

from core.config import DATA_DIR_ENV, get_paths


@pytest.fixture
def paths(tmp_path, monkeypatch):
    """每个测试一个独立的 data 目录，绝不碰真实数据。"""
    monkeypatch.setenv(DATA_DIR_ENV, str(tmp_path / "data"))
    return get_paths().ensure()
