from core.config import AppConfig, load_config, save_config


def test_defaults_when_missing(paths):
    cfg = load_config(paths)
    assert cfg.chunk.max_chars == 500
    assert not cfg.is_ready


def test_roundtrip_keeps_chinese(paths):
    cfg = AppConfig()
    cfg.llm.api_key = "sk-test"
    cfg.embedding.api_key = "sk-emb"
    cfg.owner_id = "我的ID"
    save_config(cfg, paths)
    loaded = load_config(paths)
    assert loaded.owner_id == "我的ID"
    assert loaded.is_ready
    assert "我的ID" in paths.config.read_text(encoding="utf-8")


def test_local_models_need_no_key(paths):
    cfg = AppConfig()
    cfg.llm.base_url = "http://localhost:11434/v1"
    cfg.embedding.base_url = "http://127.0.0.1:11434/v1"
    assert cfg.is_ready
